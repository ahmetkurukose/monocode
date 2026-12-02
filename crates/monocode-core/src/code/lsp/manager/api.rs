//! The manager's public face: the calls the editor and the agents' tools
//! make. What happens behind them is in the parent module.
use super::*;
use crate::code::lsp::position::{Encoding, LineIndex, Span};
use crate::code::lsp::types::{CodeAction, RenameTarget, WorkspaceEdit};

/// Which servers a file gets are running, by registry id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Coverage {
    pub running: Vec<String>,
    pub absent: Vec<String>,
}

/// An open that is closed again when this goes out of scope, however the
/// question in between ended.
struct Held<'a> {
    manager: &'a Manager,
    path: &'a Path,
    open: bool,
}

impl<'a> Held<'a> {
    fn new(manager: &'a Manager, path: &'a Path, open: bool) -> Self {
        Self {
            manager,
            path,
            open,
        }
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if self.open {
            self.manager.close(self.path);
        }
    }
}

fn read_from_disk(path: &Path) -> Result<String, LspError> {
    std::fs::read_to_string(path)
        .map_err(|error| LspError::Io(format!("{} could not be read: {error}", path.display())))
}

/// The language servers of the whole app. Cheap to clone; every clone is the
/// same manager. Dropping the last one kills every server.
#[derive(Clone)]
pub struct Manager {
    pub(super) shared: Arc<Shared>,
}

impl Manager {
    /// A manager over the built-in registry that starts real processes and
    /// checks for idle servers by itself.
    pub fn new(options: ManagerOptions) -> Self {
        let manager = Self::with_parts(
            options,
            Registry::builtin(),
            Arc::new(ProcessLauncher),
            Arc::new(Instant::now),
        );
        let weak = Arc::downgrade(&manager.shared);
        let period = (manager.shared.options.idle_period / 4)
            .clamp(Duration::from_secs(1), Duration::from_secs(30));
        let _ = std::thread::Builder::new()
            .name("lsp-idle".into())
            .spawn(move || loop {
                std::thread::sleep(period);
                match weak.upgrade() {
                    Some(shared) => shared.sweep(),
                    None => break,
                }
            });
        manager
    }

    /// A manager from its parts, for tests and unusual setups. Nothing calls
    /// `sweep` for it: the owner does.
    pub fn with_parts(
        options: ManagerOptions,
        registry: Registry,
        launcher: Arc<dyn Launcher>,
        clock: Clock,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                options,
                registry,
                launcher,
                clock,
                state: Mutex::new(State::default()),
                changed: Condvar::new(),
                handshaking: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Events from now on. Each subscriber gets every event; drop the
    /// receiver to unsubscribe.
    pub fn subscribe(&self) -> async_channel::Receiver<LspEvent> {
        let (sender, receiver) = async_channel::unbounded();
        self.shared.state().subscribers.push(sender);
        receiver
    }

    /// Opens `path` with `text` as its content, starting its servers if they
    /// are not running. A file of no known language is ignored. Opening a
    /// document that is already open only counts the extra opener; the text
    /// stays what the last `change` made it. Every `open` needs its `close`.
    pub fn open(&self, path: &Path, text: &str, context: &DocumentContext) {
        let _ = self.open_with(path, || Ok(text.to_owned()), context, true);
    }

    /// Opens or joins a document as one step under the manager's lock, so
    /// that what is joined cannot be closed between the look and the open.
    /// `read` gives the text and is only called when the document is not
    /// open yet. With `start` false no server is started: the document gets
    /// the servers that are already starting or running, and when there are
    /// none it is not opened at all. Returns how many servers it has.
    fn open_with(
        &self,
        path: &Path,
        read: impl FnOnce() -> Result<String, LspError>,
        context: &DocumentContext,
        start: bool,
    ) -> Result<usize, LspError> {
        let Some(language) = Language::of(path) else {
            return Ok(0);
        };
        let canonical = std::fs::canonicalize(path).ok().filter(|real| real != path);
        let shared = &self.shared;
        let now = (shared.clock)();
        let mut state = shared.state();
        if state.documents.contains_key(path) {
            let specs = shared.specs_for(&state, language, context);
            if let Some(document) = state.documents.get_mut(path) {
                document.opens += 1;
            }
            if let (true, Some(specs)) = (start, specs) {
                shared.top_up(&mut state, path, &specs, context, now);
            }
            return Ok(state
                .documents
                .get(path)
                .map_or(0, |document| document.servers.len()));
        }
        // A project switched off gets no servers, and no document.
        let Some(specs) = shared.specs_for(&state, language, context) else {
            return Ok(0);
        };
        let text = read()?;
        let mut servers = Vec::new();
        for spec in &specs {
            let Some(id) = shared.attach(&mut state, path, spec, context, now, start) else {
                continue;
            };
            if !servers.contains(&id) {
                servers.push(id);
            }
        }
        if !start && servers.is_empty() {
            return Ok(0);
        }
        let version = state.versions.remove(path).map_or(1, |last| last + 1);
        let document = Document {
            text: Arc::from(text),
            version,
            language,
            servers,
            opens: 1,
            canonical,
        };
        for id in &document.servers {
            let Some(entry) = state.entries.get_mut(id) else {
                continue;
            };
            entry.documents.insert(path.to_path_buf());
            entry.idle_since = None;
            entry.last_used = now;
            if let Some(client) = entry.running().cloned() {
                let ticket = send_open(&client, path, &document);
                entry.synced.insert(path.to_path_buf(), ticket);
                if client.pull_diagnostics().is_some() {
                    shared.pull(entry, *id, &[path.to_path_buf()]);
                }
            }
        }
        let attached = document.servers.len();
        state.documents.insert(path.to_path_buf(), document);
        state.reached.remove(path);
        Ok(attached)
    }

    /// Replaces the document's text. Servers are told with a new version and
    /// their diagnostics follow as events.
    pub fn change(&self, path: &Path, text: &str) {
        let shared = &self.shared;
        let now = (shared.clock)();
        let mut state = shared.state();
        let State {
            entries, documents, ..
        } = &mut *state;
        let Some(document) = documents.get_mut(path) else {
            return;
        };
        if &*document.text == text {
            return;
        }
        let before = std::mem::replace(&mut document.text, Arc::from(text));
        document.version += 1;
        let servers = document.servers.clone();
        // The one stretch that differs, placed once per position encoding.
        let mut ranged: Vec<(Encoding, Value)> = Vec::new();
        let mut down = Vec::new();
        for id in &servers {
            let Some(entry) = entries.get_mut(id) else {
                continue;
            };
            entry.last_used = now;
            let Some(client) = entry.running().cloned() else {
                down.push(*id);
                continue;
            };
            let kind = client.sync_kind();
            if kind != 0 {
                let change = match kind {
                    2 => {
                        let encoding = client.encoding();
                        match ranged.iter().find(|(known, _)| *known == encoding) {
                            Some((_, change)) => change.clone(),
                            None => {
                                let change = changed_range(&before, text, encoding);
                                ranged.push((encoding, change.clone()));
                                change
                            }
                        }
                    }
                    _ => json!({ "text": text }),
                };
                let ticket = client.notify(
                    "textDocument/didChange",
                    json!({
                        "textDocument": { "uri": path_to_uri(path), "version": document.version },
                        "contentChanges": [change],
                    }),
                );
                entry.synced.insert(path.to_path_buf(), ticket);
            }
            let pull = client.pull_diagnostics();
            // What is being worked out for the text before is of no use,
            // and holds up what is asked about this one.
            let stale = entry.pulling.take_if(|(pulled, _)| {
                pulled == path || pull.as_ref().is_some_and(|pull| pull.inter_file)
            });
            if let Some((_, cancel)) = stale {
                cancel.cancel();
            }
            match pull {
                Some(pull) if pull.inter_file => shared.pull_all(entry, *id),
                Some(_) => shared.pull(entry, *id, &[path.to_path_buf()]),
                None => {}
            }
        }
        for id in down {
            shared.revive(&mut state, id);
        }
    }

    /// Gives up one `open`. When it was the last, servers are told, the
    /// document's diagnostics go, and a server left with no document starts
    /// its idle period.
    pub fn close(&self, path: &Path) {
        let shared = &self.shared;
        let now = (shared.clock)();
        let mut state = shared.state();
        let Some(document) = state.documents.get_mut(path) else {
            return;
        };
        document.opens = document.opens.saturating_sub(1);
        if document.opens > 0 {
            return;
        }
        let Some(closed) = state.documents.remove(path) else {
            return;
        };
        if state.versions.len() >= VERSIONS_KEPT {
            state.versions.clear();
        }
        state.versions.insert(path.to_path_buf(), closed.version);
        let servers = closed.servers;
        for id in servers {
            let Some(entry) = state.entries.get_mut(&id) else {
                continue;
            };
            entry.documents.remove(path);
            entry.reported.remove(path);
            entry.synced.remove(path);
            if let Some(client) = entry.running() {
                client.notify(
                    "textDocument/didClose",
                    json!({ "textDocument": { "uri": path_to_uri(path) } }),
                );
                // basedpyright drops a file it first met as an open document
                // when that is closed, and its uses then go missing from find
                // references. Told the file exists, it tracks it again.
                if path.is_file() {
                    client.notify(
                        "workspace/didChangeWatchedFiles",
                        json!({ "changes": [{ "uri": path_to_uri(path), "type": 1 }] }),
                    );
                }
            }
            let unused = entry.documents.is_empty();
            let live = entry.live();
            if unused && live {
                entry.idle_since = Some(now);
            }
            state.drop_diagnostics(path, id);
            if unused && !live {
                state.forget(id);
            }
        }
        shared.enforce_cap(&mut state, None);
    }

    pub fn is_open(&self, path: &Path) -> bool {
        self.shared.state().documents.contains_key(path)
    }

    /// Everything every server currently says about `path`, in document
    /// order, each tagged with the server it came from. Never waits.
    pub fn diagnostics(&self, path: &Path) -> Vec<Diagnostic> {
        self.shared.state().merged(path)
    }

    /// The diagnostics of an open document once every server serving it has
    /// reported on its current text, or what there is when `timeout` passes.
    /// Blocks for up to `timeout`.
    pub fn diagnostics_settled(
        &self,
        path: &Path,
        timeout: Duration,
    ) -> Result<Vec<Diagnostic>, LspError> {
        let shared = &self.shared;
        let deadline = Instant::now() + timeout;
        let mut state = shared.state();
        loop {
            let document = state.documents.get(path).ok_or(LspError::NotOpen)?;
            let settled = document.servers.iter().all(|id| {
                state.entries.get(id).is_none_or(|entry| match entry.phase {
                    Phase::Starting => false,
                    Phase::Running => entry
                        .reported
                        .get(path)
                        .is_some_and(|version| *version >= document.version),
                    _ => true,
                })
            });
            let left = deadline.saturating_duration_since(Instant::now());
            if settled || left.is_zero() {
                return Ok(state.merged(path));
            }
            state = shared
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    fn locations(
        &self,
        path: &Path,
        offset: usize,
        provider: &str,
        method: &str,
        extra: Option<(&str, Value)>,
        cancel: &CancelToken,
    ) -> Result<Vec<Location>, LspError> {
        let target = self.shared.target(path, provider)?;
        let found = self.shared.ask(
            path,
            &target,
            method,
            |converter| {
                let mut params = json!({
                    "textDocument": { "uri": target.uri },
                    "position": converter.position(path, offset),
                });
                if let Some((name, value)) = extra {
                    params[name] = value;
                }
                params
            },
            cancel,
            protocol::locations,
        )?;
        self.shared.remember_reached(target.id, &found);
        Ok(found)
    }

    /// Where the symbol at byte `offset` of `path` is defined. Blocks.
    pub fn definition(
        &self,
        path: &Path,
        offset: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<Location>, LspError> {
        self.locations(
            path,
            offset,
            "definitionProvider",
            "textDocument/definition",
            None,
            cancel,
        )
    }

    /// Where the type of the symbol at byte `offset` of `path` is defined.
    /// Blocks.
    pub fn type_definition(
        &self,
        path: &Path,
        offset: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<Location>, LspError> {
        self.locations(
            path,
            offset,
            "typeDefinitionProvider",
            "textDocument/typeDefinition",
            None,
            cancel,
        )
    }

    /// What implements the interface, trait or abstract member at byte
    /// `offset` of `path`. Blocks.
    pub fn implementation(
        &self,
        path: &Path,
        offset: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<Location>, LspError> {
        self.locations(
            path,
            offset,
            "implementationProvider",
            "textDocument/implementation",
            None,
            cancel,
        )
    }

    /// Where the symbol at byte `offset` of `path` is declared, as opposed
    /// to defined (a header, an import, a forward declaration). Blocks.
    pub fn declaration(
        &self,
        path: &Path,
        offset: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<Location>, LspError> {
        self.locations(
            path,
            offset,
            "declarationProvider",
            "textDocument/declaration",
            None,
            cancel,
        )
    }

    /// Every use of the symbol at byte `offset` of `path`. Blocks.
    pub fn references(
        &self,
        path: &Path,
        offset: usize,
        include_declaration: bool,
        cancel: &CancelToken,
    ) -> Result<Vec<Location>, LspError> {
        self.locations(
            path,
            offset,
            "referencesProvider",
            "textDocument/references",
            Some((
                "context",
                json!({ "includeDeclaration": include_declaration }),
            )),
            cancel,
        )
    }

    /// What a rename of the symbol at byte `offset` would replace, or `None`
    /// when there is nothing to rename there. A server that cannot say
    /// leaves the range to the caller. Blocks.
    pub fn prepare_rename(
        &self,
        path: &Path,
        offset: usize,
        cancel: &CancelToken,
    ) -> Result<Option<RenameTarget>, LspError> {
        let target = self.shared.target(path, "renameProvider")?;
        let prepares = target.client.capabilities()["renameProvider"]["prepareProvider"]
            .as_bool()
            .unwrap_or(false);
        if !prepares {
            return Ok(Some(RenameTarget {
                range: None,
                placeholder: None,
            }));
        }
        self.shared.ask(
            path,
            &target,
            "textDocument/prepareRename",
            |converter| {
                json!({
                    "textDocument": { "uri": target.uri },
                    "position": converter.position(path, offset),
                })
            },
            cancel,
            |converter, result| protocol::rename_target(converter, path, result),
        )
    }

    /// The edits, across the project, that rename the symbol at byte
    /// `offset` of `path` to `new_name`. Nothing is applied. Blocks.
    pub fn rename(
        &self,
        path: &Path,
        offset: usize,
        new_name: &str,
        cancel: &CancelToken,
    ) -> Result<WorkspaceEdit, LspError> {
        let target = self.shared.target(path, "renameProvider")?;
        self.shared.ask(
            path,
            &target,
            "textDocument/rename",
            |converter| {
                json!({
                    "textDocument": { "uri": target.uri },
                    "position": converter.position(path, offset),
                    "newName": new_name,
                })
            },
            cancel,
            protocol::workspace_edit,
        )
    }

    /// What the servers offer to do over bytes `range` of `path`: fixes for
    /// the diagnostics there, refactorings and source actions. Every server
    /// of the file that has them is asked, linters too, and is given its own
    /// diagnostics that touch the range. With `only` (a kind such as
    /// `refactor.extract`) just the actions of that kind or one under it
    /// come back, whether or not the server heeds the request. Blocks.
    pub fn code_actions(
        &self,
        path: &Path,
        range: std::ops::Range<usize>,
        only: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<Vec<CodeAction>, LspError> {
        let mut targets = self.shared.targets(path, "codeActionProvider");
        if targets.is_empty() {
            // Waits for a server that is starting, or says why there is none.
            targets.push(self.shared.target(path, "codeActionProvider")?);
        }
        let diagnostics = self.shared.state().merged(path);
        let mut found = Vec::new();
        let mut failure = None;
        for target in targets {
            let text = &target.text;
            let index = LineIndex::new(text);
            let (start, end) = (range.start.min(text.len()), range.end.min(text.len()));
            let span = Span {
                start: index.point_at(text, start),
                end: index.point_at(text, end),
            };
            let context: Vec<Value> = diagnostics
                .iter()
                .filter(|diagnostic| {
                    diagnostic.server == target.name
                        && diagnostic.range.start <= span.end
                        && span.start <= diagnostic.range.end
                })
                .map(|diagnostic| diagnostic.raw.clone())
                .collect();
            let asked = self.shared.ask(
                path,
                &target,
                "textDocument/codeAction",
                |converter| {
                    let mut context = json!({ "diagnostics": context, "triggerKind": 1 });
                    if let Some(kind) = only {
                        context["only"] = json!([kind]);
                    }
                    json!({
                        "textDocument": { "uri": target.uri },
                        "range": {
                            "start": converter.position(path, start),
                            "end": converter.position(path, end),
                        },
                        "context": context,
                    })
                },
                cancel,
                |converter, result| protocol::code_actions(converter, result, target.id),
            );
            match asked {
                Ok(actions) => found.extend(actions.into_iter().filter(|action| {
                    only.is_none_or(|only| {
                        action.kind.as_deref().is_some_and(|kind| {
                            kind == only
                                || kind
                                    .strip_prefix(only)
                                    .is_some_and(|rest| rest.starts_with('.'))
                        })
                    })
                })),
                Err(LspError::Cancelled) => return Err(LspError::Cancelled),
                Err(error) => failure = Some(error),
            }
        }
        match failure {
            Some(error) if found.is_empty() => Err(error),
            _ => Ok(found),
        }
    }

    /// `action` with its edit filled in: as it is when it has one, else as
    /// the server that offered it resolves it. Blocks.
    pub fn resolve_code_action(
        &self,
        path: &Path,
        action: &CodeAction,
        cancel: &CancelToken,
    ) -> Result<CodeAction, LspError> {
        // A bare `Command` is not a code action and is not resolved.
        if action.edit.is_some() || action.raw.get("command").is_some_and(Value::is_string) {
            return Ok(action.clone());
        }
        let target = self
            .shared
            .targets(path, "codeActionProvider")
            .into_iter()
            .find(|target| target.id == action.server)
            .ok_or(LspError::Closed)?;
        let resolves = target.client.capabilities()["codeActionProvider"]["resolveProvider"]
            .as_bool()
            .unwrap_or(false);
        if !resolves {
            return Ok(action.clone());
        }
        self.shared.ask(
            path,
            &target,
            "codeAction/resolve",
            |_| action.raw.clone(),
            cancel,
            |converter, result| {
                protocol::code_actions(converter, &json!([result]), target.id)
                    .pop()
                    .unwrap_or_else(|| action.clone())
            },
        )
    }

    /// Runs the command of `action` on the server that offered it and
    /// returns the changes the server asked for while it ran, nothing
    /// applied. An action with an edit of its own runs its command once
    /// that edit is applied and the document's new text is with the
    /// manager, as the server counts on it. Rounds of edits come back in
    /// order, each counted on the text the ones before it left. Blocks.
    pub fn run_code_action_command(
        &self,
        path: &Path,
        action: &CodeAction,
        cancel: &CancelToken,
    ) -> Result<WorkspaceEdit, LspError> {
        // A bare `Command` is the action itself; a `CodeAction` holds one.
        let command = match action.raw.get("command") {
            Some(Value::String(_)) => action.raw.clone(),
            Some(command @ Value::Object(_)) => command.clone(),
            _ => return Ok(WorkspaceEdit::default()),
        };
        let target = self
            .shared
            .targets(path, "codeActionProvider")
            .into_iter()
            .find(|target| target.id == action.server)
            .ok_or(LspError::Closed)?;
        let edits =
            target
                .client
                .execute_command(&command, self.shared.options.request_timeout, cancel)?;
        // One converter for every round, so each is read on the text the
        // rounds before it left.
        let mut converter = Converter::new(target.client.encoding(), |other: &Path| {
            if other == path {
                return Some(target.text.clone());
            }
            self.shared.text_of(other)
        });
        let mut change = WorkspaceEdit::default();
        for edit in edits {
            let edit = protocol::workspace_edit(&mut converter, &edit);
            change.changes.extend(edit.changes);
        }
        Ok(change)
    }

    /// What the server knows about the symbol at byte `offset`. Blocks.
    pub fn hover(
        &self,
        path: &Path,
        offset: usize,
        cancel: &CancelToken,
    ) -> Result<Option<Hover>, LspError> {
        let target = self.shared.target(path, "hoverProvider")?;
        self.shared.ask(
            path,
            &target,
            "textDocument/hover",
            |converter| {
                json!({
                    "textDocument": { "uri": target.uri },
                    "position": converter.position(path, offset),
                })
            },
            cancel,
            |converter, result| protocol::hover(converter, path, result),
        )
    }

    /// What could be typed at byte `offset`. `trigger` is the character just
    /// typed when that is why the editor asks (see `triggers`). Blocks.
    pub fn completion(
        &self,
        path: &Path,
        offset: usize,
        trigger: Option<char>,
        cancel: &CancelToken,
    ) -> Result<CompletionList, LspError> {
        let target = self.shared.target(path, "completionProvider")?;
        let timeout = COMPLETION_TIMEOUT.min(self.shared.options.request_timeout);
        self.shared.ask_within(
            path,
            &target,
            "textDocument/completion",
            timeout,
            |converter| {
                json!({
                    "textDocument": { "uri": target.uri },
                    "position": converter.position(path, offset),
                    "context": match trigger {
                        Some(character) => json!({
                            "triggerKind": 2,
                            "triggerCharacter": character.to_string(),
                        }),
                        None => json!({ "triggerKind": 1 }),
                    },
                })
            },
            cancel,
            |converter, result| protocol::completions(converter, path, result, target.id),
        )
    }

    /// Fills in what the server left out of a completion item, usually its
    /// documentation. Returns the item as it was when the server has nothing
    /// to add. `path` is the document the item was offered for. Blocks.
    pub fn resolve_completion(
        &self,
        path: &Path,
        item: &CompletionItem,
        cancel: &CancelToken,
    ) -> Result<CompletionItem, LspError> {
        let target = self.shared.target(path, "completionProvider")?;
        let resolves = target.client.capabilities()["completionProvider"]["resolveProvider"]
            .as_bool()
            .unwrap_or(false);
        if !resolves || target.id != item.server {
            return Ok(item.clone());
        }
        self.shared.ask(
            path,
            &target,
            "completionItem/resolve",
            |_| item.raw.clone(),
            cancel,
            |converter, result| {
                protocol::completion_item(converter, path, result, target.id)
                    .unwrap_or_else(|| item.clone())
            },
        )
    }

    /// The signatures of the call being typed at byte `offset`. Blocks.
    pub fn signature_help(
        &self,
        path: &Path,
        offset: usize,
        cancel: &CancelToken,
    ) -> Result<Option<SignatureHelp>, LspError> {
        let target = self.shared.target(path, "signatureHelpProvider")?;
        let encoding = target.client.encoding();
        self.shared.ask(
            path,
            &target,
            "textDocument/signatureHelp",
            |converter| {
                json!({
                    "textDocument": { "uri": target.uri },
                    "position": converter.position(path, offset),
                })
            },
            cancel,
            |_, result| protocol::signature_help(result, encoding),
        )
    }

    /// The document's classes, functions and so on, for an outline. Blocks.
    pub fn document_symbols(
        &self,
        path: &Path,
        cancel: &CancelToken,
    ) -> Result<Vec<DocumentSymbol>, LspError> {
        let target = self.shared.target(path, "documentSymbolProvider")?;
        self.shared.ask(
            path,
            &target,
            "textDocument/documentSymbol",
            |_| json!({ "textDocument": { "uri": target.uri } }),
            cancel,
            |converter, result| protocol::document_symbols(converter, path, result),
        )
    }

    /// The characters that should make the editor ask for completion or
    /// signature help. Empty until the document's server is ready. Never waits.
    pub fn triggers(&self, path: &Path) -> Triggers {
        let state = self.shared.state();
        let mut triggers = Triggers::default();
        let servers = state.documents.get(path).map(|document| &document.servers);
        for id in servers.into_iter().flatten() {
            let Some(entry) = state.entries.get(id) else {
                continue;
            };
            let (Role::Insight, Some(client)) = (entry.spec.role, entry.running()) else {
                continue;
            };
            let read = |provider: &str| -> Vec<String> {
                client.capabilities()[provider]["triggerCharacters"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|character| character.as_str().map(str::to_string))
                    .collect()
            };
            triggers.completion.extend(read("completionProvider"));
            triggers
                .signature_help
                .extend(read("signatureHelpProvider"));
        }
        triggers
    }

    /// For one-off questions about a file nobody has open, as an agent's
    /// tool asks them: opens it from disk (or joins the editor's open copy),
    /// runs `ask`, and closes it again. The servers it started stay for the
    /// idle period, so a run of questions pays for the start once. Blocks
    /// for as long as `ask` does.
    pub fn with_file<T>(
        &self,
        path: &Path,
        context: &DocumentContext,
        ask: impl FnOnce(&Manager) -> T,
    ) -> Result<T, LspError> {
        let attached = self.open_with(path, || read_from_disk(path), context, true)?;
        let _open = Held::new(self, path, attached > 0);
        Ok(ask(self))
    }

    /// `with_file` for callers that must not start language servers, whose
    /// programs come out of the project's own folders: only servers already
    /// starting or running (the editor's, or ones `start_servers` started)
    /// are joined. `LspError::NoServer` when there are none. `owner`, when
    /// it holds a lease on a server it joins, has the lease renewed.
    pub fn with_running_file<T>(
        &self,
        path: &Path,
        context: &DocumentContext,
        owner: &str,
        ask: impl FnOnce(&Manager) -> T,
    ) -> Result<T, LspError> {
        let attached = self.open_with(path, || read_from_disk(path), context, false)?;
        if attached == 0 {
            return Err(LspError::NoServer);
        }
        let _open = Held::new(self, path, true);
        self.renew_leases(owner, path);
        Ok(ask(self))
    }

    /// The text the manager holds for an open document: the editor's, which
    /// may differ from what is on disk. Positions for a question must be
    /// counted in this.
    pub fn document_text(&self, path: &Path) -> Option<Arc<str>> {
        self.shared
            .state()
            .documents
            .get(path)
            .map(|document| document.text.clone())
    }

    /// Waits up to `timeout` for the open document `path` to hold `text`,
    /// as the editor reports its edits a moment after making them. True at
    /// once for a file the manager does not have open. Blocks.
    pub fn await_document_text(
        &self,
        path: &Path,
        text: &str,
        timeout: Duration,
        cancel: &CancelToken,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            match self.document_text(path) {
                None => return true,
                Some(held) if &*held == text => return true,
                Some(_) if cancel.is_cancelled() || Instant::now() >= deadline => return false,
                Some(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    /// Which servers of the kinds `path` gets are running (or starting) now
    /// and which are not, by registry id. Starts nothing; never waits.
    pub fn coverage(&self, path: &Path, context: &DocumentContext) -> Coverage {
        let mut coverage = Coverage::default();
        let Some(language) = Language::of(path) else {
            return coverage;
        };
        let shared = &self.shared;
        let state = shared.state();
        let Some(specs) = shared.specs_for(&state, language, context) else {
            return coverage;
        };
        let held = state.documents.get(path);
        for spec in &specs {
            let in_document = held.is_some_and(|document| {
                document.servers.iter().any(|id| {
                    state
                        .entries
                        .get(id)
                        .is_some_and(|entry| entry.live() && entry.spec.id == spec.id)
                })
            });
            let key = ServerKey {
                root: find_root(path, &context.checkout, spec.root_markers),
                server: spec.id,
                toolchain: context.toolchain.clone(),
            };
            let by_key = state
                .by_key
                .get(&key)
                .and_then(|id| state.entries.get(id))
                .is_some_and(|entry| entry.live());
            match in_document || by_key {
                true => coverage.running.push(spec.id.to_string()),
                false => coverage.absent.push(spec.id.to_string()),
            }
        }
        coverage
    }

    /// Starts the servers `path` gets and waits until they are ready, have
    /// failed, or `wait` has passed; each is kept up for `LEASE_PERIOD`
    /// after `owner` last used it, whatever the idle period is. Returns the
    /// state of each, a tool that is not installed included. Blocks.
    pub fn start_servers(
        &self,
        path: &Path,
        context: &DocumentContext,
        owner: &str,
        wait: Duration,
    ) -> Result<Vec<ServerStatus>, LspError> {
        let shared = &self.shared;
        let deadline = Instant::now() + wait;
        let attached = self.open_with(path, || read_from_disk(path), context, true)?;
        let _open = Held::new(self, path, attached > 0);
        let now = (shared.clock)();
        let mut state = shared.state();
        loop {
            let ids = match state.documents.get(path) {
                Some(document) => document.servers.clone(),
                None => return Ok(Vec::new()),
            };
            let mut starting = false;
            for id in &ids {
                if let Some(entry) = state.entries.get_mut(id) {
                    entry.leases.insert(owner.to_string(), now + LEASE_PERIOD);
                    starting |= matches!(entry.phase, Phase::Starting);
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if !starting || left.is_zero() {
                return Ok(ids
                    .iter()
                    .filter_map(|id| Some(state.entries.get(id)?.status(*id)))
                    .collect());
            }
            state = shared
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    /// Lets go of what `owner` asked to be kept up: its servers follow the
    /// idle policy from now on.
    pub fn release_servers(&self, owner: &str) {
        let mut state = self.shared.state();
        for entry in state.entries.values_mut() {
            entry.leases.remove(owner);
        }
    }

    /// Extends the lease `owner` holds on the servers of an open document.
    fn renew_leases(&self, owner: &str, path: &Path) {
        let now = (self.shared.clock)();
        let mut state = self.shared.state();
        let State {
            entries, documents, ..
        } = &mut *state;
        let Some(document) = documents.get(path) else {
            return;
        };
        for id in &document.servers {
            if let Some(until) = entries
                .get_mut(id)
                .and_then(|entry| entry.leases.get_mut(owner))
            {
                *until = now + LEASE_PERIOD;
            }
        }
    }

    /// Every server known, running or not, oldest first. Never waits.
    pub fn statuses(&self) -> Vec<ServerStatus> {
        let state = self.shared.state();
        let mut statuses: Vec<ServerStatus> = state
            .entries
            .iter()
            .map(|(id, entry)| entry.status(*id))
            .collect();
        statuses.sort_by_key(|status| status.id);
        statuses
    }

    /// Stops a server. With documents still open on it, it stays listed as
    /// stopped until `restart_server` or until another document that needs
    /// it is opened. Returns at once; the goodbye happens in the background.
    pub fn stop_server(&self, id: ServerId) {
        self.shared.stop(&mut self.shared.state(), id);
    }

    /// Stops a server and starts it again with its open documents; also the
    /// way to retry one that failed or whose tool has since been installed.
    pub fn restart_server(&self, id: ServerId) {
        let shared = &self.shared;
        let mut state = shared.state();
        shared.stop(&mut state, id);
        if let Some(entry) = state.entries.get_mut(&id) {
            entry.failures = 0;
            entry.crashes = 0;
            shared.start(&mut state, id);
        }
    }

    /// Stops every server, as when the app quits, and returns once they
    /// are gone: a polite goodbye, and the process groups killed after at
    /// most about a second. Blocks for that long.
    pub fn stop_all(&self) {
        let mut clients: Vec<Arc<Client>> = std::mem::take(&mut *lock(&self.shared.handshaking));
        {
            let mut state = self.shared.state();
            let ids: Vec<ServerId> = state.entries.keys().copied().collect();
            for id in ids {
                clients.extend(self.shared.stop_entry(&mut state, id));
            }
        }
        // All at once, so many servers cost no more time than one.
        let goodbyes: Vec<_> = clients
            .iter()
            .filter_map(|client| {
                let client = client.clone();
                std::thread::Builder::new()
                    .name("lsp-quit".into())
                    .spawn(move || {
                        client
                            .shutdown_within(Duration::from_millis(500), Duration::from_millis(300))
                    })
                    .ok()
            })
            .collect();
        for goodbye in goodbyes {
            let _ = goodbye.join();
        }
        for client in clients {
            client.kill();
        }
    }

    /// Stops servers whose idle period has run out. `Manager::new` arranges
    /// for this to be called; with `with_parts` the owner calls it.
    pub fn sweep(&self) {
        self.shared.sweep();
    }
}

/// The edit that makes `old` into `new` as one protocol change: the stretch
/// between what the two texts share at their start and at their end.
fn changed_range(old: &str, new: &str, encoding: Encoding) -> Value {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let most = a.len().min(b.len());
    let mut start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    // Not inside a character, and not between the halves of a line ending.
    while !old.is_char_boundary(start) || (start > 0 && a[start - 1] == b'\r') {
        start -= 1;
    }
    let mut kept = (a.iter().rev())
        .zip(b.iter().rev())
        .take(most - start)
        .take_while(|(x, y)| x == y)
        .count();
    while kept > 0
        && (!old.is_char_boundary(a.len() - kept)
            || !new.is_char_boundary(b.len() - kept)
            || (a[a.len() - kept] == b'\n'
                && (a[..a.len() - kept].ends_with(b"\r") || b[..b.len() - kept].ends_with(b"\r"))))
    {
        kept -= 1;
    }
    let index = LineIndex::new(old);
    let at = |offset: usize| {
        let position = index.position_at(old, offset, encoding);
        json!({ "line": position.line, "character": position.character })
    };
    json!({
        "range": { "start": at(start), "end": at(a.len() - kept) },
        "text": &new[start..b.len() - kept],
    })
}
