//! Claude Code's Remote Control: a conversation's Claude process is reached
//! from claude.ai and the Claude phone app. The process is asked over its
//! control channel (`remote_control`, as `/rc` does in a terminal), stays
//! parked without expiring, and its output is watched while it is parked so a
//! turn started from the phone can be followed here.
use super::*;
use std::collections::VecDeque;
use std::sync::OnceLock;

/// A process's Remote Control session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteSession {
    /// The page on claude.ai, which the phone app opens too.
    pub url: String,
    /// Names the session to a process that replaces this one.
    pub id: String,
}

/// What happens to a conversation's Remote Control. It is told apart from a
/// turn's events: most of it happens while no turn of the app's own runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteEvent {
    /// A process of the conversation opened its session.
    Opened { owner: i64, session: RemoteSession },
    /// The process turned Remote Control off, as asked.
    Off { owner: i64 },
    /// Claude Code would not start Remote Control.
    Failed { owner: i64, error: String },
    /// Somebody started a turn over Remote Control. `prompt` is what they
    /// wrote, when the process said.
    Turn { owner: i64, prompt: Option<String> },
    /// The process that held the session is gone.
    Ended { owner: i64 },
}

type Listener = Box<dyn Fn(RemoteEvent) + Send + Sync>;
static LISTENER: OnceLock<Listener> = OnceLock::new();

/// The app's ear for [`RemoteEvent`]s. Set once, at startup; called from
/// worker threads.
pub fn listen(listener: impl Fn(RemoteEvent) + Send + Sync + 'static) {
    let _ = LISTENER.set(Box::new(listener));
}

pub(super) fn announce(event: RemoteEvent) {
    if let Some(listener) = LISTENER.get() {
        listener(event);
    }
}

/// The process holding each conversation's session, by pid.
fn live_sessions() -> &'static Mutex<HashMap<i64, u32>> {
    static LIVE: OnceLock<Mutex<HashMap<i64, u32>>> = OnceLock::new();
    LIVE.get_or_init(Default::default)
}

/// Whether a process of this conversation holds a Remote Control session now.
pub fn live(owner: i64) -> bool {
    live_sessions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&owner)
}

pub(super) fn opened(owner: i64, pid: u32) {
    live_sessions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(owner, pid);
}

/// Record and tell what a turn's event says of the process's session.
pub(super) fn note(event: &Event, pid: u32, holder: &mut Option<i64>) {
    let Some(owner) = process::owner() else {
        return;
    };
    match event {
        Event::RemoteControl(Some(session)) => {
            opened(owner, pid);
            *holder = Some(owner);
            announce(RemoteEvent::Opened {
                owner,
                session: session.clone(),
            });
        }
        Event::RemoteControl(None) => {
            *holder = None;
            closed(owner, pid, false);
            announce(RemoteEvent::Off { owner });
        }
        Event::RemoteControlFailed(error) => announce(RemoteEvent::Failed {
            owner,
            error: error.clone(),
        }),
        _ => {}
    }
}

/// The process is going or turned Remote Control off. Says so only when it
/// still was the conversation's holder: its replacement may be up already.
pub(super) fn closed(owner: i64, pid: u32, tell: bool) {
    let mut live = live_sessions().lock().unwrap_or_else(|e| e.into_inner());
    if live.get(&owner) != Some(&pid) {
        return;
    }
    live.remove(&owner);
    drop(live);
    if tell {
        announce(RemoteEvent::Ended { owner });
    }
}

const ON: &str = "native-rc-on";
const OFF: &str = "native-rc-off";

/// What a person wrote, from a `user` frame; `None` for tool results and the
/// CLI's own notes.
fn prompt_text(v: &Value) -> Option<String> {
    if v["type"] != "user"
        || !v["parent_tool_use_id"].is_null()
        || v["isSynthetic"] == true
        || v["isMeta"] == true
    {
        return None;
    }
    let content = &v["message"]["content"];
    let text = match content.as_str() {
        Some(text) => text.to_owned(),
        None => {
            let blocks = content.as_array()?;
            if blocks.iter().any(|block| block["type"] == "tool_result") {
                return None;
            }
            blocks
                .iter()
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        }
    };
    let text = text.trim();
    // Hooks' and commands' output comes back as tagged notes.
    (!text.is_empty() && !text.starts_with('<')).then(|| text.to_owned())
}

/// Whether a frame belongs to a turn, as against the chatter of an idle
/// process (its bridge state, command list and hooks).
fn of_turn(v: &Value) -> bool {
    match v["type"].as_str() {
        Some("assistant" | "stream_event") => true,
        Some("user") => true,
        Some("control_request") => v["request"]["subtype"] == "can_use_tool",
        Some("result") => claude_turn_result(v),
        _ => false,
    }
}

/// What a parked process wrote since its last turn of the app's.
#[derive(Default)]
pub(super) struct Backlog {
    pub lines: VecDeque<Vec<u8>>,
    /// A turn nobody here follows yet, and what its starter wrote.
    turn: Option<Option<String>>,
    announced: Option<Instant>,
}

impl Backlog {
    /// Lines beyond this are a turn nobody came to follow.
    const LIMIT: usize = 50_000;

    pub(super) fn push(&mut self, line: Vec<u8>) {
        if let Ok(v) = serde_json::from_slice::<Value>(&line) {
            if of_turn(&v) && self.turn.is_none() {
                self.turn = Some(None);
            }
            if let (Some(prompt @ None), Some(text)) = (&mut self.turn, prompt_text(&v)) {
                *prompt = Some(text);
            }
            if trace() {
                eprintln!(
                    "remote-control idle frame type={} subtype={} origin={} replay={}",
                    v["type"], v["subtype"], v["origin"], v["isReplay"]
                );
            }
        }
        self.lines.push_back(line);
        if self.lines.len() > Self::LIMIT {
            self.lines.drain(..Self::LIMIT / 2);
        }
    }

    /// The turn to tell the app about, now and every few seconds until it
    /// comes to follow it.
    pub(super) fn due(&mut self) -> Option<Option<String>> {
        let turn = self.turn.clone()?;
        if self
            .announced
            .is_some_and(|at| at.elapsed() < Duration::from_secs(8))
        {
            return None;
        }
        self.announced = Some(Instant::now());
        Some(turn)
    }

    /// For a turn of the app's own: what is left of a Remote Control turn
    /// that ended unseen must not end the new one.
    pub(super) fn settled(mut self) -> VecDeque<Vec<u8>> {
        let last_result = self.lines.iter().rposition(|line| {
            serde_json::from_slice::<Value>(line).is_ok_and(|v| claude_turn_result(&v))
        });
        if let Some(at) = last_result {
            self.lines.drain(..=at);
        }
        self.lines
    }
}

fn trace() -> bool {
    std::env::var_os("MONOCODE_NATIVE_TRACE").is_some()
}

impl Protocol {
    fn remote_turn(&self) -> crate::agent::RemoteTurn {
        self.request.settings.remote_turn
    }

    /// A turn that only follows or configures the process writes no prompt.
    pub(super) fn remote_skips_prompt(&self) -> bool {
        self.request.kind == Kind::Claude && self.remote_turn() != crate::agent::RemoteTurn::None
    }

    /// Bring the process's Remote Control in line with what the conversation
    /// asks, once the process answers.
    pub(super) fn remote_sync(&mut self, stdin: &mut impl Write) -> Result<Vec<Event>, String> {
        if self.request.kind != Kind::Claude
            || !self.claude_prompt_sent
            || self.remote_pending.is_some()
            || self.probe
            || self.command_probe
            || self.request.settings.text_only
        {
            return Ok(Vec::new());
        }
        match (&self.request.settings.remote_control, &self.remote) {
            (Some(wish), None) => {
                let mut request = json!({"subtype":"remote_control","enabled":true,
                    "name":wish.name,"keep_session_on_exit":true});
                if let Some(id) = &wish.reattach {
                    request["reattach_session_id"] = json!(id);
                }
                write_json(
                    stdin,
                    json!({"type":"control_request","request_id":ON,"request":request}),
                )?;
                self.remote_pending = Some(ON);
            }
            (None, Some(_)) => {
                write_json(
                    stdin,
                    json!({"type":"control_request","request_id":OFF,
                        "request":{"subtype":"remote_control","enabled":false}}),
                )?;
                self.remote_pending = Some(OFF);
            }
            _ => {
                if self.remote_turn() == crate::agent::RemoteTurn::Sync && !self.done {
                    self.done = true;
                    return Ok(vec![Event::RemoteControl(self.remote.clone()), Event::Done]);
                }
            }
        }
        Ok(Vec::new())
    }

    /// The process's answer to [`Self::remote_sync`], or `None` for any other
    /// frame.
    pub(super) fn remote_response(&mut self, v: &Value) -> Option<Vec<Event>> {
        if v["type"] != "control_response" {
            return None;
        }
        let response = &v["response"];
        let id = response["request_id"].as_str()?;
        if id != ON && id != OFF {
            return None;
        }
        self.remote_pending = None;
        let failed = response["subtype"] == "error";
        if id == OFF {
            // A process that could not turn it off is not asked again.
            self.remote = None;
            return Some(vec![Event::RemoteControl(None)]);
        }
        if failed {
            let reattached = self
                .request
                .settings
                .remote_control
                .as_mut()
                .and_then(|wish| wish.reattach.take());
            if reattached.is_some() {
                // The earlier session is gone: ask again for a new one.
                return Some(Vec::new());
            }
            self.request.settings.remote_control = None;
            let error = response["error"]
                .as_str()
                .unwrap_or("Claude Code could not start Remote Control")
                .to_owned();
            return Some(vec![Event::RemoteControlFailed(error)]);
        }
        let session = RemoteSession {
            url: response["response"]["session_url"]
                .as_str()
                .unwrap_or_default()
                .into(),
            id: response["response"]["bridge_session_id"]
                .as_str()
                .unwrap_or_default()
                .into(),
        };
        self.remote = Some(session.clone());
        Some(vec![Event::RemoteControl(Some(session))])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{RemoteControl, RemoteTurn};

    fn claude(wish: Option<RemoteControl>, turn: RemoteTurn) -> Protocol {
        let mut protocol = Protocol::new(Request {
            kind: Kind::Claude,
            binary: "unused".into(),
            cwd: "/tmp".into(),
            prompt: "Hello".into(),
            provider_id: Some("session".into()),
            model: None,
            settings: Settings {
                remote_control: wish,
                remote_turn: turn,
                ..Default::default()
            },
        });
        protocol.claude_prompt_sent = true;
        protocol
    }
    fn written(out: &[u8]) -> Vec<Value> {
        out.split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect()
    }
    fn wish(reattach: Option<&str>) -> Option<RemoteControl> {
        Some(RemoteControl {
            name: "Fix login".into(),
            reattach: reattach.map(str::to_owned),
        })
    }
    fn opened(id: &str) -> Value {
        json!({"type":"control_response","response":{"subtype":"success","request_id":id,
            "response":{"session_url":"https://claude.ai/code/session_1","bridge_session_id":"cse_1"}}})
    }

    #[test]
    fn a_wish_is_asked_once_and_its_answer_becomes_the_session() {
        let mut p = claude(wish(Some("cse_0")), RemoteTurn::None);
        let mut out = Vec::new();
        assert!(p.remote_sync(&mut out).unwrap().is_empty());
        assert!(p.remote_sync(&mut out).unwrap().is_empty());
        let asked = written(&out);
        assert_eq!(asked.len(), 1, "one request while its answer is awaited");
        assert_eq!(asked[0]["request"]["subtype"], "remote_control");
        assert_eq!(asked[0]["request"]["enabled"], true);
        assert_eq!(asked[0]["request"]["name"], "Fix login");
        assert_eq!(asked[0]["request"]["reattach_session_id"], "cse_0");
        let events = p.remote_response(&opened(ON)).unwrap();
        let session = RemoteSession {
            url: "https://claude.ai/code/session_1".into(),
            id: "cse_1".into(),
        };
        assert_eq!(events, vec![Event::RemoteControl(Some(session.clone()))]);
        assert_eq!(p.remote, Some(session));
        out.clear();
        assert!(p.remote_sync(&mut out).unwrap().is_empty());
        assert!(out.is_empty(), "a process in line is left alone");
    }

    #[test]
    fn a_sync_turn_ends_when_the_process_is_in_line_and_writes_no_prompt() {
        let mut p = claude(wish(None), RemoteTurn::Sync);
        assert!(p.remote_skips_prompt());
        let mut out = Vec::new();
        assert!(p.remote_sync(&mut out).unwrap().is_empty());
        assert!(!p.done);
        p.remote_response(&opened(ON)).unwrap();
        let events = p.remote_sync(&mut out).unwrap();
        assert_eq!(events.last(), Some(&Event::Done));
        assert!(matches!(events[0], Event::RemoteControl(Some(_))));
        assert!(p.done);
    }

    #[test]
    fn a_lost_session_is_asked_for_anew_and_a_refusal_drops_the_wish() {
        let refused = json!({"type":"control_response","response":{"subtype":"error",
            "request_id":ON,"error":"Remote Control is disabled by your organization"}});
        let mut p = claude(wish(Some("cse_gone")), RemoteTurn::None);
        let mut out = Vec::new();
        p.remote_sync(&mut out).unwrap();
        assert_eq!(p.remote_response(&refused), Some(Vec::new()));
        out.clear();
        p.remote_sync(&mut out).unwrap();
        assert!(written(&out)[0]["request"]["reattach_session_id"].is_null());
        assert_eq!(
            p.remote_response(&refused),
            Some(vec![Event::RemoteControlFailed(
                "Remote Control is disabled by your organization".into()
            )])
        );
        out.clear();
        p.remote_sync(&mut out).unwrap();
        assert!(out.is_empty(), "a refused wish is not asked again");
    }

    #[test]
    fn turning_it_off_asks_the_process_and_forgets_the_session() {
        let mut p = claude(None, RemoteTurn::Sync);
        p.remote = Some(RemoteSession::default());
        let mut out = Vec::new();
        p.remote_sync(&mut out).unwrap();
        assert_eq!(written(&out)[0]["request"]["enabled"], false);
        let answer =
            json!({"type":"control_response","response":{"subtype":"success","request_id":OFF}});
        assert_eq!(
            p.remote_response(&answer),
            Some(vec![Event::RemoteControl(None)])
        );
        assert_eq!(
            p.remote_sync(&mut out).unwrap(),
            vec![Event::RemoteControl(None), Event::Done]
        );
        let other = json!({"type":"control_response","response":{"request_id":"native-init"}});
        assert_eq!(p.remote_response(&other), None);
    }

    #[test]
    fn an_idle_process_s_chatter_is_no_turn_but_a_phone_s_message_is() {
        let line = |v: Value| serde_json::to_vec(&v).unwrap();
        let mut backlog = Backlog::default();
        backlog.push(line(
            json!({"type":"system","subtype":"bridge_state","state":"connected"}),
        ));
        backlog.push(line(
            json!({"type":"system","subtype":"commands_changed","commands":[]}),
        ));
        assert_eq!(backlog.due(), None);
        backlog.push(line(
            json!({"type":"stream_event","event":{"type":"message_start"}}),
        ));
        backlog.push(line(
            json!({"type":"user","isReplay":true,"parent_tool_use_id":null,
            "message":{"role":"user","content":[{"type":"text","text":"Run the tests"}]}}),
        ));
        assert_eq!(backlog.due(), Some(Some("Run the tests".into())));
        assert_eq!(backlog.due(), None, "told once, then only after a while");
        assert_eq!(backlog.lines.len(), 4, "the follower reads every line");
    }

    #[test]
    fn a_turn_that_ended_unseen_is_dropped_before_the_app_s_own_turn() {
        let line = |v: Value| serde_json::to_vec(&v).unwrap();
        let mut backlog = Backlog::default();
        backlog.push(line(json!({"type":"assistant","message":{"content":[]}})));
        backlog.push(line(
            json!({"type":"result","subtype":"success","num_turns":1}),
        ));
        backlog.push(line(
            json!({"type":"system","subtype":"bridge_state","state":"ready"}),
        ));
        let left = backlog.settled();
        assert_eq!(left.len(), 1);
        assert!(String::from_utf8_lossy(&left[0]).contains("bridge_state"));
    }

    #[test]
    fn tool_results_and_notes_are_not_somebody_s_message() {
        assert_eq!(
            prompt_text(&json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"t","content":"ok"}]}})),
            None
        );
        assert_eq!(
            prompt_text(&json!({"type":"user","message":{"content":
                "<local-command-stdout>done</local-command-stdout>"}})),
            None
        );
        assert_eq!(
            prompt_text(&json!({"type":"user","isSynthetic":true,"message":{"content":"x"}})),
            None
        );
        assert_eq!(
            prompt_text(&json!({"type":"user","message":{"content":" Ship it "}})),
            Some("Ship it".into())
        );
    }

    /// Against the installed Claude Code and the signed-in account: opens a
    /// Remote Control session, which costs no tokens, and closes it again.
    /// `cargo test -p monocode-core real_claude_remote_control -- --ignored`
    #[test]
    #[ignore = "needs Claude Code signed in to claude.ai"]
    fn real_claude_remote_control_opens_survives_parking_and_closes() {
        let Some(binary) = resolve(Kind::Claude) else {
            panic!("Claude Code is not installed");
        };
        let dir = tempfile::tempdir().unwrap();
        configure_idle_agents(0);
        let owner = 9_100_000 + i64::from(std::process::id());
        let run_sync = |wish: Option<RemoteControl>, provider_id: Option<String>| {
            let mut events = Vec::new();
            let request = Request {
                kind: Kind::Claude,
                binary: binary.clone(),
                cwd: dir.path().into(),
                prompt: String::new(),
                provider_id,
                model: None,
                settings: Settings {
                    remote_control: wish,
                    remote_turn: RemoteTurn::Sync,
                    ..Default::default()
                },
            };
            process::owned_by(owner, || {
                run(request, Arc::new(AtomicBool::new(false)), |batch| {
                    events.extend(batch);
                    Ok(())
                })
            })
            .unwrap();
            events
        };
        let events = run_sync(
            Some(RemoteControl {
                name: "monocode test".into(),
                reattach: None,
            }),
            None,
        );
        let id = events
            .iter()
            .find_map(|event| match event {
                Event::SessionId(id) => Some(id.clone()),
                _ => None,
            })
            .expect("a new Claude session has an id");
        let session = events
            .iter()
            .find_map(|event| match event {
                Event::RemoteControl(session) => session.clone(),
                _ => None,
            })
            .expect("Remote Control opened");
        assert!(
            session.url.starts_with("https://claude.ai/code/"),
            "{session:?}"
        );
        assert!(live(owner));
        // Idle agents are off, yet the reachable process is kept.
        thread::sleep(Duration::from_secs(3));
        assert!(live(owner), "the parked process holds the session");
        let events = run_sync(None, Some(id));
        assert!(events.contains(&Event::RemoteControl(None)), "{events:?}");
        assert!(!live(owner));
    }

    #[test]
    fn only_the_holder_s_end_is_told() {
        opened_for_test(9_000_001, 10);
        closed(9_000_001, 11, false);
        assert!(
            live(9_000_001),
            "a replaced process does not end its successor's"
        );
        closed(9_000_001, 10, false);
        assert!(!live(9_000_001));
    }
    fn opened_for_test(owner: i64, pid: u32) {
        super::opened(owner, pid);
    }
}
