// Types for SOCode script plugins (`@socode/plugin`, host API 1).
//
// A script plugin is one ES module that SOCode runs in QuickJS inside its
// plugin host. Its `activate` export receives the `socode` object described
// here; the runtime that builds it is
// crates/monocode-core/src/plugin_script/prelude.js. Methods and their
// params come from `socode_plugins::host_api::METHODS` and
// docs/native/plugins/host-api.md; events from host-api.md §4; error codes
// from protocol.md §3.
//
// This package has no runtime code yet: import it with `import type`.
// Views, JSX, streams and agent tools arrive with P3 and are not declared.

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

/** A JSON value: what storage keeps and what crosses the protocol. */
export type Json = string | number | boolean | null | Json[] | { [key: string]: Json };

/** A JSON object. */
export type JsonObject = { [key: string]: Json };

/** No params and no result fields. */
export type Empty = Record<string, never>;

/**
 * A file path for `fs.*`: absolute, or starting with `${project}`, `${home}`
 * or `${pluginData}` like capability scopes. `.` and `..` parts are refused.
 */
export type ScopedPath = string;

// ---------------------------------------------------------------------------
// Errors (protocol.md §3)
// ---------------------------------------------------------------------------

/** The closed set of error codes. A plugin throwing another code has it rewritten to `action_failed`. */
export type ErrorCode =
  | "invalid_params"
  | "unknown_method"
  | "capability_denied"
  | "consent_required"
  | "not_permitted"
  | "not_found"
  | "conflict"
  | "timeout"
  | "rate_limited"
  | "too_large"
  | "unavailable"
  | "cancelled"
  | "action_failed";

/** What a `SocodeError` is built from (an error as it travels on the wire). */
export interface WireError {
  code?: ErrorCode;
  message?: string;
  retryable?: boolean;
  retryAfterMs?: number;
}

/**
 * A refused or failed host call rejects with this. Throw one from a command
 * handler to answer with a specific code:
 * `throw new socode.SocodeError({ code: "not_found", message: "No such pod." })`.
 */
export interface SocodeError extends Error {
  name: "SocodeError";
  /** Defaults to `action_failed`. */
  code: ErrorCode;
  /** `conflict`, `timeout`, `rate_limited` and `unavailable` are retryable. */
  retryable: boolean;
  /** Set with `rate_limited`: how long to wait before trying again. */
  retryAfterMs?: number;
}

/** `socode.SocodeError`: the class, for `instanceof` and `throw new`. */
export interface SocodeErrorConstructor {
  new (error?: WireError): SocodeError;
  readonly prototype: SocodeError;
}

// ---------------------------------------------------------------------------
// Capabilities (host-api.md §2)
// ---------------------------------------------------------------------------

export type CapabilityKind =
  | "workspace:read"
  | "workspace:write"
  | "fs:read"
  | "fs:write"
  | "net"
  | "process:run"
  | "terminal:open"
  | "terminal:send"
  | "terminal:read"
  | "run:read"
  | "run:control"
  | "code:read"
  | "editor:read"
  | "editor:write"
  | "agent:read"
  | "agent:launch"
  | "agent:tools"
  | "agent:hooks"
  | "browser:read"
  | "browser:open"
  | "db:read"
  | "notifications:show"
  | "clipboard:read"
  | "clipboard:write"
  | "storage:own"
  | "secrets:own"
  | "settings:own";

/** One capability from the manifest, as `socode.capabilities` lists it. */
export interface Capability {
  kind: CapabilityKind;
  /** `fs:read`, `fs:write`: `${project}`, `${project}/sub`, `${pluginData}`, `${home}/dir`. */
  paths?: string[];
  /** `net`: host names, `*.example.com` allowed. */
  hosts?: string[];
  /** `process:run`: program names on `PATH`, or absolute paths. */
  programs?: string[];
}

// ---------------------------------------------------------------------------
// What `init` gives the plugin
// ---------------------------------------------------------------------------

/** `socode.plugin`. */
export interface PluginInfo {
  /** The installed plugin's key (`local.todo`, `publisher.id`). */
  key: string;
  version: string;
  /** The plugin's folder. */
  root: string;
  /** The plugin's own data folder (`${pluginData}`). */
  dataDir: string;
  /** Loaded in place from a development folder. */
  development: boolean;
}

export type ColorScheme = "light" | "dark";

/** `socode.theme`. */
export interface ThemeInfo {
  scheme: ColorScheme;
}

/** `socode.settings`: the values of `contributes.settings` at start. */
export interface SettingsInfo {
  values: Record<string, Json>;
}

// ---------------------------------------------------------------------------
// Workspace
// ---------------------------------------------------------------------------

/**
 * The active place in SOCode. Today only `project` (the project's root
 * folder) is filled; `checkout` and `file` are documented for later.
 */
export interface WorkspaceContext {
  project?: string;
  checkout?: string;
  file?: string;
}

/** The second argument of a command handler. */
export type CommandContext = WorkspaceContext;

export type WorkspaceReadContextParams = Empty;
export type WorkspaceReadContextResult = WorkspaceContext;

export interface WorkspaceOpenFileParams {
  path: string;
  line?: number;
  column?: number;
  preview?: boolean;
}

export interface WorkspaceOpenUrlParams {
  url: string;
  /** Open the tab without showing it. */
  background?: boolean;
}

export interface WorkspaceOpenUrlResult {
  /** The project browser tab. */
  tab: string;
}

export interface WorkspaceRevealParams {
  path: string;
}

export interface Checkout {
  path: string;
  branch?: string;
}

export interface Project {
  id: string;
  name: string;
  root: string;
  checkouts: Checkout[];
}

export interface ProjectListResult {
  projects: Project[];
}

// ---------------------------------------------------------------------------
// notifications, clipboard, statusItem
// ---------------------------------------------------------------------------

export type NotificationTone = "neutral" | "accent" | "success" | "warning" | "danger";

export interface NotificationsShowParams {
  /** At most 120 characters. */
  title: string;
  /** At most 1000 characters. */
  body?: string;
  /** Documented; not drawn yet. */
  tone?: NotificationTone;
  /** A desktop notification when the app is in the background. Documented; not sent yet. */
  desktop?: boolean;
}

export interface NotificationsShowResult {
  clicked?: boolean;
}

export interface ClipboardWriteParams {
  /** At most 1 MiB. */
  text: string;
}

/**
 * `quiet` is the default; aliases: `busy` = `accent`, `good` = `success`,
 * `error` = `danger`. Anything else draws as `quiet`.
 */
export type StatusTone =
  | "quiet"
  | "accent"
  | "busy"
  | "success"
  | "good"
  | "warning"
  | "danger"
  | "error";

export interface StatusItemUpdateParams {
  /** One of the manifest's `statusItems` ids; another fails with `not_found`. */
  id: string;
  /** At most 64 characters. */
  text?: string;
  icon?: string;
  tone?: StatusTone;
  /** At most 200 characters. */
  tooltip?: string;
  hidden?: boolean;
}

// ---------------------------------------------------------------------------
// storage, secrets, settings
// ---------------------------------------------------------------------------

/**
 * `global` (default) or `project` (the focused project). Documented; the
 * host does not honour `project` yet and keeps every key global.
 */
export type StorageScope = "global" | "project";

export interface StorageGetParams {
  key: string;
  scope?: StorageScope;
}

export interface StorageGetResult {
  /** `null` when the key is not stored. */
  value: Json;
}

export interface StorageSetParams {
  /** 1–256 characters. */
  key: string;
  /** At most 256 KiB as JSON; 10 MiB and 4096 keys per plugin. */
  value: Json;
  scope?: StorageScope;
}

export interface StorageDeleteParams {
  key: string;
  scope?: StorageScope;
}

export interface StorageKeysParams {
  /** Documented; the host returns every key for now. */
  prefix?: string;
  scope?: StorageScope;
}

export interface StorageKeysResult {
  keys: string[];
}

export interface SecretsGetParams {
  name: string;
}

export interface SecretsGetResult {
  /** `null` when there is no such secret. */
  value: string | null;
}

export interface SecretsSetParams {
  name: string;
  /** At most 16 KiB; 64 secrets per plugin. */
  value: string;
}

export interface SecretsDeleteParams {
  name: string;
}

/**
 * The current values of the plugin's settings: all of them, or the `keys`
 * named; for `project` (default: the focused one), its own values over the
 * global ones. `secret` settings are left out: read them with
 * `secrets.get({ name: "settings.<key>" })`.
 */
export interface SettingsGetParams {
  keys?: string[];
  project?: string;
}

export interface SettingsGetResult {
  values: Record<string, Json>;
}

// ---------------------------------------------------------------------------
// fs (script only)
// ---------------------------------------------------------------------------

export type FileKind = "file" | "directory" | "other";

export interface FsPathParams {
  path: ScopedPath;
}

export interface FsStatResult {
  kind: FileKind;
  size: number;
  /** Milliseconds since the epoch. */
  mtime: number;
}

export interface FsDirEntry {
  name: string;
  kind: FileKind;
}

export interface FsReadDirResult {
  /** Sorted by name; at most 10 000. */
  entries: FsDirEntry[];
}

export interface FsReadTextParams {
  path: ScopedPath;
  /** Fail with `too_large` above this; at most (and by default) 8 MiB. */
  maxBytes?: number;
}

export interface FsReadTextResult {
  /** UTF-8; other bytes fail (use `fs.readBytes`). */
  text: string;
}

export interface FsReadBytesParams {
  path: ScopedPath;
  offset?: number;
  /** At most (and by default) 1 MiB per call. */
  length?: number;
}

export interface FsReadBytesResult {
  /** Base64. */
  data: string;
}

export interface FsWriteTextParams {
  path: ScopedPath;
  text: string;
  /** `false`: fail with `not_found` when the file does not exist. Default `true`. */
  create?: boolean;
}

export interface FsWriteBytesParams {
  path: ScopedPath;
  /** Base64. */
  data: string;
  /** `false`: fail with `not_found` when the file does not exist. Default `true`. */
  create?: boolean;
}

export interface FsRenameParams {
  /** Both paths must be in an `fs:write` scope; an existing `to` fails with `conflict`. */
  from: ScopedPath;
  to: ScopedPath;
}

export interface FsDeleteParams {
  /** Moved to the Trash. */
  path: ScopedPath;
  /** Needed for a folder with files in it. */
  recursive?: boolean;
}

// ---------------------------------------------------------------------------
// net, process (script only)
// ---------------------------------------------------------------------------

export type HttpMethod = "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS";

export interface NetFetchParams {
  /** `https` only, to a host in the `net` capability. */
  url: string;
  /** Default `GET`; case does not matter. */
  method?: HttpMethod | Lowercase<HttpMethod>;
  /** `Host`, `Content-Length`, `Transfer-Encoding` and `Connection` are set by SOCode. */
  headers?: Record<string, string>;
  body?: string;
  /** Default 30 s, at most 120 s. */
  timeoutMs?: number;
}

export interface NetFetchResult {
  status: number;
  /** Lowercase names; repeated headers joined with ", ". */
  headers: Record<string, string>;
  /** Text, or base64 when `encoding` is `base64`. At most 8 MiB. */
  body: string;
  encoding: "utf8" | "base64";
}

export interface ProcessRunParams {
  /** A program in the `process:run` capability. */
  program: string;
  args?: string[];
  /** An absolute folder; default the plugin's data folder. */
  cwd?: string;
  /** Added to a small environment; `DYLD_*` and `LD_*` are refused. */
  env?: Record<string, string>;
  stdin?: string;
  /** Default 30 s, at most 10 minutes; then the call fails with `timeout`. */
  timeoutMs?: number;
}

export interface ProcessRunResult {
  /** `null` when a signal ended the program. */
  code: number | null;
  stdout: string;
  stderr: string;
}

// ---------------------------------------------------------------------------
// terminal, run
// ---------------------------------------------------------------------------

export interface TerminalOpenParams {
  title?: string;
  cwd?: string;
  command?: string;
  env?: Record<string, string>;
  focus?: boolean;
}

export interface TerminalOpenResult {
  terminal: string;
}

export interface TerminalInfo {
  terminal: string;
  title: string;
  running: boolean;
  /** Opened by this plugin. */
  own: boolean;
}

export interface TerminalListResult {
  terminals: TerminalInfo[];
}

export interface TerminalSendParams {
  terminal: string;
  text: string;
  enter?: boolean;
}

export interface TerminalReadParams {
  terminal: string;
  /** At most 2000. */
  lines?: number;
}

export interface TerminalReadResult {
  lines: string[];
  cursor: Json;
}

export interface TerminalParams {
  terminal: string;
}

/** A run's id, as `run.start` and `run.list` answer it. */
export type RunId = number;

export type RunState = "running" | "exited" | "stopped";

export interface RunListParams {
  /** A project's root folder; default the focused project. */
  project?: string;
}

export interface RunConfig {
  id: string;
  name: string;
  label: string;
  command: string;
  args: string[];
  cwd?: string | null;
}

export interface RunInfo {
  run: RunId;
  label: string;
  command: string;
  cwd: string;
  project: string;
  state: RunState;
  /** The exit code once `exited`. */
  code: number | null;
  pid: number | null;
  url: string | null;
  startedBy: "user" | "agent";
  /** Milliseconds since the epoch. */
  startedAt: number;
  endedAt: number | null;
  inTerminal: boolean;
}

export interface RunListResult {
  project: string;
  configs: RunConfig[];
  /** The oldest first. */
  runs: RunInfo[];
}

export interface RunStartParams {
  /** A configuration's id or name, or a built-in task's id. */
  config?: string;
  /** A command line, instead of `config`. */
  command?: string;
  /** Replaces the configuration's folder. */
  cwd?: string;
  /**
   * Open the dock on the run's tab (default `true`); `false` adds the tab
   * ("<plugin name>: <command>") without opening the dock.
   */
  reveal?: boolean;
}

export interface RunStartResult {
  run: RunId;
}

export interface RunOutputParams {
  run: RunId;
  /** Streams arrive with P3; `true` fails with `not_permitted`. */
  stream?: false;
}

export interface RunOutputResult {
  /** Without escape codes. */
  text: string;
  truncated: boolean;
  state: RunState;
}

export interface RunStopParams {
  run: RunId;
}

// ---------------------------------------------------------------------------
// code, editor
// ---------------------------------------------------------------------------

/**
 * A place in a file, as `code.*` and `editor.*` answer and take it: `line`
 * counts from 1, `character` counts Unicode characters from 1 (`column` is
 * accepted as a synonym in params). A range's `end` is exclusive.
 */
export interface Position {
  line: number;
  character: number;
}

export interface Range {
  start: Position;
  end: Position;
}

export interface Location {
  path: string;
  range: Range;
}

export type DiagnosticSeverity = "error" | "warning" | "info" | "hint";

export interface Diagnostic {
  path: string;
  range: Range;
  severity: DiagnosticSeverity;
  message: string;
  source?: string;
}

export interface CodeDiagnosticsParams {
  path?: string;
}

export interface CodeDiagnosticsResult {
  items: Diagnostic[];
}

export interface CodeSymbolsParams {
  path: string;
}

/** The symbol shape is not fixed in host-api.md yet. */
export interface CodeSymbolsResult {
  symbols: JsonObject[];
}

export interface CodePositionParams {
  path: string;
  line: number;
  column: number;
}

export interface CodeLocationsResult {
  locations: Location[];
}

export interface CodeHoverResult {
  markdown?: string;
}

export interface EditorDocument {
  path: string;
  version: number;
  dirty: boolean;
  language: string;
}

export interface EditorDocumentsResult {
  documents: EditorDocument[];
}

export interface EditorReadParams {
  path: string;
}

export interface EditorReadResult {
  text: string;
  version: number;
  selections: Range[];
}

export interface TextEdit {
  range: Range;
  text: string;
}

export interface EditorEditParams {
  path: string;
  /** A stale version fails with `conflict`. */
  version: number;
  edits: TextEdit[];
}

export interface EditorEditResult {
  version: number;
}

export interface Decoration {
  range: Range;
  kind: string;
  message?: string;
}

export interface EditorDecorateParams {
  path: string;
  /** Replaces this plugin's decorations in the named set. */
  set: string;
  items: Decoration[];
}

// ---------------------------------------------------------------------------
// agents
// ---------------------------------------------------------------------------

export interface AgentProvider {
  kind: string;
  name: string;
  available: boolean;
}

export interface AgentsProvidersResult {
  providers: AgentProvider[];
}

export interface AgentsSessionsParams {
  project?: string;
}

export interface AgentSession {
  id: string;
  title: string;
  provider: string;
  status: string;
  checkout: string;
  updatedAt: string;
}

export interface AgentsSessionsResult {
  sessions: AgentSession[];
}

export interface AgentsLaunchParams {
  prompt: string;
  provider?: string;
  project?: string;
  checkout?: string;
  background?: boolean;
}

export interface AgentsLaunchResult {
  session: string;
}

export interface AgentsSendParams {
  session: string;
  prompt: string;
}

// ---------------------------------------------------------------------------
// Every served method, by its full name
// ---------------------------------------------------------------------------

/**
 * One entry per method in `socode_plugins::host_api::METHODS` (a test keeps
 * them in step). Methods in host-api.md that are not served yet
 * (`fs.watch`, `process.spawn`, `ui.*`, `stream.*`, `browser.*`, `db.*`,
 * ...) are left out on purpose.
 */
export interface HostMethods {
  "workspace.readContext": { params: WorkspaceReadContextParams; result: WorkspaceReadContextResult };
  "notifications.show": { params: NotificationsShowParams; result: NotificationsShowResult };
  "clipboard.write": { params: ClipboardWriteParams; result: Empty };
  "storage.get": { params: StorageGetParams; result: StorageGetResult };
  "storage.set": { params: StorageSetParams; result: Empty };
  "storage.delete": { params: StorageDeleteParams; result: Empty };
  "storage.keys": { params: StorageKeysParams; result: StorageKeysResult };
  "settings.get": { params: SettingsGetParams; result: SettingsGetResult };
  "statusItem.update": { params: StatusItemUpdateParams; result: Empty };
  "fs.stat": { params: FsPathParams; result: FsStatResult };
  "fs.readDir": { params: FsPathParams; result: FsReadDirResult };
  "fs.readText": { params: FsReadTextParams; result: FsReadTextResult };
  "fs.readBytes": { params: FsReadBytesParams; result: FsReadBytesResult };
  "fs.writeText": { params: FsWriteTextParams; result: Empty };
  "fs.writeBytes": { params: FsWriteBytesParams; result: Empty };
  "fs.rename": { params: FsRenameParams; result: Empty };
  "fs.delete": { params: FsDeleteParams; result: Empty };
  "net.fetch": { params: NetFetchParams; result: NetFetchResult };
  "process.run": { params: ProcessRunParams; result: ProcessRunResult };
  "secrets.get": { params: SecretsGetParams; result: SecretsGetResult };
  "secrets.set": { params: SecretsSetParams; result: Empty };
  "secrets.delete": { params: SecretsDeleteParams; result: Empty };
  "project.list": { params: Empty; result: ProjectListResult };
  "workspace.openFile": { params: WorkspaceOpenFileParams; result: Empty };
  "workspace.reveal": { params: WorkspaceRevealParams; result: Empty };
  "workspace.openUrl": { params: WorkspaceOpenUrlParams; result: WorkspaceOpenUrlResult };
  "terminal.open": { params: TerminalOpenParams; result: TerminalOpenResult };
  "terminal.list": { params: Empty; result: TerminalListResult };
  "terminal.send": { params: TerminalSendParams; result: Empty };
  "terminal.read": { params: TerminalReadParams; result: TerminalReadResult };
  "terminal.focus": { params: TerminalParams; result: Empty };
  "terminal.close": { params: TerminalParams; result: Empty };
  "run.list": { params: RunListParams; result: RunListResult };
  "run.output": { params: RunOutputParams; result: RunOutputResult };
  "run.start": { params: RunStartParams; result: RunStartResult };
  "run.stop": { params: RunStopParams; result: Empty };
  "code.diagnostics": { params: CodeDiagnosticsParams; result: CodeDiagnosticsResult };
  "code.symbols": { params: CodeSymbolsParams; result: CodeSymbolsResult };
  "code.definition": { params: CodePositionParams; result: CodeLocationsResult };
  "code.references": { params: CodePositionParams; result: CodeLocationsResult };
  "code.hover": { params: CodePositionParams; result: CodeHoverResult };
  "editor.documents": { params: Empty; result: EditorDocumentsResult };
  "editor.read": { params: EditorReadParams; result: EditorReadResult };
  "editor.edit": { params: EditorEditParams; result: EditorEditResult };
  "editor.decorate": { params: EditorDecorateParams; result: Empty };
  "agents.providers": { params: Empty; result: AgentsProvidersResult };
  "agents.sessions": { params: AgentsSessionsParams; result: AgentsSessionsResult };
  "agents.launch": { params: AgentsLaunchParams; result: AgentsLaunchResult };
  "agents.send": { params: AgentsSendParams; result: Empty };
}

export type MethodName = keyof HostMethods;
export type ParamsOf<M extends MethodName> = HostMethods[M]["params"];
export type ResultOf<M extends MethodName> = HostMethods[M]["result"];

/** `socode.<namespace>.<method>`: params may be left out when every field is optional. */
export type HostCall<M extends MethodName> = {} extends ParamsOf<M>
  ? (params?: ParamsOf<M>) => Promise<ResultOf<M>>
  : (params: ParamsOf<M>) => Promise<ResultOf<M>>;

// ---------------------------------------------------------------------------
// Namespaces on `socode`
// ---------------------------------------------------------------------------

export interface WorkspaceApi {
  readContext: HostCall<"workspace.readContext">;
  openFile: HostCall<"workspace.openFile">;
  reveal: HostCall<"workspace.reveal">;
  openUrl: HostCall<"workspace.openUrl">;
}

export interface ProjectApi {
  list: HostCall<"project.list">;
}

export interface NotificationsApi {
  show: HostCall<"notifications.show">;
}

export interface ClipboardApi {
  write: HostCall<"clipboard.write">;
}

export interface StorageApi {
  get: HostCall<"storage.get">;
  set: HostCall<"storage.set">;
  delete: HostCall<"storage.delete">;
  keys: HostCall<"storage.keys">;
}

export interface SecretsApi {
  get: HostCall<"secrets.get">;
  set: HostCall<"secrets.set">;
  delete: HostCall<"secrets.delete">;
}

/** `socode.settings`: the values at start, and `get` for the current ones. */
export interface SettingsApi extends SettingsInfo {
  get(params?: SettingsGetParams): Promise<SettingsGetResult>;
}

export interface StatusItemApi {
  update: HostCall<"statusItem.update">;
}

export interface FsApi {
  stat: HostCall<"fs.stat">;
  readDir: HostCall<"fs.readDir">;
  readText: HostCall<"fs.readText">;
  readBytes: HostCall<"fs.readBytes">;
  writeText: HostCall<"fs.writeText">;
  writeBytes: HostCall<"fs.writeBytes">;
  rename: HostCall<"fs.rename">;
  delete: HostCall<"fs.delete">;
}

export interface NetApi {
  fetch: HostCall<"net.fetch">;
}

export interface ProcessApi {
  run: HostCall<"process.run">;
}

export interface TerminalApi {
  open: HostCall<"terminal.open">;
  list: HostCall<"terminal.list">;
  send: HostCall<"terminal.send">;
  read: HostCall<"terminal.read">;
  focus: HostCall<"terminal.focus">;
  close: HostCall<"terminal.close">;
}

export interface RunApi {
  list: HostCall<"run.list">;
  output: HostCall<"run.output">;
  start: HostCall<"run.start">;
  stop: HostCall<"run.stop">;
}

export interface CodeApi {
  diagnostics: HostCall<"code.diagnostics">;
  symbols: HostCall<"code.symbols">;
  definition: HostCall<"code.definition">;
  references: HostCall<"code.references">;
  hover: HostCall<"code.hover">;
}

export interface EditorApi {
  documents: HostCall<"editor.documents">;
  read: HostCall<"editor.read">;
  edit: HostCall<"editor.edit">;
  decorate: HostCall<"editor.decorate">;
}

export interface AgentsApi {
  providers: HostCall<"agents.providers">;
  sessions: HostCall<"agents.sessions">;
  launch: HostCall<"agents.launch">;
  send: HostCall<"agents.send">;
}

// ---------------------------------------------------------------------------
// Events (host-api.md §4)
// ---------------------------------------------------------------------------

export interface ProjectEvent {
  project: string;
}

export interface EditorEvent {
  path: string;
  language: string;
}

export interface DiagnosticsChangedEvent {
  path: string;
  /** Errors, warnings, infos and hints together. */
  count: number;
}

export interface RunEvent {
  run: RunId;
  config?: string;
  /** `run.finished`: the exit code. */
  code?: number | null;
}

export interface AgentStatusEvent {
  session: string;
  status: string;
}

export interface ThemeChangedEvent {
  scheme: ColorScheme;
}

/**
 * Every event a plugin may subscribe to (`socode_plugins::contributions::EVENTS`),
 * with its payload. Subscribe in `contributes.events` too, and hold the
 * capability of its domain, or it is never delivered.
 */
export interface EventMap {
  /** `workspace:read`; also sent once right after subscribing. */
  "workspace.changed": WorkspaceContext;
  /** `workspace:read`. */
  "project.added": ProjectEvent;
  /** `workspace:read`. */
  "project.removed": ProjectEvent;
  /** `editor:read`. */
  "editor.opened": EditorEvent;
  /** `editor:read`. */
  "editor.saved": EditorEvent;
  /** `editor:read`. */
  "editor.closed": EditorEvent;
  /** `code:read`. */
  "code.diagnosticsChanged": DiagnosticsChangedEvent;
  /** `run:read`. */
  "run.started": RunEvent;
  /** `run:read`. */
  "run.finished": RunEvent;
  /** `agent:read`. */
  "agent.statusChanged": AgentStatusEvent;
  /** No capability needed. */
  "theme.changed": ThemeChangedEvent;
}

export type EventName = keyof EventMap;

export type EventHandler<E extends EventName> = (payload: EventMap[E]) => void | Promise<void>;

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/** A string is shown as a notice; so is `{ message }`. Anything else shows nothing. */
export type CommandResult = string | { message: string } | void | undefined | null;

export type CommandHandler = (
  args: unknown,
  context: CommandContext,
) => CommandResult | Promise<CommandResult>;

// ---------------------------------------------------------------------------
// The `socode` object
// ---------------------------------------------------------------------------

export interface Logger {
  debug(...args: unknown[]): void;
  info(...args: unknown[]): void;
  warn(...args: unknown[]): void;
  error(...args: unknown[]): void;
}

/** What `activate` receives. */
export interface Socode {
  /** Any host method by its full name; prefer the typed namespaces. */
  call<M extends MethodName>(method: M, params?: ParamsOf<M>): Promise<ResultOf<M>>;
  call(method: string, params?: JsonObject): Promise<unknown>;

  host: {
    /** Whether this SOCode serves a method (known from `init`, no round trip). */
    has(method: MethodName | (string & {})): boolean;
  };

  commands: {
    /** Answers a command from `contributes.commands`. Only while `activate` runs. */
    handle(id: string, handler: CommandHandler): void;
  };

  events: {
    /** Listens to an event from `contributes.events`. Only while `activate` runs. */
    on<E extends EventName>(name: E, listener: EventHandler<E>): void;
  };

  /** Writes to the plugin's log (8000 characters per entry). */
  log: Logger;

  SocodeError: SocodeErrorConstructor;

  plugin: PluginInfo;
  settings: SettingsApi;
  theme: ThemeInfo;
  /** `LANG` of the app, e.g. `en_US.UTF-8`; may be empty. */
  locale: string;
  /** The manifest's capabilities. Informational: every call is checked again. */
  capabilities: Capability[];

  workspace: WorkspaceApi;
  project: ProjectApi;
  notifications: NotificationsApi;
  clipboard: ClipboardApi;
  storage: StorageApi;
  secrets: SecretsApi;
  statusItem: StatusItemApi;
  fs: FsApi;
  net: NetApi;
  process: ProcessApi;
  terminal: TerminalApi;
  run: RunApi;
  code: CodeApi;
  editor: EditorApi;
  agents: AgentsApi;
}

/** The default export (or an export named `activate`). Register handlers before it returns. */
export type Activate = (socode: Socode) => void | Promise<void>;

/** An optional `deactivate` export, run on shutdown. */
export type Deactivate = () => void | Promise<void>;

// ---------------------------------------------------------------------------
// Globals the plugin host provides (QuickJS has the ES2023 built-ins and
// these; no DOM, no Node). Declared so a project with `"lib": ["es2023"]`
// compiles; they merge with DOM or Node declarations if those are present.
// ---------------------------------------------------------------------------

declare global {
  /** Each call writes to the plugin's log; `log` is `info`, `trace` is `debug`. */
  interface Console {
    debug(...args: unknown[]): void;
    info(...args: unknown[]): void;
    warn(...args: unknown[]): void;
    error(...args: unknown[]): void;
    log(...args: unknown[]): void;
    trace(...args: unknown[]): void;
  }
  var console: Console;

  function setTimeout<A extends unknown[]>(
    handler: (...args: A) => unknown,
    ms?: number,
    ...args: A
  ): number;
  function setInterval<A extends unknown[]>(
    handler: (...args: A) => unknown,
    ms?: number,
    ...args: A
  ): number;
  function clearTimeout(id: number | null | undefined): void;
  function clearInterval(id: number | null | undefined): void;
  function queueMicrotask(callback: () => void): void;
}
