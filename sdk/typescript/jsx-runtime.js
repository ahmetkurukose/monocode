// The JSX automatic runtime for `jsxImportSource: "@socode/plugin"`. It
// forwards to the plugin host's runtime (`globalThis.__socode_jsx`), so the
// bundle carries no element code of its own.

const runtime = () => {
  const jsx = globalThis.__socode_jsx;
  if (!jsx) throw new Error("@socode/plugin: elements can only be made inside the SOCode plugin host");
  return jsx;
};

export const Fragment = Symbol.for("socode.fragment");

export function jsx(type, props, key) {
  return runtime().jsx(type, props, key);
}

export function jsxs(type, props, key) {
  return runtime().jsxs(type, props, key);
}
