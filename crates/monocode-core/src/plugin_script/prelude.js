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
          views: [],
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
