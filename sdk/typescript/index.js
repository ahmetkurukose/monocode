// The runtime part of `@socode/plugin`: each catalog component's name as a
// constant (so `<Button />` in JSX is the "Button" component) and the element
// factory. Elements are made by the plugin host's runtime
// (crates/monocode-core/src/plugin_script/prelude.js), which puts its JSX
// functions on `globalThis.__socode_jsx` before the plugin's bundle runs.

const runtime = () => {
  const jsx = globalThis.__socode_jsx;
  if (!jsx) throw new Error("@socode/plugin: elements can only be made inside the SOCode plugin host");
  return jsx;
};

export const Fragment = Symbol.for("socode.fragment");

export function createElement(type, props, ...children) {
  return runtime().h(type, props, ...children);
}

export const h = createElement;

export const Stack = "Stack";
export const Row = "Row";
export const Grid = "Grid";
export const Split = "Split";
export const Tabs = "Tabs";
export const Tab = "Tab";
export const Toolbar = "Toolbar";
export const Card = "Card";
export const Separator = "Separator";
export const Scroll = "Scroll";
export const Collapsible = "Collapsible";
export const Field = "Field";
export const Text = "Text";
export const Heading = "Heading";
export const Badge = "Badge";
export const Icon = "Icon";
export const Code = "Code";
export const Link = "Link";
export const Markdown = "Markdown";
export const KeyValue = "KeyValue";
export const Callout = "Callout";
export const EmptyState = "EmptyState";
export const RelativeTime = "RelativeTime";
export const Progress = "Progress";
export const Steps = "Steps";
export const Spinner = "Spinner";
export const Image = "Image";
export const Button = "Button";
export const IconButton = "IconButton";
export const Input = "Input";
export const Textarea = "Textarea";
export const Switch = "Switch";
export const Checkbox = "Checkbox";
export const Select = "Select";
export const Radio = "Radio";
export const Slider = "Slider";
export const Menu = "Menu";
export const List = "List";
export const ListItem = "ListItem";
export const Table = "Table";
export const Tree = "Tree";
export const LogView = "LogView";
export const DiffView = "DiffView";
export const Terminal = "Terminal";
export const CodeView = "CodeView";
