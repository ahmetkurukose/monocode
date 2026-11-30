//! The host side of worker calls (docs/native/plugins/host-api.md): every
//! call passes the gate (method, tier, capability) of the plugin's approved
//! manifest, then runs here (storage, settings, files, the network,
//! programs, secrets) or in the app (what shows on screen). Implements
//! [`crate::plugin_worker::Host`].

mod fs;
mod net;
mod process;
pub mod scope;
pub mod secrets;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use serde_json::{json, Map, Value};
use socode_plugins::capabilities::Capability;
use socode_plugins::host_api::{self, param_str};
use socode_plugins::protocol::{ErrorCode, WireError};
use socode_plugins::Tier;

use crate::plugin_worker::Host;

/// Stored keys of a project scope start with this, the project path and a
/// NUL (which plugin keys cannot hold).
const PROJECT_SLOT: &str = "\u{0}project:";

/// Storage limits per plugin.
pub const MAX_VALUE_BYTES: usize = 256 * 1024;
pub const MAX_STORAGE_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_KEYS: usize = 4096;

/// What the app does for workers: what shows on screen and what lives in
/// the UI.
pub trait App: Send + Sync {
    fn notify(&self, key: &str, title: &str, body: &str);
    fn clipboard(&self, key: &str, text: &str);
    /// `workspace.readContext`: the active project and file.
    fn context(&self) -> Value;
    /// `statusItem.update` for a declared item.
    fn status_item(&self, key: &str, id: &str, update: Value);
    /// Any other event a worker sent.
    fn event(&self, key: &str, event: &str, payload: Value);
    /// A host method the app's UI side serves (`host_api::served_by_ui`):
    /// terminals, runs, editors, code intelligence, agents, the workspace.
    /// The gate has passed; scopes and params are the app's to check.
    fn call(
        &self,
        key: &str,
        method: &str,
        params: Value,
        granted: &Granted,
    ) -> Result<Value, WireError> {
        let _ = (key, params, granted);
        Err(WireError::new(
            ErrorCode::UnknownMethod,
            format!("SOCode does not serve \"{method}\" here"),
        ))
    }
    fn exited(&self, key: &str);
}

/// What a running plugin was granted, from its approved manifest.
#[derive(Debug, Clone)]
pub struct Granted {
    pub tier: Tier,
    pub capabilities: Vec<Capability>,
    pub status_items: Vec<String>,
    /// Current values of its declared settings, as
    /// `crate::plugins::granted_settings` builds them:
    /// `{ "values": {…}, "projects": { "<path>": {…} } }` (secrets left out).
    pub settings: Value,
}

pub struct HostApi {
    data_root: PathBuf,
    plugins: RwLock<HashMap<String, Granted>>,
    /// One lock per plugin's storage file.
    storage: Mutex<()>,
    app: Arc<dyn App>,
}

impl HostApi {
    pub fn new(data_root: PathBuf, app: Arc<dyn App>) -> Self {
        Self {
            data_root,
            plugins: RwLock::new(HashMap::new()),
            storage: Mutex::new(()),
            app,
        }
    }

    /// Records what `key` may do; calls from a key not here are refused.
    pub fn grant(&self, key: &str, granted: Granted) {
        if let Ok(mut plugins) = self.plugins.write() {
            plugins.insert(key.to_owned(), granted);
        }
    }

    pub fn revoke(&self, key: &str) {
        if let Ok(mut plugins) = self.plugins.write() {
            plugins.remove(key);
        }
    }

    /// What scope roots stand for in a call from `key`: the project open
    /// now, the home folder and the plugin's data folder.
    fn roots(&self, key: &str) -> scope::Roots {
        scope::Roots {
            project: self.app.context()["project"]
                .as_str()
                .filter(|p| !p.is_empty())
                .map(PathBuf::from),
            home: std::env::var_os("HOME").map(PathBuf::from),
            plugin_data: crate::plugins::plugin_data_dir(&self.data_root, key),
        }
    }

    fn storage_path(&self, key: &str) -> PathBuf {
        crate::plugins::plugin_data_dir(&self.data_root, key).join("storage.json")
    }

    fn read_storage(&self, key: &str) -> Map<String, Value> {
        std::fs::read(self.storage_path(key))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn write_storage(&self, key: &str, values: &Map<String, Value>) -> Result<(), WireError> {
        let path = self.storage_path(key);
        let bytes = serde_json::to_vec(values).map_err(|e| failed(e.to_string()))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| failed(e.to_string()))?;
        }
        socode_plugins::lockfile::write_atomic(&path, &bytes).map_err(|e| failed(e.message))
    }

    /// Where a stored key lives: as given for `scope: "global"` (the
    /// default), under the focused (or given) project for `"project"`.
    fn storage_slot(&self, params: &Value) -> Result<String, WireError> {
        match params.get("scope").and_then(Value::as_str) {
            None | Some("global") => Ok(String::new()),
            Some("project") => {
                let project = match params.get("project").and_then(Value::as_str) {
                    Some(project) => project.to_owned(),
                    None => self.app.context()["project"]
                        .as_str()
                        .filter(|p| !p.is_empty())
                        .map(str::to_owned)
                        .ok_or_else(|| invalid("scope \"project\" needs an open project"))?,
                };
                Ok(format!("{PROJECT_SLOT}{project}\u{0}"))
            }
            Some(_) => Err(invalid("\"scope\" is \"global\" or \"project\"")),
        }
    }

    fn storage(&self, key: &str, method: &str, params: &Value) -> Result<Value, WireError> {
        let _lock = self
            .storage
            .lock()
            .map_err(|_| failed("storage is unavailable"))?;
        let mut values = self.read_storage(key);
        let slot = self.storage_slot(params)?;
        let stored = |name: &str| format!("{slot}{name}");
        match method {
            "storage.get" => {
                let name = param_str(params, "key")?;
                Ok(json!({ "value": values.get(&stored(name)).cloned().unwrap_or(Value::Null) }))
            }
            "storage.keys" => {
                let prefix = params.get("prefix").and_then(Value::as_str).unwrap_or("");
                let keys: Vec<&str> = values
                    .keys()
                    .filter_map(|k| {
                        if slot.is_empty() {
                            (!k.starts_with(PROJECT_SLOT)).then_some(k.as_str())
                        } else {
                            k.strip_prefix(slot.as_str())
                        }
                    })
                    .filter(|k| k.starts_with(prefix))
                    .collect();
                Ok(json!({ "keys": keys }))
            }
            "storage.delete" => {
                let name = param_str(params, "key")?;
                if values.remove(&stored(name)).is_some() {
                    self.write_storage(key, &values)?;
                }
                Ok(json!({}))
            }
            "storage.set" => {
                let name = param_str(params, "key")?;
                let value = params.get("value").cloned().unwrap_or(Value::Null);
                let size = serde_json::to_vec(&value).map_or(0, |v| v.len());
                if name.is_empty() || name.len() > 256 || name.contains('\u{0}') {
                    return Err(invalid("\"key\" must be 1–256 characters"));
                }
                let name = &stored(name);
                if size > MAX_VALUE_BYTES {
                    return Err(WireError::new(
                        ErrorCode::TooLarge,
                        "A stored value is at most 256 KiB.",
                    ));
                }
                if !values.contains_key(name) && values.len() >= MAX_KEYS {
                    return Err(WireError::new(
                        ErrorCode::TooLarge,
                        "A plugin stores at most 4096 keys.",
                    ));
                }
                values.insert(name.to_owned(), value);
                let total = serde_json::to_vec(&values).map_or(0, |v| v.len());
                if total > MAX_STORAGE_BYTES {
                    return Err(WireError::new(
                        ErrorCode::TooLarge,
                        "A plugin stores at most 10 MiB.",
                    ));
                }
                self.write_storage(key, &values)?;
                Ok(json!({}))
            }
            _ => Err(WireError::new(ErrorCode::UnknownMethod, method.to_owned())),
        }
    }

    /// `settings.get { keys?, project? }` → `{ values }`: the values in
    /// `project` (default: the focused one), only `keys` when given.
    /// `secret` settings are never in [`Granted::settings`].
    fn settings_get(&self, granted: &Granted, params: &Value) -> Result<Value, WireError> {
        let project = match params.get("project") {
            None | Some(Value::Null) => self.app.context()["project"]
                .as_str()
                .filter(|p| !p.is_empty())
                .map(str::to_owned),
            Some(Value::String(project)) => Some(project.clone()),
            Some(_) => return Err(invalid("\"project\" must be a path")),
        };
        let keys: Option<Vec<&str>> = match params.get("keys") {
            None | Some(Value::Null) => None,
            Some(Value::Array(keys)) => Some(
                keys.iter()
                    .map(|k| {
                        k.as_str()
                            .ok_or_else(|| invalid("\"keys\" must be strings"))
                    })
                    .collect::<Result<_, _>>()?,
            ),
            Some(_) => return Err(invalid("\"keys\" must be a list of setting keys")),
        };
        let doc = &granted.settings;
        // Global values, with the project's own on top.
        let mut values = doc
            .get("values")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(own) = project
            .as_deref()
            .and_then(|p| doc.get("projects")?.get(p)?.as_object())
        {
            values.extend(own.clone());
        }
        if let Some(keys) = keys {
            values.retain(|name, _| keys.contains(&name.as_str()));
        }
        Ok(json!({ "values": values }))
    }
}

fn invalid(message: &str) -> WireError {
    WireError::new(ErrorCode::InvalidParams, message)
}

fn failed(message: impl Into<String>) -> WireError {
    WireError::new(ErrorCode::ActionFailed, message)
}

impl Host for HostApi {
    fn call(&self, key: &str, method: &str, params: Value) -> Result<Value, WireError> {
        // The plugin must still be running with its approval: a revoked one
        // is refused even mid-call.
        let granted = self
            .plugins
            .read()
            .ok()
            .and_then(|p| p.get(key).cloned())
            .ok_or_else(|| {
                WireError::new(ErrorCode::ConsentRequired, "The plugin is not turned on.")
            })?;
        host_api::gate(method, granted.tier, &granted.capabilities)?;
        if !params.is_object() {
            return Err(invalid("params must be an object"));
        }
        match method {
            m if m.starts_with("storage.") => self.storage(key, m, &params),
            "settings.get" => self.settings_get(&granted, &params),
            "notifications.show" => {
                let title = param_str(&params, "title")?;
                let body = params
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if title.chars().count() > 120 || body.chars().count() > 1000 {
                    return Err(WireError::new(
                        ErrorCode::TooLarge,
                        "Title 120, body 1000 characters at most.",
                    ));
                }
                self.app.notify(key, title, body);
                Ok(json!({}))
            }
            "clipboard.write" => {
                let text = param_str(&params, "text")?;
                if text.len() > 1024 * 1024 {
                    return Err(WireError::new(
                        ErrorCode::TooLarge,
                        "At most 1 MiB of text.",
                    ));
                }
                self.app.clipboard(key, text);
                Ok(json!({}))
            }
            "workspace.readContext" => Ok(self.app.context()),
            m if host_api::served_by_ui(m) => self.app.call(key, m, params.clone(), &granted),
            m if m.starts_with("fs.") => {
                fs::call(m, &params, &granted.capabilities, &self.roots(key))
            }
            "net.fetch" => net::fetch(&params, &granted.capabilities),
            "process.run" => process::run(
                &params,
                &granted.capabilities,
                &crate::plugins::plugin_data_dir(&self.data_root, key),
            ),
            m if m.starts_with("secrets.") => secrets::call(
                key,
                &crate::plugins::plugin_data_dir(&self.data_root, key),
                m,
                &params,
            ),
            "statusItem.update" => {
                let id = param_str(&params, "id")?;
                if !granted.status_items.iter().any(|item| item == id) {
                    return Err(WireError::new(
                        ErrorCode::NotFound,
                        format!("\"{id}\" is not one of this plugin's status items"),
                    ));
                }
                self.app.status_item(key, id, params.clone());
                Ok(json!({}))
            }
            _ => Err(WireError::new(
                ErrorCode::UnknownMethod,
                format!("SOCode does not serve \"{method}\" yet"),
            )),
        }
    }

    fn event(&self, key: &str, event: &str, payload: Value) {
        self.app.event(key, event, payload);
    }

    fn exited(&self, key: &str) {
        self.app.exited(key);
    }
}

#[cfg(test)]
mod io_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use socode_plugins::capabilities::Kind;

    #[derive(Default)]
    struct TestApp {
        shown: Mutex<Vec<String>>,
        statuses: Mutex<Vec<Value>>,
    }
    impl App for TestApp {
        fn notify(&self, _key: &str, title: &str, _body: &str) {
            self.shown.lock().unwrap().push(title.to_owned());
        }
        fn clipboard(&self, _key: &str, _text: &str) {}
        fn context(&self) -> Value {
            json!({ "project": "/p" })
        }
        fn status_item(&self, _key: &str, _id: &str, update: Value) {
            self.statuses.lock().unwrap().push(update);
        }
        fn event(&self, _key: &str, _event: &str, _payload: Value) {}
        fn exited(&self, _key: &str) {}
    }

    fn host(capabilities: &[Kind]) -> (tempfile::TempDir, HostApi, Arc<TestApp>) {
        let dir = tempfile::tempdir().unwrap();
        let app = Arc::new(TestApp::default());
        let host = HostApi::new(dir.path().to_owned(), app.clone());
        host.grant(
            "local.p",
            Granted {
                tier: Tier::Native,
                capabilities: capabilities.iter().map(|k| Capability::new(*k)).collect(),
                status_items: vec!["count".into()],
                settings: json!({
                    "values": { "namespace": "socradar", "refresh": 60 },
                    "projects": { "/q": { "namespace": "ops" } },
                }),
            },
        );
        (dir, host, app)
    }

    #[test]
    fn project_storage_is_kept_apart_and_keys_filter_by_prefix() {
        let (_dir, host, _) = host(&[Kind::Storage]);
        let set = |params: Value| host.call("local.p", "storage.set", params).unwrap();
        set(json!({"key": "a.1", "value": "global"}));
        set(json!({"key": "a.1", "value": "here", "scope": "project"}));
        set(json!({"key": "b", "value": 2, "scope": "project", "project": "/q"}));
        let get =
            |params: Value| host.call("local.p", "storage.get", params).unwrap()["value"].clone();
        assert_eq!(get(json!({"key": "a.1"})), "global");
        assert_eq!(get(json!({"key": "a.1", "scope": "project"})), "here");
        assert_eq!(
            get(json!({"key": "a.1", "scope": "project", "project": "/q"})),
            Value::Null
        );
        let keys =
            |params: Value| host.call("local.p", "storage.keys", params).unwrap()["keys"].clone();
        assert_eq!(keys(json!({})), json!(["a.1"]));
        assert_eq!(
            keys(json!({"scope": "project", "project": "/q"})),
            json!(["b"])
        );
        assert_eq!(keys(json!({"prefix": "b"})), json!([]));
        assert_eq!(
            host.call(
                "local.p",
                "storage.get",
                json!({"key": "a", "scope": "team"})
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidParams
        );
    }

    #[test]
    fn storage_persists_per_plugin_within_limits() {
        let (_dir, host, _) = host(&[Kind::Storage]);
        host.call(
            "local.p",
            "storage.set",
            json!({"key": "n", "value": [1, 2]}),
        )
        .unwrap();
        assert_eq!(
            host.call("local.p", "storage.get", json!({"key": "n"}))
                .unwrap()["value"],
            json!([1, 2])
        );
        assert_eq!(
            host.call("local.p", "storage.keys", json!({})).unwrap()["keys"],
            json!(["n"])
        );
        let big = "x".repeat(MAX_VALUE_BYTES + 1);
        assert_eq!(
            host.call("local.p", "storage.set", json!({"key": "b", "value": big}))
                .unwrap_err()
                .code,
            ErrorCode::TooLarge
        );
        host.call("local.p", "storage.delete", json!({"key": "n"}))
            .unwrap();
        assert_eq!(
            host.call("local.p", "storage.get", json!({"key": "n"}))
                .unwrap()["value"],
            Value::Null
        );
    }

    #[test]
    fn calls_pass_the_gate_of_the_approved_manifest() {
        let (_dir, host, app) = host(&[Kind::NotificationsShow]);
        assert_eq!(
            host.call("local.p", "storage.get", json!({"key": "n"}))
                .unwrap_err()
                .code,
            ErrorCode::CapabilityDenied
        );
        host.call(
            "local.p",
            "notifications.show",
            json!({"title": "Deployed"}),
        )
        .unwrap();
        assert_eq!(app.shown.lock().unwrap().as_slice(), ["Deployed"]);
        assert_eq!(
            host.call("local.p", "notifications.show", json!({}))
                .unwrap_err()
                .code,
            ErrorCode::InvalidParams
        );
        assert_eq!(
            host.call("local.p", "statusItem.update", json!({"id": "other"}))
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );
        assert_eq!(
            host.call("local.p", "settings.get", json!({"key": "namespace"}))
                .unwrap_err()
                .code,
            ErrorCode::CapabilityDenied
        );
        host.revoke("local.p");
        assert_eq!(
            host.call("local.p", "notifications.show", json!({"title": "x"}))
                .unwrap_err()
                .code,
            ErrorCode::ConsentRequired
        );
    }
    #[test]
    fn settings_get_answers_for_a_project_and_a_subset() {
        let (_dir, host, _) = host(&[Kind::Settings]);
        // The focused project (`/p`) has no values of its own.
        assert_eq!(
            host.call("local.p", "settings.get", json!({})).unwrap(),
            json!({ "values": { "namespace": "socradar", "refresh": 60 } })
        );
        assert_eq!(
            host.call(
                "local.p",
                "settings.get",
                json!({ "project": "/q", "keys": ["namespace"] })
            )
            .unwrap(),
            json!({ "values": { "namespace": "ops" } })
        );
        // A project's own values go over the global ones.
        assert_eq!(
            host.call("local.p", "settings.get", json!({ "project": "/q" }))
                .unwrap(),
            json!({ "values": { "namespace": "ops", "refresh": 60 } })
        );
        assert_eq!(
            host.call("local.p", "settings.get", json!({ "keys": "namespace" }))
                .unwrap_err()
                .code,
            ErrorCode::InvalidParams
        );
    }

    /// The example native plugin, run for real against this host.
    #[test]
    fn the_hello_native_example_runs_through_the_host() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        if crate::process::program_on_path("python3", path)
            .as_os_str()
            .is_empty()
        {
            return;
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/plugins/hello-native")
            .canonicalize()
            .unwrap();
        let manifest = socode_plugins::Manifest::read(&root).unwrap();
        manifest.validate().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let app = Arc::new(TestApp::default());
        let host = Arc::new(HostApi::new(dir.path().to_owned(), app.clone()));
        host.grant(
            "local.hello-native",
            Granted {
                tier: manifest.execution,
                capabilities: manifest.capabilities.clone(),
                status_items: vec!["count".into()],
                settings: json!({}),
            },
        );
        let spec = crate::plugin_worker::Spec {
            key: "local.hello-native".into(),
            root: root.clone(),
            data_dir: dir.path().join("data"),
            manifest,
            development: true,
            settings: json!({}),
            dark: true,
            revision: String::new(),
        };
        let env: HashMap<String, String> = std::env::vars().collect();
        let worker = crate::plugin_worker::Worker::start(&spec, &env, host.clone()).unwrap();
        for expected in [1, 2] {
            let answer = worker
                .request(
                    "command.invoke",
                    json!({ "command": "say-hi", "context": { "project": "/p" } }),
                    crate::plugin_worker::REQUEST_TIMEOUT,
                )
                .unwrap();
            assert_eq!(
                answer["message"],
                format!("Hello from a native plugin ({expected})")
            );
        }
        assert_eq!(app.shown.lock().unwrap().as_slice(), ["Hi!", "Hi!"]);
        assert_eq!(
            app.statuses.lock().unwrap().last().unwrap()["text"],
            "Hello ×2"
        );
        assert!(worker.log().iter().any(|l| l == "info: said hi (2)"));
        worker.stop();
    }
}
