// The document bridge of a plugin editor page (docs/native/plugins/ui.md §10).
// Served as the page's first script, before any of its own: it defines
// `window.socode` and, for editors written for Orca, the same object as
// `window.orca`. It talks to SOCode over its own origin:
//   POST /__socode/api      {op, ...}  -> {ok, value} | {ok:false, error}
//   GET  /__socode/events              -> [event, ...] (long poll)
// SOCode owns the file: the page only sends whole documents, against the
// version it last received, and is told when the file changed elsewhere.
(() => {
  'use strict';
  const cfg = globalThis.__SOCODE_CFG;
  delete globalThis.__SOCODE_CFG;
  const root = document.documentElement;

  const style = document.createElement('style');
  style.id = 'socode-design-tokens';
  (document.head || root).appendChild(style);
  const applyTheme = (theme) => {
    root.classList.toggle('dark', theme.dark);
    root.classList.toggle('light', !theme.dark);
    root.style.colorScheme = theme.dark ? 'dark' : 'light';
    style.textContent = `:root{${theme.tokens}}`;
  };
  applyTheme(cfg.theme);

  // Bytes travel as base64 in JSON; pages see ArrayBuffers, as Orca gives.
  const fromBase64 = (text) => {
    const binary = atob(text);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    return bytes.buffer;
  };
  const toBase64 = (buffer) => {
    const bytes = new Uint8Array(buffer);
    let binary = '';
    for (let i = 0; i < bytes.length; i += 0x8000) {
      binary += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
    }
    return btoa(binary);
  };
  const incoming = (doc) => {
    if (doc?.content?.kind === 'bytes' && typeof doc.content.base64 === 'string') {
      doc.content = { kind: 'bytes', bytes: fromBase64(doc.content.base64) };
    }
    return doc;
  };
  const outgoing = (content) =>
    content?.kind === 'bytes' ? { kind: 'bytes', base64: toBase64(content.bytes) } : content;

  const headers = { 'x-socode-session': cfg.session };
  const call = async (op, body = {}) => {
    const response = await fetch('/__socode/api', {
      method: 'POST',
      headers: { ...headers, 'content-type': 'application/json' },
      body: JSON.stringify({ op, ...body }),
    });
    const reply = await response.json();
    if (!reply.ok) {
      const error = new Error(reply.error?.message || 'SOCode refused the call');
      error.code = reply.error?.code || 'action_failed';
      throw error;
    }
    return reply.value;
  };

  const flushListeners = new Set();
  const documentListeners = new Set();
  let current = null;
  const delivered = (doc) => {
    current = doc;
    for (const listener of [...documentListeners]) {
      try {
        listener(doc);
      } catch (error) {
        console.error(error);
      }
    }
  };
  const first = call('subscribe').then(incoming).then((doc) => {
    delivered(doc);
    return doc;
  });

  const handle = async (event) => {
    if (event.type === 'document') {
      delivered(incoming(event.document));
    } else if (event.type === 'theme') {
      applyTheme(event.theme);
    } else if (event.type === 'flush') {
      // Every listener settles before SOCode saves the file.
      await Promise.allSettled([...flushListeners].map((f) => Promise.resolve().then(f)));
      call('flushed', { id: event.id }).catch(() => {});
    }
  };
  (async () => {
    for (;;) {
      let events;
      try {
        const response = await fetch('/__socode/events', { headers });
        if (response.status === 410) return;
        events = await response.json();
      } catch {
        await new Promise((resolve) => setTimeout(resolve, 500));
        continue;
      }
      for (const event of events) await handle(event);
    }
  })();

  // ⌘S / Ctrl+S saves the file, as in SOCode's own editor.
  window.addEventListener(
    'keydown',
    (event) => {
      const mod = navigator.platform.startsWith('Mac') ? event.metaKey : event.ctrlKey;
      if (mod && !event.shiftKey && !event.altKey && event.key.toLowerCase() === 's') {
        event.preventDefault();
        event.stopPropagation();
        call('save').catch(() => {});
      }
    },
    true,
  );

  // A document session: the plugin decodes and encodes; this keeps the
  // version, sends edits one at a time after a pause, and merges when the
  // file changed elsewhere meanwhile.
  const session = async ({ decode, encode, merge, debounceMs = 250 }) => {
    const doc = await first;
    let base = { version: doc.version, value: decode(doc.content) };
    let value = base.value;
    let readOnly = doc.readOnly;
    let pending = false;
    let sending = null;
    let timer = null;
    const replaced = new Set();
    const replace = (next) => {
      value = next;
      for (const listener of [...replaced]) {
        try {
          listener(next);
        } catch (error) {
          console.error(error);
        }
      }
    };
    const rebase = (outside) => {
      const outsideValue = decode(outside.content);
      const merged = pending && merge ? merge(base.value, outsideValue, value) : outsideValue;
      base = { version: outside.version, value: outsideValue };
      replace(merged);
    };
    const send = async () => {
      while (sending) await sending;
      if (!pending || readOnly) return;
      pending = false;
      const mine = value;
      sending = (async () => {
        try {
          await call('applyEdit', {
            baseVersion: base.version,
            content: outgoing(encode(mine)),
          });
          base = { version: base.version, value: mine };
        } catch (error) {
          if (error.code !== 'conflict') throw error;
          pending = true;
          rebase(incoming(await call('subscribe')));
        }
      })();
      try {
        await sending;
      } finally {
        sending = null;
      }
      if (pending) await send();
    };
    const schedule = () => {
      clearTimeout(timer);
      timer = setTimeout(() => send().catch((error) => console.error(error)), debounceMs);
    };
    const onDocument = (outside) => {
      readOnly = outside.readOnly;
      if (outside.version === base.version) return;
      rebase(outside);
      if (pending) schedule();
    };
    documentListeners.add(onDocument);
    const flush = async () => {
      clearTimeout(timer);
      await send();
    };
    flushListeners.add(flush);
    return {
      get value() {
        return value;
      },
      get readOnly() {
        return readOnly;
      },
      change(next) {
        value = next;
        pending = true;
        schedule();
      },
      flush,
      onReplace(listener) {
        replaced.add(listener);
        return { dispose: () => replaced.delete(listener) };
      },
      dispose() {
        clearTimeout(timer);
        replaced.clear();
        documentListeners.delete(onDocument);
        flushListeners.delete(flush);
      },
    };
  };

  const methods = ['document.session', 'document.onDidChange', 'document.get', 'editor.flush'];
  const api = Object.freeze({
    document: Object.freeze({
      session,
      get: () => first.then(() => current),
      onDidChange(listener) {
        documentListeners.add(listener);
        // The current document first, as soon as there is one.
        first.then(() => documentListeners.has(listener) && listener(current));
        return { dispose: () => documentListeners.delete(listener) };
      },
    }),
    on(name, listener) {
      if (name !== 'editor.flush') return { dispose() {} };
      flushListeners.add(listener);
      return { dispose: () => flushListeners.delete(listener) };
    },
    host: Object.freeze({ has: (method) => methods.includes(method) }),
    locale: cfg.locale,
  });
  Object.defineProperty(globalThis, 'socode', { value: api });
  Object.defineProperty(globalThis, 'orca', { value: api });
})();
