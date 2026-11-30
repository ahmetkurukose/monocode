//! fs, net, process and secrets through the host, with scoped grants.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use socode_plugins::capabilities::{Capability, Kind};
use socode_plugins::protocol::ErrorCode;
use socode_plugins::Tier;

use super::{App, Granted, HostApi};
use crate::plugin_worker::Host;

struct Project(PathBuf);

impl App for Project {
    fn notify(&self, _: &str, _: &str, _: &str) {}
    fn clipboard(&self, _: &str, _: &str) {}
    fn context(&self) -> Value {
        json!({ "project": self.0 })
    }
    fn status_item(&self, _: &str, _: &str, _: Value) {}
    fn event(&self, _: &str, _: &str, _: Value) {}
    fn exited(&self, _: &str) {}
}

fn scoped(kind: Kind, values: &[&str]) -> Capability {
    let mut capability = Capability::new(kind);
    let values: Vec<String> = values.iter().map(|v| v.to_string()).collect();
    match kind {
        Kind::FsRead | Kind::FsWrite => capability.paths = values,
        Kind::Net => capability.hosts = values,
        Kind::ProcessRun => capability.programs = values,
        _ => {}
    }
    capability
}

/// A host with a project folder and the grants given, for `local.io`.
fn host(capabilities: Vec<Capability>) -> (tempfile::TempDir, PathBuf, HostApi) {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().canonicalize().unwrap().join("project");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let host = HostApi::new(dir.path().join("data"), Arc::new(Project(project.clone())));
    host.grant(
        "local.io",
        Granted {
            tier: Tier::Script,
            capabilities,
            status_items: Vec::new(),
            settings: json!({}),
        },
    );
    (dir, project, host)
}

fn call(host: &HostApi, method: &str, params: Value) -> Result<Value, ErrorCode> {
    host.call("local.io", method, params).map_err(|e| e.code)
}

#[test]
fn files_inside_the_scopes_can_be_read_and_changed() {
    let (_dir, project, host) = host(vec![
        scoped(Kind::FsRead, &["${project}"]),
        scoped(Kind::FsWrite, &["${project}/src"]),
    ]);
    std::fs::write(project.join("README.md"), "hello").unwrap();

    assert_eq!(
        call(
            &host,
            "fs.readText",
            json!({ "path": "${project}/README.md" })
        )
        .unwrap()["text"],
        "hello"
    );
    let absolute = project.join("README.md");
    assert_eq!(
        call(&host, "fs.stat", json!({ "path": absolute })).unwrap()["size"],
        5
    );
    assert_eq!(
        call(
            &host,
            "fs.readBytes",
            json!({ "path": absolute, "offset": 1, "length": 3 })
        )
        .unwrap()["data"],
        "ZWxs"
    );
    // Writing outside fs:write is refused even where reading is allowed.
    assert_eq!(
        call(
            &host,
            "fs.writeText",
            json!({ "path": "${project}/README.md", "text": "x" })
        ),
        Err(ErrorCode::CapabilityDenied)
    );
    call(
        &host,
        "fs.writeText",
        json!({ "path": "${project}/src/new/a.txt", "text": "made" }),
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(project.join("src/new/a.txt")).unwrap(),
        "made"
    );
    assert_eq!(
        call(&host, "fs.readDir", json!({ "path": "${project}/src" })).unwrap()["entries"],
        json!([{ "name": "new", "kind": "directory" }])
    );
    call(
        &host,
        "fs.rename",
        json!({ "from": "${project}/src/new/a.txt", "to": "${project}/src/b.txt" }),
    )
    .unwrap();
    assert!(project.join("src/b.txt").is_file());
    assert_eq!(
        call(
            &host,
            "fs.writeText",
            json!({ "path": "${project}/src/c.txt", "text": "", "create": false })
        ),
        Err(ErrorCode::NotFound)
    );
    // Outside every scope, and the home folder.
    assert_eq!(
        call(&host, "fs.readText", json!({ "path": "/etc/hosts" })),
        Err(ErrorCode::CapabilityDenied)
    );
    assert_eq!(
        call(
            &host,
            "fs.readText",
            json!({ "path": "${project}/missing" })
        ),
        Err(ErrorCode::NotFound)
    );
}

#[test]
fn file_calls_need_their_capability() {
    let (_dir, _project, host) = host(vec![]);
    assert_eq!(
        call(
            &host,
            "fs.readText",
            json!({ "path": "${project}/README.md" })
        ),
        Err(ErrorCode::CapabilityDenied)
    );
}

#[test]
fn secrets_are_kept_per_plugin_within_limits() {
    let (_dir, _project, host) = host(vec![Capability::new(Kind::Secrets)]);
    assert_eq!(
        call(&host, "secrets.get", json!({ "name": "token" })).unwrap()["value"],
        Value::Null
    );
    call(
        &host,
        "secrets.set",
        json!({ "name": "token", "value": "s3cret" }),
    )
    .unwrap();
    assert_eq!(
        call(&host, "secrets.get", json!({ "name": "token" })).unwrap()["value"],
        "s3cret"
    );
    assert_eq!(
        call(
            &host,
            "secrets.set",
            json!({ "name": "../x", "value": "v" })
        ),
        Err(ErrorCode::InvalidParams)
    );
    assert_eq!(
        call(
            &host,
            "secrets.set",
            json!({ "name": "big", "value": "x".repeat(16 * 1024 + 1) })
        ),
        Err(ErrorCode::TooLarge)
    );
    call(&host, "secrets.delete", json!({ "name": "token" })).unwrap();
    assert_eq!(
        call(&host, "secrets.get", json!({ "name": "token" })).unwrap()["value"],
        Value::Null
    );
}

#[test]
fn listed_programs_run_with_a_deadline() {
    let (_dir, _project, host) = host(vec![scoped(
        Kind::ProcessRun,
        &["/usr/bin/printf", "/bin/sleep"],
    )]);
    let answer = call(
        &host,
        "process.run",
        json!({ "program": "/usr/bin/printf", "args": ["%s-%s", "a", "b"] }),
    )
    .unwrap();
    assert_eq!(answer["code"], 0);
    assert_eq!(answer["stdout"], "a-b");
    assert_eq!(
        call(
            &host,
            "process.run",
            json!({ "program": "/bin/sleep", "args": ["5"], "timeoutMs": 100 })
        ),
        Err(ErrorCode::Timeout)
    );
    assert_eq!(
        call(&host, "process.run", json!({ "program": "/bin/ls" })),
        Err(ErrorCode::CapabilityDenied)
    );
}

/// A one-shot HTTP server on localhost: answers each request from `routes`
/// (path → status, extra headers, body).
fn serve(routes: Vec<(&'static str, u16, &'static str, &'static str)>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().take(routes.len() * 2) {
            let Ok(mut stream) = stream else { break };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            let path = first.split(' ').nth(1).unwrap_or("/").to_owned();
            let (status, headers, body) = routes
                .iter()
                .find(|(p, ..)| *p == path)
                .map(|(_, s, h, b)| (*s, *h, *b))
                .unwrap_or((404, "", "missing"));
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
                body.len()
            );
        }
    });
    port
}

#[test]
fn fetches_reach_only_listed_hosts_and_recheck_redirects() {
    let port = serve(vec![
        ("/hi", 200, "X-Test: yes\r\n", "hello"),
        (
            "/away",
            302,
            "Location: https://elsewhere.example.org/\r\n",
            "",
        ),
        ("/here", 302, "Location: /hi\r\n", ""),
    ]);
    let (_dir, _project, host) = host(vec![scoped(Kind::Net, &[&format!("localhost:{port}")])]);
    let answer = call(
        &host,
        "net.fetch",
        json!({ "url": format!("http://localhost:{port}/hi") }),
    )
    .unwrap();
    assert_eq!(answer["status"], 200);
    assert_eq!(answer["body"], "hello");
    assert_eq!(answer["headers"]["x-test"], "yes");
    assert_eq!(
        call(
            &host,
            "net.fetch",
            json!({ "url": format!("http://localhost:{port}/here") })
        )
        .unwrap()["body"],
        "hello"
    );
    assert_eq!(
        call(
            &host,
            "net.fetch",
            json!({ "url": format!("http://localhost:{port}/away") })
        ),
        Err(ErrorCode::CapabilityDenied)
    );
    assert_eq!(
        call(&host, "net.fetch", json!({ "url": "https://example.com/" })),
        Err(ErrorCode::CapabilityDenied)
    );
    assert_eq!(
        call(&host, "net.fetch", json!({ "url": "file:///etc/hosts" })),
        Err(ErrorCode::InvalidParams)
    );
    assert_eq!(
        call(
            &host,
            "net.fetch",
            json!({ "url": format!("http://localhost:{port}/hi"), "headers": { "Host": "x" } })
        ),
        Err(ErrorCode::InvalidParams)
    );
}

#[test]
fn uninstalling_forgets_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let data: &Path = dir.path();
    super::secrets::call(
        "local.gone",
        data,
        "secrets.set",
        &json!({ "name": "a", "value": "1" }),
    )
    .unwrap();
    super::secrets::forget_all("local.gone", data);
    assert_eq!(
        super::secrets::call("local.gone", data, "secrets.get", &json!({ "name": "a" })).unwrap()
            ["value"],
        Value::Null
    );
}
