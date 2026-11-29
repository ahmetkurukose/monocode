//! Theme files (`themes` contributions) and the importer for VS Code and
//! Orca themes. See `docs/native/plugins/contribution-points.md` §2.
//!
//! A theme has a `dark` and/or `light` variant, each with the five app
//! palette colors (`settings::palettes::Palette`), and optionally the eleven
//! editor syntax colors (`SYNTAX_KEYS` in `theme.rs`) and terminal colors.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, Result};

pub const THEME_VERSION: u32 = 1;
pub const MAX_THEME_BYTES: usize = 64 * 1024;

/// The editor syntax keys, in the order `theme.rs` uses.
pub const SYNTAX_KEYS: [&str; 11] = [
    "keyword", "callable", "string", "type", "tag", "number", "comment", "property", "meta",
    "invalid", "heading",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThemeFile {
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub theme_version: u32,
    pub variants: Variants,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variants {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dark: Option<Variant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<Variant>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variant {
    pub app: App,
    /// All eleven keys when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syntax: Option<BTreeMap<String, Color>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<Terminal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    pub surface: Color,
    pub panel: Color,
    pub solid: Color,
    pub content: Color,
    pub accent: Color,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Terminal {
    pub foreground: Color,
    pub background: Color,
    pub cursor: Color,
    pub selection: Color,
    /// Black, red, green, yellow, blue, magenta, cyan, white, then the
    /// bright eight.
    pub ansi: Vec<Color>,
}

/// `#rrggbb` or `#rrggbbaa`, stored as `0xRRGGBBAA`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color(pub u32);

impl Color {
    pub fn parse(text: &str) -> Option<Color> {
        let hex = text.strip_prefix('#')?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        match hex.len() {
            6 => u32::from_str_radix(hex, 16)
                .ok()
                .map(|rgb| Color((rgb << 8) | 0xff)),
            8 => u32::from_str_radix(hex, 16).ok().map(Color),
            // VS Code accepts #rgb and #rgba too.
            3 | 4 => {
                let doubled: String = hex.chars().flat_map(|c| [c, c]).collect();
                Color::parse(&format!("#{doubled}"))
            }
            _ => None,
        }
    }

    /// `0xRRGGBB`, the form `settings::palettes::Palette` uses.
    pub fn rgb(self) -> u32 {
        self.0 >> 8
    }

    pub fn alpha(self) -> u8 {
        (self.0 & 0xff) as u8
    }
}

impl std::fmt::Display for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.alpha() == 0xff {
            write!(f, "#{:06x}", self.rgb())
        } else {
            write!(f, "#{:08x}", self.0)
        }
    }
}

impl Serialize for Color {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        // Theme files take only the long forms; the importer is lenient.
        if !(text.len() == 7 || text.len() == 9) {
            return Err(serde::de::Error::custom(format!(
                "\"{text}\" is not #rrggbb or #rrggbbaa"
            )));
        }
        Color::parse(&text).ok_or_else(|| {
            serde::de::Error::custom(format!("\"{text}\" is not #rrggbb or #rrggbbaa"))
        })
    }
}

impl ThemeFile {
    pub fn parse(json: &str) -> Result<Self> {
        if json.len() > MAX_THEME_BYTES {
            return Err(Error::invalid("a theme file is at most 64 KiB"));
        }
        let theme: ThemeFile =
            serde_json::from_str(json).map_err(|e| Error::invalid(format!("theme file: {e}")))?;
        theme.validate()?;
        Ok(theme)
    }

    pub fn validate(&self) -> Result<()> {
        if self.theme_version != THEME_VERSION {
            return Err(Error::new(
                "theme_unsupported",
                format!(
                    "themeVersion {} is not read by this SOCode",
                    self.theme_version
                ),
            ));
        }
        if self.variants.dark.is_none() && self.variants.light.is_none() {
            return Err(Error::invalid("a theme needs a dark or a light variant"));
        }
        for (name, variant) in [
            ("dark", &self.variants.dark),
            ("light", &self.variants.light),
        ] {
            let Some(variant) = variant else { continue };
            if let Some(syntax) = &variant.syntax {
                for key in syntax.keys() {
                    if !SYNTAX_KEYS.contains(&key.as_str()) {
                        return Err(Error::invalid(format!(
                            "{name}.syntax has unknown key \"{key}\""
                        )));
                    }
                }
                if let Some(missing) = SYNTAX_KEYS.iter().find(|k| !syntax.contains_key(**k)) {
                    return Err(Error::invalid(format!(
                        "{name}.syntax must list all eleven keys; \"{missing}\" is missing"
                    )));
                }
            }
            if let Some(terminal) = &variant.terminal
                && terminal.ansi.len() != 16
            {
                return Err(Error::invalid(format!(
                    "{name}.terminal.ansi must have exactly 16 colors"
                )));
            }
        }
        Ok(())
    }

    pub fn variant(&self, dark: bool) -> Option<&Variant> {
        if dark {
            self.variants.dark.as_ref()
        } else {
            self.variants.light.as_ref()
        }
    }
}

/// What an import produced and what it had to guess.
#[derive(Debug, Clone, PartialEq)]
pub struct Imported {
    pub theme: ThemeFile,
    pub warnings: Vec<String>,
}

/// Fallbacks for keys a source theme does not define.
#[derive(Debug, Clone)]
pub struct Defaults {
    pub app: App,
    pub syntax: BTreeMap<String, Color>,
}

/// Imports a VS Code color theme (`type`, `colors`, `tokenColors`) or an
/// Orca theme (`base`, `tokens`, `tokenColors`), optionally with an Orca
/// terminal theme file.
pub fn import(
    source: &Value,
    orca_terminal: Option<&Value>,
    defaults: &Defaults,
) -> Result<Imported> {
    let mut warnings = Vec::new();
    let object = source
        .as_object()
        .ok_or_else(|| Error::invalid("a theme to import must be a JSON object"))?;
    let is_orca = object.contains_key("tokens");
    let kind = if is_orca {
        object.get("base").and_then(Value::as_str).unwrap_or("dark")
    } else {
        object.get("type").and_then(Value::as_str).unwrap_or("dark")
    };
    let dark = !kind.starts_with("light") && kind != "hcLight";

    let colors = if is_orca {
        object.get("tokens")
    } else {
        object.get("colors")
    };
    let colors = colors.and_then(Value::as_object);
    let pick = |keys: &[&str]| -> Option<Color> {
        let colors = colors?;
        keys.iter().find_map(|key| {
            colors
                .get(*key)
                .and_then(Value::as_str)
                .and_then(Color::parse)
        })
    };
    let mut app_color = |name: &str, keys: &[&str], fallback: Color| {
        pick(keys).unwrap_or_else(|| {
            warnings.push(format!("app.{name}: not in the source, used the default"));
            fallback
        })
    };
    let d = defaults.app;
    let app = if is_orca {
        App {
            surface: app_color("surface", &["--background", "--editor-surface"], d.surface),
            panel: app_color("panel", &["--sidebar"], d.panel),
            solid: app_color("solid", &["--card", "--popover"], d.solid),
            content: app_color("content", &["--foreground"], d.content),
            accent: app_color("accent", &["--primary", "--ring"], d.accent),
        }
    } else {
        App {
            surface: app_color("surface", &["editor.background"], d.surface),
            panel: app_color(
                "panel",
                &["sideBar.background", "activityBar.background"],
                d.panel,
            ),
            solid: app_color(
                "solid",
                &["editorWidget.background", "dropdown.background"],
                d.solid,
            ),
            content: app_color("content", &["editor.foreground", "foreground"], d.content),
            accent: app_color("accent", &["focusBorder", "button.background"], d.accent),
        }
    };

    let rules = token_rules(object.get("tokenColors"));
    let syntax = if rules.is_empty() {
        warnings.push("no tokenColors: the editor keeps the default syntax colors".into());
        None
    } else {
        let mut syntax = BTreeMap::new();
        for (key, scopes) in SCOPES {
            match find_rule_color(&rules, scopes) {
                Some(color) => {
                    syntax.insert((*key).to_owned(), color);
                }
                None => {
                    warnings.push(format!("syntax.{key}: no matching scope, used the default"));
                    if let Some(color) = defaults.syntax.get(*key) {
                        syntax.insert((*key).to_owned(), *color);
                    }
                }
            }
        }
        (syntax.len() == SYNTAX_KEYS.len()).then_some(syntax)
    };

    let terminal = match orca_terminal {
        Some(file) => orca_terminal_colors(file),
        None if !is_orca => vscode_terminal_colors(colors),
        None => None,
    };
    if terminal.is_none() {
        warnings.push("no terminal colors: terminals derive theirs from the app palette".into());
    }

    let variant = Variant {
        app,
        syntax,
        terminal,
    };
    let variants = if dark {
        Variants {
            dark: Some(variant),
            light: None,
        }
    } else {
        Variants {
            dark: None,
            light: Some(variant),
        }
    };
    let theme = ThemeFile {
        schema: None,
        theme_version: THEME_VERSION,
        variants,
    };
    theme.validate()?;
    Ok(Imported { theme, warnings })
}

/// SOCode syntax key → TextMate scopes, most specific first.
const SCOPES: &[(&str, &[&str])] = &[
    ("keyword", &["keyword", "storage.type", "storage.modifier"]),
    ("callable", &["entity.name.function", "support.function"]),
    ("string", &["string"]),
    (
        "type",
        &[
            "entity.name.type",
            "entity.name.class",
            "support.type",
            "support.class",
        ],
    ),
    ("tag", &["entity.name.tag"]),
    ("number", &["constant.numeric", "constant.language"]),
    ("comment", &["comment"]),
    (
        "property",
        &[
            "variable.other.property",
            "support.type.property-name",
            "entity.other.attribute-name",
        ],
    ),
    (
        "meta",
        &[
            "meta.decorator",
            "entity.name.function.decorator",
            "punctuation.definition.template-expression",
        ],
    ),
    ("invalid", &["invalid"]),
    ("heading", &["markup.heading", "entity.name.section"]),
];

/// `(scope, foreground)` for every rule with a foreground, in file order.
fn token_rules(token_colors: Option<&Value>) -> Vec<(String, Color)> {
    let mut rules = Vec::new();
    for rule in token_colors.and_then(Value::as_array).into_iter().flatten() {
        let Some(color) = rule
            .pointer("/settings/foreground")
            .and_then(Value::as_str)
            .and_then(Color::parse)
        else {
            continue;
        };
        let scopes: Vec<String> = match rule.get("scope") {
            Some(Value::String(text)) => text.split(',').map(|s| s.trim().to_owned()).collect(),
            Some(Value::Array(list)) => list
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            _ => continue,
        };
        for scope in scopes {
            // Descendant selectors ("meta.tag string") are too specific.
            if !scope.is_empty() && !scope.contains(' ') {
                rules.push((scope, color));
            }
        }
    }
    rules
}

/// For each wanted scope in order: an exact rule, then a narrower rule
/// (`keyword.control` for `keyword`), then a broader one (`entity.name` for
/// `entity.name.function`).
fn find_rule_color(rules: &[(String, Color)], wanted: &[&str]) -> Option<Color> {
    for scope in wanted {
        if let Some((_, color)) = rules.iter().find(|(s, _)| s == scope) {
            return Some(*color);
        }
        let narrower = format!("{scope}.");
        if let Some((_, color)) = rules.iter().find(|(s, _)| s.starts_with(&narrower)) {
            return Some(*color);
        }
        if let Some((_, color)) = rules
            .iter()
            .find(|(s, _)| scope.starts_with(&format!("{s}.")))
        {
            return Some(*color);
        }
    }
    None
}

const ANSI_NAMES: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "brightBlack",
    "brightRed",
    "brightGreen",
    "brightYellow",
    "brightBlue",
    "brightMagenta",
    "brightCyan",
    "brightWhite",
];

fn orca_terminal_colors(file: &Value) -> Option<Terminal> {
    let terminal = file.get("terminal")?.as_object()?;
    let get = |key: &str| {
        terminal
            .get(key)
            .and_then(Value::as_str)
            .and_then(Color::parse)
    };
    let ansi: Option<Vec<Color>> = ANSI_NAMES.iter().map(|name| get(name)).collect();
    Some(Terminal {
        foreground: get("foreground")?,
        background: get("background")?,
        cursor: get("cursor").or_else(|| get("foreground"))?,
        selection: get("selectionBackground").or_else(|| get("selection"))?,
        ansi: ansi?,
    })
}

fn vscode_terminal_colors(colors: Option<&serde_json::Map<String, Value>>) -> Option<Terminal> {
    let colors = colors?;
    let get = |key: &str| {
        colors
            .get(key)
            .and_then(Value::as_str)
            .and_then(Color::parse)
    };
    let ansi: Option<Vec<Color>> = ANSI_NAMES
        .iter()
        .map(|name| {
            let mut chars = name.chars();
            let first = chars.next().unwrap().to_ascii_uppercase();
            get(&format!("terminal.ansi{first}{}", chars.as_str()))
        })
        .collect();
    let background = get("terminal.background").or_else(|| get("editor.background"))?;
    let foreground = get("terminal.foreground").or_else(|| get("editor.foreground"))?;
    Some(Terminal {
        foreground,
        background,
        cursor: get("terminalCursor.foreground").unwrap_or(foreground),
        selection: get("terminal.selectionBackground")
            .or_else(|| get("editor.selectionBackground"))
            .unwrap_or(background),
        ansi: ansi?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn defaults() -> Defaults {
        let gray = Color::parse("#808080").unwrap();
        Defaults {
            app: App {
                surface: gray,
                panel: gray,
                solid: gray,
                content: gray,
                accent: gray,
            },
            syntax: SYNTAX_KEYS
                .iter()
                .map(|k| ((*k).to_owned(), gray))
                .collect(),
        }
    }

    #[test]
    fn colors() {
        assert_eq!(Color::parse("#282a36").unwrap().rgb(), 0x282a36);
        assert_eq!(Color::parse("#282a3680").unwrap().alpha(), 0x80);
        assert_eq!(Color::parse("#abc").unwrap().to_string(), "#aabbcc");
        assert!(Color::parse("282a36").is_none());
        assert!(serde_json::from_str::<Color>("\"#abc\"").is_err());
    }

    #[test]
    fn parses_and_validates_theme_files() {
        let syntax: serde_json::Map<String, Value> = SYNTAX_KEYS
            .iter()
            .map(|k| ((*k).to_owned(), json!("#ff79c6")))
            .collect();
        let theme = json!({
            "themeVersion": 1,
            "variants": { "dark": {
                "app": { "surface": "#282a36", "panel": "#21222c", "solid": "#343746", "content": "#f8f8f2", "accent": "#bd93f9" },
                "syntax": syntax
            }}
        });
        let parsed = ThemeFile::parse(&theme.to_string()).unwrap();
        assert_eq!(parsed.variant(true).unwrap().app.surface.rgb(), 0x282a36);
        assert!(parsed.variant(false).is_none());

        let mut partial = theme.clone();
        partial["variants"]["dark"]["syntax"]
            .as_object_mut()
            .unwrap()
            .remove("heading");
        assert!(ThemeFile::parse(&partial.to_string()).is_err());
        let mut none = theme.clone();
        none["variants"] = json!({});
        assert!(ThemeFile::parse(&none.to_string()).is_err());
        let mut extra = theme;
        extra["variants"]["dark"]["app"]["glow"] = json!("#ffffff");
        assert!(ThemeFile::parse(&extra.to_string()).is_err());
    }

    #[test]
    fn imports_an_orca_theme() {
        let source = json!({
            "base": "dark",
            "tokens": { "--background": "#282a36", "--sidebar": "#21222c", "--card": "#343746",
                        "--foreground": "#f8f8f2", "--primary": "#bd93f9" },
            "tokenColors": [
                { "scope": ["comment", "punctuation.definition.comment"], "settings": { "foreground": "#6272a4" } },
                { "scope": "keyword.control, storage.type", "settings": { "foreground": "#ff79c6" } },
                { "scope": "string", "settings": { "foreground": "#f1fa8c" } },
                { "scope": "entity.name", "settings": { "foreground": "#50fa7b" } }
            ]
        });
        let terminal = json!({ "terminal": {
            "background": "#282a36", "foreground": "#f8f8f2", "cursor": "#bd93f9", "selectionBackground": "#44475a",
            "black": "#21222c", "red": "#ff5555", "green": "#50fa7b", "yellow": "#f1fa8c", "blue": "#bd93f9",
            "magenta": "#ff79c6", "cyan": "#8be9fd", "white": "#f8f8f2", "brightBlack": "#6272a4",
            "brightRed": "#ff6e6e", "brightGreen": "#69ff94", "brightYellow": "#ffffa5", "brightBlue": "#d6acff",
            "brightMagenta": "#ff92df", "brightCyan": "#a4ffff", "brightWhite": "#ffffff"
        }});
        let imported = import(&source, Some(&terminal), &defaults()).unwrap();
        let dark = imported.theme.variant(true).unwrap();
        assert_eq!(dark.app.panel.rgb(), 0x21222c);
        let syntax = dark.syntax.as_ref().unwrap();
        assert_eq!(syntax["comment"].rgb(), 0x6272a4);
        assert_eq!(
            syntax["keyword"].rgb(),
            0xff79c6,
            "narrower keyword.control rule"
        );
        assert_eq!(
            syntax["callable"].rgb(),
            0x50fa7b,
            "broader entity.name rule"
        );
        assert_eq!(syntax["number"].rgb(), 0x808080, "default");
        assert!(
            imported
                .warnings
                .iter()
                .any(|w| w.contains("syntax.number"))
        );
        assert_eq!(dark.terminal.as_ref().unwrap().ansi[9].rgb(), 0xff6e6e);
        // The result is a valid SOCode theme file.
        let json = serde_json::to_string(&imported.theme).unwrap();
        ThemeFile::parse(&json).unwrap();
    }

    #[test]
    fn imports_a_light_vscode_theme() {
        let source = json!({
            "type": "light",
            "colors": { "editor.background": "#ffffff", "editor.foreground": "#333333" },
            "tokenColors": []
        });
        let imported = import(&source, None, &defaults()).unwrap();
        assert!(imported.theme.variants.dark.is_none());
        let light = imported.theme.variant(false).unwrap();
        assert_eq!(light.app.surface.rgb(), 0xffffff);
        assert!(light.syntax.is_none());
        assert!(light.terminal.is_none());
    }
}
