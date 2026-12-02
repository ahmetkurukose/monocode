//! The component catalog v1 (ui.md §7): each component's child policy,
//! required props, known props with their kinds, and whether it is a value
//! control the host owns (§6).

/// What a component may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Children {
    /// Nothing.
    None,
    /// Any nodes.
    Any,
    /// Strings only (`Text`, `Heading`, `Badge`, `Code`, `Link`).
    Text,
    /// Strings and inline nodes (`Callout`, `EmptyState` actions).
    Inline,
    /// Only the named component (`Tabs` → `Tab`, `List` → `ListItem`).
    Only(&'static str),
    /// Between `min` and `max` nodes (`Split`: 2–4, `Field`: 1, `Menu`: 1).
    Count(usize, usize),
}

/// How a known prop is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropKind {
    String,
    Label,
    Text,
    Number,
    Bool,
    /// One of these strings; another value is dropped with a warning.
    Enum(&'static [&'static str]),
    Tone,
    Size,
    Space,
    Icon,
    /// A number, a percentage string, `fill` or `auto`.
    Length,
    Callback,
    /// Any JSON (items, columns, options, files, …), checked by the
    /// component when drawn.
    Json,
}

#[derive(Debug, Clone, Copy)]
pub struct Component {
    pub name: &'static str,
    pub children: Children,
    pub required: &'static [&'static str],
    pub props: &'static [(&'static str, PropKind)],
    /// A value control: the host owns its value (§6).
    pub value_control: bool,
    /// Pressable: no interactive control may sit inside it.
    pub pressable: bool,
}

pub const TONES: &[&str] = &["neutral", "accent", "success", "warning", "danger", "muted"];
pub const SIZES: &[&str] = &["s", "m", "l"];
pub const SPACES: &[&str] = &["none", "xs", "s", "m", "l", "xl"];

/// Props every component accepts.
pub const COMMON_PROPS: &[(&str, PropKind)] = &[
    ("testId", PropKind::String),
    ("tooltip", PropKind::Label),
    ("hidden", PropKind::Bool),
    ("$edit", PropKind::Number),
];

/// Components an `Inline` parent (`Callout`, `EmptyState`) or a `Toolbar`
/// may hold.
pub const INLINE: &[&str] = &[
    "Text",
    "Code",
    "Link",
    "Badge",
    "Icon",
    "Spinner",
    "RelativeTime",
    "Progress",
    "Separator",
    "Button",
    "IconButton",
    "Input",
    "Select",
    "Switch",
    "Checkbox",
    "Radio",
    "Slider",
    "Menu",
    // A group of the above (a row of buttons under a Callout's text).
    "Row",
];

/// Interactive controls: none of them may sit inside a pressable `Card` or
/// `ListItem` (one with `onPress`).
pub const INTERACTIVE: &[&str] = &[
    "Button",
    "IconButton",
    "Input",
    "Switch",
    "Checkbox",
    "Select",
    "Radio",
    "Slider",
    "Link",
    "Menu",
    "Textarea",
];

pub fn is_inline(name: &str) -> bool {
    INLINE.contains(&name)
}

pub fn is_interactive(name: &str) -> bool {
    INTERACTIVE.contains(&name)
}

impl Component {
    /// The kind of a prop this component accepts (its own or a common one).
    pub fn prop(&self, name: &str) -> Option<PropKind> {
        self.props
            .iter()
            .chain(COMMON_PROPS.iter())
            .find(|(n, _)| *n == name)
            .map(|(_, kind)| *kind)
    }
}

use PropKind as P;

const ALIGN: &[&str] = &["start", "center", "end", "stretch"];
const JUSTIFY: &[&str] = &["start", "center", "end", "between"];
const DIRECTION: &[&str] = &["horizontal", "vertical"];
const SCROLL_DIRECTION: &[&str] = &["vertical", "horizontal", "both"];
const WEIGHT: &[&str] = &["regular", "medium", "bold"];
const TIME_STYLE: &[&str] = &["short", "long"];
const VARIANT: &[&str] = &["solid", "outline", "ghost"];
const INPUT_KIND: &[&str] = &["text", "search", "number", "password"];
const SELECTABLE: &[&str] = &["none", "single", "multi"];
const SORT_MODE: &[&str] = &["host", "plugin"];
const HIGHLIGHT: &[&str] = &["auto", "ansi", "none"];
const DIFF_LAYOUT: &[&str] = &["split", "unified"];

const fn c(
    name: &'static str,
    children: Children,
    required: &'static [&'static str],
    props: &'static [(&'static str, PropKind)],
) -> Component {
    Component {
        name,
        children,
        required,
        props,
        value_control: false,
        pressable: false,
    }
}

const fn value(mut component: Component) -> Component {
    component.value_control = true;
    component
}

const fn pressable(mut component: Component) -> Component {
    component.pressable = true;
    component
}

static CATALOG: &[Component] = &[
    // Layout
    c(
        "Stack",
        Children::Any,
        &[],
        &[
            ("gap", P::Space),
            ("padding", P::Space),
            ("align", P::Enum(ALIGN)),
            ("width", P::Length),
            ("height", P::Length),
        ],
    ),
    c(
        "Row",
        Children::Any,
        &[],
        &[
            ("gap", P::Space),
            ("padding", P::Space),
            ("align", P::Enum(ALIGN)),
            ("width", P::Length),
            ("height", P::Length),
            ("justify", P::Enum(JUSTIFY)),
            ("wrap", P::Bool),
        ],
    ),
    c(
        "Grid",
        Children::Any,
        &[],
        &[
            ("width", P::Length),
            ("height", P::Length),
            ("columns", P::Json),
            ("gap", P::Space),
            ("padding", P::Space),
        ],
    ),
    c(
        "Split",
        Children::Count(2, 4),
        &[],
        &[
            ("width", P::Length),
            ("height", P::Length),
            ("direction", P::Enum(DIRECTION)),
            ("sizes", P::Json),
            ("resizable", P::Bool),
            ("onResize", P::Callback),
        ],
    ),
    value(c(
        "Tabs",
        Children::Only("Tab"),
        &[],
        &[
            ("width", P::Length),
            ("height", P::Length),
            ("value", P::String),
            ("onChange", P::Callback),
        ],
    )),
    c(
        "Tab",
        Children::Any,
        &["id", "title"],
        &[
            ("id", P::String),
            ("title", P::Label),
            ("icon", P::Icon),
            ("badge", P::Json),
        ],
    ),
    // Holds inline controls only; the parser checks that.
    c("Toolbar", Children::Any, &[], &[("gap", P::Space)]),
    pressable(c(
        "Card",
        Children::Any,
        &[],
        &[
            ("width", P::Length),
            ("height", P::Length),
            ("title", P::Label),
            ("subtitle", P::Label),
            ("tone", P::Tone),
            ("padding", P::Space),
            ("onPress", P::Callback),
        ],
    )),
    c(
        "Separator",
        Children::None,
        &[],
        &[("direction", P::Enum(DIRECTION))],
    ),
    c(
        "Scroll",
        Children::Any,
        &[],
        &[
            ("width", P::Length),
            ("direction", P::Enum(SCROLL_DIRECTION)),
            ("height", P::Length),
            ("stickToBottom", P::Bool),
        ],
    ),
    value(c(
        "Collapsible",
        Children::Any,
        &[],
        &[
            ("width", P::Length),
            ("height", P::Length),
            ("title", P::Label),
            ("open", P::Bool),
            ("onToggle", P::Callback),
        ],
    )),
    c(
        "Field",
        Children::Count(1, 1),
        &[],
        &[("label", P::Label), ("help", P::Text), ("error", P::Text)],
    ),
    // Content
    c(
        "Text",
        Children::Text,
        &[],
        &[
            ("tone", P::Tone),
            ("size", P::Size),
            ("weight", P::Enum(WEIGHT)),
            ("mono", P::Bool),
            ("truncate", P::Bool),
            ("selectable", P::Bool),
        ],
    ),
    c("Heading", Children::Text, &[], &[("level", P::Number)]),
    c(
        "Badge",
        Children::Text,
        &[],
        &[("tone", P::Tone), ("icon", P::Icon)],
    ),
    c(
        "Icon",
        Children::None,
        &["name"],
        &[("name", P::Icon), ("tone", P::Tone), ("size", P::Size)],
    ),
    c("Code", Children::Text, &[], &[]),
    pressable(c(
        "Link",
        Children::Text,
        &[],
        &[("href", P::String), ("onPress", P::Callback)],
    )),
    c(
        "Markdown",
        Children::None,
        &["source"],
        &[("source", P::Text), ("onLink", P::Callback)],
    ),
    c(
        "KeyValue",
        Children::None,
        &[],
        &[("items", P::Json), ("columns", P::Number)],
    ),
    c(
        "Callout",
        Children::Inline,
        &[],
        &[("tone", P::Tone), ("title", P::Label), ("icon", P::Icon)],
    ),
    c(
        "EmptyState",
        Children::Inline,
        &[],
        &[
            ("icon", P::Icon),
            ("title", P::Label),
            ("description", P::Text),
        ],
    ),
    c(
        "RelativeTime",
        Children::None,
        &[],
        &[("at", P::Json), ("style", P::Enum(TIME_STYLE))],
    ),
    c(
        "Progress",
        Children::None,
        &[],
        &[("value", P::Number), ("tone", P::Tone), ("label", P::Label)],
    ),
    c("Steps", Children::None, &[], &[("items", P::Json)]),
    c("Spinner", Children::None, &[], &[("size", P::Size)]),
    c(
        "Image",
        Children::None,
        &["src"],
        &[
            ("src", P::String),
            ("alt", P::Label),
            ("width", P::Length),
            ("height", P::Length),
        ],
    ),
    // Forms and actions
    pressable(c(
        "Button",
        Children::None,
        &[],
        &[
            ("label", P::Label),
            ("icon", P::Icon),
            ("tone", P::Tone),
            ("variant", P::Enum(VARIANT)),
            ("disabled", P::Bool),
            ("loading", P::Bool),
            ("onPress", P::Callback),
            ("shortcut", P::Label),
        ],
    )),
    pressable(c(
        "IconButton",
        Children::None,
        &["label", "icon"],
        &[
            ("icon", P::Icon),
            ("label", P::Label),
            ("tone", P::Tone),
            ("disabled", P::Bool),
            ("onPress", P::Callback),
        ],
    )),
    value(c(
        "Input",
        Children::None,
        &[],
        &[
            ("value", P::Text),
            ("placeholder", P::Label),
            ("onChange", P::Callback),
            ("onSubmit", P::Callback),
            ("kind", P::Enum(INPUT_KIND)),
            ("disabled", P::Bool),
            ("autoFocus", P::Bool),
            ("filterFor", P::String),
        ],
    )),
    value(c(
        "Textarea",
        Children::None,
        &[],
        &[
            ("value", P::Text),
            ("placeholder", P::Label),
            ("rows", P::Number),
            ("onChange", P::Callback),
            ("disabled", P::Bool),
        ],
    )),
    value(c(
        "Switch",
        Children::None,
        &[],
        &[
            ("checked", P::Bool),
            ("label", P::Label),
            ("onChange", P::Callback),
            ("disabled", P::Bool),
        ],
    )),
    value(c(
        "Checkbox",
        Children::None,
        &[],
        &[
            ("checked", P::Bool),
            ("label", P::Label),
            ("onChange", P::Callback),
            ("disabled", P::Bool),
        ],
    )),
    value(c(
        "Select",
        Children::None,
        &[],
        &[
            ("value", P::Json),
            ("options", P::Json),
            ("onChange", P::Callback),
            ("placeholder", P::Label),
            ("searchable", P::Bool),
        ],
    )),
    value(c(
        "Radio",
        Children::None,
        &[],
        &[
            ("value", P::Json),
            ("options", P::Json),
            ("onChange", P::Callback),
            ("direction", P::Enum(DIRECTION)),
        ],
    )),
    value(c(
        "Slider",
        Children::None,
        &[],
        &[
            ("value", P::Number),
            ("min", P::Number),
            ("max", P::Number),
            ("step", P::Number),
            ("onChange", P::Callback),
        ],
    )),
    c(
        "Menu",
        Children::Count(1, 1),
        &[],
        &[("items", P::Json), ("onSelect", P::Callback)],
    ),
    // Data
    value(c(
        "List",
        Children::Only("ListItem"),
        &[],
        &[
            ("width", P::Length),
            ("height", P::Length),
            ("selectable", P::Enum(SELECTABLE)),
            ("selection", P::Json),
            ("onSelectionChange", P::Callback),
            ("emptyText", P::Label),
        ],
    )),
    pressable(c(
        "ListItem",
        Children::Any,
        &[],
        &[
            ("title", P::Label),
            ("subtitle", P::Label),
            ("icon", P::Icon),
            ("tone", P::Tone),
            ("badge", P::Json),
            ("trailing", P::Label),
            ("onPress", P::Callback),
            ("onContextMenu", P::Callback),
        ],
    )),
    value(c(
        "Table",
        Children::None,
        &["source", "columns"],
        &[
            ("width", P::Length),
            ("height", P::Length),
            ("source", P::String),
            ("columns", P::Json),
            ("sort", P::Json),
            ("sortMode", P::Enum(SORT_MODE)),
            ("selection", P::Json),
            ("filter", P::Text),
            ("onSortChange", P::Callback),
            ("onSelectionChange", P::Callback),
            ("onActivate", P::Callback),
            ("onContextMenu", P::Callback),
            ("emptyText", P::Label),
            ("hasMore", P::Bool),
            ("onLoadMore", P::Callback),
        ],
    )),
    value(c(
        "Tree",
        Children::None,
        &["source"],
        &[
            ("width", P::Length),
            ("height", P::Length),
            ("source", P::String),
            ("selection", P::Json),
            ("onSelectionChange", P::Callback),
            ("onActivate", P::Callback),
            ("onExpand", P::Callback),
            ("onContextMenu", P::Callback),
            ("filter", P::Text),
            ("filterFor", P::String),
            ("emptyText", P::Label),
        ],
    )),
    // Heavy host views
    c(
        "LogView",
        Children::None,
        &["stream"],
        &[
            ("width", P::Length),
            ("height", P::Length),
            ("stream", P::String),
            ("follow", P::Bool),
            ("wrap", P::Bool),
            ("highlight", P::Enum(HIGHLIGHT)),
            ("search", P::Text),
            ("maxLines", P::Number),
            ("onFollowChange", P::Callback),
        ],
    ),
    c(
        "DiffView",
        Children::None,
        &[],
        &[
            ("width", P::Length),
            ("height", P::Length),
            ("files", P::Json),
            ("patch", P::Text),
            ("stream", P::String),
            ("layout", P::Enum(DIFF_LAYOUT)),
            ("file", P::String),
            ("onFileChange", P::Callback),
            ("onLineComment", P::Callback),
        ],
    ),
    c(
        "Terminal",
        Children::None,
        &[],
        &[
            ("width", P::Length),
            ("height", P::Length),
            ("command", P::Json),
            ("cwd", P::String),
            ("env", P::Json),
            ("title", P::Label),
            ("stream", P::String),
            ("openInDock", P::Bool),
            ("onExit", P::Callback),
        ],
    ),
    c(
        "CodeView",
        Children::None,
        &[],
        &[
            ("width", P::Length),
            ("height", P::Length),
            ("text", P::Text),
            ("stream", P::String),
            ("language", P::String),
            ("lineNumbers", P::Bool),
            ("highlightLines", P::Json),
            ("wrap", P::Bool),
            ("onLineClick", P::Callback),
        ],
    ),
];

/// Every component of catalog v1.
pub fn all() -> &'static [Component] {
    CATALOG
}

pub fn find(name: &str) -> Option<&'static Component> {
    all().iter().find(|c| c.name == name)
}
