//! A plugin worker (docs/native/plugins/architecture.md, protocol.md):
//! starts a `native` plugin's program, or a `script` plugin's runtime in the
//! shared `plugin-host` process ([`crate::plugin_script`]), holds the
//! handshake, carries requests both ways over Content-Length framed JSON,
//! and keeps its log. Supervision (restarts, idle stops) is the caller's:
//! a worker that exits stays exited.
//!
//! Threads: one reads each process's stdout, one its stderr; host calls the
//! worker makes run on short-lived threads so a slow one never blocks the
//! reader. Nothing here touches the UI.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;

use serde_json::{json, Value};
use socode_plugins::manifest::{Main, Manifest};
use socode_plugins::protocol::{
    ErrorCode, Message, WireError, MAX_REQUEST_BYTES, MAX_RESULT_BYTES, PROTOCOL,
};
use socode_plugins::Tier;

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
    /// Its files' content hash: a change (a save in a development folder)
    /// restarts the worker.
    pub revision: String,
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
            let path = crate::scm::shell::gui_search_path();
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

/// How a worker's frames travel.
enum Link {
    /// A `native` plugin's own process.
    Process {
        stdin: Mutex<Option<ChildStdin>>,
        child: Mutex<Option<Child>>,
    },
    /// A `script` plugin inside a `plugin-host` process.
    Shared(Arc<ScriptProcess>),
}

struct Inner {
    key: String,
    link: Link,
    pending: Mutex<HashMap<u64, Reply>>,
    next_id: AtomicU64,
    alive: AtomicBool,
    log: Mutex<VecDeque<String>>,
    /// Lines ever logged, so a reader can ask for the ones after it.
    logged: AtomicU64,
}

impl Inner {
    fn new(key: &str, link: Link) -> Self {
        Inner {
            key: key.to_owned(),
            link,
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            alive: AtomicBool::new(true),
            log: Mutex::new(VecDeque::new()),
            logged: AtomicU64::new(0),
        }
    }

    fn send(&self, message: Message) -> Result<(), WireError> {
        match &self.link {
            Link::Process { stdin, .. } => {
                let body = message.to_bytes();
                let mut stdin = stdin.lock().map_err(|_| unavailable())?;
                let Some(stdin) = stdin.as_mut() else {
                    return Err(unavailable());
                };
                wire::write_message(stdin, &body).map_err(|_| unavailable())
            }
            Link::Shared(process) => {
                if !self.alive.load(Ordering::SeqCst) {
                    return Err(unavailable());
                }
                process.send(&message.with_plugin(&self.key).to_bytes())
            }
        }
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
            self.logged.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// The worker is gone: every waiting request fails.
    fn ended(&self) {
        if !self.alive.swap(false, Ordering::SeqCst) {
            return;
        }
        if let Link::Process { stdin, .. } = &self.link {
            if let Ok(mut stdin) = stdin.lock() {
                stdin.take();
            }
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
    /// Starts the worker (its program, or its runtime in `plugin-host` for a
    /// `script` plugin), sends `init`, and waits for `ready` (at most
    /// [`INIT_TIMEOUT`]). Blocks: call it off the main thread.
    pub fn start(
        spec: &Spec,
        app_env: &HashMap<String, String>,
        host: Arc<dyn Host>,
    ) -> Result<Worker, String> {
        std::fs::create_dir_all(&spec.data_dir).map_err(|e| e.to_string())?;
        let script = spec.manifest.execution == Tier::Script;
        let inner = if script {
            ScriptProcess::attach(spec, host)?
        } else {
            start_process(spec, app_env, host)?
        };
        let mut worker = Worker {
            inner,
            handlers: Handlers::default(),
        };
        let capabilities = serde_json::to_value(&spec.manifest.capabilities).unwrap_or(json!([]));
        let mut init = json!({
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
            "ui": { "catalog": socode_plugins::ui::CATALOG_VERSION },
            "settings": spec.settings,
            "theme": { "scheme": if spec.dark { "dark" } else { "light" } },
            "locale": std::env::var("LANG").unwrap_or_default(),
        });
        if let (true, Some(Main::Path(main))) = (script, &spec.manifest.main) {
            init["script"] = json!({
                "main": spec.root.join(main),
                "memoryMiB": spec.manifest.memory_mib(),
            });
        }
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

    /// The lines logged after the first `seen` ones (those still kept), and
    /// how many it has logged in all.
    pub fn log_since(&self, seen: u64) -> (Vec<String>, u64) {
        let Ok(log) = self.inner.log.lock() else {
            return (Vec::new(), seen);
        };
        let total = self.inner.logged.load(Ordering::SeqCst);
        let new = total.saturating_sub(seen).min(log.len() as u64) as usize;
        (log.iter().skip(log.len() - new).cloned().collect(), total)
    }

    /// Adds a line of the app's own to its log.
    pub fn note(&self, line: impl Into<String>) {
        self.inner.log(line);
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
        if let Err(error) = self.inner.send(Message::request(id, method, params)) {
            self.forget(id);
            return Err(error);
        }
        match answer.recv_timeout(timeout) {
            Ok(result) => result,
            Err(_) => {
                self.forget(id);
                let _ = self.inner.send(Message::cancel(id));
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
        let _ = self.inner.send(Message::event(event, payload));
    }

    /// Whether a request to it is waiting for an answer.
    pub fn busy(&self) -> bool {
        self.inner.pending.lock().is_ok_and(|p| !p.is_empty())
    }

    /// Asks the worker to stop, then ends it after a short grace: kills its
    /// process, or lets its `plugin-host` drop it (and exit, when it was the
    /// last).
    pub fn stop(&self) {
        self.stop_because("disabled");
    }

    /// [`Worker::stop`] with the `shutdown` reason: `quit`, `idle`,
    /// `disabled`, `update` or `restart`.
    pub fn stop_because(&self, reason: &str) {
        if self.alive() {
            let _ = self.request(
                "shutdown",
                json!({ "reason": reason }),
                Duration::from_secs(2),
            );
        }
        self.inner.ended();
        match &self.inner.link {
            Link::Process { child, .. } => {
                if let Some(mut child) = child.lock().ok().and_then(|mut c| c.take()) {
                    crate::process::terminate(&mut child);
                }
            }
            Link::Shared(process) => process.detach(&self.inner),
        }
    }
}

/// Starts a `native` plugin's program and its reader threads.
fn start_process(
    spec: &Spec,
    app_env: &HashMap<String, String>,
    host: Arc<dyn Host>,
) -> Result<Arc<Inner>, String> {
    let (program, args) = program(spec)?;
    let mut command = Command::new(&program);
    command
        .args(&args)
        .current_dir(&spec.root)
        .env_clear()
        .envs(environment(spec, app_env))
        // The PATH a terminal has, not launchd's bare one when SOCode was
        // opened from the Dock: plugins run kubectl, gcloud and its auth
        // plugin, gh, … as the user's shell finds them.
        .env("PATH", crate::scm::shell::gui_search_path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::process::isolate(&mut command);
    let mut child = crate::process::spawn(&mut command)
        .map_err(|e| format!("{} did not start: {e}", program.display()))?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let stderr = child.stderr.take().ok_or("no stderr")?;
    let inner = Arc::new(Inner::new(
        &spec.key,
        Link::Process {
            stdin: Mutex::new(child.stdin.take()),
            child: Mutex::new(Some(child)),
        },
    ));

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
    std::thread::Builder::new()
        .name(format!("plugin-stdout-{}", spec.key))
        .spawn(move || read_loop(reader_inner, host, stdout))
        .map_err(|e| e.to_string())?;
    Ok(inner)
}

/// Handles one frame from a worker. `false`: the worker broke the protocol
/// (or, inside `plugin-host`, ended) and is to be stopped.
fn dispatch(inner: &Arc<Inner>, host: &Arc<dyn Host>, body_len: usize, message: Message) -> bool {
    if body_len > MAX_RESULT_BYTES {
        inner.log("socode: the plugin sent a frame over 1 MiB; stopped");
        return false;
    }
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
            if body_len > MAX_REQUEST_BYTES {
                let _ = inner.send(Message::err(
                    id,
                    WireError::new(ErrorCode::TooLarge, "Requests are at most 64 KiB."),
                ));
                return true;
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
                    let _ = inner.send(answer);
                });
            if spawned.is_err() {
                return false;
            }
        }
        Message::Evt { event, payload, .. } => {
            let payload = payload.unwrap_or(Value::Null);
            match event.as_str() {
                "log" => {
                    let level = payload["level"].as_str().unwrap_or("info");
                    let message = payload["message"].as_str().unwrap_or_default();
                    inner.log(format!("{level}: {message}"));
                }
                // `plugin-host` ended this plugin's runtime on its own.
                "plugin.exited" if matches!(inner.link, Link::Shared(_)) => {
                    let reason = payload["reason"].as_str().unwrap_or("it stopped");
                    inner.log(format!("socode: the plugin was stopped: {reason}"));
                    return false;
                }
                _ => host.event(&inner.key, &event, payload),
            }
        }
        // Host calls are short; a cancel arriving after one finished
        // has nothing to stop.
        Message::Cancel { .. } => {}
    }
    true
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
        let message = match Message::parse(&body) {
            Ok(message) => message,
            Err(error) => {
                inner.log(format!("socode: the plugin broke the protocol: {error}"));
                break;
            }
        };
        if !dispatch(&inner, &host, body.len(), message) {
            break;
        }
    }
    inner.ended();
    if let Link::Process { child, .. } = &inner.link {
        if let Some(mut child) = child.lock().ok().and_then(|mut c| c.take()) {
            crate::process::terminate(&mut child);
        }
    }
    host.exited(&inner.key);
}

/// A connection to a `plugin-host`: what [`set_launcher`] makes.
pub struct Connection {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    /// The process, when there is one, reaped once the connection closes.
    pub child: Option<Child>,
}

/// Makes a connection to a new `plugin-host`.
pub type Launcher = fn() -> std::io::Result<Connection>;

static LAUNCHER: RwLock<Launcher> = RwLock::new(launch_plugin_host);

/// Replaces how `plugin-host` starts (tests run it on a thread).
pub fn set_launcher(launcher: Launcher) {
    if let Ok(mut current) = LAUNCHER.write() {
        *current = launcher;
    }
}

/// Starts this binary as `plugin-host`. Its environment holds nothing of the
/// user's: plugin code reaches the world only through host methods.
fn launch_plugin_host() -> std::io::Result<Connection> {
    let exe = std::env::current_exe()?;
    let mut command = Command::new(exe);
    command
        .arg("plugin-host")
        .current_dir(std::env::temp_dir())
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in ["HOME", "TMPDIR", "LANG"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    crate::process::isolate(&mut command);
    let mut child = crate::process::spawn(&mut command)?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("no stdout"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("no stdin"))?;
    if let Some(stderr) = child.stderr.take() {
        let _ = std::thread::Builder::new()
            .name("plugin-host-stderr".into())
            .spawn(move || {
                let mut reader = BufReader::new(stderr);
                let mut line = Vec::new();
                while matches!(
                    wire::read_line_capped(&mut reader, &mut line, LOG_LINE_BYTES),
                    Ok(n) if n > 0
                ) {
                    eprintln!("{}", String::from_utf8_lossy(&line).trim_end());
                }
            });
    }
    Ok(Connection {
        reader: Box::new(stdout),
        writer: Box::new(stdin),
        child: Some(child),
    })
}

/// `plugin-host` processes by group: `shared`, or `isolated:<key>` for a
/// plugin with `isolate: true`.
static PROCESSES: LazyLock<Mutex<HashMap<String, Arc<ScriptProcess>>>> =
    LazyLock::new(Default::default);

/// One `plugin-host` and the script plugins it runs. It starts with the
/// first of them and is closed when the last one stops.
pub struct ScriptProcess {
    group: String,
    open: AtomicBool,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    child: Mutex<Option<Child>>,
    plugins: Mutex<HashMap<String, Served>>,
}

/// A plugin the process serves, with the host that answers it.
type Served = (Arc<Inner>, Arc<dyn Host>);

impl ScriptProcess {
    /// A worker for `spec` in its group's `plugin-host`, started if needed.
    fn attach(spec: &Spec, host: Arc<dyn Host>) -> Result<Arc<Inner>, String> {
        let group = if spec.manifest.isolate {
            format!("isolated:{}", spec.key)
        } else {
            "shared".to_owned()
        };
        let mut processes = PROCESSES.lock().map_err(|_| "plugins are stuck")?;
        let process = match processes
            .get(&group)
            .filter(|p| p.open.load(Ordering::SeqCst))
        {
            Some(process) => process.clone(),
            None => {
                let process = Self::launch(group.clone())?;
                processes.insert(group, process.clone());
                process
            }
        };
        let inner = Arc::new(Inner::new(&spec.key, Link::Shared(process.clone())));
        if let Ok(mut plugins) = process.plugins.lock() {
            plugins.insert(spec.key.clone(), (inner.clone(), host));
        }
        Ok(inner)
    }

    fn launch(group: String) -> Result<Arc<Self>, String> {
        let launcher = *LAUNCHER.read().map_err(|_| "plugins are stuck")?;
        let connection = launcher().map_err(|e| format!("The plugin host did not start: {e}"))?;
        let process = Arc::new(ScriptProcess {
            group,
            open: AtomicBool::new(true),
            writer: Mutex::new(Some(connection.writer)),
            child: Mutex::new(connection.child),
            plugins: Mutex::new(HashMap::new()),
        });
        let reader_process = process.clone();
        let reader = connection.reader;
        std::thread::Builder::new()
            .name("plugin-host-reader".into())
            .spawn(move || reader_process.read_loop(reader))
            .map_err(|e| e.to_string())?;
        Ok(process)
    }

    fn send(&self, body: &[u8]) -> Result<(), WireError> {
        let mut writer = self.writer.lock().map_err(|_| unavailable())?;
        let Some(writer) = writer.as_mut() else {
            return Err(unavailable());
        };
        wire::write_message(writer, body).map_err(|_| unavailable())
    }

    /// Forgets a stopped worker; closes the process after its last one.
    fn detach(&self, inner: &Arc<Inner>) {
        let Ok(mut processes) = PROCESSES.lock() else {
            return;
        };
        let empty = match self.plugins.lock() {
            Ok(mut plugins) => {
                if plugins
                    .get(&inner.key)
                    .is_some_and(|(attached, _)| Arc::ptr_eq(attached, inner))
                {
                    plugins.remove(&inner.key);
                }
                plugins.is_empty()
            }
            Err(_) => false,
        };
        if empty {
            self.close(&mut processes);
        }
    }

    /// Ends the connection: `plugin-host` exits when its stdin closes.
    fn close(&self, processes: &mut HashMap<String, Arc<ScriptProcess>>) {
        self.open.store(false, Ordering::SeqCst);
        if let Ok(mut writer) = self.writer.lock() {
            writer.take();
        }
        if processes
            .get(&self.group)
            .is_some_and(|p| std::ptr::eq(Arc::as_ptr(p), self))
        {
            processes.remove(&self.group);
        }
        if let Some(mut child) = self.child.lock().ok().and_then(|mut c| c.take()) {
            // Reaped off the caller's thread; killed if it lingers.
            let _ = std::thread::Builder::new()
                .name("plugin-host-reap".into())
                .spawn(move || {
                    for _ in 0..20 {
                        if matches!(child.try_wait(), Ok(Some(_))) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    crate::process::terminate(&mut child);
                });
        }
    }

    fn read_loop(self: Arc<Self>, reader: Box<dyn Read + Send>) {
        let mut reader = BufReader::new(reader);
        loop {
            let body = match wire::read_message(&mut reader) {
                Ok(Some(body)) => body,
                Ok(None) => break,
                Err(error) => {
                    eprintln!("plugins: the plugin host broke the protocol: {error}");
                    break;
                }
            };
            let message = match Message::parse(&body) {
                Ok(message) => message,
                Err(error) => {
                    eprintln!("plugins: the plugin host broke the protocol: {error}");
                    break;
                }
            };
            let Some(key) = message.plugin().map(str::to_owned) else {
                continue;
            };
            // A late frame of a plugin that stopped is dropped.
            let Some((inner, host)) = self.plugins.lock().ok().and_then(|p| p.get(&key).cloned())
            else {
                continue;
            };
            if !dispatch(&inner, &host, body.len(), message) {
                inner.ended();
                self.detach(&inner);
                host.exited(&key);
            }
        }
        // The process is gone: each of its plugins crashed.
        let attached: Vec<(Arc<Inner>, Arc<dyn Host>)> = self
            .plugins
            .lock()
            .map(|mut p| p.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        if let Ok(mut processes) = PROCESSES.lock() {
            self.close(&mut processes);
        }
        for (inner, host) in attached {
            if inner.alive.load(Ordering::SeqCst) {
                inner.log("socode: the plugin host stopped");
            }
            inner.ended();
            host.exited(&inner.key);
        }
    }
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
            revision: String::new(),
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
