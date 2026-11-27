//! Signing in to an MCP server (OAuth) through its provider's CLI.
//!
//! `claude mcp login <name>` refuses to run without a terminal: with stdin
//! closed it prints the authorization URL and exits at once ("this isn't an
//! interactive terminal"). So the CLI runs on a PTY of its own here. It opens
//! the browser itself, listens on localhost for the redirect and exits 0 once
//! the server's tokens are stored. If the browser cannot reach that callback,
//! the CLI asks for the redirect URL on the terminal: [`Login::submit_redirect`]
//! types it there.
use std::time::Duration;

/// What a running sign-in reports, in order. `Finished` is always last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginEvent {
    /// The page the user approves the server on.
    Url(String),
    /// The CLI is waiting for the redirect URL to be pasted.
    AwaitingRedirect,
    Finished(Result<(), String>),
}

/// How long a sign-in may wait for the browser before it is cancelled.
const LIMIT: Duration = Duration::from_secs(600);

/// A sign-in in progress. Dropping it cancels the sign-in.
pub struct Login {
    events: async_channel::Receiver<LoginEvent>,
    #[cfg(target_os = "macos")]
    session: std::sync::Arc<pty::Session>,
}

impl Login {
    /// The next event; `None` after `Finished`.
    pub async fn next(&self) -> Option<LoginEvent> {
        self.events.recv().await.ok()
    }

    /// Answers the CLI's "paste the redirect URL" prompt.
    pub fn submit_redirect(&self, url: &str) -> Result<(), String> {
        let url = url.trim();
        if url.is_empty() || url.chars().any(char::is_control) {
            return Err("Paste the full address the browser was sent to".into());
        }
        #[cfg(target_os = "macos")]
        {
            self.session.write(format!("{url}\r").as_bytes())
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err("Not supported on this platform".into())
        }
    }

    pub fn cancel(&self) {
        #[cfg(target_os = "macos")]
        self.session.cancel();
    }
}

impl Drop for Login {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// The CLI command that signs in to `name` for `provider`.
fn login_args(provider: &str, name: &str) -> Result<Vec<String>, String> {
    if name.trim().is_empty() || name.chars().any(char::is_control) {
        return Err("Invalid MCP server name".into());
    }
    let action = match provider {
        "claude" | "codex" | "cursor" => "login",
        "opencode" => "auth",
        _ => return Err("This provider has no MCP sign-in command".into()),
    };
    Ok(vec!["mcp".into(), action.into(), name.into()])
}

/// Starts signing in to the MCP server `name` configured for `provider`,
/// with the CLI working in `cwd` (project and local servers depend on it).
pub fn start(cwd: &str, provider: &str, name: &str) -> Result<Login, String> {
    let args = login_args(provider, name)?;
    let binary = super::resolve_mcp_binary(provider, None)?;
    let cwd = super::expand_home(cwd);
    #[cfg(target_os = "macos")]
    {
        let (sender, events) = async_channel::unbounded();
        let session = pty::Session::start(&binary, &args, &cwd, sender)?;
        Ok(Login { events, session })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (binary, args, cwd);
        Err(format!(
            "Run `{provider} mcp login {name}` in a terminal to sign in"
        ))
    }
}

/// Removes terminal control sequences (CSI, OSC such as hyperlinks, and
/// two-byte escapes) and carriage returns, keeping the printed text.
pub(crate) fn plain_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    // Parameters and intermediates, then one final byte.
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    // Ends at BEL or ESC \.
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            if chars.peek() == Some(&'\\') {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' | '\u{7}' | '\u{4}' => {}
            c => out.push(c),
        }
    }
    out
}

/// The first web address in `text` that is not the CLI's own callback.
pub(crate) fn authorization_url(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '>')
        .filter(|word| word.starts_with("https://") || word.starts_with("http://"))
        .map(|word| word.trim_end_matches(['.', ',', ')', ']']))
        .find(|url| {
            let host = url.split("://").nth(1).unwrap_or_default();
            !(host.starts_with("localhost") || host.starts_with("127.0.0.1"))
        })
        .map(str::to_owned)
}

/// What to tell the user when the CLI failed: its last meaningful lines.
pub(crate) fn failure(text: &str, code: Option<i32>) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("http")
                && !line.starts_with("Waiting for authorization")
                && !line.starts_with("Or paste the redirect URL")
                && !line.starts_with("If the browser didn't open")
                && !line.starts_with("Visit this URL")
                && !line.starts_with("Starting authentication")
        })
        .collect();
    let tail = lines[lines.len().saturating_sub(3)..].join(" ");
    if !tail.is_empty() {
        tail.chars().take(400).collect()
    } else {
        match code {
            Some(code) => format!("Sign-in failed (exit code {code})"),
            None => "Sign-in was stopped".into(),
        }
    }
}

#[cfg(target_os = "macos")]
mod pty {
    use super::{LoginEvent, LIMIT};
    use std::ffi::OsString;
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::fd::AsFd;
    use std::path::Path;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    };
    use std::time::Instant;

    pub(super) struct Session {
        pid: u32,
        input: Mutex<Option<File>>,
        done: AtomicBool,
        cancelled: AtomicBool,
    }

    impl Session {
        pub(super) fn start(
            binary: &Path,
            args: &[String],
            cwd: &Path,
            events: async_channel::Sender<LoginEvent>,
        ) -> Result<Arc<Self>, String> {
            // Wide enough that the CLI never wraps the authorization URL.
            let size = libc::winsize {
                ws_row: 40,
                ws_col: 2000,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            let (master, slave) = crate::process::pty::openpty(&size).map_err(|e| e.to_string())?;
            let mut env: Vec<(OsString, OsString)> = std::env::vars_os()
                .filter(|(key, _)| {
                    !matches!(
                        key.to_str(),
                        Some("PATH" | "TERM" | "NO_COLOR" | "CLAUDECODE" | "BROWSER")
                    )
                })
                .collect();
            env.push(("PATH".into(), crate::scm::shell::gui_search_path().into()));
            env.push(("TERM".into(), "xterm-256color".into()));
            env.push(("NO_COLOR".into(), "1".into()));
            if std::env::var_os("HOME").is_none() {
                if let Some(home) = crate::scm::shell::dirs_home() {
                    env.push(("HOME".into(), home.into()));
                }
            }
            if std::env::var_os("LANG").is_none() && std::env::var_os("LC_ALL").is_none() {
                env.push(("LANG".into(), "en_US.UTF-8".into()));
            }
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            let pid = crate::process::pty::spawn(
                slave.as_fd(),
                binary.as_os_str(),
                &args,
                &env,
                Some(cwd),
            )
            .map_err(|e| format!("Cannot start {}: {e}", binary.display()))?;
            // Only the child keeps the user side, so the read below ends
            // when the child (and anything it left behind) is gone.
            drop(slave);
            let registration = crate::process::register(pid);
            let reader = File::from(master);
            let writer = reader.try_clone().map_err(|e| e.to_string())?;
            let session = Arc::new(Self {
                pid,
                input: Mutex::new(Some(writer)),
                done: AtomicBool::new(false),
                cancelled: AtomicBool::new(false),
            });
            let watched = session.clone();
            std::thread::spawn(move || {
                let started = Instant::now();
                while !watched.done.load(Ordering::SeqCst) {
                    if started.elapsed() >= LIMIT {
                        watched.cancel();
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
            });
            let owner = session.clone();
            std::thread::spawn(move || {
                let text = read_all(reader, &events);
                let code = wait(pid);
                drop(registration);
                owner.done.store(true, Ordering::SeqCst);
                owner.input.lock().unwrap_or_else(|e| e.into_inner()).take();
                let result = if owner.cancelled.load(Ordering::SeqCst) {
                    Err("Sign-in was cancelled".into())
                } else if code == Some(0) {
                    Ok(())
                } else {
                    Err(super::failure(&text, code))
                };
                let _ = events.send_blocking(LoginEvent::Finished(result));
            });
            Ok(session)
        }

        pub(super) fn write(&self, bytes: &[u8]) -> Result<(), String> {
            let mut input = self.input.lock().unwrap_or_else(|e| e.into_inner());
            let file = input.as_mut().ok_or("Sign-in has already finished")?;
            file.write_all(bytes).map_err(|e| e.to_string())
        }

        pub(super) fn cancel(&self) {
            if self.done.load(Ordering::SeqCst) || self.cancelled.swap(true, Ordering::SeqCst) {
                return;
            }
            let pid = self.pid as libc::pid_t;
            // The CLI leads its own session, so its group holds anything it
            // started (`open` returns at once; node helpers would not).
            // SAFETY: signalling our own child's process group.
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
                libc::kill(pid, libc::SIGTERM);
            }
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(3));
                // SAFETY: as above; harmless if the group is gone.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            });
        }
    }

    /// Reads the terminal until the child closes it, reporting the URL and
    /// the paste prompt once each. Returns the plain text it printed.
    fn read_all(mut reader: File, events: &async_channel::Sender<LoginEvent>) -> String {
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut url_sent = false;
        let mut prompt_sent = false;
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => raw.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                // EIO once the user side is closed.
                Err(_) => break,
            }
            if raw.len() > 256 * 1024 {
                raw.drain(..raw.len() - 128 * 1024);
            }
            let text = super::plain_text(&String::from_utf8_lossy(&raw));
            if !url_sent {
                // A URL is complete once a line break follows it.
                if let Some(url) = text
                    .rfind('\n')
                    .and_then(|end| super::authorization_url(&text[..end]))
                {
                    url_sent = true;
                    let _ = events.send_blocking(LoginEvent::Url(url));
                }
            }
            if !prompt_sent && text.to_lowercase().contains("paste the redirect url") {
                prompt_sent = true;
                let _ = events.send_blocking(LoginEvent::AwaitingRedirect);
            }
        }
        drop(reader);
        super::plain_text(&String::from_utf8_lossy(&raw))
    }

    /// The child's exit code; `None` when a signal ended it.
    fn wait(pid: u32) -> Option<i32> {
        let mut status = 0;
        // SAFETY: our own child, reaped once.
        let reaped = unsafe { libc::waitpid(pid as libc::pid_t, &mut status, 0) };
        if reaped <= 0 || !libc::WIFEXITED(status) {
            return None;
        }
        Some(libc::WEXITSTATUS(status))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_terminal_sequences_and_finds_the_authorization_url() {
        let raw = "\u{4}Starting authentication for \"sentry\"…\r\nIf the browser didn't open, visit:\r\n  \u{1b}]8;;https://mcp.sentry.dev/oauth/authorize?a=1&redirect_uri=http%3A%2F%2Flocalhost%3A3118%2Fcallback\u{7}https://mcp.sentry.dev/oauth/authorize?a=1&redirect_uri=http%3A%2F%2Flocalhost%3A3118%2Fcallback\u{1b}]8;;\u{7}\r\n\r\nWaiting for authorization… (^C to cancel)\r\n\u{1b}[1G\u{1b}[0JOr paste the redirect URL here: \u{1b}[33G";
        let text = plain_text(raw);
        assert!(!text.contains('\u{1b}'));
        assert!(text.contains("Or paste the redirect URL here:"));
        assert_eq!(
            authorization_url(&text).as_deref(),
            Some("https://mcp.sentry.dev/oauth/authorize?a=1&redirect_uri=http%3A%2F%2Flocalhost%3A3118%2Fcallback")
        );
    }

    #[test]
    fn skips_the_local_callback_address() {
        assert_eq!(
            authorization_url(
                "Listening on http://localhost:3118/callback\nOpen https://example.com/auth."
            ),
            Some("https://example.com/auth".into())
        );
        assert_eq!(authorization_url("nothing here"), None);
    }

    #[test]
    fn failure_keeps_the_cli_reason_without_progress_lines() {
        let text = "Starting authentication for \"x\"…\nVisit this URL to authorize:\n  https://a.example/b\nWaiting for authorization… (^C to cancel)\nError: invalid_grant\n";
        assert_eq!(failure(text, Some(1)), "Error: invalid_grant");
        assert_eq!(failure("", Some(2)), "Sign-in failed (exit code 2)");
        assert_eq!(failure("", None), "Sign-in was stopped");
    }

    /// A stand-in CLI on a real PTY: it needs a terminal, prints the URL,
    /// takes the pasted redirect and exits with the code it was given.
    #[cfg(target_os = "macos")]
    fn fake_login(script: &str) -> (Vec<LoginEvent>, Login) {
        let (sender, events) = async_channel::unbounded();
        let session = pty::Session::start(
            std::path::Path::new("/bin/sh"),
            &["-c".into(), script.into()],
            &std::env::temp_dir(),
            sender,
        )
        .unwrap();
        let login = Login { events, session };
        let mut seen = Vec::new();
        futures_executor::block_on(async {
            while let Some(event) = login.next().await {
                let finished = matches!(event, LoginEvent::Finished(_));
                if event == LoginEvent::AwaitingRedirect {
                    login
                        .submit_redirect("http://localhost:3118/callback?code=x")
                        .unwrap();
                }
                seen.push(event);
                if finished {
                    break;
                }
            }
        });
        (seen, login)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn signs_in_on_a_terminal_and_types_the_redirect() {
        let (events, _) = fake_login(
            "[ -t 0 ] || exit 9; printf 'Visit:\\r\\n  https://auth.example/authorize?x=1\\r\\nOr paste the redirect URL here: '; read line; case \"$line\" in *code=x*) echo ok; exit 0;; esac; exit 3",
        );
        assert_eq!(
            events,
            vec![
                LoginEvent::Url("https://auth.example/authorize?x=1".into()),
                LoginEvent::AwaitingRedirect,
                LoginEvent::Finished(Ok(())),
            ]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reports_the_cli_failure_and_cancels() {
        let (events, _) = fake_login("echo 'Error: server refused'; exit 1");
        assert_eq!(
            events.last(),
            Some(&LoginEvent::Finished(Err("Error: server refused".into())))
        );
        let (sender, receiver) = async_channel::unbounded();
        let session = pty::Session::start(
            std::path::Path::new("/bin/sh"),
            &["-c".into(), "sleep 30".into()],
            &std::env::temp_dir(),
            sender,
        )
        .unwrap();
        let login = Login {
            events: receiver,
            session,
        };
        login.cancel();
        let last = futures_executor::block_on(login.next());
        assert_eq!(
            last,
            Some(LoginEvent::Finished(Err("Sign-in was cancelled".into())))
        );
    }

    #[test]
    fn rejects_unknown_providers_and_bad_names() {
        assert!(login_args("claude_desktop", "x").is_err());
        assert!(login_args("claude", " ").is_err());
        assert_eq!(
            login_args("claude", "plugin:stripe:stripe").unwrap(),
            vec!["mcp", "login", "plugin:stripe:stripe"]
        );
        assert_eq!(login_args("opencode", "x").unwrap()[1], "auth");
    }
}
