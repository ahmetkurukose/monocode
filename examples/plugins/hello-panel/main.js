// Hello Panel: a SOCode script plugin with views, written as one ES module
// so it needs no build step. Without JSX, `socode.ui.h(type, props,
// ...children)` makes the nodes (docs/native/plugins/ui.md). The todos live
// in the plugin's storage; the table's rows live in SOCode (`socode.ui.table`)
// and the log lines in a stream, so neither goes through the tree.

let socode = null;
let todos = [];
let loaded = null;
let showDone = true;
const views = new Set();

const COLUMNS = [
  { id: "title", title: "Todo", width: "fill", sortable: true },
  { id: "state", title: "State", width: 90, kind: "badge" },
  { id: "added", title: "Added", width: 90, kind: "relativeTime", sortable: true },
];

const rowOf = (todo) => ({
  key: todo.id,
  cells: {
    title: todo.title,
    state: todo.done ? { text: "Done", tone: "success" } : { text: "Open", tone: "accent" },
    added: todo.added,
  },
});

// The table shows what the switch allows; the host filters by the input.
function publish() {
  const table = socode.ui.table("todos");
  table.clear();
  table.upsert(todos.filter((t) => showDone || !t.done).map(rowOf));
  for (const view of views) view.update();
}

function load() {
  if (!loaded) {
    loaded = socode.storage.get({ key: "todos" }).then(({ value }) => {
      todos = Array.isArray(value) ? value : [];
      publish();
    });
  }
  return loaded;
}

async function save() {
  publish();
  await socode.storage.set({ key: "todos", value: todos });
}

function add(title) {
  const text = String(title || "").trim();
  if (!text) return;
  todos.push({ id: `t${Date.now().toString(36)}`, title: text, done: false, added: Date.now() });
  return save();
}

function toggle(key) {
  const todo = todos.find((t) => t.id === key);
  if (todo) todo.done = !todo.done;
  return save();
}

function clearDone() {
  todos = todos.filter((t) => !t.done);
  return save();
}

// One open view: its own draft text, selected tab and log stream.
function todoView(view) {
  const h = socode.ui.h;
  const saved = view.state || {};
  let draft = "";
  let tab = saved.tab || "todos";
  const log = socode.streams.open({ kind: "log", title: "Hello Panel" });
  let ticks = 0;
  const timer = setInterval(() => {
    ticks += 1;
    const open = todos.filter((t) => !t.done).length;
    log.write({ text: `tick ${ticks}: ${open} open of ${todos.length}`, level: ticks % 10 ? "info" : "warn" });
  }, 1000);
  log.oncancel = () => clearInterval(timer);
  views.add(view);
  load();

  const toolbar = () =>
    h(
      "Toolbar",
      { key: "bar" },
      h("Input", {
        key: "draft",
        value: draft,
        placeholder: "New todo, or filter",
        filterFor: "todos",
        onChange: (value) => {
          draft = value;
        },
        onSubmit: (value) => {
          draft = "";
          return add(value);
        },
      }),
      h("Button", {
        key: "add",
        label: "Add",
        icon: "plus",
        tone: "accent",
        disabled: !draft.trim(),
        onPress: () => {
          const text = draft;
          draft = "";
          return add(text);
        },
      }),
      h("Switch", {
        key: "done",
        label: "Show done",
        checked: showDone,
        onChange: (checked) => {
          showDone = Boolean(checked);
          publish();
        },
      }),
    );

  const table = () =>
    h("Table", {
      key: "table",
      source: "todos",
      columns: COLUMNS,
      sort: { column: "added", direction: "desc" },
      selection: "single",
      emptyText: "Nothing to do",
      onActivate: ({ key }) => toggle(key),
    });

  const render = () => {
    const open = todos.filter((t) => !t.done).length;
    const doneCount = todos.length - open;
    return h(
      "Stack",
      { key: "root", gap: "s", padding: "s", height: "fill" },
      h("Heading", { key: "title", level: view.area === "mode" ? 1 : 3 }, "Todos"),
      h("Text", { key: "count", tone: "muted", size: "s" }, `${open} open, ${doneCount} done`),
      toolbar(),
      h(
        "Tabs",
        {
          key: "tabs",
          value: tab,
          onChange: (value) => {
            tab = value;
            view.saveState({ tab });
          },
        },
        h("Tab", { key: "todos", id: "todos", title: "Todos", badge: open }, table()),
        h(
          "Tab",
          { key: "log", id: "log", title: "Log", icon: "terminal" },
          h("LogView", { key: "log", stream: log, follow: true, highlight: "auto", maxLines: 5000 }),
        ),
      ),
      doneCount > 0 &&
        h("Button", { key: "clear", label: `Clear ${doneCount} done`, variant: "ghost", onPress: clearDone }),
    );
  };

  return {
    render,
    dispose() {
      views.delete(view);
      clearInterval(timer);
      log.end();
    },
  };
}

export default function activate(host) {
  socode = host;
  host.views.handle("todos", todoView);
  host.views.handle("board", todoView);
  console.log("Hello Panel started");
}
