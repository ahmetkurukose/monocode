//! `monocode-gpui plugin …`: the plugin commands for people and agents
//! (docs/native/plugins/authoring.md). Every command prints one JSON object
//! (`logs --follow` and `dev watch` print one per line until stopped);
//! failures carry a stable `code`.
//! `logs`, `restart`, `dev watch` and `dev emit` talk to the running app
//! ([`crate::plugin_dev`]); the commands that change plugins ask it to
//! reload when it runs.
//!
//! Agents never approve on the user's behalf: a plugin that needs review
//! answers `approval_required` with the fingerprint, and only a command the
//! user runs with `--approve <fingerprint>` (or the user's click) enables it.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use socode_plugins::consent::{self, Context};
use socode_plugins::contributions::Point;
use socode_plugins::discovery::Verify;
use socode_plugins::install;
use socode_plugins::theme::{self, App, Color, Defaults};
use socode_plugins::Manifest;

use crate::plugins::{self, host_version};
use crate::store::Store;

pub const USAGE: &str = "usage: monocode-gpui plugin <command>
  validate <folder>                 check a plugin folder; prints its access and fingerprint
  list                              installed plugins and development folders
  install <folder> [--approve <fp>] install a folder (content-only plugins need no --approve)
  enable <key> --approve <fp>       turn a plugin on with the access it was reviewed with
  disable <key>                     turn a plugin off
  uninstall <key>                   remove a plugin and its data
  dev add <folder> | dev remove <folder>
  dev watch <folder>                load a development folder and print its events (NDJSON) until stopped
  dev emit <key|folder> <event> --data '<json>'   deliver an event to one plugin
  logs <key|folder> [--lines N] [--follow]        a plugin's log in the running app
  restart <key|folder>              restart a plugin's worker in the running app
  import-theme <theme.json> [--terminal <terminal.json>] [--out <file>]
options: --data-dir <folder> uses another SOCode data folder";

/// Runs a command. `database` is the app database the command works on.
/// `Null` means the command printed its own lines already.
pub fn run(args: &[String], database: &Path) -> Value {
    let changes = matches!(
        args.first().map(String::as_str),
        Some("install" | "enable" | "disable" | "uninstall" | "dev")
    ) && !matches!(args.get(1).map(String::as_str), Some("watch" | "emit"));
    match dispatch(args, database) {
        Ok(value) => {
            // A running app picks the change up now rather than at its next
            // reload; no app running is fine.
            if changes && value["ok"] == json!(true) {
                let _ =
                    crate::plugin_dev::request(data_dir(database), "reload", json!({}), |_| false);
            }
            value
        }
        Err((code, message)) => {
            json!({ "ok": false, "error": { "code": code, "message": message } })
        }
    }
}

type Failure = (&'static str, String);

fn fail(code: &'static str, message: impl Into<String>) -> Failure {
    (code, message.into())
}

fn from_plugin(error: socode_plugins::Error) -> Failure {
    (error.code, error.message)
}

fn dispatch(args: &[String], database: &Path) -> Result<Value, Failure> {
    let (command, rest) = args.split_first().ok_or_else(|| fail("usage", USAGE))?;
    let flag = |name: &str| -> Option<&str> {
        rest.iter()
            .position(|a| a == name)
            .and_then(|i| rest.get(i + 1))
            .map(String::as_str)
    };
    let positional: Vec<&str> = {
        let mut out = Vec::new();
        let mut skip = false;
        for arg in rest {
            if skip {
                skip = false;
            } else if arg.starts_with("--") {
                skip = true;
            } else {
                out.push(arg.as_str());
            }
        }
        out
    };
    let open = || Store::open_monocode(database).map_err(|e| fail("database", e));
    match command.as_str() {
        "validate" => {
            let folder = positional.first().ok_or_else(|| fail("usage", USAGE))?;
            validate(Path::new(folder))
        }
        "list" => {
            let store = open()?;
            let list: Vec<Value> = plugins::load(&store, Verify::Rehash)
                .iter()
                .map(|p| {
                    json!({
                        "key": p.key(),
                        "name": p.manifest().map(|m| m.name.clone()),
                        "version": p.manifest().map(|m| m.version.clone()),
                        "execution": p.manifest().map(|m| m.execution.as_str()),
                        "state": p.state,
                        "devFolder": p.dev_folder(),
                        "fingerprint": p.fingerprint(),
                        "error": p.error(),
                    })
                })
                .collect();
            Ok(json!({ "ok": true, "plugins": list }))
        }
        "install" => {
            let folder = positional.first().ok_or_else(|| fail("usage", USAGE))?;
            let store = open()?;
            match plugins::install_folder(&store, Path::new(folder), flag("--approve")) {
                Ok(key) => {
                    let plugin = plugins::load(&store, Verify::Lockfile)
                        .into_iter()
                        .find(|p| p.key() == key);
                    let pending = plugin
                        .as_ref()
                        .is_some_and(|p| p.state != socode_plugins::consent::State::Approved);
                    let fingerprint = plugin
                        .as_ref()
                        .and_then(|p| p.fingerprint().map(str::to_owned));
                    Ok(if pending {
                        json!({
                            "ok": true,
                            "key": key,
                            "state": "pending",
                            "next": format!(
                                "installed turned off: show the user its access, then run monocode-gpui plugin enable {key} --approve {}",
                                fingerprint.unwrap_or_default()
                            ),
                        })
                    } else {
                        json!({ "ok": true, "key": key, "state": "approved" })
                    })
                }
                Err(message) => Err(approval_or("install_failed", message)),
            }
        }
        "enable" => {
            let key = positional.first().ok_or_else(|| fail("usage", USAGE))?;
            let store = open()?;
            let plugin = plugins::load(&store, Verify::Rehash)
                .into_iter()
                .find(|p| p.key() == *key)
                .ok_or_else(|| fail("not_found", format!("{key} is not installed")))?;
            let current = plugin
                .fingerprint()
                .ok_or_else(|| fail("plugin_invalid", plugin.error().unwrap_or_default()))?
                .to_owned();
            match flag("--approve") {
                Some(given) if given == current => {
                    plugins::approve(&store, key, &current).map_err(|e| fail("database", e))?;
                    Ok(json!({ "ok": true, "key": key }))
                }
                Some(_) => Err(fail(
                    "approval_stale",
                    format!("{key} changed since it was reviewed; review it again and approve {current}"),
                )),
                None => Err(fail(
                    "approval_required",
                    format!("show the user the access below, then run: monocode-gpui plugin enable {key} --approve {current}"),
                )),
            }
        }
        "disable" => {
            let key = positional.first().ok_or_else(|| fail("usage", USAGE))?;
            plugins::set_disabled(&open()?, key, true).map_err(|e| fail("database", e))?;
            Ok(json!({ "ok": true, "key": key }))
        }
        "uninstall" => {
            let key = positional.first().ok_or_else(|| fail("usage", USAGE))?;
            plugins::uninstall(&open()?, key).map_err(|e| fail("uninstall_failed", e))?;
            Ok(json!({ "ok": true, "key": key }))
        }
        "logs" | "restart" => {
            let target = positional.first().ok_or_else(|| fail("usage", USAGE))?;
            let follow = rest.iter().any(|a| a == "--follow");
            let lines = flag("--lines").and_then(|n| n.parse::<u64>().ok());
            let input = json!({ "target": target, "lines": lines, "follow": follow });
            if command == "logs" && follow {
                return stream(database, "logs", input);
            }
            once(database, command, input)
        }
        "dev" if positional.first() == Some(&"watch") => {
            let folder = positional.get(1).ok_or_else(|| fail("usage", USAGE))?;
            let folder = Path::new(folder)
                .canonicalize()
                .map_err(|e| fail("not_found", format!("{folder}: {e}")))?;
            stream(database, "watch", json!({ "folder": folder }))
        }
        "dev" if positional.first() == Some(&"emit") => {
            let (target, event) = match positional.as_slice() {
                [_, target, event] => (*target, *event),
                _ => return Err(fail("usage", USAGE)),
            };
            let data: Value = match flag("--data") {
                Some(text) => serde_json::from_str(text)
                    .map_err(|e| fail("usage", format!("--data is not JSON: {e}")))?,
                None => json!({}),
            };
            once(
                database,
                "emit",
                json!({ "target": target, "event": event, "data": data }),
            )
        }
        "dev" => {
            let (action, folder) = match positional.as_slice() {
                [action, folder] => (*action, PathBuf::from(folder)),
                _ => return Err(fail("usage", USAGE)),
            };
            let store = open()?;
            match action {
                "add" => plugins::add_dev_folder(&store, &folder),
                "remove" => plugins::remove_dev_folder(
                    &store,
                    &folder.canonicalize().unwrap_or(folder.clone()),
                ),
                _ => return Err(fail("usage", USAGE)),
            }
            .map_err(|e| fail("database", e))?;
            Ok(json!({ "ok": true, "folder": folder }))
        }
        "import-theme" => {
            let file = positional.first().ok_or_else(|| fail("usage", USAGE))?;
            import_theme(
                Path::new(file),
                flag("--terminal").map(Path::new),
                flag("--out").map(Path::new),
            )
        }
        _ => Err(fail("usage", USAGE)),
    }
}

/// The data folder the app keeps `database` in.
fn data_dir(database: &Path) -> &Path {
    database.parent().unwrap_or(Path::new("."))
}

/// One request to the running app; its one answer.
fn once(database: &Path, action: &str, input: Value) -> Result<Value, Failure> {
    let mut answer = Value::Null;
    crate::plugin_dev::request(data_dir(database), action, input, |line| {
        answer = line;
        false
    })
    .map_err(app_failure)?;
    Ok(answer)
}

/// A streaming request: each line printed as it arrives (flushed, so a
/// reader of a background terminal sees it at once).
fn stream(database: &Path, action: &str, input: Value) -> Result<Value, Failure> {
    use std::io::Write as _;
    let mut failed = None;
    crate::plugin_dev::request(data_dir(database), action, input, |line| {
        if line["ok"] == json!(false) {
            failed = Some(line);
            return false;
        }
        let mut out = std::io::stdout().lock();
        writeln!(out, "{line}").is_ok() && out.flush().is_ok()
    })
    .map_err(app_failure)?;
    Ok(failed.unwrap_or(Value::Null))
}

fn app_failure(value: Value) -> Failure {
    let code = match value["error"]["code"].as_str() {
        Some("app_not_running") => "app_not_running",
        _ => "app_failed",
    };
    fail(
        code,
        value["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    )
}

/// `approval_required: …` messages from `install_folder` keep their code.
fn approval_or(code: &'static str, message: String) -> Failure {
    match message.strip_prefix("approval_required: ") {
        Some(rest) => fail("approval_required", rest),
        None => fail(code, message),
    }
}

fn validate(folder: &Path) -> Result<Value, Failure> {
    let manifest = install::inspect(folder, &host_version()).map_err(from_plugin)?;
    let binaries: Vec<String> = match &manifest.main {
        Some(socode_plugins::manifest::Main::Targets(t)) => t.values().cloned().collect(),
        _ => Vec::new(),
    };
    let binaries: Vec<&str> = binaries.iter().map(String::as_str).collect();
    let content_hash = socode_plugins::hash::tree_hash(folder, &binaries).map_err(from_plugin)?;
    let skills = install::skill_hashes(folder, &manifest).map_err(from_plugin)?;
    let fingerprint = consent::fingerprint(
        &manifest,
        &Context {
            content_hash: Some(&content_hash),
            dev_path: None,
            skill_hashes: &skills,
        },
    );
    Ok(json!({
        "ok": true,
        "id": manifest.id,
        "name": manifest.name,
        "version": manifest.version,
        "execution": manifest.execution.as_str(),
        "contributes": contribution_counts(&manifest),
        "access": access(&manifest),
        "contentHash": content_hash,
        "fingerprint": fingerprint,
    }))
}

fn contribution_counts(manifest: &Manifest) -> Value {
    let mut counts = serde_json::Map::new();
    for &point in Point::ALL {
        let count = manifest.contributes.count(point);
        if count > 0 {
            counts.insert(point.policy().key.into(), count.into());
        }
    }
    Value::Object(counts)
}

/// The lines the consent screen shows.
fn access(manifest: &Manifest) -> Vec<String> {
    let mut lines = vec![manifest.execution.consent_text().to_owned()];
    lines.extend(manifest.capabilities.iter().map(|c| {
        let scopes: Vec<&str> = c
            .paths
            .iter()
            .chain(&c.hosts)
            .chain(&c.programs)
            .map(String::as_str)
            .collect();
        if scopes.is_empty() {
            c.kind.consent_text().to_owned()
        } else {
            format!("{}: {}", c.kind.consent_text(), scopes.join(", "))
        }
    }));
    if !manifest.env.is_empty() {
        lines.push(format!(
            "Receives the environment variables {}",
            manifest.env.join(", ")
        ));
    }
    lines
}

/// The `default` palette, for keys a source theme leaves out.
fn defaults(dark: bool) -> Defaults {
    let c = |hex: u32| Color((hex << 8) | 0xff);
    let app = if dark {
        App {
            surface: c(0x0d0d0d),
            panel: c(0x060606),
            solid: c(0x141414),
            content: c(0xebebeb),
            accent: c(0x4da3f5),
        }
    } else {
        App {
            surface: c(0xf5f5f5),
            panel: c(0xffffff),
            solid: c(0xffffff),
            content: c(0x2e2e2e),
            accent: c(0x4da3f5),
        }
    };
    let syntax: [u32; 11] = if dark {
        [
            0x569cd6, 0xdcdcaa, 0xce9178, 0x4ec9b0, 0x569cd6, 0xb5cea8, 0x6a9955, 0x9cdcfe,
            0xdcdcaa, 0xf44747, 0xf9a8c9,
        ]
    } else {
        [
            0x0000ff, 0x795e26, 0xa31515, 0x267f99, 0x800000, 0x098658, 0x008000, 0x001080,
            0x795e26, 0xcd3131, 0xbe185d,
        ]
    };
    Defaults {
        app,
        syntax: theme::SYNTAX_KEYS
            .iter()
            .zip(syntax)
            .map(|(k, v)| ((*k).to_owned(), c(v)))
            .collect(),
    }
}

fn import_theme(
    file: &Path,
    terminal: Option<&Path>,
    out: Option<&Path>,
) -> Result<Value, Failure> {
    let read = |path: &Path| -> Result<Value, Failure> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| fail("io", format!("{}: {e}", path.display())))?;
        // VS Code themes are JSON with comments and trailing commas.
        serde_json::from_str(&strip_jsonc(&text))
            .map_err(|e| fail("invalid_json", format!("{}: {e}", path.display())))
    };
    let source = read(file)?;
    let terminal = terminal.map(read).transpose()?;
    let dark = !source
        .get("type")
        .or_else(|| source.get("base"))
        .and_then(Value::as_str)
        .is_some_and(|t| t.starts_with("light") || t == "hcLight");
    let imported =
        theme::import(&source, terminal.as_ref(), &defaults(dark)).map_err(from_plugin)?;
    let text =
        serde_json::to_string_pretty(&imported.theme).map_err(|e| fail("io", e.to_string()))?;
    if let Some(out) = out {
        std::fs::write(out, format!("{text}\n"))
            .map_err(|e| fail("io", format!("{}: {e}", out.display())))?;
    }
    Ok(json!({
        "ok": true,
        "theme": if out.is_none() { serde_json::from_str::<Value>(&text).unwrap_or_default() } else { Value::Null },
        "written": out,
        "warnings": imported.warnings,
    }))
}

/// Removes `//` and `/* */` comments and trailing commas outside strings.
fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut previous = ' ';
                for c in chars.by_ref() {
                    if previous == '*' && c == '/' {
                        break;
                    }
                    previous = c;
                }
            }
            _ => out.push(c),
        }
    }
    // Trailing commas: a comma followed only by whitespace before } or ].
    let mut cleaned = String::with_capacity(out.len());
    let bytes: Vec<char> = out.chars().collect();
    let mut in_string = false;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if in_string {
            cleaned.push(c);
            if c == '\\' && i + 1 < bytes.len() {
                cleaned.push(bytes[i + 1]);
                i += 1;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            cleaned.push(c);
        } else if c == ',' {
            let next = bytes[i + 1..].iter().find(|c| !c.is_whitespace());
            if !matches!(next, Some('}') | Some(']')) {
                cleaned.push(c);
            }
        } else {
            cleaned.push(c);
        }
        i += 1;
    }
    cleaned
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn dracula() -> String {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/plugins/dracula-theme")
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn validate_install_list_uninstall() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("monocode.db");
        let checked = run(&args(&["validate", &dracula()]), &db);
        assert_eq!(checked["ok"], true, "{checked}");
        assert_eq!(checked["execution"], "data");
        assert_eq!(checked["contributes"]["themes"], 1);
        assert!(checked["fingerprint"]
            .as_str()
            .unwrap()
            .starts_with("spf1-"));

        let installed = run(&args(&["install", &dracula()]), &db);
        assert_eq!(installed["key"], "local.dracula-theme", "{installed}");
        let listed = run(&args(&["list"]), &db);
        assert_eq!(listed["plugins"][0]["state"], "approved", "{listed}");

        let disabled = run(&args(&["disable", "local.dracula-theme"]), &db);
        assert_eq!(disabled["ok"], true);
        let enable = run(&args(&["enable", "local.dracula-theme"]), &db);
        assert_eq!(enable["error"]["code"], "approval_required");
        let fingerprint = run(&args(&["list"]), &db)["plugins"][0]["fingerprint"]
            .as_str()
            .unwrap()
            .to_owned();
        let stale = run(
            &args(&["enable", "local.dracula-theme", "--approve", "spf1-x"]),
            &db,
        );
        assert_eq!(stale["error"]["code"], "approval_stale");
        let enabled = run(
            &args(&["enable", "local.dracula-theme", "--approve", &fingerprint]),
            &db,
        );
        assert_eq!(enabled["ok"], true, "{enabled}");

        let removed = run(&args(&["uninstall", "local.dracula-theme"]), &db);
        assert_eq!(removed["ok"], true);
        assert_eq!(run(&args(&["list"]), &db)["plugins"], json!([]));
    }

    #[test]
    fn errors_have_codes() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("monocode.db");
        assert_eq!(run(&args(&["nope"]), &db)["error"]["code"], "usage");
        let missing = run(&args(&["validate", dir.path().to_str().unwrap()]), &db);
        assert_eq!(missing["error"]["code"], "io");
    }

    #[test]
    fn imports_a_vscode_theme_with_comments() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("t.json");
        std::fs::write(
            &source,
            r##"{
              // a VS Code theme
              "type": "dark",
              "colors": { "editor.background": "#1e1e1e", "editor.foreground": "#d4d4d4", },
              "tokenColors": [ { "scope": "comment", "settings": { "foreground": "#6a9955" } }, ],
            }"##,
        )
        .unwrap();
        let out = dir.path().join("out.json");
        let db = dir.path().join("monocode.db");
        let result = run(
            &args(&[
                "import-theme",
                source.to_str().unwrap(),
                "--out",
                out.to_str().unwrap(),
            ]),
            &db,
        );
        assert_eq!(result["ok"], true, "{result}");
        let written = theme::ThemeFile::parse(&std::fs::read_to_string(&out).unwrap()).unwrap();
        assert_eq!(written.variant(true).unwrap().app.surface.rgb(), 0x1e1e1e);
        assert_eq!(strip_jsonc(r#"{"a":"//x",}"#), r#"{"a":"//x"}"#);
    }
}
