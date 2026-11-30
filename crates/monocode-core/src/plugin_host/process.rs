//! `process.run` for `script` plugins (host-api.md "net, process"): a
//! program the `process:run` scope lists, with arguments as a list (never a
//! shell), captured output and a deadline.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use socode_plugins::capabilities::Capability;
use socode_plugins::host_api::param_str;
use socode_plugins::protocol::{ErrorCode, WireError};

use super::scope::{invalid, program};

/// Output kept per stream.
pub const MAX_OUTPUT_BYTES: u64 = 8 * 1024 * 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Environment a program gets from the app's own, when set.
const ENV_ALLOWLIST: &[&str] = &["PATH", "HOME", "USER", "LOGNAME", "LANG", "TZ", "TMPDIR"];

pub fn run(params: &Value, granted: &[Capability], default_cwd: &Path) -> Result<Value, WireError> {
    let path = program(param_str(params, "program")?, granted)?;
    let args: Vec<String> = match params.get("args") {
        None => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|a| a.as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or_else(|| invalid("\"args\" is a list of strings"))?,
        Some(_) => return Err(invalid("\"args\" is a list of strings")),
    };
    let cwd = match params.get("cwd").and_then(Value::as_str) {
        Some(cwd) => {
            let cwd = Path::new(cwd);
            if !cwd.is_absolute() || !cwd.is_dir() {
                return Err(invalid("\"cwd\" is an absolute path of a folder"));
            }
            cwd.to_path_buf()
        }
        None => {
            std::fs::create_dir_all(default_cwd)
                .map_err(|e| WireError::new(ErrorCode::ActionFailed, e.to_string()))?;
            default_cwd.to_path_buf()
        }
    };
    let mut env: HashMap<String, String> = std::env::vars()
        .filter(|(name, _)| ENV_ALLOWLIST.contains(&name.as_str()) || name.starts_with("LC_"))
        .collect();
    if let Some(extra) = params.get("env") {
        let extra = extra
            .as_object()
            .ok_or_else(|| invalid("\"env\" is an object of strings"))?;
        for (name, value) in extra {
            let value = value
                .as_str()
                .ok_or_else(|| invalid("\"env\" is an object of strings"))?;
            if name.starts_with("DYLD_") || name.starts_with("LD_") {
                return Err(invalid(format!("\"{name}\" cannot be set")));
            }
            env.insert(name.clone(), value.to_owned());
        }
    }
    let stdin = params
        .get("stdin")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let timeout = params
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_TIMEOUT)
        .min(MAX_TIMEOUT);

    let mut command = Command::new(&path);
    command
        .args(&args)
        .current_dir(&cwd)
        .env_clear()
        .envs(&env)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::process::isolate(&mut command);
    let mut child = crate::process::spawn(&mut command).map_err(|e| {
        WireError::new(
            ErrorCode::ActionFailed,
            format!("{} did not start: {e}", path.display()),
        )
    })?;
    if let (Some(text), Some(mut input)) = (stdin, child.stdin.take()) {
        std::thread::spawn(move || {
            let _ = input.write_all(text.as_bytes());
        });
    }
    let capture = |stream: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(stream) = stream {
                let _ = stream.take(MAX_OUTPUT_BYTES).read_to_end(&mut bytes);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let stdout = capture(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let stderr = capture(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() >= deadline => {
                crate::process::terminate(&mut child);
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(WireError::new(ErrorCode::ActionFailed, e.to_string())),
        }
    };
    let (stdout, stderr) = (
        stdout.join().unwrap_or_default(),
        stderr.join().unwrap_or_default(),
    );
    match status {
        Some(status) => Ok(json!({ "code": status.code(), "stdout": stdout, "stderr": stderr })),
        None => Err(WireError::new(
            ErrorCode::Timeout,
            format!(
                "{} ran longer than {} ms",
                path.display(),
                timeout.as_millis()
            ),
        )),
    }
}
