// {{name}}: a SOCode script plugin written as one ES module, so it needs no
// build step. SOCode runs it in QuickJS and calls `activate` with the
// `socode` object. Each `socode.<namespace>.<method>(params)` is a host call
// that SOCode checks against the capabilities in socode-plugin.json; add a
// capability there before you call a method that needs one.

let count = 0;

export default function activate(socode) {
  // Handlers are registered inside activate; later registrations fail.
  socode.commands.handle("hello", async () => {
    count += 1;
    await socode.statusItem.update({ id: "status", text: `{{name}} x${count}`, tone: "success" });
    console.log(`said hello (${count})`);
    return `Hello from {{name}} (${count})`;
  });
  console.log("{{name}} started");
}

export function deactivate() {
  console.log("{{name}} stopped");
}
