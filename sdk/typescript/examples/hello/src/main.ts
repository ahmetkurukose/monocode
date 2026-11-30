// Hello TypeScript: the hello-script example (examples/plugins/hello-script)
// written in TypeScript and bundled with esbuild into dist/main.js. SOCode
// runs the bundle in QuickJS inside its plugin host and calls `activate`
// with the `socode` object. Every `socode.<namespace>.<method>(params)` is a
// host call that SOCode checks against the capabilities in
// socode-plugin.json.

import type { CommandHandler, EditorEvent, Socode } from "@socode/plugin";

let socode: Socode;
let reset: number | undefined;

const sayHi: CommandHandler = async (_args, context) => {
  const stored = await socode.storage.get({ key: "count" });
  const count = (typeof stored.value === "number" ? stored.value : 0) + 1;
  await socode.storage.set({ key: "count", value: count });
  await socode.statusItem.update({ id: "count", text: `Hello TS x${count}`, tone: "success" });
  // Back to a quiet chip after a moment: timers run inside the plugin host.
  clearTimeout(reset);
  reset = setTimeout(() => {
    void socode.statusItem.update({ id: "count", text: `Hello TS x${count}`, tone: "quiet" });
  }, 1500);
  const project = context.project ?? "no project";
  await socode.notifications.show({ title: "Hi!", body: `Said hi ${count} times, in ${project}.` });
  console.log(`said hi (${count})`);
  return `Hello from a TypeScript plugin (${count})`;
};

// Each save shows in the status item's tooltip.
async function saved(file: EditorEvent): Promise<void> {
  const name = file.path.split("/").pop() ?? file.path;
  await socode.statusItem.update({ id: "count", tooltip: `Last saved: ${name}` });
}

export default function activate(host: Socode): void {
  socode = host;
  socode.commands.handle("say-hi", sayHi);
  socode.events.on("editor.saved", saved);
  console.log("Hello TypeScript started");
}

export function deactivate(): void {
  clearTimeout(reset);
}
