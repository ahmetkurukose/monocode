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

/// Every component of catalog v1.
pub fn all() -> &'static [Component] {
    todo!("ui::catalog::all")
}

pub fn find(name: &str) -> Option<&'static Component> {
    all().iter().find(|c| c.name == name)
}
