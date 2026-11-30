//! `plugin-host`: the process that runs every `script` plugin
//! (docs/native/plugins/architecture.md). The app starts it as
//! `monocode-gpui plugin-host` and speaks the plugin protocol to it over
//! stdio, with each frame carrying the plugin it belongs to. Here each
//! plugin gets its own thread and QuickJS runtime ([`runtime`]); this module
//! routes frames to them.
//!
//! Nothing here checks capabilities: every host method a plugin calls goes
//! back to the app, whose gate decides. QuickJS itself has no files,
//! network or processes.

pub mod runtime;

use std::collections::HashMap;
use std::io::{BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use socode_plugins::manifest::{DEFAULT_MEMORY_MIB, MAX_MEMORY_MIB};
use socode_plugins::protocol::{ErrorCode, Message, WireError};

use crate::code::wire;

/// Frames waiting for one plugin; further requests are refused with
/// `rate_limited`.
pub const PENDING: usize = 256;
/// Thread stack of a plugin (QuickJS's own stack is 1 MiB of it).
const THREAD_STACK: usize = 8 * 1024 * 1024;

/// The pipe back to the app, shared by every plugin's thread.
pub struct Output {
    writer: Mutex<Box<dyn Write + Send>>,
}

impl Output {
    pub fn new(writer: Box<dyn Write + Send>) -> Self {
        Output {
            writer: Mutex::new(writer),
        }
    }

    /// Writes one frame.
    pub fn send(&self, body: &[u8]) -> std::io::Result<()> {
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| std::io::Error::other("poisoned"))?;
        wire::write_message(&mut *writer, body)
    }

    fn reply(&self, key: &str, id: u64, answer: Result<Value, WireError>) {
        let message = match answer {
            Ok(result) => Message::ok(id, result),
            Err(error) => Message::err(id, error),
        };
        let _ = self.send(&message.with_plugin(key).to_bytes());
    }
}

/// `monocode-gpui plugin-host`: serves the app on stdin and stdout until
/// stdin closes.
pub fn serve_stdio() -> Result<(), String> {
    serve(std::io::stdin(), Box::new(std::io::stdout()))
}

type Plugins = Arc<Mutex<HashMap<String, (u64, SyncSender<String>)>>>;

/// Serves one connection: `init` starts a plugin's runtime, its other frames
/// go to it, `shutdown` ends it. Returns when `input` ends.
pub fn serve(input: impl Read, output: Box<dyn Write + Send>) -> Result<(), String> {
    let out = Arc::new(Output::new(output));
    let plugins: Plugins = Arc::new(Mutex::new(HashMap::new()));
    let mut generation = 0u64;
    let mut reader = BufReader::new(input);
    loop {
        let body = match wire::read_message(&mut reader) {
            Ok(Some(body)) => body,
            Ok(None) => return Ok(()),
            Err(error) => return Err(format!("plugin-host: {error}")),
        };
        let message = match Message::parse(&body) {
            Ok(message) => message,
            Err(error) => {
                eprintln!("plugin-host: dropped a frame: {error}");
                continue;
            }
        };
        let Some(key) = message.plugin().map(str::to_owned) else {
            eprintln!("plugin-host: dropped a frame without a plugin");
            continue;
        };
        let frame = String::from_utf8_lossy(&body).into_owned();
        match message {
            Message::Req {
                id, method, params, ..
            } if method == "init" => {
                let running = plugins.lock().map(|p| p.contains_key(&key)).unwrap_or(true);
                if running {
                    out.reply(
                        &key,
                        id,
                        Err(WireError::new(
                            ErrorCode::Conflict,
                            "The plugin is already running.",
                        )),
                    );
                    continue;
                }
                let (load, source) = match load_of(&key, params.as_ref()) {
                    Ok(loaded) => loaded,
                    Err(error) => {
                        out.reply(&key, id, Err(error));
                        continue;
                    }
                };
                generation += 1;
                start(load, source, frame, id, generation, &plugins, &out);
            }
            message => {
                let request = match &message {
                    Message::Req { id, method, .. } => Some((*id, method.as_str())),
                    _ => None,
                };
                let sender = plugins
                    .lock()
                    .ok()
                    .and_then(|p| p.get(&key).map(|(_, tx)| tx.clone()));
                let refused = match sender {
                    None => Some(match request {
                        // Already gone: nothing left to stop.
                        Some((_, "shutdown")) => Ok(json!({})),
                        _ => Err(WireError::new(
                            ErrorCode::Unavailable,
                            "The plugin is not running.",
                        )),
                    }),
                    Some(sender) => match sender.try_send(frame) {
                        Ok(()) => None,
                        Err(TrySendError::Full(_)) => {
                            let mut error = WireError::new(
                                ErrorCode::RateLimited,
                                "The plugin has too much waiting.",
                            );
                            error.retry_after_ms = Some(100);
                            Some(Err(error))
                        }
                        Err(TrySendError::Disconnected(_)) => Some(Err(WireError::new(
                            ErrorCode::Unavailable,
                            "The plugin is not running.",
                        ))),
                    },
                };
                if let (Some(answer), Some((id, _))) = (refused, request) {
                    out.reply(&key, id, answer);
                }
                // A plugin being shut down takes no new frames; its thread
                // finishes on its own, and a new `init` may start it again.
                if matches!(request, Some((_, "shutdown"))) {
                    if let Ok(mut plugins) = plugins.lock() {
                        plugins.remove(&key);
                    }
                }
            }
        }
    }
}

/// What `init` asks to load: `script.main` (absolute), `script.memoryMiB`
/// and the plugin's root, which must hold the bundle. Gives the bundle's
/// source too.
fn load_of(key: &str, params: Option<&Value>) -> Result<(runtime::Load, String), WireError> {
    let invalid = |message: &str| WireError::new(ErrorCode::InvalidParams, message);
    let params = params.ok_or_else(|| invalid("init needs params"))?;
    let root = params
        .pointer("/plugin/root")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("init needs plugin.root"))?;
    let main = params
        .pointer("/script/main")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("init needs script.main"))?;
    let memory_mib = params
        .pointer("/script/memoryMiB")
        .and_then(Value::as_u64)
        .map(|m| m.clamp(16, MAX_MEMORY_MIB as u64) as u32)
        .unwrap_or(DEFAULT_MEMORY_MIB);
    let main = PathBuf::from(main);
    let source = runtime::read_main(std::path::Path::new(root), &main)
        .map_err(|e| WireError::new(ErrorCode::ActionFailed, e))?;
    Ok((
        runtime::Load {
            key: key.to_owned(),
            main,
            memory_mib,
        },
        source,
    ))
}

/// Starts a plugin's thread. When it ends without being asked to, the app
/// hears `plugin.exited` with why.
fn start(
    load: runtime::Load,
    source: String,
    init: String,
    init_id: u64,
    generation: u64,
    plugins: &Plugins,
    out: &Arc<Output>,
) {
    let key = load.key.clone();
    let (sender, frames) = std::sync::mpsc::sync_channel(PENDING);
    if let Ok(mut plugins) = plugins.lock() {
        plugins.insert(key.clone(), (generation, sender));
    }
    let (thread_out, thread_plugins, thread_key) = (out.clone(), plugins.clone(), key.clone());
    let spawned = std::thread::Builder::new()
        .name(format!("plugin:{key}"))
        .stack_size(THREAD_STACK)
        .spawn(move || {
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                runtime::run(load, source, init, frames, thread_out.clone())
            }))
            .unwrap_or_else(|_| Some("the plugin host failed while running it".into()));
            if let Ok(mut plugins) = thread_plugins.lock() {
                if plugins
                    .get(&thread_key)
                    .is_some_and(|(g, _)| *g == generation)
                {
                    plugins.remove(&thread_key);
                }
            }
            if let Some(reason) = ended {
                let event = Message::event("plugin.exited", json!({ "reason": reason }));
                let _ = thread_out.send(&event.with_plugin(&thread_key).to_bytes());
            }
        });
    if spawned.is_err() {
        if let Ok(mut plugins) = plugins.lock() {
            plugins.remove(&key);
        }
        out.reply(
            &key,
            init_id,
            Err(WireError::new(
                ErrorCode::Unavailable,
                "The plugin host could not start a thread.",
            )),
        );
    }
}

/// A `plugin-host` on a thread of this process, for tests: the same
/// [`serve`] over in-memory pipes.
#[cfg(test)]
pub(crate) fn launch_in_process() -> std::io::Result<crate::plugin_worker::Connection> {
    let (app_read, host_write) = std::io::pipe()?;
    let (host_read, app_write) = std::io::pipe()?;
    std::thread::Builder::new()
        .name("plugin-host-test".into())
        .spawn(move || {
            let _ = serve(host_read, Box::new(host_write));
        })?;
    Ok(crate::plugin_worker::Connection {
        reader: Box::new(app_read),
        writer: Box::new(app_write),
        child: None,
    })
}

#[cfg(test)]
mod tests;
