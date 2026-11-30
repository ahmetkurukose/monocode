//! The running app's door for plugin development commands
//! (docs/native/plugins/authoring.md §4): `plugin logs`, `plugin restart`,
//! `plugin dev watch` and `plugin dev emit` talk to the app through it.
//!
//! The app listens on a loopback port and writes the port and a random
//! token to `plugin-dev.json` in its data folder, readable by the user
//! alone. A client sends one JSON line `{token, action, input}`; the app
//! answers with JSON lines until it is done (one for most actions, a stream
//! for `watch` and `logs --follow`) and closes the connection.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use serde_json::{json, Value};

/// The file a running app announces its door in.
pub const ENDPOINT_FILE: &str = "plugin-dev.json";
/// Longest request line.
const MAX_REQUEST_BYTES: u64 = 64 * 1024;

/// One request from a client. Each value sent on `reply` is one line back
/// (`Null` a blank keep-alive line); dropping `reply` ends the answer. A
/// send that fails means the client left.
pub struct Call {
    pub action: String,
    pub input: Value,
    pub reply: mpsc::Sender<Value>,
}

/// The listening door; dropping it closes it and removes its file.
pub struct Server {
    file: PathBuf,
    port: u16,
    stop: Arc<AtomicBool>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        let _ = std::fs::remove_file(&self.file);
    }
}

impl Server {
    /// Opens the door and announces it in `data_dir`. Calls arrive on the
    /// returned channel.
    pub fn start(data_dir: &Path) -> Result<(Self, async_channel::Receiver<Call>), String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let token = token();
        let file = data_dir.join(ENDPOINT_FILE);
        write_private(
            &file,
            &serde_json::to_vec(&json!({
                "port": port,
                "token": token,
                "pid": std::process::id(),
            }))
            .unwrap_or_default(),
        )?;
        let (calls, receive) = async_channel::unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::Builder::new()
            .name("plugin-dev".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let (calls, token) = (calls.clone(), token.clone());
                    let _ = std::thread::Builder::new()
                        .name("plugin-dev-call".into())
                        .spawn(move || serve(stream, &token, &calls));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok((Server { file, port, stop }, receive))
    }
}

fn token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Writes `bytes` to `path` so only the user can read it.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temp = path.with_extension("json.tmp");
    let _ = std::fs::remove_file(&temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp).map_err(|e| e.to_string())?;
    file.write_all(bytes).map_err(|e| e.to_string())?;
    drop(file);
    std::fs::rename(&temp, path).map_err(|e| e.to_string())
}

/// Constant-time comparison, so the token cannot be guessed byte by byte.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn serve(stream: TcpStream, token: &str, calls: &async_channel::Sender<Call>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    let mut writer = std::io::BufWriter::new(writer);
    let mut line = String::new();
    let mut reader = BufReader::new(std::io::Read::take(&stream, MAX_REQUEST_BYTES));
    if reader.read_line(&mut line).is_err() {
        return;
    }
    // `Null` is a blank line: it tells a long answer whether the client is
    // still there, and clients skip it.
    let mut send = |value: &Value| -> bool {
        let written = if value.is_null() {
            writeln!(writer)
        } else {
            writeln!(writer, "{value}")
        };
        written.is_ok() && writer.flush().is_ok()
    };
    let request: Value = match serde_json::from_str(&line) {
        Ok(request) => request,
        Err(_) => {
            send(&failure("usage", "the request is not JSON"));
            return;
        }
    };
    if !same(request["token"].as_str().unwrap_or_default(), token) {
        send(&failure("unauthorized", "the token does not match"));
        return;
    }
    let (reply, answers) = mpsc::channel();
    let call = Call {
        action: request["action"].as_str().unwrap_or_default().to_owned(),
        input: request["input"].clone(),
        reply,
    };
    if calls.send_blocking(call).is_err() {
        send(&failure("unavailable", "the app is quitting"));
        return;
    }
    // Lines until the app drops the reply, or the client leaves.
    for answer in answers {
        if !send(&answer) {
            break;
        }
    }
}

/// An error line, as every command prints it.
pub fn failure(code: &str, message: impl Into<String>) -> Value {
    json!({ "ok": false, "error": { "code": code, "message": message.into() } })
}

/// Sends `action` to the app running on `data_dir` and passes each answer
/// line to `line`, which returns `false` to stop early. Fails when no app
/// runs there.
pub fn request(
    data_dir: &Path,
    action: &str,
    input: Value,
    mut line: impl FnMut(Value) -> bool,
) -> Result<(), Value> {
    let not_running = || {
        failure(
            "app_not_running",
            "SOCode is not running with this data folder; start it (scripts/dev.sh for development data) and try again",
        )
    };
    let endpoint: Value = std::fs::read(data_dir.join(ENDPOINT_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(not_running)?;
    let port = endpoint["port"].as_u64().ok_or_else(not_running)? as u16;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).map_err(|_| not_running())?;
    let request = json!({
        "token": endpoint["token"],
        "action": action,
        "input": input,
    });
    writeln!(stream, "{request}").map_err(|_| not_running())?;
    for text in BufReader::new(stream).lines() {
        let Ok(text) = text else { break };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if !line(value) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_with_the_token_reach_the_app_and_stream_back() {
        let dir = tempfile::tempdir().unwrap();
        let (server, calls) = Server::start(dir.path()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(ENDPOINT_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::thread::spawn(move || {
            while let Ok(call) = calls.recv_blocking() {
                for n in 0..3 {
                    let _ = call
                        .reply
                        .send(json!({ "action": call.action, "input": call.input, "n": n }));
                }
            }
        });
        let mut lines = Vec::new();
        request(dir.path(), "logs", json!({ "target": "x" }), |v| {
            lines.push(v);
            true
        })
        .unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[2]["n"], 2);
        assert_eq!(lines[0]["input"]["target"], "x");

        // A wrong token is refused before anything reaches the app.
        let endpoint: Value =
            serde_json::from_slice(&std::fs::read(dir.path().join(ENDPOINT_FILE)).unwrap())
                .unwrap();
        let mut stream =
            TcpStream::connect(("127.0.0.1", endpoint["port"].as_u64().unwrap() as u16)).unwrap();
        writeln!(stream, "{}", json!({ "token": "nope", "action": "logs" })).unwrap();
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer).unwrap();
        assert!(answer.contains("unauthorized"), "{answer}");

        drop(server);
        assert!(!dir.path().join(ENDPOINT_FILE).exists());
        assert_eq!(
            request(dir.path(), "logs", json!({}), |_| true).unwrap_err()["error"]["code"],
            "app_not_running"
        );
    }
}
