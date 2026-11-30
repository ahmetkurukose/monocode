// Hello Script: a SOCode script plugin written as one ES module, so it needs
// no build step. SOCode runs it in QuickJS inside its plugin host and calls
// `activate` with the `socode` object (docs/native/plugins/authoring.md).
// Every `socode.<namespace>.<method>(params)` is a host call that SOCode
// checks against the capabilities in socode-plugin.json.

let reset = null;

async function sayHi(_args, context) {
  const stored = await socode().storage.get({ key: "count" });
  const count = ((stored && stored.value) || 0) + 1;
  await socode().storage.set({ key: "count", value: count });
  await socode().statusItem.update({ id: "count", text: `Hello JS x${count}`, tone: "success" });
  // Back to a quiet chip after a moment: timers run inside the plugin host.
  clearTimeout(reset);
  reset = setTimeout(() => {
    socode().statusItem.update({ id: "count", text: `Hello JS x${count}`, tone: "quiet" });
  }, 1500);
  const project = (context && context.project) || "no project";
  await socode().notifications.show({ title: "Hi!", body: `Said hi ${count} times, in ${project}.` });
  console.log(`said hi (${count})`);
  return `Hello from a script plugin (${count})`;
}

let api = null;
const socode = () => api;

// Each save shows in the status item's tooltip.
function saved(file) {
  const name = String(file.path).split("/").pop();
  return socode().statusItem.update({ id: "count", tooltip: `Last saved: ${name}` });
}

export default function activate(host) {
  api = host;
  host.commands.handle("say-hi", sayHi);
  host.events.on("editor.saved", saved);
  console.log("Hello Script started");
}

export function deactivate() {
  clearTimeout(reset);
}
