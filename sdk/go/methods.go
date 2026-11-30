package socode

import (
	"context"
	"encoding/json"
	"strings"
)

// Typed wrappers for the host methods a native plugin may call
// (docs/native/plugins/host-api.md section 3). fs.*, net.fetch and process.run are
// served to script plugins only and refused for native ones (a native
// plugin uses os, net/http and os/exec directly), so they have no wrapper
// here; Host.Call reaches any method by name.

func invoke[R any](ctx context.Context, h *Host, method string, params any) (R, error) {
	var result R
	err := h.Call(ctx, method, params, &result)
	return result, err
}

// --- storage ---

// Storage scopes.
const (
	ScopeGlobal  = "global"
	ScopeProject = "project"
)

// StorageAPI is the plugin's own key-value store (storage.*, capability
// storage:own). Values are JSON, at most 256 KiB each.
type StorageAPI struct {
	h     *Host
	scope string
}

// Scope returns the store for scope: ScopeGlobal (the default) or
// ScopeProject (the focused project's).
func (s StorageAPI) Scope(scope string) StorageAPI {
	return StorageAPI{h: s.h, scope: scope}
}

type storageKey struct {
	Key   string `json:"key"`
	Scope string `json:"scope,omitempty"`
}

// Get decodes the value stored under key into value (a pointer) and
// reports whether there was one; value is left alone when there was not.
func (s StorageAPI) Get(ctx context.Context, key string, value any) (bool, error) {
	res, err := invoke[struct {
		Value json.RawMessage `json:"value"`
	}](ctx, s.h, "storage.get", storageKey{key, s.scope})
	if err != nil || isNull(res.Value) {
		return false, err
	}
	if value != nil {
		if err := json.Unmarshal(res.Value, value); err != nil {
			return true, err
		}
	}
	return true, nil
}

// Set stores value (encoded as JSON) under key.
func (s StorageAPI) Set(ctx context.Context, key string, value any) error {
	return s.h.Call(ctx, "storage.set", struct {
		Key   string `json:"key"`
		Value any    `json:"value"`
		Scope string `json:"scope,omitempty"`
	}{key, value, s.scope}, nil)
}

// Delete removes key; a missing key is not an error.
func (s StorageAPI) Delete(ctx context.Context, key string) error {
	return s.h.Call(ctx, "storage.delete", storageKey{key, s.scope}, nil)
}

// Keys lists the stored keys starting with prefix ("" for all).
func (s StorageAPI) Keys(ctx context.Context, prefix string) ([]string, error) {
	res, err := invoke[struct {
		Keys []string `json:"keys"`
	}](ctx, s.h, "storage.keys", struct {
		Prefix string `json:"prefix,omitempty"`
		Scope  string `json:"scope,omitempty"`
	}{prefix, s.scope})
	if err != nil {
		return nil, err
	}
	// Filtered here too, for hosts that list every key.
	keys := res.Keys[:0]
	for _, k := range res.Keys {
		if strings.HasPrefix(k, prefix) {
			keys = append(keys, k)
		}
	}
	return keys, nil
}

// --- secrets ---

// SecretsAPI is the plugin's own keychain items (secrets.*, capability
// secrets:own). Names are 1-128 letters, digits, ".", "_" or "-"; values
// at most 16 KiB.
type SecretsAPI struct{ h *Host }

// Get returns the secret and whether it exists.
func (s SecretsAPI) Get(ctx context.Context, name string) (string, bool, error) {
	res, err := invoke[struct {
		Value *string `json:"value"`
	}](ctx, s.h, "secrets.get", struct {
		Name string `json:"name"`
	}{name})
	if err != nil || res.Value == nil {
		return "", false, err
	}
	return *res.Value, true, nil
}

// Set stores a secret.
func (s SecretsAPI) Set(ctx context.Context, name, value string) error {
	return s.h.Call(ctx, "secrets.set", struct {
		Name  string `json:"name"`
		Value string `json:"value"`
	}{name, value}, nil)
}

// Delete removes a secret; a missing one is not an error.
func (s SecretsAPI) Delete(ctx context.Context, name string) error {
	return s.h.Call(ctx, "secrets.delete", struct {
		Name string `json:"name"`
	}{name}, nil)
}

// --- settings ---

// SettingsAPI reads the plugin's declared settings (settings.get,
// capability settings:own). The values at start are also in
// Host.Init().Settings; OnData announces changes.
type SettingsAPI struct{ h *Host }

// Get decodes the setting key into value (a pointer) and reports whether it
// has a value (for the focused project: its own value, else the global one).
func (s SettingsAPI) Get(ctx context.Context, key string, value any) (bool, error) {
	values, err := s.get(ctx, []string{key}, "")
	if err != nil {
		return false, err
	}
	raw, ok := values[key]
	if !ok || isNull(raw) {
		return false, nil
	}
	if value != nil {
		if err := json.Unmarshal(raw, value); err != nil {
			return true, err
		}
	}
	return true, nil
}

// Values returns every setting's current value (secret settings are left
// out; read them with Secrets.Get("settings.<key>")).
func (s SettingsAPI) Values(ctx context.Context) (map[string]json.RawMessage, error) {
	return s.get(ctx, nil, "")
}

// ProjectValues returns the values for project: its own over the global
// ones.
func (s SettingsAPI) ProjectValues(ctx context.Context, project string) (map[string]json.RawMessage, error) {
	return s.get(ctx, nil, project)
}

func (s SettingsAPI) get(ctx context.Context, keys []string, project string) (map[string]json.RawMessage, error) {
	res, err := invoke[struct {
		Values map[string]json.RawMessage `json:"values"`
	}](ctx, s.h, "settings.get", struct {
		Keys    []string `json:"keys,omitempty"`
		Project string   `json:"project,omitempty"`
	}{keys, project})
	return res.Values, err
}

// --- notifications, clipboard ---

// NotificationsAPI shows notices (notifications.show, capability
// notifications:show).
type NotificationsAPI struct{ h *Host }

// Notification is a notice: Title at most 120 characters, Body 1000.
type Notification struct {
	Title string `json:"title"`
	Body  string `json:"body,omitempty"`
	Tone  string `json:"tone,omitempty"`
	// Desktop also shows a desktop notification while the app is in the
	// background.
	Desktop bool   `json:"desktop,omitempty"`
	Action  string `json:"action,omitempty"`
}

// NotificationResult tells whether the user clicked the notice's action.
type NotificationResult struct {
	Clicked bool `json:"clicked,omitempty"`
}

// Show shows a notice.
func (n NotificationsAPI) Show(ctx context.Context, notification Notification) (NotificationResult, error) {
	return invoke[NotificationResult](ctx, n.h, "notifications.show", notification)
}

// ClipboardAPI writes the clipboard (clipboard.write, capability
// clipboard:write; needs a user gesture).
type ClipboardAPI struct{ h *Host }

// Write puts text (at most 1 MiB) on the clipboard.
func (c ClipboardAPI) Write(ctx context.Context, text string) error {
	return c.h.Call(ctx, "clipboard.write", struct {
		Text string `json:"text"`
	}{text}, nil)
}

// --- workspace, project ---

// WorkspaceAPI is where the user is and what is open (workspace.*).
type WorkspaceAPI struct{ h *Host }

// WorkspaceContext is the user's current place. Fields the host does not
// know are empty.
type WorkspaceContext struct {
	Project   string          `json:"project,omitempty"`
	Checkout  string          `json:"checkout,omitempty"`
	File      string          `json:"file,omitempty"`
	Mode      string          `json:"mode,omitempty"`
	Selection json.RawMessage `json:"selection,omitempty"`
}

// ReadContext returns the active project and focus (workspace.readContext,
// capability workspace:read).
func (w WorkspaceAPI) ReadContext(ctx context.Context) (WorkspaceContext, error) {
	return invoke[WorkspaceContext](ctx, w.h, "workspace.readContext", struct{}{})
}

// OpenFile is the request of WorkspaceAPI.OpenFile. Line and Column count
// from 1; zero leaves them out.
type OpenFile struct {
	Path    string `json:"path"`
	Line    int    `json:"line,omitempty"`
	Column  int    `json:"column,omitempty"`
	Preview bool   `json:"preview,omitempty"`
}

// OpenFile opens a file in the editor (workspace.openFile, capability
// workspace:write).
func (w WorkspaceAPI) OpenFile(ctx context.Context, file OpenFile) error {
	return w.h.Call(ctx, "workspace.openFile", file, nil)
}

// Reveal shows path in the file tree (workspace.reveal, capability
// workspace:write).
func (w WorkspaceAPI) Reveal(ctx context.Context, path string) error {
	return w.h.Call(ctx, "workspace.reveal", struct {
		Path string `json:"path"`
	}{path}, nil)
}

// OpenURL opens url in a project browser tab and returns the tab's id
// (workspace.openUrl, capability browser:open).
func (w WorkspaceAPI) OpenURL(ctx context.Context, url string, background bool) (string, error) {
	res, err := invoke[struct {
		Tab string `json:"tab"`
	}](ctx, w.h, "workspace.openUrl", struct {
		URL        string `json:"url"`
		Background bool   `json:"background,omitempty"`
	}{url, background})
	return res.Tab, err
}

// ProjectAPI lists projects (project.*, capability workspace:read).
type ProjectAPI struct{ h *Host }

// ProjectInfo is one project and its checkouts.
type ProjectInfo struct {
	ID        string     `json:"id"`
	Name      string     `json:"name"`
	Root      string     `json:"root"`
	Checkouts []Checkout `json:"checkouts"`
}

// Checkout is one working copy of a project.
type Checkout struct {
	Path   string `json:"path"`
	Branch string `json:"branch,omitempty"`
}

// List returns the user's projects.
func (p ProjectAPI) List(ctx context.Context) ([]ProjectInfo, error) {
	res, err := invoke[struct {
		Projects []ProjectInfo `json:"projects"`
	}](ctx, p.h, "project.list", struct{}{})
	return res.Projects, err
}

// --- status items ---

// StatusItemAPI updates the plugin's status bar items.
type StatusItemAPI struct{ h *Host }

// StatusItemUpdate changes a status item declared in contributes.statusItems.
// Empty strings leave a field as it is; Hidden is sent only when set.
type StatusItemUpdate struct {
	ID      string `json:"id"`
	Text    string `json:"text,omitempty"`
	Icon    string `json:"icon,omitempty"`
	Tone    string `json:"tone,omitempty"`
	Tooltip string `json:"tooltip,omitempty"`
	Hidden  *bool  `json:"hidden,omitempty"`
}

// Update changes a status item (statusItem.update).
func (s StatusItemAPI) Update(ctx context.Context, update StatusItemUpdate) error {
	return s.h.Call(ctx, "statusItem.update", update, nil)
}

// --- terminal ---

// TerminalAPI drives dock terminals (terminal.*).
type TerminalAPI struct{ h *Host }

// TerminalOpen is the request of TerminalAPI.Open.
type TerminalOpen struct {
	Title   string            `json:"title,omitempty"`
	Cwd     string            `json:"cwd,omitempty"`
	Command string            `json:"command,omitempty"`
	Env     map[string]string `json:"env,omitempty"`
	Focus   bool              `json:"focus,omitempty"`
}

// TerminalInfo is one terminal in TerminalAPI.List.
type TerminalInfo struct {
	Terminal string `json:"terminal"`
	Title    string `json:"title"`
	Running  bool   `json:"running"`
	// Own is true for a terminal this plugin opened.
	Own bool `json:"own"`
}

// TerminalScreen is what TerminalAPI.Read returns: the end of the
// scrollback and the screen.
type TerminalScreen struct {
	Lines  []string       `json:"lines"`
	Cursor TerminalCursor `json:"cursor"`
}

// TerminalCursor counts from 0; Line indexes TerminalScreen.Lines and is
// nil when the cursor is above them.
type TerminalCursor struct {
	Line   *int `json:"line"`
	Column int  `json:"column"`
}

// Open opens a dock terminal, optionally running a command, and returns its
// id (capability terminal:open).
func (t TerminalAPI) Open(ctx context.Context, open TerminalOpen) (string, error) {
	res, err := invoke[struct {
		Terminal string `json:"terminal"`
	}](ctx, t.h, "terminal.open", open)
	return res.Terminal, err
}

// List returns the plugin's own terminals (terminal:open), or every
// terminal (terminal:read).
func (t TerminalAPI) List(ctx context.Context) ([]TerminalInfo, error) {
	res, err := invoke[struct {
		Terminals []TerminalInfo `json:"terminals"`
	}](ctx, t.h, "terminal.list", struct{}{})
	return res.Terminals, err
}

// Send types text into a terminal, pressing Enter after it when enter is
// set (terminal:open for its own terminals, terminal:send for others).
func (t TerminalAPI) Send(ctx context.Context, terminal, text string, enter bool) error {
	return t.h.Call(ctx, "terminal.send", struct {
		Terminal string `json:"terminal"`
		Text     string `json:"text"`
		Enter    bool   `json:"enter,omitempty"`
	}{terminal, text, enter}, nil)
}

// Read returns a terminal's screen and scrollback, the last lines lines (0
// for the host's default; at most 2000) (capability terminal:read).
func (t TerminalAPI) Read(ctx context.Context, terminal string, lines int) (TerminalScreen, error) {
	return invoke[TerminalScreen](ctx, t.h, "terminal.read", struct {
		Terminal string `json:"terminal"`
		Lines    int    `json:"lines,omitempty"`
	}{terminal, lines})
}

// Focus shows one of the plugin's own terminals.
func (t TerminalAPI) Focus(ctx context.Context, terminal string) error {
	return t.h.Call(ctx, "terminal.focus", terminalRef{terminal}, nil)
}

// Close closes one of the plugin's own terminals.
func (t TerminalAPI) Close(ctx context.Context, terminal string) error {
	return t.h.Call(ctx, "terminal.close", terminalRef{terminal}, nil)
}

type terminalRef struct {
	Terminal string `json:"terminal"`
}

// --- run ---

// RunAPI lists, starts and stops run configurations (run.*).
type RunAPI struct{ h *Host }

// RunID identifies a run.
type RunID int64

// RunConfig is one run configuration of a project.
type RunConfig struct {
	ID      string   `json:"id"`
	Name    string   `json:"name"`
	Label   string   `json:"label"`
	Command string   `json:"command"`
	Args    []string `json:"args"`
	Cwd     string   `json:"cwd,omitempty"`
}

// RunInfo is one run. State is "running", "exited" or "stopped"; times
// are milliseconds since the epoch.
type RunInfo struct {
	Run        RunID  `json:"run"`
	Label      string `json:"label"`
	Command    string `json:"command"`
	Cwd        string `json:"cwd"`
	Project    string `json:"project"`
	State      string `json:"state"`
	Code       *int   `json:"code"`
	PID        *int   `json:"pid"`
	URL        string `json:"url,omitempty"`
	StartedBy  string `json:"startedBy"`
	StartedAt  int64  `json:"startedAt"`
	EndedAt    *int64 `json:"endedAt"`
	InTerminal bool   `json:"inTerminal"`
}

// RunList is what RunAPI.List returns; Runs are the oldest first.
type RunList struct {
	Project string      `json:"project"`
	Configs []RunConfig `json:"configs"`
	Runs    []RunInfo   `json:"runs"`
}

// RunStart is the request of RunAPI.Start: a configuration (by id or name,
// or a built-in task's id), or a command line.
type RunStart struct {
	Config  string `json:"config,omitempty"`
	Command string `json:"command,omitempty"`
	Cwd     string `json:"cwd,omitempty"`
	// Reveal opens the dock on the run's tab; nil means true. The tab is
	// titled "<plugin name>: <command>" either way.
	Reveal *bool `json:"reveal,omitempty"`
}

// RunOutput is a run's output so far, without escape codes.
type RunOutput struct {
	Text      string `json:"text"`
	Truncated bool   `json:"truncated"`
	State     string `json:"state"`
}

// List returns the run configurations and runs of project (a project's
// root folder, "" for the focused one) (capability run:read).
func (r RunAPI) List(ctx context.Context, project string) (RunList, error) {
	return invoke[RunList](ctx, r.h, "run.list", struct {
		Project string `json:"project,omitempty"`
	}{project})
}

// Start starts a run and returns its id (capability run:control).
func (r RunAPI) Start(ctx context.Context, start RunStart) (RunID, error) {
	res, err := invoke[struct {
		Run RunID `json:"run"`
	}](ctx, r.h, "run.start", start)
	return res.Run, err
}

// Output returns a run's output so far (capability run:read).
func (r RunAPI) Output(ctx context.Context, run RunID) (RunOutput, error) {
	return invoke[RunOutput](ctx, r.h, "run.output", runRef{run})
}

// Stop stops a run (capability run:control).
func (r RunAPI) Stop(ctx context.Context, run RunID) error {
	return r.h.Call(ctx, "run.stop", runRef{run}, nil)
}

type runRef struct {
	Run RunID `json:"run"`
}

// --- code ---

// Position is a place in a file. Line and Character count from 1;
// Character counts characters, not bytes.
type Position struct {
	Line      int `json:"line"`
	Character int `json:"character"`
}

// UnmarshalJSON also accepts "column" for Character.
func (p *Position) UnmarshalJSON(data []byte) error {
	var v struct {
		Line      int  `json:"line"`
		Character *int `json:"character"`
		Column    *int `json:"column"`
	}
	if err := json.Unmarshal(data, &v); err != nil {
		return err
	}
	p.Line = v.Line
	switch {
	case v.Character != nil:
		p.Character = *v.Character
	case v.Column != nil:
		p.Character = *v.Column
	default:
		p.Character = 0
	}
	return nil
}

// Range is a span in a file.
type Range struct {
	Start Position `json:"start"`
	End   Position `json:"end"`
}

// Location is a range in a file.
type Location struct {
	Path  string `json:"path"`
	Range Range  `json:"range"`
}

// CodeAPI asks the language servers (code.*, capability code:read).
type CodeAPI struct{ h *Host }

// Diagnostic is one problem a language server reported. Severity is
// "error", "warning", "info" or "hint".
type Diagnostic struct {
	Path     string `json:"path"`
	Range    Range  `json:"range"`
	Severity string `json:"severity"`
	Message  string `json:"message"`
	Source   string `json:"source,omitempty"`
}

type codeAt struct {
	Path   string `json:"path"`
	Line   int    `json:"line"`
	Column int    `json:"column"`
}

// Diagnostics returns the diagnostics of path, or of every open file when
// path is "".
func (c CodeAPI) Diagnostics(ctx context.Context, path string) ([]Diagnostic, error) {
	res, err := invoke[struct {
		Items []Diagnostic `json:"items"`
	}](ctx, c.h, "code.diagnostics", struct {
		Path string `json:"path,omitempty"`
	}{path})
	return res.Items, err
}

// Symbols returns the symbols of a file, as the host sends them (their
// shape is not fixed in API 1 yet).
func (c CodeAPI) Symbols(ctx context.Context, path string) ([]json.RawMessage, error) {
	res, err := invoke[struct {
		Symbols []json.RawMessage `json:"symbols"`
	}](ctx, c.h, "code.symbols", struct {
		Path string `json:"path"`
	}{path})
	return res.Symbols, err
}

// Definition returns where the symbol at a position is defined.
func (c CodeAPI) Definition(ctx context.Context, path string, at Position) ([]Location, error) {
	res, err := invoke[struct {
		Locations []Location `json:"locations"`
	}](ctx, c.h, "code.definition", codeAt{path, at.Line, at.Character})
	return res.Locations, err
}

// References returns where the symbol at a position is used.
func (c CodeAPI) References(ctx context.Context, path string, at Position) ([]Location, error) {
	res, err := invoke[struct {
		Locations []Location `json:"locations"`
	}](ctx, c.h, "code.references", codeAt{path, at.Line, at.Character})
	return res.Locations, err
}

// Hover returns the hover text at a position, as Markdown ("" when there is
// none).
func (c CodeAPI) Hover(ctx context.Context, path string, at Position) (string, error) {
	res, err := invoke[struct {
		Markdown string `json:"markdown"`
	}](ctx, c.h, "code.hover", codeAt{path, at.Line, at.Character})
	return res.Markdown, err
}

// --- editor ---

// EditorAPI reads and edits open documents (editor.*).
type EditorAPI struct{ h *Host }

// Document is one open document.
type Document struct {
	Path     string `json:"path"`
	Version  int64  `json:"version"`
	Dirty    bool   `json:"dirty"`
	Language string `json:"language"`
}

// DocumentText is what EditorAPI.Read returns.
type DocumentText struct {
	Text       string  `json:"text"`
	Version    int64   `json:"version"`
	Selections []Range `json:"selections"`
}

// TextEdit replaces Range with Text.
type TextEdit struct {
	Range Range  `json:"range"`
	Text  string `json:"text"`
}

// Decoration marks a range: a gutter mark or an inline note.
type Decoration struct {
	Range   Range  `json:"range"`
	Kind    string `json:"kind"`
	Message string `json:"message,omitempty"`
}

// Documents lists the open documents (capability editor:read).
func (e EditorAPI) Documents(ctx context.Context) ([]Document, error) {
	res, err := invoke[struct {
		Documents []Document `json:"documents"`
	}](ctx, e.h, "editor.documents", struct{}{})
	return res.Documents, err
}

// Read returns an open document's text, version and selections (capability
// editor:read).
func (e EditorAPI) Read(ctx context.Context, path string) (DocumentText, error) {
	return invoke[DocumentText](ctx, e.h, "editor.read", struct {
		Path string `json:"path"`
	}{path})
}

// Edit applies edits to an open document as one undoable edit and returns
// the new version. A stale version fails with CodeConflict (capability
// editor:write).
func (e EditorAPI) Edit(ctx context.Context, path string, version int64, edits []TextEdit) (int64, error) {
	res, err := invoke[struct {
		Version int64 `json:"version"`
	}](ctx, e.h, "editor.edit", struct {
		Path    string     `json:"path"`
		Version int64      `json:"version"`
		Edits   []TextEdit `json:"edits"`
	}{path, version, edits})
	return res.Version, err
}

// Decorate replaces the plugin's decorations in set on a document
// (capability editor:write). An empty items clears the set.
func (e EditorAPI) Decorate(ctx context.Context, path, set string, items []Decoration) error {
	if items == nil {
		items = []Decoration{}
	}
	return e.h.Call(ctx, "editor.decorate", struct {
		Path  string       `json:"path"`
		Set   string       `json:"set"`
		Items []Decoration `json:"items"`
	}{path, set, items}, nil)
}

// --- agents ---

// AgentsAPI lists and starts agent sessions (agents.*).
type AgentsAPI struct{ h *Host }

// AgentProvider is one agent provider (Claude, Codex, ...).
type AgentProvider struct {
	Kind      string `json:"kind"`
	Name      string `json:"name"`
	Available bool   `json:"available"`
}

// AgentSession is one agent session's metadata (never its conversation).
type AgentSession struct {
	ID       string `json:"id"`
	Title    string `json:"title"`
	Provider string `json:"provider"`
	Status   string `json:"status"`
	Checkout string `json:"checkout,omitempty"`
	// UpdatedAt is left as JSON: API 1 does not fix its format yet.
	UpdatedAt json.RawMessage `json:"updatedAt,omitempty"`
}

// AgentLaunch is the request of AgentsAPI.Launch.
type AgentLaunch struct {
	Prompt     string `json:"prompt"`
	Provider   string `json:"provider,omitempty"`
	Project    string `json:"project,omitempty"`
	Checkout   string `json:"checkout,omitempty"`
	Background bool   `json:"background,omitempty"`
}

// Providers lists the agent providers (capability agent:read).
func (a AgentsAPI) Providers(ctx context.Context) ([]AgentProvider, error) {
	res, err := invoke[struct {
		Providers []AgentProvider `json:"providers"`
	}](ctx, a.h, "agents.providers", struct{}{})
	return res.Providers, err
}

// Sessions lists the agent sessions of project ("" for the focused one)
// (capability agent:read).
func (a AgentsAPI) Sessions(ctx context.Context, project string) ([]AgentSession, error) {
	res, err := invoke[struct {
		Sessions []AgentSession `json:"sessions"`
	}](ctx, a.h, "agents.sessions", struct {
		Project string `json:"project,omitempty"`
	}{project})
	return res.Sessions, err
}

// Launch starts a session with a prompt and returns its id (capability
// agent:launch).
func (a AgentsAPI) Launch(ctx context.Context, launch AgentLaunch) (string, error) {
	res, err := invoke[struct {
		Session string `json:"session"`
	}](ctx, a.h, "agents.launch", launch)
	return res.Session, err
}

// Send sends a prompt to a session (capability agent:launch).
func (a AgentsAPI) Send(ctx context.Context, session, prompt string) error {
	return a.h.Call(ctx, "agents.send", struct {
		Session string `json:"session"`
		Prompt  string `json:"prompt"`
	}{session, prompt}, nil)
}
