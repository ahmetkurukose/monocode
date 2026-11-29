//! A plugin worker process (docs/native/plugins/architecture.md,
//! protocol.md): starts a `native` plugin's program, holds the handshake,
//! carries requests both ways over Content-Length framed JSON on its stdio,
//! and keeps its log. Supervision (restarts, idle stops) is the caller's:
//! a worker that exits stays exited.
//!
//! Threads: one reads the worker's stdout, one its stderr; host calls the
//! worker makes run on short-lived threads so a slow one never blocks the
//! reader. Nothing here touches the UI.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use socode_plugins::manifest::{Main, Manifest};
use socode_plugins::protocol::{
    ErrorCode, Message, WireError, MAX_REQUEST_BYTES, MAX_RESULT_BYTES, PROTOCOL,
};

use crate::code::wire;

/// How long `init` may take.
pub const INIT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default deadline of a host → worker request.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Lines a worker's log keeps.
pub const LOG_LINES: usize = 200;
/// Longest log line kept.
const LOG_LINE_BYTES: usize = 8 * 1024;

/// Environment variables every worker gets from the app's own, when set.
const ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "TZ",
    "TMPDIR",
    "SSH_AUTH_SOCK",
];

/// What the app answers for a worker: its host calls and its events.
pub trait Host: Send + Sync {
    /// A host method the worker called (gate already passed is not
    /// assumed: the implementation runs the gate).
    fn call(&self, key: &str, method: &str, params: Value) -> Result<Value, WireError>;
    /// An event the worker sent (`progress`, `ui.render`, …), other than
    /// `log`.
    fn event(&self, key: &str, event: &str, payload: Value);
    /// The worker's process ended (crash or stop).
    fn exited(&self, key: &str);
}

/// What starting a worker needs.
#[derive(Debug, Clone)]
pub struct Spec {
    pub key: String,
    pub root: PathBuf,
    pub data_dir: PathBuf,
    pub manifest: Manifest,
    pub development: bool,
    /// The plugin's declared settings' current values.
    pub settings: Value,
    pub dark: bool,
}

/// The program and arguments that run a native plugin on this machine.
pub fn program(spec: &Spec) -> Result<(PathBuf, Vec<String>), String> {
    let target = socode_plugins::manifest::current_target();
    let main = spec
        .manifest
        .main_for_target(target)
        .ok_or_else(|| format!("{} has no program for {target}", spec.manifest.name))?;
    let entry = spec.root.join(main);
    match (&spec.manifest.main, spec.manifest.runtime) {
        (Some(Main::Path(_)), Some(runtime)) => {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let interpreter = crate::process::program_on_path(runtime.program(), path);
            if !interpreter.is_file() {
                return Err(format!(
                    "{} needs {} on PATH; install it to run this plugin",
                    spec.manifest.name,
                    runtime.program()
                ));
            }
            Ok((interpreter, vec![entry.to_string_lossy().into_owned()]))
        }
        _ => Ok((entry, Vec::new())),
    }
}

/// The worker's environment: the allowlist, `LC_*`, what the manifest
/// requests (`NAME` or a `PREFIX*`), and SOCode's own.
pub fn environment(spec: &Spec, app: &HashMap<String, String>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for (name, value) in app {
        let requested = spec
            .manifest
            .env
            .iter()
            .any(|wanted| match wanted.strip_suffix('*') {
                Some(prefix) => name.starts_with(prefix),
                None => wanted == name,
            });
        if ENV_ALLOWLIST.contains(&name.as_str()) || name.starts_with("LC_") || requested {
            env.insert(name.clone(), value.clone());
        }
    }
    env.insert("MONOCODE_PLUGIN_KEY".into(), spec.key.clone());
    env.insert(
        "MONOCODE_PLUGIN_DATA".into(),
        spec.data_dir.to_string_lossy().into_owned(),
    );
    env.insert(
        "MONOCODE_PLUGIN_API".into(),
        socode_plugins::PLUGIN_API.to_string(),
    );
    env
}

/// The handlers a worker registered in its `ready` answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Handlers {
    pub commands: Vec<String>,
    pub events: Vec<String>,
    pub views: Vec<String>,
    pub agent_tools: Vec<String>,
    pub hooks: Vec<String>,
}

impl Handlers {
    fn from_ready(result: &Value) -> Self {
        let list = |name: &str| -> Vec<String> {
            result
                .pointer(&format!("/handlers/{name}"))
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        Handlers {
            commands: list("commands"),
            events: list("events"),
            views: list("views"),
            agent_tools: list("agentTools"),
            hooks: list("hooks"),
        }
    }

    /// The first handler the manifest does not declare, if any: a worker
    /// that registers one is stopped.
    pub fn undeclared(&self, manifest: &Manifest) -> Option<String> {
        let c = &manifest.contributes;
        let declared = |list: &[String], allowed: Vec<&str>| {
            list.iter()
                .find(|h| !allowed.contains(&h.as_str()))
                .cloned()
        };
        declared(
            &self.commands,
            c.commands.iter().map(|x| x.id.as_str()).collect(),
        )
        .or_else(|| {
            declared(
                &self.events,
                c.events.iter().map(|x| x.on.as_str()).collect(),
            )
        })
        .or_else(|| {
            declared(
                &self.views,
                c.modes
                    .iter()
                    .map(|x| x.id.as_str())
                    .chain(c.panels.iter().map(|x| x.id.as_str()))
                    .collect(),
            )
        })
        .or_else(|| {
            declared(
                &self.agent_tools,
                c.agent_tools.iter().map(|x| x.name.as_str()).collect(),
            )
        })
        .or_else(|| declared(&self.hooks, c.hooks.iter().map(|x| x.on.as_str()).collect()))
    }
}

type Reply = std::sync::mpsc::Sender<Result<Value, WireError>>;

struct Inner {
    key: String,
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
    pending: Mutex<HashMap<u64, Reply>>,
    next_id: AtomicU64,
    alive: AtomicBool,
    log: Mutex<VecDeque<String>>,
}

impl Inner {
    fn send(&self, message: &Message) -> Result<(), WireError> {
        let body = message.to_bytes();
        let mut stdin = self.stdin.lock().map_err(|_| unavailable())?;
        let Some(stdin) = stdin.as_mut() else {
            return Err(unavailable());
        };
        wire::write_message(stdin, &body).map_err(|_| unavailable())
    }

    fn log(&self, line: impl Into<String>) {
        let mut line = line.into();
        if line.len() > LOG_LINE_BYTES {
            let mut cut = LOG_LINE_BYTES;
            while !line.is_char_boundary(cut) {
                cut -= 1;
            }
            line.truncate(cut);
        }
        if let Ok(mut log) = self.log.lock() {
            if log.len() >= LOG_LINES {
                log.pop_front();
            }
            log.push_back(line);
        }
    }

    /// The process is gone: every waiting request fails.
    fn ended(&self) {
        if !self.alive.swap(false, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut stdin) = self.stdin.lock() {
            stdin.take();
        }
        let pending: Vec<Reply> = self
            .pending
            .lock()
            .map(|mut p| p.drain().map(|(_, r)| r).collect())
            .unwrap_or_default();
        for reply in pending {
            let _ = reply.send(Err(unavailable()));
        }
    }
}

fn unavailable() -> WireError {
    WireError::new(ErrorCode::Unavailable, "The plugin is not running.")
}

/// A running worker. Cloning shares it; dropping the last clone does not
/// stop it: call [`Worker::stop`].
#[derive(Clone)]
pub struct Worker {
    inner: Arc<Inner>,
    pub handlers: Handlers,
}

impl Worker {
    /// Starts the program, sends `init`, and waits for `ready` (at most
    /// [`INIT_TIMEOUT`]). Blocks: call it off the main thread.
    pub fn start(
        spec: &Spec,
        app_env: &HashMap<String, String>,
        host: Arc<dyn Host>,
    ) -> Result<Worker, String> {
        let (program, args) = program(spec)?;
        std::fs::create_dir_all(&spec.data_dir).map_err(|e| e.to_string())?;
        let mut command = Command::new(&program);
        command
            .args(&args)
            .current_dir(&spec.root)
            .env_clear()
            .envs(environment(spec, app_env))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::process::isolate(&mut command);
        let mut child = crate::process::spawn(&mut command)
            .map_err(|e| format!("{} did not start: {e}", program.display()))?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stderr = child.stderr.take().ok_or("no stderr")?;
        let inner = Arc::new(Inner {
            key: spec.key.clone(),
            stdin: Mutex::new(child.stdin.take()),
            child: Mutex::new(Some(child)),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            alive: AtomicBool::new(true),
            log: Mutex::new(VecDeque::new()),
        });

        // stderr: each line is a log line.
        let errors = inner.clone();
        std::thread::Builder::new()
            .name(format!("plugin-stderr-{}", spec.key))
            .spawn(move || {
                let mut reader = BufReader::new(stderr);
                let mut line = Vec::new();
                while matches!(
                    wire::read_line_capped(&mut reader, &mut line, LOG_LINE_BYTES),
                    Ok(n) if n > 0
                ) {
                    errors.log(String::from_utf8_lossy(&line).trim_end().to_owned());
                }
            })
            .map_err(|e| e.to_string())?;

        // stdout: the protocol.
        let reader_inner = inner.clone();
        let reader_host = host.clone();
        std::thread::Builder::new()
            .name(format!("plugin-stdout-{}", spec.key))
            .spawn(move || read_loop(reader_inner, reader_host, stdout))
            .map_err(|e| e.to_string())?;

        let mut worker = Worker {
            inner,
            handlers: Handlers::default(),
        };
        let capabilities = serde_json::to_value(&spec.manifest.capabilities).unwrap_or(json!([]));
        let init = json!({
            "protocol": PROTOCOL,
            "encodings": ["json"],
            "app": { "name": "SOCode", "version": socode_plugins::HOST_VERSION },
            "pluginApi": spec.manifest.plugin_api.unwrap_or(socode_plugins::PLUGIN_API),
            "plugin": {
                "key": spec.key,
                "version": spec.manifest.version,
                "root": spec.root,
                "dataDir": spec.data_dir,
                "development": spec.development,
            },
            "capabilities": capabilities,
            "methods": socode_plugins::host_api::names(),
            "settings": spec.settings,
            "theme": { "scheme": if spec.dark { "dark" } else { "light" } },
            "locale": std::env::var("LANG").unwrap_or_default(),
        });
        let ready = match worker.request("init", init, INIT_TIMEOUT) {
            Ok(ready) => ready,
            Err(error) => {
                worker.stop();
                return Err(format!(
                    "{} did not answer init: {}",
                    spec.manifest.name, error.message
                ));
            }
        };
        worker.handlers = Handlers::from_ready(&ready);
        if let Some(undeclared) = worker.handlers.undeclared(&spec.manifest) {
            worker.stop();
            return Err(format!(
                "{} registered \"{undeclared}\", which its manifest does not declare",
                spec.manifest.name
            ));
        }
        Ok(worker)
    }

    pub fn key(&self) -> &str {
        &self.inner.key
    }

    pub fn alive(&self) -> bool {
        self.inner.alive.load(Ordering::SeqCst)
    }

    /// The last [`LOG_LINES`] lines of its log (stderr and `log` events).
    pub fn log(&self) -> Vec<String> {
        self.inner
            .log
            .lock()
            .map(|l| l.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Sends a request and waits for its answer, or `timeout`. Blocks.
    pub fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, WireError> {
        if !self.alive() {
            return Err(unavailable());
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (reply, answer) = std::sync::mpsc::channel();
        if let Ok(mut pending) = self.inner.pending.lock() {
            pending.insert(id, reply);
        }
        if let Err(error) = self.inner.send(&Message::request(id, method, params)) {
            self.forget(id);
            return Err(error);
        }
        match answer.recv_timeout(timeout) {
            Ok(result) => result,
            Err(_) => {
                self.forget(id);
                let _ = self.inner.send(&Message::cancel(id));
                Err(WireError::new(
                    ErrorCode::Timeout,
                    format!("The plugin did not answer {method} in time."),
                ))
            }
        }
    }

    fn forget(&self, id: u64) {
        if let Ok(mut pending) = self.inner.pending.lock() {
            pending.remove(&id);
        }
    }

    /// Sends an event; no answer.
    pub fn notify(&self, event: &str, payload: Value) {
        let _ = self.inner.send(&Message::event(event, payload));
    }

    /// Asks the worker to stop, then kills it after a short grace.
    pub fn stop(&self) {
        if self.alive() {
            let _ = self.request(
                "shutdown",
                json!({ "reason": "disabled" }),
                Duration::from_secs(2),
            );
        }
        self.inner.ended();
        if let Some(mut child) = self.inner.child.lock().ok().and_then(|mut c| c.take()) {
            crate::process::terminate(&mut child);
        }
    }
}

fn read_loop(inner: Arc<Inner>, host: Arc<dyn Host>, stdout: std::process::ChildStdout) {
    let mut reader = BufReader::new(stdout);
    loop {
        let body = match wire::read_message(&mut reader) {
            Ok(Some(body)) => body,
            Ok(None) => break,
            Err(error) => {
                inner.log(format!("socode: the plugin broke the protocol: {error}"));
                break;
            }
        };
        if body.len() > MAX_RESULT_BYTES {
            inner.log("socode: the plugin sent a frame over 1 MiB; stopped");
            break;
        }
        let message = match Message::parse(&body) {
            Ok(message) => message,
            Err(error) => {
                inner.log(format!("socode: the plugin broke the protocol: {error}"));
                break;
            }
        };
        match message {
            Message::Res {
                id, result, error, ..
            } => {
                let reply = inner.pending.lock().ok().and_then(|mut p| p.remove(&id));
                if let Some(reply) = reply {
                    let _ = reply.send(match error {
                        Some(error) => Err(error),
                        None => Ok(result.unwrap_or(Value::Null)),
                    });
                }
            }
            Message::Req {
                id, method, params, ..
            } => {
                if body.len() > MAX_REQUEST_BYTES {
                    let _ = inner.send(&Message::err(
                        id,
                        WireError::new(ErrorCode::TooLarge, "Requests are at most 64 KiB."),
                    ));
                    continue;
                }
                let (inner, host) = (inner.clone(), host.clone());
                let spawned = std::thread::Builder::new()
                    .name("plugin-host-call".into())
                    .spawn(move || {
                        let params = params.unwrap_or_else(|| json!({}));
                        let answer = match host.call(&inner.key, &method, params) {
                            Ok(result) => Message::ok(id, result),
                            Err(error) => Message::err(id, error),
                        };
                        let _ = inner.send(&answer);
                    });
                if spawned.is_err() {
                    break;
                }
            }
            Message::Evt { event, payload, .. } => {
                let payload = payload.unwrap_or(Value::Null);
                if event == "log" {
                    let level = payload["level"].as_str().unwrap_or("info");
                    let message = payload["message"].as_str().unwrap_or_default();
                    inner.log(format!("{level}: {message}"));
                } else {
                    host.event(&inner.key, &event, payload);
                }
            }
            // Host calls are short; a cancel arriving after one finished
            // has nothing to stop.
            Message::Cancel { .. } => {}
        }
    }
    inner.ended();
    if let Some(mut child) = inner.child.lock().ok().and_then(|mut c| c.take()) {
        crate::process::terminate(&mut child);
    }
    host.exited(&inner.key);
}

/// A worker's own data folder.
pub fn data_dir(data_root: &Path, key: &str) -> PathBuf {
    crate::plugins::plugin_data_dir(data_root, key)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Python worker speaking the protocol: answers init with a command,
    /// runs it by calling a host method, logs, and echoes.
    const WORKER: &str = r#"
import json, sys
def read():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line: sys.exit(0)
        line = line.strip()
        if not line: break
        name, value = line.split(b":", 1)
        if name.lower() == b"content-length": length = int(value)
    return json.loads(sys.stdin.buffer.read(length))
def send(message):
    body = json.dumps(message).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()
print("worker starting", file=sys.stderr, flush=True)
while True:
    message = read()
    if message["kind"] == "req" and message["method"] == "init":
        send({"v": 1, "kind": "res", "id": message["id"], "result": {"protocol": 1, "encoding": "json",
              "handlers": {"commands": [__COMMAND__]}}})
    elif message["kind"] == "req" and message["method"] == "command.invoke":
        send({"v": 1, "kind": "req", "id": 900, "method": "storage.get", "params": {"key": "n"}})
        answer = read()
        send({"v": 1, "kind": "evt", "event": "log", "payload": {"level": "info", "message": "ran"}})
        send({"v": 1, "kind": "res", "id": message["id"], "result": {"message": "got %s" % answer.get("result")}})
    elif message["kind"] == "req" and message["method"] == "shutdown":
        send({"v": 1, "kind": "res", "id": message["id"], "result": {}})
        sys.exit(0)
"#;

    struct TestHost {
        calls: Mutex<Vec<(String, Value)>>,
        exited: AtomicBool,
    }

    impl Host for TestHost {
        fn call(&self, _key: &str, method: &str, params: Value) -> Result<Value, WireError> {
            self.calls.lock().unwrap().push((method.to_owned(), params));
            Ok(json!(41))
        }
        fn event(&self, _key: &str, _event: &str, _payload: Value) {}
        fn exited(&self, _key: &str) {
            self.exited.store(true, Ordering::SeqCst);
        }
    }

    fn spec(dir: &Path, command: &str) -> Spec {
        std::fs::write(dir.join("main.py"), WORKER.replace("__COMMAND__", command)).unwrap();
        let manifest = Manifest::parse(
            r#"{"manifestVersion":1,"id":"py","name":"Py","version":"1.0.0",
                "engines":{"socode":">=0.16.0"},"execution":"native","pluginApi":1,
                "main":"main.py","runtime":"python3",
                "contributes":{"commands":[{"id":"go","title":"Go"}]}}"#,
        )
        .unwrap();
        manifest.validate().unwrap();
        Spec {
            key: "local.py".into(),
            root: dir.to_owned(),
            data_dir: dir.join("data"),
            manifest,
            development: true,
            settings: json!({}),
            dark: true,
        }
    }

    fn env() -> HashMap<String, String> {
        std::env::vars().collect()
    }

    #[test]
    fn a_worker_starts_runs_a_command_calls_the_host_and_stops() {
        if crate::process::program_on_path("python3", std::env::var_os("PATH").unwrap_or_default())
            .as_os_str()
            .is_empty()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let host = Arc::new(TestHost {
            calls: Mutex::new(Vec::new()),
            exited: AtomicBool::new(false),
        });
        let worker = Worker::start(&spec(dir.path(), "\"go\""), &env(), host.clone()).unwrap();
        assert_eq!(worker.handlers.commands, vec!["go"]);
        let result = worker
            .request("command.invoke", json!({"command": "go"}), REQUEST_TIMEOUT)
            .unwrap();
        assert_eq!(result["message"], "got 41");
        assert_eq!(host.calls.lock().unwrap()[0].0, "storage.get");
        let log = worker.log();
        assert!(log.iter().any(|l| l == "worker starting"), "{log:?}");
        assert!(log.iter().any(|l| l == "info: ran"), "{log:?}");
        worker.stop();
        assert!(!worker.alive());
        assert_eq!(
            worker
                .request("command.invoke", json!({}), REQUEST_TIMEOUT)
                .unwrap_err()
                .code,
            ErrorCode::Unavailable
        );
    }

    #[test]
    fn undeclared_handlers_stop_the_worker() {
        if crate::process::program_on_path("python3", std::env::var_os("PATH").unwrap_or_default())
            .as_os_str()
            .is_empty()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let host = Arc::new(TestHost {
            calls: Mutex::new(Vec::new()),
            exited: AtomicBool::new(false),
        });
        let error = Worker::start(&spec(dir.path(), "\"go\", \"rm-rf\""), &env(), host)
            .err()
            .unwrap();
        assert!(error.contains("rm-rf"), "{error}");
    }

    #[test]
    fn the_environment_is_the_allowlist_and_what_the_manifest_asks() {
        let dir = tempfile::tempdir().unwrap();
        let mut spec = spec(dir.path(), "\"go\"");
        spec.manifest.env = vec!["KUBECONFIG".into(), "CLOUDSDK_*".into()];
        let app: HashMap<String, String> = [
            ("PATH", "/bin"),
            ("KUBECONFIG", "/k"),
            ("CLOUDSDK_CONFIG", "/c"),
            ("AWS_SECRET_ACCESS_KEY", "secret"),
            ("LC_ALL", "C"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let env = environment(&spec, &app);
        assert_eq!(env.get("KUBECONFIG").map(String::as_str), Some("/k"));
        assert!(env.contains_key("CLOUDSDK_CONFIG") && env.contains_key("LC_ALL"));
        assert!(!env.contains_key("AWS_SECRET_ACCESS_KEY"));
        assert_eq!(
            env.get("MONOCODE_PLUGIN_KEY").map(String::as_str),
            Some("local.py")
        );
    }
}
