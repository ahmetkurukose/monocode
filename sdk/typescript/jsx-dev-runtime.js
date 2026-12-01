// The development JSX runtime (`jsxDEV`), for builds with `jsxDev: true`.
// Source positions are ignored.

const runtime = () => {
  const jsx = globalThis.__socode_jsx;
  if (!jsx) throw new Error("@socode/plugin: elements can only be made inside the SOCode plugin host");
  return jsx;
};

export const Fragment = Symbol.for("socode.fragment");

export function jsxDEV(type, props, key) {
  return runtime().jsxDEV(type, props, key);
}
