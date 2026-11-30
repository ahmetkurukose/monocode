//! `net.fetch` for `script` plugins (host-api.md "net, process"): `https`
//! to the hosts the `net` scope lists (plain `http` only to a listed
//! `localhost:<port>`). Redirects are followed here, each one checked
//! against the scope again.

use std::io::Read;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{json, Map, Value};
use socode_plugins::capabilities::Capability;
use socode_plugins::host_api::param_str;
use socode_plugins::protocol::{ErrorCode, WireError};

use super::scope::{denied, host_allowed, http_allowed, invalid};

/// Largest response body returned.
pub const MAX_BODY_BYTES: u64 = 8 * 1024 * 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_REDIRECTS: usize = 5;
/// Headers the host sets itself.
const RESERVED_HEADERS: &[&str] = &["host", "content-length", "transfer-encoding", "connection"];

/// Whether `url` may be fetched with these capabilities.
pub fn allowed(url: &url::Url, granted: &[Capability]) -> Result<(), WireError> {
    let host = url
        .host_str()
        .ok_or_else(|| invalid(format!("{url} has no host")))?
        .to_ascii_lowercase();
    let port = url.port_or_known_default().unwrap_or(0);
    let ok = match url.scheme() {
        "https" => host_allowed(&host, port, 443, granted),
        "http" => http_allowed(&host, port, granted),
        other => return Err(invalid(format!("\"{other}\" URLs cannot be fetched"))),
    };
    if ok {
        Ok(())
    } else {
        Err(denied(format!(
            "net does not cover {}://{host}:{port}",
            url.scheme()
        )))
    }
}

pub fn fetch(params: &Value, granted: &[Capability]) -> Result<Value, WireError> {
    let mut url =
        url::Url::parse(param_str(params, "url")?).map_err(|e| invalid(format!("url: {e}")))?;
    let mut method = params
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET")
        .to_ascii_uppercase();
    if !matches!(
        method.as_str(),
        "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"
    ) {
        return Err(invalid(format!("method \"{method}\" is not supported")));
    }
    let mut headers = Vec::new();
    if let Some(map) = params.get("headers") {
        let map = map
            .as_object()
            .ok_or_else(|| invalid("\"headers\" is an object of strings"))?;
        for (name, value) in map {
            let value = value
                .as_str()
                .ok_or_else(|| invalid("\"headers\" is an object of strings"))?;
            if RESERVED_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
                return Err(invalid(format!("the \"{name}\" header is set by SOCode")));
            }
            headers.push((name.clone(), value.to_owned()));
        }
    }
    let mut body = params
        .get("body")
        .map(|b| {
            b.as_str()
                .map(str::to_owned)
                .ok_or_else(|| invalid("\"body\" is a string"))
        })
        .transpose()?;
    let timeout = params
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_TIMEOUT)
        .min(MAX_TIMEOUT);
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(timeout)
        .user_agent(&format!("SOCode/{} plugin", socode_plugins::HOST_VERSION))
        .build();

    for _ in 0..=MAX_REDIRECTS {
        allowed(&url, granted)?;
        let mut request = agent.request(&method, url.as_str());
        for (name, value) in &headers {
            request = request.set(name, value);
        }
        let result = match &body {
            Some(body) => request.send_string(body),
            None => request.call(),
        };
        let response = match result {
            Ok(response) => response,
            Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(error)) => {
                let code = if error.kind() == ureq::ErrorKind::Io {
                    ErrorCode::Timeout
                } else {
                    ErrorCode::ActionFailed
                };
                return Err(WireError::new(code, format!("{url}: {error}")));
            }
        };
        let status = response.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let Some(location) = response.header("location") else {
                return answer(response);
            };
            url = url
                .join(location)
                .map_err(|e| WireError::new(ErrorCode::ActionFailed, format!("redirect: {e}")))?;
            if status == 303 || (matches!(status, 301 | 302) && method == "POST") {
                method = "GET".into();
                body = None;
            }
            continue;
        }
        return answer(response);
    }
    Err(WireError::new(
        ErrorCode::ActionFailed,
        format!("more than {MAX_REDIRECTS} redirects"),
    ))
}

fn answer(response: ureq::Response) -> Result<Value, WireError> {
    let status = response.status();
    let mut headers = Map::new();
    for name in response.headers_names() {
        let values: Vec<&str> = response.all(&name);
        headers.insert(name.to_ascii_lowercase(), json!(values.join(", ")));
    }
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_BODY_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| WireError::new(ErrorCode::ActionFailed, e.to_string()))?;
    if bytes.len() as u64 > MAX_BODY_BYTES {
        return Err(WireError::new(
            ErrorCode::TooLarge,
            "The response is larger than 8 MiB.",
        ));
    }
    let (body, encoding) = match String::from_utf8(bytes) {
        Ok(text) => (text, "utf8"),
        Err(e) => (
            base64::engine::general_purpose::STANDARD.encode(e.into_bytes()),
            "base64",
        ),
    };
    Ok(json!({ "status": status, "headers": headers, "body": body, "encoding": encoding }))
}
