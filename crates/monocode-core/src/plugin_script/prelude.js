// The runtime a `script` plugin's bundle runs on inside `plugin-host`
// (docs/native/plugins/architecture.md). It turns protocol frames into the
// `socode` object given to `activate`, and back. Rust gives it four
// functions, which it takes and removes from the global object before any
// plugin code runs:
//
//   __socode_post(json)      send one message (the host adds `v`, `plugin`)
//   __socode_timer(id, ms)   fire __socode_fire(id) after `ms`
//   __socode_clear(id)       forget a timer
//   __socode_exit()          end this runtime once the current call returns
//   __socode_oom()           the heap ran out: end this runtime
//
// and calls __socode_deliver(json) for each frame and __socode_fire(id) for
// each due timer. `globalThis.__socode_main` holds the bundle's exports until
// `init`.
//
// Besides calls, commands and events it runs plugin views (ui.md): nodes
// from `socode.ui.h` or JSX (`globalThis.__socode_jsx` is what the
// `@socode/plugin/jsx-runtime` module forwards to), renders, patches,
// callbacks and acks per view, and the data behind `Table`, `Tree` and
// `LogView` (`socode.ui.table`, `socode.ui.tree`, `socode.streams.open`).
(() => {
  "use strict";
  const post = globalThis.__socode_post;
  const startTimer = globalThis.__socode_timer;
  const clearTimer = globalThis.__socode_clear;
  const exit = globalThis.__socode_exit;
  const outOfMemory = globalThis.__socode_oom;
  delete globalThis.__socode_post;
  delete globalThis.__socode_timer;
  delete globalThis.__socode_clear;
  delete globalThis.__socode_exit;
  delete globalThis.__socode_oom;

  const SDK = { name: "socode-plugin-host", version: "0.1.0" };
  const LOG_BYTES = 8000;

  const send = (message) => post(JSON.stringify(message));

  // Running out of heap ends the runtime even when the error was caught
  // here on the plugin's behalf.
  const check = (error) => {
    if (error && error.name === "InternalError" && /out of memory/.test(error.message)) {
      outOfMemory();
    }
  };

  // --- Logs and console -------------------------------------------------

  const format = (value) => {
    if (typeof value === "string") return value;
    if (value instanceof Error) return value.stack ? `${value}\n${value.stack}` : String(value);
    try {
      const json = JSON.stringify(value);
      return json === undefined ? String(value) : json;
    } catch {
      return String(value);
    }
  };
  const log = (level, args) => {
    let message = args.map(format).join(" ");
    if (message.length > LOG_BYTES) message = message.slice(0, LOG_BYTES);
    try {
      send({ kind: "evt", event: "log", payload: { level, message } });
    } catch {
      // A log that cannot be sent is dropped.
    }
  };
  const logger = {
    debug: (...args) => log("debug", args),
    info: (...args) => log("info", args),
    warn: (...args) => log("warn", args),
    error: (...args) => log("error", args),
  };
  globalThis.console = { ...logger, log: logger.info, trace: logger.debug };

  // --- Timers -----------------------------------------------------------

  const timers = new Map();
  let nextTimer = 1;
  const schedule = (fn, ms, args, repeat) => {
    if (typeof fn !== "function") throw new TypeError("a timer needs a function");
    const id = nextTimer++;
    const delay = Math.max(0, Number(ms) || 0);
    timers.set(id, { fn, args, repeat: repeat ? Math.max(1, delay) : 0 });
    startTimer(id, delay);
    return id;
  };
  const cancel = (id) => {
    if (timers.delete(id)) clearTimer(id);
  };
  globalThis.setTimeout = (fn, ms, ...args) => schedule(fn, ms, args, false);
  globalThis.setInterval = (fn, ms, ...args) => schedule(fn, ms, args, true);
  globalThis.clearTimeout = cancel;
  globalThis.clearInterval = cancel;
  if (typeof globalThis.queueMicrotask !== "function") {
    globalThis.queueMicrotask = (fn) => {
      Promise.resolve().then(fn);
    };
  }

  globalThis.__socode_fire = (id) => {
    const timer = timers.get(id);
    if (!timer) return;
    if (timer.repeat) startTimer(id, timer.repeat);
    else timers.delete(id);
    try {
      const result = timer.fn(...timer.args);
      if (result && typeof result.then === "function") {
        result.then(undefined, (error) => {
          check(error);
          logger.error("timer failed:", error);
        });
      }
    } catch (error) {
      check(error);
      logger.error("timer failed:", error);
    }
  };

  // --- Calls to the host ------------------------------------------------

  class SocodeError extends Error {
    constructor(error) {
      super(error && error.message ? error.message : "The call failed.");
      this.name = "SocodeError";
      this.code = (error && error.code) || "action_failed";
      this.retryable = Boolean(error && error.retryable);
      if (error && error.retryAfterMs !== undefined) this.retryAfterMs = error.retryAfterMs;
    }
  }

  const pending = new Map();
  let nextId = 1;
  const call = (method, params) =>
    new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject });
      try {
        send({ kind: "req", id, method, params: params === undefined ? {} : params });
      } catch (error) {
        pending.delete(id);
        reject(error);
      }
    });

  // --- Nodes (ui.md §3) ---------------------------------------------------
  //
  // `socode.ui.h(type, props, ...children)` and the JSX automatic runtime
  // (`jsx`, `jsxs`, `Fragment`) make elements. An element's `type` is a
  // component name of the catalog, `Fragment`, or a function component
  // called with its props. Rendering turns elements into wire nodes: every
  // node gets its key (`#<index>` when the author gave none), function props
  // become `{ "$cb": id }` with id = a hash of `path|prop`, and every prop is
  // copied as JSON so the plugin mutating its state later cannot change a
  // tree that was already sent.

  const ELEMENT = Symbol.for("socode.element");
  const Fragment = Symbol.for("socode.fragment");
  const MAX_NODES = 5000;
  const MAX_DEPTH = 64;
  const MAX_TREE_CHARS = 512 * 1024;

  const isElement = (value) => value !== null && typeof value === "object" && value.$$typeof === ELEMENT;

  const jsx = (type, props, key) => {
    let own = props || {};
    if (key === undefined && own.key !== undefined) key = own.key;
    if (own.key !== undefined) {
      own = { ...own };
      delete own.key;
    }
    return { $$typeof: ELEMENT, type, key: key === undefined || key === null ? null : String(key), props: own };
  };

  const h = (type, props, ...children) => {
    const own = { ...(props || {}) };
    if (children.length === 1) own.children = children[0];
    else if (children.length > 1) own.children = children;
    return jsx(type, own);
  };

  // FNV-1a, 32 bits, in base 36: short and stable across renders.
  const hash = (text) => {
    let value = 0x811c9dc5;
    for (let i = 0; i < text.length; i++) {
      value ^= text.charCodeAt(i);
      value = Math.imul(value, 0x01000193);
    }
    return (value >>> 0).toString(36);
  };

  // Children as a flat list of elements and strings: arrays and fragments
  // flattened, function components called, `null`, `undefined` and
  // booleans skipped.
  const expand = (value, out, depth) => {
    if (value === null || value === undefined || value === false || value === true) return;
    if (Array.isArray(value)) {
      for (const item of value) expand(item, out, depth);
      return;
    }
    if (typeof value === "string" || typeof value === "number" || typeof value === "bigint") {
      out.push(String(value));
      return;
    }
    if (!isElement(value)) throw new TypeError(`a child is not a node: ${format(value)}`);
    if (value.type === Fragment) {
      expand(value.props.children, out, depth);
      return;
    }
    if (typeof value.type === "function") {
      if (depth >= MAX_DEPTH) throw new RangeError("components nest too deep");
      const before = out.length;
      expand(value.type(value.props), out, depth + 1);
      // A component's key goes to the one node it rendered.
      if (value.key !== null && out.length === before + 1 && isElement(out[before]) && out[before].key === null) {
        out[before] = { ...out[before], key: value.key };
      }
      return;
    }
    out.push(value);
  };

  // An element as a wire node at `parent` (a path), `index` among its
  // siblings (-1 for the root). `ctx` collects callbacks and paths.
  const build = (element, parent, index, ctx, depth) => {
    if (typeof element.type !== "string") throw new TypeError("a node's type must be a component name");
    if (depth >= MAX_DEPTH) throw new RangeError(`the tree is deeper than ${MAX_DEPTH}`);
    if (++ctx.count > MAX_NODES) throw new RangeError(`the tree has more than ${MAX_NODES} nodes`);
    const key = element.key !== null ? element.key : index < 0 ? "root" : `#${index}`;
    if (key.includes("/")) throw new TypeError(`the key "${key}" has a "/"`);
    const path = parent ? `${parent}/${key}` : key;
    ctx.paths.add(path);
    const props = {};
    const sig = Object.create(null);
    for (const name of Object.keys(element.props)) {
      if (name === "children" || name === "key" || name === "$edit") continue;
      let value = element.props[name];
      if (typeof value === "function") value = { $cb: ctx.callback(path, name, value) };
      const text = value === undefined ? undefined : JSON.stringify(value);
      if (text === undefined) continue;
      sig[name] = text;
      props[name] = JSON.parse(text);
    }
    const edit = ctx.edits.get(path);
    if (edit !== undefined) {
      props.$edit = edit;
      sig.$edit = String(edit);
    }
    const items = [];
    expand(element.props.children, items, 0);
    const children = [];
    const keys = new Set();
    items.forEach((item, i) => {
      if (typeof item === "string") {
        children.push(item);
        return;
      }
      const node = build(item, path, i, ctx, depth + 1);
      if (keys.has(node.key)) throw new Error(`two children of ${path} have the key "${node.key}"`);
      keys.add(node.key);
      children.push(node);
    });
    const node = { type: element.type, key, props, children };
    // The props as JSON text, for diffing; not enumerable, so not sent.
    Object.defineProperty(node, "sig", { value: sig });
    return node;
  };

  // What `render()` returned, as the root node. Several roots, text or
  // nothing are wrapped in a `Stack`.
  const buildRoot = (result, ctx) => {
    const items = [];
    expand(result, items, 0);
    const root = items.length === 1 && typeof items[0] !== "string" ? items[0] : jsx("Stack", { children: items });
    return build(root, "", -1, ctx, 0);
  };

  // --- Patches (ui.md §5) -------------------------------------------------

  const hasText = (node) => node.children.some((child) => typeof child === "string");

  const diffNode = (before, after, path, ops) => {
    const text = hasText(before) || hasText(after);
    if (
      before.type !== after.type ||
      (text && JSON.stringify(before.children) !== JSON.stringify(after.children))
    ) {
      ops.push({ op: "replace", path, node: after });
      return;
    }
    const set = {};
    const unset = [];
    for (const name of Object.keys(after.sig)) {
      if (before.sig[name] !== after.sig[name]) set[name] = after.props[name];
    }
    for (const name of Object.keys(before.sig)) {
      if (!(name in after.sig)) unset.push(name);
    }
    if (Object.keys(set).length || unset.length) ops.push({ op: "props", path, set, unset });
    if (text) return;
    // Children by key: removals, then moves and inserts in final order, then
    // the kept children's own changes.
    const wanted = new Set(after.children.map((child) => child.key));
    const old = new Map();
    const order = [];
    for (const child of before.children) {
      if (wanted.has(child.key)) {
        old.set(child.key, child);
        order.push(child.key);
      } else {
        ops.push({ op: "remove", path: `${path}/${child.key}` });
      }
    }
    after.children.forEach((child, index) => {
      if (order[index] === child.key) return;
      if (old.has(child.key)) {
        order.splice(order.indexOf(child.key, index + 1), 1);
        order.splice(index, 0, child.key);
        ops.push({ op: "move", path: `${path}/${child.key}`, parent: path, index });
      } else {
        order.splice(index, 0, child.key);
        ops.push({ op: "insert", parent: path, index, node: child });
      }
    });
    for (const child of after.children) {
      const previous = old.get(child.key);
      if (previous) diffNode(previous, child, `${path}/${child.key}`, ops);
    }
  };

  // --- Frames -------------------------------------------------------------
  //
  // One timer of 16 ms flushes everything due: view renders (one per view
  // per frame, however often `update()` was called), stream data and
  // table/tree source patches.

  const FRAME_MS = 16;
  const dueViews = new Set();
  const dueStreams = new Set();
  const dueSources = new Set();
  let frameTimer = 0;

  const frame = () => {
    if (!frameTimer) frameTimer = schedule(runFrame, FRAME_MS, [], false);
  };

  const guarded = (what, fn, arg) => {
    try {
      fn(arg);
    } catch (error) {
      check(error);
      logger.error(`${what} failed:`, error);
    }
  };

  function runFrame() {
    frameTimer = 0;
    const viewList = [...dueViews];
    dueViews.clear();
    for (const view of viewList) guarded("render", flushView, view);
    const streamList = [...dueStreams];
    dueStreams.clear();
    for (const stream of streamList) guarded("stream", flushStream, stream);
    const sourceList = [...dueSources];
    dueSources.clear();
    for (const source of sourceList) guarded("source", flushSource, source);
  }

  // --- Views (ui.md §2, §4, §6) -----------------------------------------
  //
  // Each open view keeps the last tree the host ACCEPTED and at most one
  // revision in flight. A render diffs against the accepted tree and sends
  // `ui.patch` with `base` = the accepted revision, or `ui.render` when
  // there is nothing accepted yet, after `ui.resync` or a refused patch, or
  // when the patch would be larger than the tree. While a revision is in
  // flight, renders wait for its ack (or 1 s, after which the next one is a
  // full render). Callback tables are kept per revision and dropped once the
  // host acked a revision 32 newer.

  const KEEP_REVISIONS = 32;
  const MAX_TABLES = 64;
  const STALL_MS = 1000;
  const MAX_EDITS = 256;
  const MAX_STATE_CHARS = 64 * 1024;

  const viewFactories = new Map();
  const views = new Map();

  const request = (view, delay) => {
    if (view.closed) return;
    if (delay > FRAME_MS) {
      schedule(() => request(view, 0), delay, [], false);
      return;
    }
    dueViews.add(view);
    frame();
  };

  const update = (view) => {
    view.dirty = true;
    request(view, 0);
  };

  const updateAll = () => {
    for (const view of views.values()) update(view);
  };

  const errorMessage = (error) =>
    error && error.message ? String(error.message) : String(error);

  function flushView(view) {
    if (view.closed || !view.handle || (!view.dirty && !view.full)) return;
    // Hidden views render once shown, unless the host needs a tree now.
    if (!view.visible && view.accepted && !view.full) return;
    if (view.flight && Date.now() - view.flight.at < STALL_MS) return;
    view.dirty = false;
    const table = new Map();
    const ctx = {
      count: 0,
      paths: new Set(),
      edits: view.edits,
      callback(path, prop, fn) {
        const at = `${path}|${prop}`;
        let id = `c${hash(at)}`;
        while (table.has(id) && table.get(id).at !== at) id += "x";
        table.set(id, { fn, path, at });
        return id;
      },
    };
    let tree;
    let text;
    try {
      tree = buildRoot(view.handle.render(view.api), ctx);
      text = JSON.stringify(tree);
      if (text.length > MAX_TREE_CHARS) throw new RangeError("the tree is larger than 512 KiB");
    } catch (error) {
      check(error);
      const payload = { view: view.id, message: errorMessage(error) };
      if (error && error.stack) payload.stack = String(error.stack).slice(0, LOG_BYTES);
      send({ kind: "evt", event: "ui.error", payload });
      return;
    }
    // Edits of controls that left the tree are forgotten.
    for (const path of [...view.edits.keys()]) {
      if (!ctx.paths.has(path)) view.edits.delete(path);
    }
    const base = view.flight || view.full ? null : view.accepted;
    let message = null;
    if (base && base.tree.key === tree.key) {
      const ops = [];
      diffNode(base.tree, tree, tree.key, ops);
      if (!ops.length) {
        // Same tree on screen: its callbacks become the new closures.
        view.tables.set(base.rev, table);
        return;
      }
      if (JSON.stringify(ops).length < text.length) {
        message = { event: "ui.patch", payload: { view: view.id, rev: view.rev + 1, base: base.rev, ops } };
      }
    }
    view.rev += 1;
    const full = !message;
    if (full) message = { event: "ui.render", payload: { view: view.id, rev: view.rev, tree } };
    view.tables.set(view.rev, table);
    while (view.tables.size > MAX_TABLES) view.tables.delete(view.tables.keys().next().value);
    view.flight = { rev: view.rev, tree, full, at: Date.now() };
    view.full = false;
    const rev = view.rev;
    schedule(() => {
      if (view.flight && view.flight.rev === rev && view.dirty) request(view, 0);
    }, STALL_MS, [], false);
    send({ kind: "evt", event: message.event, payload: message.payload });
  }

  const onAck = (payload) => {
    const view = views.get(payload.view);
    if (!view || !view.flight || view.flight.rev !== payload.rev) return;
    const flight = view.flight;
    view.flight = null;
    if (payload.accepted) {
      view.accepted = { rev: flight.rev, tree: flight.tree };
      for (const rev of [...view.tables.keys()]) {
        if (rev < flight.rev - KEEP_REVISIONS) view.tables.delete(rev);
      }
      if (view.dirty) request(view, 0);
      return;
    }
    view.tables.delete(flight.rev);
    logger.warn(`view ${view.id}: revision ${flight.rev} refused${payload.reason ? `: ${payload.reason}` : ""}`);
    const delay = Number(payload.retryAfterMs) || 0;
    if (!flight.full) {
      // Maybe the patch was wrong: send the whole tree instead.
      view.full = true;
      request(view, delay);
    } else if (view.dirty) {
      request(view, delay);
    }
  };

  const onResync = (payload) => {
    const view = views.get(payload.view);
    if (!view) return;
    view.flight = null;
    view.full = true;
    request(view, 0);
  };

  const closeView = (view) => {
    if (view.closed) return;
    view.closed = true;
    views.delete(view.id);
    dueViews.delete(view);
    view.tables.clear();
    view.edits.clear();
    if (view.handle && typeof view.handle.dispose === "function") {
      try {
        const result = view.handle.dispose();
        if (result && typeof result.then === "function") {
          result.then(undefined, (error) => logger.error("dispose failed:", error));
        }
      } catch (error) {
        check(error);
        logger.error("dispose failed:", error);
      }
    }
  };

  const onVisibility = (payload) => {
    const view = views.get(payload.view);
    if (!view) return;
    view.visible = Boolean(payload.visible);
    view.api.visible = view.visible;
    if (view.handle && typeof view.handle.visibility === "function") {
      view.handle.visibility(view.visible);
    }
    if (view.visible && view.dirty) request(view, 0);
  };

  const openView = async (params) => {
    const factory = viewFactories.get(params.contribution);
    if (!factory) {
      throw new SocodeError({ code: "not_found", message: `No view handler for ${params.contribution}.` });
    }
    const existing = views.get(params.view);
    if (existing) closeView(existing);
    const view = {
      id: String(params.view),
      contribution: params.contribution,
      visible: params.visible !== false,
      handle: null,
      rev: 0,
      accepted: null,
      flight: null,
      full: false,
      dirty: true,
      closed: false,
      tables: new Map(),
      edits: new Map(),
    };
    view.api = {
      id: view.id,
      contribution: view.contribution,
      area: params.area,
      state: params.state === undefined ? null : params.state,
      props: params.props === undefined ? null : params.props,
      visible: view.visible,
      update: () => update(view),
      saveState(state) {
        const text = JSON.stringify(state === undefined ? null : state);
        if (text.length > MAX_STATE_CHARS) throw new RangeError("a view's state is at most 64 KiB");
        view.api.state = JSON.parse(text);
        if (!view.closed) send({ kind: "evt", event: "view.saveState", payload: { view: view.id, state: view.api.state } });
      },
      setFlags(disabled) {
        const list = Array.isArray(disabled) ? disabled.map(String) : [];
        if (!view.closed) send({ kind: "evt", event: "view.setFlags", payload: { view: view.id, disabled: list } });
      },
      close: () => call("ui.closeView", { view: view.id }),
    };
    views.set(view.id, view);
    let made = factory(view.api);
    if (made && typeof made.then === "function") made = await made;
    // `() => import("./panel.tsx")`: the module's default export renders.
    if (made && typeof made === "object" && typeof made.render !== "function" && "default" in made) {
      made = made.default;
    }
    if (typeof made === "function") made = { render: made };
    if (!made || typeof made.render !== "function") {
      views.delete(view.id);
      throw new TypeError(`the view handler for ${params.contribution} returned no render function`);
    }
    if (view.closed) return {};
    view.handle = made;
    request(view, 0);
    return {};
  };

  const onUiEvent = async (params) => {
    const view = views.get(params.view);
    const table = view && view.tables.get(params.rev);
    const entry = table && table.get(params.cb);
    if (!entry) return {};
    if (typeof params.edit === "number") {
      view.edits.delete(entry.path);
      view.edits.set(entry.path, params.edit);
      if (view.edits.size > MAX_EDITS) view.edits.delete(view.edits.keys().next().value);
    }
    const args = params.args;
    try {
      let result;
      if (Array.isArray(args)) result = entry.fn(...args);
      else if (args === undefined || args === null) result = entry.fn();
      else result = entry.fn(args);
      if (result && typeof result.then === "function") result = await result;
      // A handler's value (for example the items of `onContextMenu`).
      return result === undefined ? {} : { result };
    } finally {
      if (!view.closed) update(view);
    }
  };

  // --- Streams (protocol.md §8) -----------------------------------------
  //
  // `socode.streams.open()` returns at once; data written before the host
  // answered with the stream id is buffered. Data goes out once per frame,
  // in messages of at most 60 KiB, a few per frame, while there is credit
  // (1 MiB to start, more with `stream.credit`). Buffers are capped: past
  // the cap a log drops its oldest lines and sends a marker line saying how
  // many; a table stream keeps the last op per key; bytes drop the oldest
  // chunks.

  const START_CREDIT = 1024 * 1024;
  const MAX_CREDIT = 16 * 1024 * 1024;
  const MAX_MESSAGE = 60 * 1024;
  const MESSAGES_PER_FRAME = 4;
  const MAX_BUFFERED_LINES = 20000;
  const MAX_BUFFERED_CHARS = 4 * 1024 * 1024;
  const MAX_PENDING_ROWS = 200000;
  const KINDS = ["log", "table", "bytes"];
  const streams = new Map();

  const postEvent = (event, payloadJson) =>
    post(`{"kind":"evt","event":${JSON.stringify(event)},"payload":${payloadJson}}`);

  const MAX_LINE_CHARS = 16 * 1024;
  const cut = (text) => (text.length > MAX_LINE_CHARS ? text.slice(0, MAX_LINE_CHARS) : text);
  const lineOf = (line) => {
    if (typeof line === "string") return { text: cut(line) };
    if (line && typeof line === "object" && line.text !== undefined) {
      const out = { text: cut(String(line.text)) };
      if (line.level !== undefined) out.level = String(line.level);
      if (line.ts !== undefined) out.ts = line.ts;
      return out;
    }
    return { text: cut(format(line)) };
  };

  const openStream = (options) => {
    const opts = options || {};
    if (!KINDS.includes(opts.kind)) throw new TypeError(`a stream's kind is one of ${KINDS.join(", ")}`);
    const state = {
      id: null,
      kind: opts.kind,
      seq: 0,
      credit: START_CREDIT,
      lines: [],
      chars: 0,
      dropped: 0,
      ops: new Map(),
      chunks: [],
      ending: null,
      done: false,
    };
    const live = () => !state.done && !state.ending;
    const queue = () => {
      if (state.id !== null) {
        dueStreams.add(state);
        frame();
      }
    };
    const trim = () => {
      if (state.lines.length <= MAX_BUFFERED_LINES && state.chars <= MAX_BUFFERED_CHARS) return;
      // Drop down to three quarters of the cap at once, oldest first.
      let drop = 0;
      let chars = state.chars;
      const keep = (MAX_BUFFERED_LINES * 3) >> 2;
      while (drop < state.lines.length && (state.lines.length - drop > keep || chars > (MAX_BUFFERED_CHARS * 3) / 4)) {
        chars -= state.lines[drop].text.length + 32;
        drop++;
      }
      state.lines.splice(0, drop);
      state.chars = chars;
      state.dropped += drop;
    };
    const stream = {
      kind: state.kind,
      oncancel: null,
      get id() {
        return state.id;
      },
      toJSON: () => state.id,
      write(input) {
        if (state.kind !== "log") throw new TypeError("write is for log streams");
        if (!live()) return;
        for (const item of Array.isArray(input) ? input : [input]) {
          const line = lineOf(item);
          state.lines.push(line);
          state.chars += line.text.length + 32;
        }
        trim();
        queue();
      },
      upsert(rows) {
        if (state.kind !== "table") throw new TypeError("upsert is for table streams");
        if (!live()) return;
        for (const row of Array.isArray(rows) ? rows : [rows]) {
          const key = String(row.key);
          state.ops.delete(key);
          state.ops.set(key, { op: "upsert", key, cells: row.cells || {} });
        }
        if (state.ops.size > MAX_PENDING_ROWS) throw new RangeError("too many rows waiting to be sent");
        queue();
      },
      remove(keys) {
        if (state.kind !== "table") throw new TypeError("remove is for table streams");
        if (!live()) return;
        for (const key of Array.isArray(keys) ? keys : [keys]) {
          state.ops.delete(String(key));
          state.ops.set(String(key), { op: "remove", key: String(key) });
        }
        queue();
      },
      bytes(data) {
        if (state.kind !== "bytes") throw new TypeError("bytes is for bytes streams");
        if (!live()) return;
        // Pieces of 48 KiB, a multiple of 4 so each stays valid base64.
        const text = String(data);
        for (let at = 0; at < text.length; at += 48 * 1024) {
          const chunk = text.slice(at, at + 48 * 1024);
          state.chunks.push(chunk);
          state.chars += chunk.length;
        }
        while (state.chars > MAX_BUFFERED_CHARS && state.chunks.length > 1) {
          state.chars -= state.chunks.shift().length;
        }
        queue();
      },
      end(reason, message) {
        if (!live()) return;
        state.ending = { reason: reason === "error" ? "error" : "done" };
        if (message !== undefined) state.ending.message = String(message);
        queue();
      },
      cancel() {
        if (state.done) return;
        if (state.id !== null) send({ kind: "evt", event: "stream.cancel", payload: { stream: state.id } });
        finish(state);
      },
    };
    state.stream = stream;
    const params = { kind: state.kind };
    if (opts.title !== undefined) params.title = String(opts.title);
    if (opts.capacity !== undefined) params.capacity = opts.capacity;
    stream.ready = call("stream.open", params).then(
      (result) => {
        if (state.done) {
          send({ kind: "evt", event: "stream.cancel", payload: { stream: result.stream } });
          return stream;
        }
        state.id = result.stream;
        streams.set(state.id, state);
        queue();
        // Views naming this stream in their props render again with its id.
        updateAll();
        return stream;
      },
      (error) => {
        logger.error("stream.open failed:", error);
        finish(state);
        throw error;
      },
    );
    stream.ready.then(undefined, () => {});
    return stream;
  };

  function finish(state) {
    state.done = true;
    state.lines = [];
    state.chunks = [];
    state.ops.clear();
    state.chars = 0;
    dueStreams.delete(state);
    if (state.id !== null) streams.delete(state.id);
  }

  // Sends one `stream.data` with what fits in `room` characters; returns
  // whether it sent anything.
  const sendData = (state, room) => {
    let body = "";
    if (state.kind === "log") {
      const parts = [];
      let size = 0;
      if (state.dropped) {
        const marker = JSON.stringify({ text: `… ${state.dropped} lines dropped` });
        parts.push(marker);
        size += marker.length + 1;
      }
      let taken = 0;
      for (; taken < state.lines.length; taken++) {
        const part = JSON.stringify(state.lines[taken]);
        // The first item may use all the credit; later ones the message size.
        if (size + part.length + 1 > (parts.length ? room : state.credit)) break;
        parts.push(part);
        size += part.length + 1;
      }
      if (!parts.length) return false;
      for (let i = 0; i < taken; i++) state.chars -= state.lines[i].text.length + 32;
      state.lines.splice(0, taken);
      state.dropped = 0;
      body = `"lines":[${parts.join(",")}]`;
    } else if (state.kind === "table") {
      const parts = [];
      const taken = [];
      let size = 0;
      for (const [key, op] of state.ops) {
        const part = JSON.stringify(op);
        if (size + part.length + 1 > (parts.length ? room : state.credit)) break;
        parts.push(part);
        taken.push(key);
        size += part.length + 1;
      }
      if (!parts.length) return false;
      for (const key of taken) state.ops.delete(key);
      body = `"ops":[${parts.join(",")}]`;
    } else {
      if (!state.chunks.length || state.chunks[0].length + 16 > state.credit) return false;
      const chunk = state.chunks.shift();
      state.chars -= chunk.length;
      body = `"data":${JSON.stringify(chunk)}`;
    }
    state.seq += 1;
    const payload = `{"stream":${JSON.stringify(state.id)},"seq":${state.seq},${body}}`;
    postEvent("stream.data", payload);
    state.credit -= payload.length;
    return true;
  };

  const buffered = (state) =>
    state.lines.length > 0 || state.dropped > 0 || state.ops.size > 0 || state.chunks.length > 0;

  function flushStream(state) {
    if (state.done || state.id === null) return;
    let sent = 0;
    while (buffered(state) && sent < MESSAGES_PER_FRAME) {
      const room = Math.min(MAX_MESSAGE, state.credit);
      if (room <= 0 || !sendData(state, room)) break;
      sent++;
    }
    if (buffered(state)) {
      // More next frame; out of credit waits for `stream.credit`.
      if (sent === MESSAGES_PER_FRAME) {
        dueStreams.add(state);
        frame();
      }
      return;
    }
    if (state.ending) {
      const payload = { stream: state.id, ...state.ending };
      send({ kind: "evt", event: "stream.end", payload });
      finish(state);
    }
  }

  const onCredit = (payload) => {
    const state = streams.get(payload.stream);
    if (!state) return;
    state.credit = Math.min(MAX_CREDIT, state.credit + (Number(payload.bytes) || 0));
    dueStreams.add(state);
    frame();
  };

  const onStreamCancel = (payload) => {
    const state = streams.get(payload.stream);
    if (!state) return;
    finish(state);
    const fn = state.stream.oncancel;
    if (typeof fn === "function") {
      const result = fn();
      if (result && typeof result.then === "function") {
        result.then(undefined, (error) => logger.error("oncancel failed:", error));
      }
    }
  };

  // --- Table and tree sources (ui.md §8.1, §8.2) -------------------------
  //
  // `socode.ui.table(id)` / `socode.ui.tree(id)` collect changes per key
  // (the last change of a key wins) and send them as `table.patch` /
  // `tree.patch` once per frame. The host keeps the rows.

  const REMOVED = Symbol("removed");
  const sources = new Map();

  const sourceOf = (kind, id) => {
    if (typeof id !== "string" || !id) throw new TypeError(`a ${kind} source needs an id`);
    const name = `${kind}:${id}`;
    const existing = sources.get(name);
    if (existing) return existing.handle;
    const state = { kind, id, cleared: false, pending: new Map() };
    const queue = () => {
      dueSources.add(state);
      frame();
    };
    state.handle = {
      id,
      toJSON: () => id,
      upsert(list) {
        for (const item of Array.isArray(list) ? list : [list]) {
          if (!item || item.key === undefined || item.key === null) {
            throw new TypeError(`a ${kind} ${kind === "table" ? "row" : "item"} needs a key`);
          }
          const key = String(item.key);
          state.pending.delete(key);
          state.pending.set(key, item);
        }
        if (state.pending.size > MAX_PENDING_ROWS) throw new RangeError("too many changes waiting to be sent");
        queue();
      },
      remove(keys) {
        for (const key of Array.isArray(keys) ? keys : [keys]) {
          state.pending.delete(String(key));
          state.pending.set(String(key), REMOVED);
        }
        queue();
      },
      clear() {
        state.pending.clear();
        state.cleared = true;
        queue();
      },
    };
    sources.set(name, state);
    return state.handle;
  };

  function flushSource(state) {
    const field = state.kind === "table" ? "rows" : "items";
    let sent = 0;
    while ((state.cleared || state.pending.size) && sent < MESSAGES_PER_FRAME * 2) {
      const groups = [];
      let size = 0;
      if (state.cleared) {
        groups.push({ clear: true });
        state.cleared = false;
        size += 16;
      }
      const taken = [];
      let group = null;
      for (const [key, item] of state.pending) {
        const removing = item === REMOVED;
        const part = removing ? JSON.stringify(key) : JSON.stringify(item);
        if (size + part.length + 1 > MAX_MESSAGE && (taken.length || groups.length)) break;
        if (!group || group.removing !== removing) {
          group = { removing, parts: [] };
          groups.push(group);
        }
        group.parts.push(part);
        taken.push(key);
        size += part.length + 1;
      }
      for (const key of taken) state.pending.delete(key);
      const ops = groups.map((g) =>
        g.clear
          ? '{"op":"clear"}'
          : g.removing
            ? `{"op":"remove","keys":[${g.parts.join(",")}]}`
            : `{"op":"upsert",${JSON.stringify(field)}:[${g.parts.join(",")}]}`,
      );
      postEvent(`${state.kind}.patch`, `{"source":${JSON.stringify(state.id)},"ops":[${ops.join(",")}]}`);
      sent++;
    }
    if (state.cleared || state.pending.size) {
      dueSources.add(state);
      frame();
    }
  }

  // The catalog v1 (ui.md §7), for `socode.ui.has`.
  const CATALOG = new Set([
    "Stack", "Row", "Grid", "Split", "Tabs", "Tab", "Toolbar", "Card", "Separator", "Scroll",
    "Collapsible", "Field", "Text", "Heading", "Badge", "Icon", "Code", "Link", "Markdown",
    "KeyValue", "Callout", "EmptyState", "RelativeTime", "Progress", "Steps", "Spinner", "Image",
    "Button", "IconButton", "Input", "Textarea", "Switch", "Checkbox", "Select", "Radio", "Slider",
    "Menu", "List", "ListItem", "Table", "Tree", "LogView", "DiffView", "Terminal", "CodeView",
  ]);
  let catalogVersion = 1;

  const jsxRuntime = { jsx, jsxs: jsx, jsxDEV: jsx, Fragment, h, createElement: h };
  globalThis.__socode_jsx = jsxRuntime;

  // Events from the host that belong to views and streams.
  const runtimeEvents = {
    "ui.ack": onAck,
    "ui.resync": onResync,
    "view.visibility": onVisibility,
    "view.close": (payload) => {
      const view = views.get(payload.view);
      if (view) closeView(view);
    },
    "stream.credit": onCredit,
    "stream.cancel": onStreamCancel,
  };

  // --- What the plugin registers ------------------------------------------

  const commands = new Map();
  const listeners = new Map();
  let methods = [];
  let activated = false;
  let deactivate = null;

  const register = (map, kind) => (id, fn) => {
    if (activated) throw new Error(`register ${kind} while activate runs`);
    if (typeof id !== "string" || typeof fn !== "function") {
      throw new TypeError(`${kind}: an id and a function`);
    }
    map.set(id, fn);
  };

  const socode = {
    call,
    host: { has: (name) => methods.includes(name) },
    commands: { handle: register(commands, "commands") },
    events: {
      on(name, fn) {
        if (activated) throw new Error("register events while activate runs");
        if (typeof name !== "string" || typeof fn !== "function") {
          throw new TypeError("events: a name and a function");
        }
        const list = listeners.get(name) || [];
        list.push(fn);
        listeners.set(name, list);
      },
    },
    views: { handle: register(viewFactories, "views") },
    ui: {
      h,
      jsx,
      jsxs: jsx,
      Fragment,
      table: (id) => sourceOf("table", id),
      tree: (id) => sourceOf("tree", id),
      has: (component) => catalogVersion >= 1 && CATALOG.has(component),
      get catalog() {
        return catalogVersion;
      },
    },
    streams: { open: openStream },
    log: logger,
    SocodeError,
  };

  // `storage.get` becomes socode.storage.get(params), and so on for every
  // method the host serves this plugin.
  const addMethods = (names) => {
    for (const name of names) {
      const dot = name.lastIndexOf(".");
      if (dot <= 0) continue;
      const space = name.slice(0, dot);
      const member = name.slice(dot + 1);
      let target = socode;
      for (const part of space.split(".")) {
        if (target[part] === undefined) target[part] = {};
        target = target[part];
      }
      if (typeof target === "object" && target[member] === undefined) {
        target[member] = (params) => call(name, params);
      }
    }
  };

  // --- Requests from the host -------------------------------------------

  const errorOf = (error) => {
    if (error instanceof SocodeError) {
      return { code: error.code, message: error.message, retryable: error.retryable };
    }
    const message = error && error.message ? String(error.message) : String(error);
    return { code: "action_failed", message, retryable: false };
  };

  const fail = (code, message) => new SocodeError({ code, message });

  const handlers = {
    async init(params) {
      const main = globalThis.__socode_main || {};
      delete globalThis.__socode_main;
      methods = Array.isArray(params.methods) ? params.methods : [];
      addMethods(methods);
      socode.plugin = params.plugin || {};
      socode.settings = Object.assign(socode.settings || {}, {
        values: params.settings || {},
      });
      socode.theme = params.theme || {};
      socode.locale = params.locale || "";
      socode.capabilities = params.capabilities || [];
      if (params.ui && typeof params.ui.catalog === "number") catalogVersion = params.ui.catalog;
      const activate = typeof main.default === "function" ? main.default : main.activate;
      if (typeof activate !== "function") {
        throw fail("action_failed", "The plugin's main file exports no activate function.");
      }
      if (typeof main.deactivate === "function") deactivate = main.deactivate;
      await activate(socode);
      activated = true;
      return {
        protocol: 1,
        encoding: "json",
        sdk: SDK,
        handlers: {
          commands: [...commands.keys()],
          events: [...listeners.keys()],
          views: [...viewFactories.keys()],
          agentTools: [],
          hooks: [],
        },
      };
    },

    async "command.invoke"(params) {
      const handler = commands.get(params.command);
      if (!handler) throw fail("unknown_method", `No handler for ${params.command}.`);
      const result = await handler(params.args, params.context || {});
      if (typeof result === "string") return { message: result };
      if (result && typeof result.message === "string") return { message: result.message };
      return {};
    },

    async "event.deliver"(params) {
      for (const listener of listeners.get(params.event) || []) {
        await listener(params.payload);
      }
      return {};
    },

    "view.open": openView,

    "ui.event": onUiEvent,

    async shutdown() {
      if (deactivate) {
        try {
          await deactivate();
        } catch (error) {
          logger.error("deactivate failed:", error);
        }
      }
      return {};
    },
  };

  const respond = (id, result) => {
    try {
      send({ kind: "res", id, result });
    } catch (error) {
      send({ kind: "res", id, error: errorOf(error) });
    }
  };

  const handle = async (message) => {
    const handler = Object.prototype.hasOwnProperty.call(handlers, message.method)
      ? handlers[message.method]
      : null;
    try {
      if (!handler) throw fail("unknown_method", `The plugin does not serve ${message.method}.`);
      if (!activated && message.method !== "init" && message.method !== "shutdown") {
        throw fail("unavailable", "The plugin is still starting.");
      }
      respond(message.id, (await handler(message.params || {})) || {});
    } catch (error) {
      check(error);
      if (!(error instanceof SocodeError)) logger.error(`${message.method} failed:`, error);
      send({ kind: "res", id: message.id, error: errorOf(error) });
    }
    if (message.method === "shutdown") exit();
  };

  globalThis.__socode_deliver = (json) => {
    const message = JSON.parse(json);
    switch (message.kind) {
      case "res": {
        const waiting = pending.get(message.id);
        if (!waiting) return;
        pending.delete(message.id);
        if (message.error) waiting.reject(new SocodeError(message.error));
        else waiting.resolve(message.result);
        return;
      }
      case "req":
        handle(message);
        return;
      case "evt":
        if (Object.prototype.hasOwnProperty.call(runtimeEvents, message.event)) {
          try {
            runtimeEvents[message.event](message.payload || {});
          } catch (error) {
            check(error);
            logger.error(`${message.event} failed:`, error);
          }
          return;
        }
        for (const listener of listeners.get(message.event) || []) {
          try {
            const result = listener(message.payload);
            if (result && typeof result.then === "function") {
              result.then(undefined, (error) => {
                check(error);
                logger.error(`${message.event} failed:`, error);
              });
            }
          } catch (error) {
            check(error);
            logger.error(`${message.event} failed:`, error);
          }
        }
        return;
      default:
        // `cancel`: host calls are not cancellable yet; the answer is dropped.
        return;
    }
  };
})();
