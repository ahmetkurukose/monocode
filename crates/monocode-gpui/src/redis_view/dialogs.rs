//! The view's dialogs: forms that write (new key, rename, TTL, edit a
//! value, add or edit an entry, publish), confirmations before deleting
//! (on a production source, the name has to be typed), and the value
//! preview.

use super::*;
use monocode_core::db::redis::browse::Entry;

#[derive(Clone)]
pub(super) enum FormAction {
    NewKey {
        kind: String,
    },
    Rename {
        raw: Vec<u8>,
    },
    Ttl {
        raw: Vec<u8>,
    },
    SetString {
        raw: Vec<u8>,
    },
    JsonSet {
        raw: Vec<u8>,
    },
    HashSet {
        raw: Vec<u8>,
        field: Option<Vec<u8>>,
    },
    ListPush {
        raw: Vec<u8>,
        head: bool,
    },
    ListSet {
        raw: Vec<u8>,
        index: String,
        /// The value read: the item is changed only while it still holds it.
        old: Vec<u8>,
    },
    SetAdd {
        raw: Vec<u8>,
    },
    ZAdd {
        raw: Vec<u8>,
        member: Option<Vec<u8>>,
    },
    StreamAdd {
        raw: Vec<u8>,
    },
    Publish,
    BulkTtl {
        target: core::bulk::Target,
    },
    SaveGroup {
        index: Option<usize>,
    },
}

pub(super) struct Form {
    title: String,
    hint: String,
    fields: Vec<(&'static str, Entity<Input>, bool)>,
    action: FormAction,
    _subscriptions: Vec<Subscription>,
}

pub(super) enum ConfirmAction {
    DeleteKey {
        raw: Vec<u8>,
    },
    DeleteEntry {
        kind: String,
        raw: Vec<u8>,
        entry: Entry,
    },
    ResetSlowlog,
    KillClient {
        id: String,
    },
    Cli {
        line: String,
    },
    Bulk {
        target: core::bulk::Target,
        action: core::bulk::Action,
    },
}

pub(super) struct Confirm {
    title: String,
    body: String,
    /// On a production source: what has to be typed to go ahead.
    expect: Option<String>,
    input: Entity<Input>,
    button: &'static str,
    action: ConfirmAction,
    focus: bool,
}

/// Arguments from text.
fn a(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

impl RedisView {
    pub(super) fn close_dialogs(&mut self) -> bool {
        let open = self.form.is_some() || self.confirm.is_some() || self.menu.is_some();
        self.form = None;
        self.confirm = None;
        self.menu = None;
        open
    }

    /// What async work left for a draw with a window: focusing a dialog.
    pub(super) fn dialogs_deferred(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(confirm) = self.confirm.as_mut()
            && std::mem::take(&mut confirm.focus)
        {
            window.focus(&confirm.input.focus_handle(cx), cx);
        }
    }

    pub(super) fn open_form(
        &mut self,
        title: String,
        hint: String,
        fields: Vec<(&'static str, String, bool)>,
        action: FormAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut inputs = Vec::new();
        let mut subscriptions = Vec::new();
        for (label, text, multiline) in fields {
            let input = if multiline {
                cx.new(Input::editor)
            } else {
                cx.new(|cx| {
                    let mut input = Input::field(label, label, content(0.35), cx);
                    input.set_font_size(13.);
                    input
                })
            };
            input.update(cx, |input, cx| input.set_text(text, cx));
            if !multiline {
                subscriptions.push(cx.subscribe(&input, |this, _, _: &input::Submitted, cx| {
                    this.submit_form(cx)
                }));
            }
            inputs.push((label, input, multiline));
        }
        if let Some((_, first, _)) = inputs.first() {
            window.focus(&first.focus_handle(cx), cx);
        }
        self.form = Some(Form {
            title,
            hint,
            fields: inputs,
            action,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    pub(super) fn open_confirm(
        &mut self,
        title: String,
        body: String,
        expect: Option<String>,
        button: &'static str,
        action: ConfirmAction,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            let mut input = Input::field("Confirmation", "Type it here", content(0.35), cx);
            input.set_font_size(13.);
            input
        });
        cx.subscribe(&input, |this, _, _: &input::Submitted, cx| {
            this.confirmed(cx)
        })
        .detach();
        self.confirm = Some(Confirm {
            title,
            body,
            focus: expect.is_some(),
            expect,
            input,
            button,
            action,
        });
        cx.notify();
    }

    // ---- asking ----

    pub(super) fn ask_new_key(&mut self, kind: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut fields: Vec<(&'static str, String, bool)> = vec![("Key", String::new(), false)];
        match kind {
            "string" => fields.push(("Value", String::new(), true)),
            "hash" => {
                fields.push(("Field", String::new(), false));
                fields.push(("Value", String::new(), true));
            }
            "list" => fields.push(("First item", String::new(), true)),
            "set" => fields.push(("First member", String::new(), false)),
            "zset" => {
                fields.push(("First member", String::new(), false));
                fields.push(("Score", "0".into(), false));
            }
            "stream" => fields.push(("Fields (one field=value per line)", String::new(), true)),
            _ => fields.push(("JSON", "{}".into(), true)),
        }
        fields.push(("TTL in seconds (empty: none)", String::new(), false));
        let label = kind_named(kind).map_or(kind, |k| k.label);
        self.open_form(
            format!("New {label} in {}", core::db_name(self.db)),
            "An existing key of that name is left alone.".into(),
            fields,
            FormAction::NewKey { kind: kind.into() },
            window,
            cx,
        );
    }

    pub(super) fn ask_rename(
        &mut self,
        info: &KeyInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_form(
            format!("Rename {}", info.name),
            "An existing key of the new name is not overwritten (RENAMENX).".into(),
            vec![("New name", info.name.clone(), false)],
            FormAction::Rename {
                raw: info.raw.clone(),
            },
            window,
            cx,
        );
    }

    pub(super) fn ask_ttl(&mut self, info: &KeyInfo, window: &mut Window, cx: &mut Context<Self>) {
        let current = if info.ttl_ms >= 0 {
            ((info.ttl_ms + 999) / 1000).to_string()
        } else {
            String::new()
        };
        self.open_form(
            format!("TTL of {}", info.name),
            "Seconds until the key expires; empty keeps it forever (PERSIST).".into(),
            vec![("Seconds", current, false)],
            FormAction::Ttl {
                raw: info.raw.clone(),
            },
            window,
            cx,
        );
    }

    pub(super) fn ask_delete_key(
        &mut self,
        info: &KeyInfo,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let expect = self.production().then(|| info.name.clone());
        self.open_confirm(
            format!("Delete {}?", info.name),
            format!(
                "The key is removed from {} for good (UNLINK).",
                core::db_name(self.db)
            ),
            expect,
            "Delete",
            ConfirmAction::DeleteKey {
                raw: info.raw.clone(),
            },
            cx,
        );
    }

    pub(super) fn ask_add_entry(
        &mut self,
        kind: &str,
        raw: &[u8],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = raw.to_vec();
        let (title, fields, action): (&str, Vec<(&'static str, String, bool)>, FormAction) =
            match kind {
                "hash" => (
                    "Add a field",
                    vec![
                        ("Field", String::new(), false),
                        ("Value", String::new(), true),
                    ],
                    FormAction::HashSet { raw, field: None },
                ),
                "list" => (
                    "Add to the end",
                    vec![("Value", String::new(), true)],
                    FormAction::ListPush { raw, head: false },
                ),
                "set" => (
                    "Add a member",
                    vec![("Member", String::new(), false)],
                    FormAction::SetAdd { raw },
                ),
                "zset" => (
                    "Add a member",
                    vec![
                        ("Member", String::new(), false),
                        ("Score", "0".into(), false),
                    ],
                    FormAction::ZAdd { raw, member: None },
                ),
                _ => (
                    "Add an entry",
                    vec![("Fields (one field=value per line)", String::new(), true)],
                    FormAction::StreamAdd { raw },
                ),
            };
        self.open_form(title.into(), String::new(), fields, action, window, cx);
    }

    pub(super) fn ask_edit_entry(
        &mut self,
        kind: &str,
        raw: &[u8],
        entry: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = |bytes: &[u8]| std::str::from_utf8(bytes).map(str::to_owned);
        let raw = raw.to_vec();
        match kind {
            "hash" | "list" => {
                let Ok(value) = text(&entry.value) else {
                    self.say(
                        "This value is not text (binary or pickled); it is not edited here.",
                        true,
                    );
                    return;
                };
                let field = core::key_text(&entry.field);
                let action = if kind == "hash" {
                    FormAction::HashSet {
                        raw,
                        field: Some(entry.field.clone()),
                    }
                } else {
                    FormAction::ListSet {
                        raw,
                        index: field.clone(),
                        old: entry.value.clone(),
                    }
                };
                self.open_form(
                    if kind == "hash" {
                        format!("Edit field {field}")
                    } else {
                        format!("Edit item {field}")
                    },
                    String::new(),
                    vec![("Value", value, true)],
                    action,
                    window,
                    cx,
                );
            }
            "zset" => {
                let member = core::key_text(&entry.field);
                self.open_form(
                    format!("Score of {member}"),
                    String::new(),
                    vec![(
                        "Score",
                        entry.score.map(|s| s.to_string()).unwrap_or_default(),
                        false,
                    )],
                    FormAction::ZAdd {
                        raw,
                        member: Some(entry.field.clone()),
                    },
                    window,
                    cx,
                );
            }
            _ => {}
        }
    }

    pub(super) fn ask_delete_entry(
        &mut self,
        kind: &str,
        raw: &[u8],
        entry: &Entry,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let what = match kind {
            "hash" => format!("field {}", core::key_text(&entry.field)),
            "list" => format!("item {}", core::key_text(&entry.field)),
            "stream" => format!("entry {}", core::key_text(&entry.field)),
            _ => format!("member {}", core::key_text(&entry.field)),
        };
        self.open_confirm(
            format!("Delete the {what}?"),
            "It is removed from the key for good.".into(),
            None,
            "Delete",
            ConfirmAction::DeleteEntry {
                kind: kind.into(),
                raw: raw.to_vec(),
                entry: entry.clone(),
            },
            cx,
        );
    }

    pub(super) fn ask_reset_slowlog(&mut self, cx: &mut Context<Self>) {
        self.open_confirm(
            "Clear the slow log?".into(),
            "SLOWLOG RESET removes every entry on the server.".into(),
            None,
            "Clear",
            ConfirmAction::ResetSlowlog,
            cx,
        );
    }

    pub(super) fn ask_kill_client(&mut self, id: String, addr: String, cx: &mut Context<Self>) {
        let expect = self.production().then(|| addr.clone());
        self.open_confirm(
            format!("Disconnect {addr}?"),
            "CLIENT KILL closes that client's connection; it may reconnect.".into(),
            expect,
            "Disconnect",
            ConfirmAction::KillClient { id },
            cx,
        );
    }

    pub(super) fn ask_cli(&mut self, line: String, reason: &str, cx: &mut Context<Self>) {
        let name = line
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        let expect = self.production().then(|| name.clone());
        self.open_confirm(
            format!("Run {name}?"),
            reason.to_owned(),
            expect,
            "Run",
            ConfirmAction::Cli { line },
            cx,
        );
    }

    // ---- doing ----

    /// Runs `commands` in order on the selected database (stopping at the
    /// first error) and then `then` with the last reply.
    pub(super) fn run_commands(
        &mut self,
        commands: Vec<Vec<Vec<u8>>>,
        must_not_exist: Option<Vec<u8>>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, core::RedisValue, &mut Context<Self>) + 'static,
    ) {
        let Some(conn) = self.redis() else {
            self.say("Connect to the server first", true);
            return;
        };
        let db = self.db;
        let work = async move {
            let redis = conn.redis().expect("a Redis connection");
            if let Some(key) = must_not_exist {
                let exists = redis.command(db, &[a("EXISTS"), key]).await?;
                if !matches!(exists, core::RedisValue::Int(0)) {
                    return Err(DbError::plain("A key of that name already exists"));
                }
            }
            let mut last = core::RedisValue::Nil;
            for args in commands {
                last = redis.command(db, &args).await?;
            }
            Ok(last)
        };
        self.spawn(cx, work, move |this, out, cx| match out {
            Ok(value) => {
                this.form = None;
                then(this, value, cx);
            }
            Err(error) => this.say(error.message, true),
        })
        .detach();
    }

    pub(super) fn submit_form(&mut self, cx: &mut Context<Self>) {
        // The form stays open until the server accepts what it says.
        let Some(form) = self.form.as_ref() else {
            return;
        };
        let values: Vec<String> = form
            .fields
            .iter()
            .map(|(_, input, _)| input.read(cx).content.to_string())
            .collect();
        let action = form.action.clone();
        let v = |i: usize| values.get(i).cloned().unwrap_or_default();
        let ttl_of = |text: &str| -> Result<Option<u64>, String> {
            let text = text.trim();
            if text.is_empty() {
                return Ok(None);
            }
            text.parse::<u64>()
                .ok()
                .filter(|n| *n > 0)
                .map(Some)
                .ok_or_else(|| "The TTL is a number of seconds above 0".to_owned())
        };
        let reopen = |this: &mut Self, _: core::RedisValue, cx: &mut Context<Self>| {
            this.say("Saved", false);
            this.reload_key(cx);
        };
        let fail = |this: &mut Self, why: &str, cx: &mut Context<Self>| {
            this.say(why.to_owned(), true);
            cx.notify();
        };
        match &action {
            FormAction::NewKey { kind } => {
                let key = v(0).trim().to_owned();
                if key.is_empty() {
                    return fail(self, "Give the key a name", cx);
                }
                let raw = key.clone().into_bytes();
                let last = values.len() - 1;
                let ttl = match ttl_of(&v(last)) {
                    Ok(ttl) => ttl,
                    Err(why) => return fail(self, &why, cx),
                };
                let mut commands = match kind.as_str() {
                    // NX: a key made meanwhile is not overwritten either;
                    // the TTL goes with it, so it never lands on that key.
                    "string" => {
                        let mut args = vec![a("SET"), raw.clone(), a(&v(1)), a("NX")];
                        if let Some(seconds) = ttl {
                            args.extend([a("EX"), a(&seconds.to_string())]);
                        }
                        vec![args]
                    }
                    "hash" => vec![vec![a("HSET"), raw.clone(), a(&v(1)), a(&v(2))]],
                    "list" => vec![vec![a("RPUSH"), raw.clone(), a(&v(1))]],
                    "set" => vec![vec![a("SADD"), raw.clone(), a(&v(1))]],
                    "zset" => {
                        if v(2).trim().parse::<f64>().is_err() {
                            return fail(self, "The score is a number", cx);
                        }
                        vec![vec![a("ZADD"), raw.clone(), a(v(2).trim()), a(&v(1))]]
                    }
                    "stream" => match stream_fields(&v(1)) {
                        Some(fields) => {
                            let mut args = vec![a("XADD"), raw.clone(), a("*")];
                            args.extend(fields);
                            vec![args]
                        }
                        None => return fail(self, "Write one field=value per line", cx),
                    },
                    _ => {
                        if serde_json::from_str::<serde_json::Value>(&v(1)).is_err() {
                            return fail(self, "That is not valid JSON", cx);
                        }
                        vec![vec![a("JSON.SET"), raw.clone(), a("$"), a(&v(1))]]
                    }
                };
                if let Some(seconds) = ttl.filter(|_| kind != "string") {
                    commands.push(vec![a("EXPIRE"), raw.clone(), a(&seconds.to_string())]);
                }
                let kind = kind.clone();
                self.run_commands(commands, Some(raw.clone()), cx, move |this, value, cx| {
                    if kind == "string" && matches!(value, core::RedisValue::Nil) {
                        this.say("A key of that name already exists", true);
                        return;
                    }
                    this.say(format!("Created {key}"), false);
                    let info = KeyInfo {
                        raw: raw.clone(),
                        name: key.clone(),
                        kind,
                        ttl_ms: ttl.map_or(-1, |s| s as i64 * 1000),
                    };
                    this.browser.keys.retain(|k| k.raw != info.raw);
                    this.browser.keys.push(info.clone());
                    let separator = this.separator();
                    this.browser.rebuild(&separator);
                    this.open_key_info(&info, cx);
                    this.refresh_dbs(cx);
                });
            }
            FormAction::Rename { raw } => {
                // Text left as it was names the key itself, spaces and all.
                if core::key_from_text(&v(0), raw) == *raw {
                    return;
                }
                let to = core::key_from_text(v(0).trim(), raw);
                if to.is_empty() || to == *raw {
                    return;
                }
                let name = core::key_text(&to);
                let from = raw.clone();
                self.run_commands(
                    vec![vec![a("RENAMENX"), from.clone(), to.clone()]],
                    None,
                    cx,
                    move |this, value, cx| {
                        if matches!(value, core::RedisValue::Int(0)) {
                            this.say(
                                "A key of that name already exists; nothing was renamed",
                                true,
                            );
                            return;
                        }
                        if let Some(k) = this.browser.keys.iter_mut().find(|k| k.raw == from) {
                            k.raw = to.clone();
                            k.name = name.clone();
                        }
                        let separator = this.separator();
                        this.browser.rebuild(&separator);
                        if let Some(detail) = this.browser.detail.as_mut().filter(|d| d.raw == from)
                        {
                            detail.raw = to.clone();
                            detail.name = name.clone();
                        }
                        this.say("Renamed", false);
                        this.reload_key(cx);
                    },
                );
            }
            FormAction::Ttl { raw } => {
                let args = match ttl_of(&v(0)) {
                    Ok(None) => vec![a("PERSIST"), raw.clone()],
                    Ok(Some(seconds)) => vec![a("EXPIRE"), raw.clone(), a(&seconds.to_string())],
                    Err(why) => return fail(self, &why, cx),
                };
                self.run_commands(vec![args], None, cx, reopen);
            }
            FormAction::SetString { raw } => {
                let args = vec![a("SET"), raw.clone(), a(&v(0)), a("KEEPTTL")];
                self.run_commands(vec![args], None, cx, reopen);
            }
            FormAction::JsonSet { raw } => {
                if serde_json::from_str::<serde_json::Value>(&v(0)).is_err() {
                    return fail(self, "That is not valid JSON", cx);
                }
                let args = vec![a("JSON.SET"), raw.clone(), a("$"), a(&v(0))];
                self.run_commands(vec![args], None, cx, reopen);
            }
            FormAction::HashSet { raw, field } => {
                let (field, value) = match field {
                    Some(field) => (field.clone(), v(0)),
                    None => (a(v(0).trim()), v(1)),
                };
                if field.is_empty() {
                    return fail(self, "Give the field a name", cx);
                }
                self.run_commands(
                    vec![vec![a("HSET"), raw.clone(), field, a(&value)]],
                    None,
                    cx,
                    reopen,
                );
            }
            FormAction::ListPush { raw, head } => {
                let command = if *head { "LPUSH" } else { "RPUSH" };
                self.run_commands(
                    vec![vec![a(command), raw.clone(), a(&v(0))]],
                    None,
                    cx,
                    reopen,
                );
            }
            FormAction::ListSet { raw, index, old } => {
                // LSET only while the item still holds what was read: the
                // list may have shifted since the page was loaded.
                const SET_IF_SAME: &str = "if redis.call('LINDEX', KEYS[1], ARGV[1]) == ARGV[2] then \
                     return redis.call('LSET', KEYS[1], ARGV[1], ARGV[3]) \
                     else return redis.error_reply('The item changed since it was read; reload the key') end";
                self.run_commands(
                    vec![vec![
                        a("EVAL"),
                        a(SET_IF_SAME),
                        a("1"),
                        raw.clone(),
                        a(index),
                        old.clone(),
                        a(&v(0)),
                    ]],
                    None,
                    cx,
                    reopen,
                );
            }
            FormAction::SetAdd { raw } => {
                if v(0).is_empty() {
                    return fail(self, "Write the member", cx);
                }
                self.run_commands(
                    vec![vec![a("SADD"), raw.clone(), a(&v(0))]],
                    None,
                    cx,
                    reopen,
                );
            }
            FormAction::ZAdd { raw, member } => {
                let (member, score) = match member {
                    Some(member) => (member.clone(), v(0)),
                    None => (a(&v(0)), v(1)),
                };
                if score.trim().parse::<f64>().is_err() {
                    return fail(self, "The score is a number", cx);
                }
                self.run_commands(
                    vec![vec![a("ZADD"), raw.clone(), a(score.trim()), member]],
                    None,
                    cx,
                    reopen,
                );
            }
            FormAction::StreamAdd { raw } => match stream_fields(&v(0)) {
                Some(fields) => {
                    let mut args = vec![a("XADD"), raw.clone(), a("*")];
                    args.extend(fields);
                    self.run_commands(vec![args], None, cx, reopen);
                }
                None => fail(self, "Write one field=value per line", cx),
            },
            FormAction::BulkTtl { target } => match ttl_of(&v(0)) {
                Ok(Some(seconds)) => {
                    self.form = None;
                    self.confirm_bulk(target.clone(), core::bulk::Action::Expire(seconds), cx);
                }
                Ok(None) => fail(self, "Write how many seconds the keys should live", cx),
                Err(why) => fail(self, &why, cx),
            },
            FormAction::SaveGroup { index } => {
                let (name, pattern, kind) = (
                    v(0).trim().to_owned(),
                    v(1).trim().to_owned(),
                    v(2).trim().to_owned(),
                );
                if name.is_empty() || pattern.is_empty() {
                    return fail(self, "A group needs a name and a pattern", cx);
                }
                if !kind.is_empty() && kind_named(&kind).is_none() {
                    return fail(
                        self,
                        "The type is one of string, hash, list, set, zset, stream, ReJSON-RL",
                        cx,
                    );
                }
                self.save_group(
                    *index,
                    monocode_core::db::KeyGroup {
                        name,
                        pattern,
                        kind,
                    },
                    cx,
                );
            }
            FormAction::Publish => {
                let (channel, message) = (v(0), v(1));
                if channel.trim().is_empty() {
                    return fail(self, "Name the channel", cx);
                }
                self.run_commands(
                    vec![vec![a("PUBLISH"), a(channel.trim()), a(&message)]],
                    None,
                    cx,
                    |this, value, _| {
                        let n = match value {
                            core::RedisValue::Int(n) => n,
                            _ => 0,
                        };
                        this.say(format!("Published to {n} subscribers"), false);
                    },
                );
            }
        }
        cx.notify();
    }

    fn confirmed(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.confirm.take() else {
            return;
        };
        if let Some(expect) = &confirm.expect
            && confirm.input.read(cx).content.trim() != expect.as_str()
        {
            self.say(format!("Type {expect} to go ahead"), true);
            self.confirm = Some(confirm);
            cx.notify();
            return;
        }
        match confirm.action {
            ConfirmAction::DeleteKey { raw } => {
                self.run_commands(
                    vec![vec![a("UNLINK"), raw.clone()]],
                    None,
                    cx,
                    move |this, _, cx| {
                        this.forget_key(&raw);
                        if this.browser.detail.as_ref().is_some_and(|d| d.raw == raw) {
                            this.browser.detail = None;
                        }
                        this.say("Key deleted", false);
                        this.refresh_dbs(cx);
                    },
                );
            }
            ConfirmAction::DeleteEntry { kind, raw, entry } => {
                let commands = match kind.as_str() {
                    "hash" => vec![vec![a("HDEL"), raw.clone(), entry.field.clone()]],
                    "set" => vec![vec![a("SREM"), raw.clone(), entry.field.clone()]],
                    "zset" => vec![vec![a("ZREM"), raw.clone(), entry.field.clone()]],
                    "stream" => vec![vec![a("XDEL"), raw.clone(), entry.field.clone()]],
                    // A list item is removed by its value, not its position,
                    // which shifts as the list is pushed and popped.
                    _ => vec![vec![a("LREM"), raw.clone(), a("1"), entry.value.clone()]],
                };
                self.run_commands(commands, None, cx, |this, _, cx| {
                    this.say("Deleted", false);
                    this.reload_key(cx);
                });
            }
            ConfirmAction::ResetSlowlog => {
                self.run_commands(
                    vec![vec![a("SLOWLOG"), a("RESET")]],
                    None,
                    cx,
                    |this, _, cx| {
                        this.load_slowlog(cx);
                    },
                );
            }
            ConfirmAction::KillClient { id } => {
                self.run_commands(
                    vec![vec![a("CLIENT"), a("KILL"), a("ID"), a(&id)]],
                    None,
                    cx,
                    |this, _, cx| this.load_clients(cx),
                );
            }
            ConfirmAction::Cli { line } => self.run_cli_line(line, cx),
            ConfirmAction::Bulk { target, action } => self.run_bulk(target, action, cx),
        }
        cx.notify();
    }

    // ---- drawing ----

    pub(super) fn form_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let form = self.form.as_ref()?;
        let card = modal::card().w(px(560.)).child(
            modal::card_body()
                .gap(px(10.))
                .child(modal::title(form.title.clone()))
                .children(form.fields.iter().map(|(label, input, multiline)| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.5))
                                .child(*label),
                        )
                        .child(
                            div()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(content(0.12))
                                .bg(content(0.04))
                                .px_2()
                                .py(px(6.))
                                .when(*multiline, |d| d.h(px(200.)))
                                .child(input.clone()),
                        )
                }))
                .when(!form.hint.is_empty(), |d| {
                    d.child(modal::body(form.hint.clone()))
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            crate::project_settings::button("redis-form-cancel", "Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.form = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            modal::primary_button("redis-form-ok", "Save")
                                .on_click(cx.listener(|this, _, _, cx| this.submit_form(cx))),
                        ),
                ),
        );
        Some(
            modal::overlay("redis-form", card, {
                let weak = cx.weak_entity();
                move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.form = None;
                        cx.notify();
                    });
                }
            })
            .into_any_element(),
        )
    }

    pub(super) fn confirm_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let confirm = self.confirm.as_ref()?;
        let card = modal::card().w(px(440.)).child(
            modal::card_body()
                .gap(px(10.))
                .child(modal::title(confirm.title.clone()))
                .child(modal::body(confirm.body.clone()))
                .when_some(confirm.expect.clone(), |d, expect| {
                    d.child(modal::body(format!(
                        "This is a production server. Type {expect} to confirm."
                    )))
                    .child(
                        div()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(0xf87171))
                            .bg(content(0.04))
                            .px_2()
                            .py(px(6.))
                            .child(confirm.input.clone()),
                    )
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            crate::project_settings::button("redis-confirm-cancel", "Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            modal::danger_button("redis-confirm-ok", confirm.button)
                                .on_click(cx.listener(|this, _, _, cx| this.confirmed(cx))),
                        ),
                ),
        );
        Some(
            modal::overlay("redis-confirm", card, {
                let weak = cx.weak_entity();
                move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.confirm = None;
                        cx.notify();
                    });
                }
            })
            .into_any_element(),
        )
    }

    pub(super) fn preview_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (title, text) = self.preview.clone()?;
        const CAP: usize = 200_000;
        let shown: String = text.chars().take(CAP).collect();
        let card = modal::card().w(px(760.)).child(
            modal::card_body()
                .gap(px(10.))
                .child(modal::title(title))
                .child(
                    div()
                        .id("redis-preview-text")
                        .max_h(px(440.))
                        .overflow_y_scroll()
                        .rounded(px(6.))
                        .bg(content(0.05))
                        .p(px(10.))
                        .font_family("monospace")
                        .text_size(px(12.))
                        .child(SharedString::from(shown)),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            crate::project_settings::button("redis-preview-copy", "Copy").on_click(
                                cx.listener(move |_, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                                }),
                            ),
                        )
                        .child(
                            modal::primary_button("redis-preview-close", "Close").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.preview = None;
                                    cx.notify();
                                }),
                            ),
                        ),
                ),
        );
        Some(
            modal::overlay("redis-preview", card, {
                let weak = cx.weak_entity();
                move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.preview = None;
                        cx.notify();
                    });
                }
            })
            .into_any_element(),
        )
    }
}

/// `field=value` lines as `XADD` arguments; `None` when a line has no `=`
/// or there are none.
pub(super) fn stream_fields(text: &str) -> Option<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (field, value) = line.split_once('=')?;
        out.push(field.trim().as_bytes().to_vec());
        out.push(value.trim().as_bytes().to_vec());
    }
    (!out.is_empty()).then_some(out)
}
