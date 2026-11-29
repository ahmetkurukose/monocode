//! Preset colors from workspaceThemes.ts, including surface tints and accents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Palette {
    pub surface: u32,
    pub panel: u32,
    pub solid: u32,
    pub content: u32,
    pub accent: u32,
}
pub(crate) const PALETTES: &[(&str, &str, Palette, Palette)] = &[
    (
        "default",
        "Default",
        Palette {
            surface: 0x0d0d0d,
            panel: 0x060606,
            solid: 0x141414,
            content: 0xebebeb,
            accent: 0x4da3f5,
        },
        Palette {
            surface: 0xf5f5f5,
            panel: 0xffffff,
            solid: 0xffffff,
            content: 0x2e2e2e,
            accent: 0x4da3f5,
        },
    ),
    (
        "harbor",
        "Harbor",
        Palette {
            surface: 0x0b1018,
            panel: 0x060a10,
            solid: 0x121a26,
            content: 0xdbe4f0,
            accent: 0x5b9cf2,
        },
        Palette {
            surface: 0xeef2f7,
            panel: 0xffffff,
            solid: 0xffffff,
            content: 0x1b2533,
            accent: 0x2f6fd0,
        },
    ),
    (
        "moss",
        "Moss",
        Palette {
            surface: 0x0d110e,
            panel: 0x070a08,
            solid: 0x151b17,
            content: 0xdde5dc,
            accent: 0x6fbf73,
        },
        Palette {
            surface: 0xf1f4ee,
            panel: 0xffffff,
            solid: 0xffffff,
            content: 0x1f2a20,
            accent: 0x3d8a45,
        },
    ),
    (
        "ember",
        "Ember",
        Palette {
            surface: 0x120e0c,
            panel: 0x0a0706,
            solid: 0x1c1613,
            content: 0xecdfd6,
            accent: 0xf08a4b,
        },
        Palette {
            surface: 0xf7f2ee,
            panel: 0xffffff,
            solid: 0xffffff,
            content: 0x2d211b,
            accent: 0xc75c1e,
        },
    ),
    (
        "orchid",
        "Orchid",
        Palette {
            surface: 0x110d16,
            panel: 0x09070c,
            solid: 0x1a1522,
            content: 0xe6def0,
            accent: 0xb57cf0,
        },
        Palette {
            surface: 0xf4f0f8,
            panel: 0xffffff,
            solid: 0xffffff,
            content: 0x261e33,
            accent: 0x8048c8,
        },
    ),
    (
        "tidepool",
        "Tidepool",
        Palette {
            surface: 0x0a1213,
            panel: 0x050a0b,
            solid: 0x111c1e,
            content: 0xd8e8e8,
            accent: 0x3fc1b5,
        },
        Palette {
            surface: 0xedf5f5,
            panel: 0xffffff,
            solid: 0xffffff,
            content: 0x162a2b,
            accent: 0x138a80,
        },
    ),
    (
        "dune",
        "Dune",
        Palette {
            surface: 0x13110d,
            panel: 0x0b0a07,
            solid: 0x1d1a14,
            content: 0xebe3d2,
            accent: 0xd9b25c,
        },
        Palette {
            surface: 0xf6f1e7,
            panel: 0xfffdf8,
            solid: 0xfffdf8,
            content: 0x2e2819,
            accent: 0xa57d1e,
        },
    ),
    (
        "rosewood",
        "Rosewood",
        Palette {
            surface: 0x140e10,
            panel: 0x0b0809,
            solid: 0x1e1518,
            content: 0xefdfe3,
            accent: 0xe7798f,
        },
        Palette {
            surface: 0xf8f0f2,
            panel: 0xffffff,
            solid: 0xffffff,
            content: 0x2f1f24,
            accent: 0xc0405c,
        },
    ),
    (
        "glacier",
        "Glacier",
        Palette {
            surface: 0x0e1114,
            panel: 0x080a0c,
            solid: 0x161a1e,
            content: 0xe1e7ec,
            accent: 0x7fb4d9,
        },
        Palette {
            surface: 0xf2f5f8,
            panel: 0xffffff,
            solid: 0xffffff,
            content: 0x20262d,
            accent: 0x3a7aa8,
        },
    ),
    (
        "arcade",
        "Arcade",
        Palette {
            surface: 0x0f0b1a,
            panel: 0x08060f,
            solid: 0x181229,
            content: 0xece6ff,
            accent: 0xff5fd2,
        },
        Palette {
            surface: 0xf5f2fc,
            panel: 0xffffff,
            solid: 0xffffff,
            content: 0x231a3a,
            accent: 0xc2189a,
        },
    ),
    (
        "ink",
        "Ink",
        Palette {
            surface: 0x000000,
            panel: 0x000000,
            solid: 0x0a0a0a,
            content: 0xf5f5f5,
            accent: 0x7aa7ff,
        },
        Palette {
            surface: 0xffffff,
            panel: 0xffffff,
            solid: 0xffffff,
            content: 0x000000,
            accent: 0x0050d8,
        },
    ),
];
pub(crate) fn palette(id: &str, light: bool) -> Palette {
    if let Some(palette) = plugin_theme(id, |theme| theme.palette(light)) {
        return palette;
    }
    let row = PALETTES.iter().find(|r| r.0 == id).unwrap_or(&PALETTES[0]);
    if light { row.3 } else { row.2 }
}

/// A theme a plugin contributes, stored under `plugin:<key>/<theme id>`.
/// A variant the theme lacks falls back to the default palette's.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PluginTheme {
    pub id: String,
    pub label: String,
    pub dark: Option<PluginVariant>,
    pub light: Option<PluginVariant>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PluginVariant {
    pub palette: Palette,
    pub syntax: Option<[u32; 11]>,
    pub ansi: Option<[u32; 16]>,
}

impl PluginTheme {
    fn variant(&self, light: bool) -> Option<&PluginVariant> {
        if light {
            self.light.as_ref()
        } else {
            self.dark.as_ref()
        }
    }
    fn palette(&self, light: bool) -> Palette {
        self.variant(light).map_or_else(
            || {
                let row = &PALETTES[0];
                if light { row.3 } else { row.2 }
            },
            |v| v.palette,
        )
    }
}

/// Plugin themes, replaced as a whole when plugins change. Read from paint
/// code without an `App`, so it is a process-wide lock, not a GPUI global.
static PLUGIN_THEMES: std::sync::RwLock<Vec<PluginTheme>> = std::sync::RwLock::new(Vec::new());

pub(crate) fn set_plugin_themes(themes: Vec<PluginTheme>) {
    if let Ok(mut current) = PLUGIN_THEMES.write() {
        *current = themes;
    }
}

fn plugin_theme<T>(id: &str, read: impl FnOnce(&PluginTheme) -> T) -> Option<T> {
    if !id.starts_with("plugin:") {
        return None;
    }
    let themes = PLUGIN_THEMES.read().ok()?;
    themes.iter().find(|t| t.id == id).map(read)
}

/// The syntax colors of a plugin theme's variant, when it has them.
pub(crate) fn plugin_syntax(id: &str, light: bool) -> Option<[u32; 11]> {
    plugin_theme(id, |t| t.variant(light).and_then(|v| v.syntax)).flatten()
}

/// The terminal ANSI colors of a plugin theme's variant, when it has them.
pub(crate) fn plugin_ansi(id: &str, light: bool) -> Option<[u32; 16]> {
    plugin_theme(id, |t| t.variant(light).and_then(|v| v.ansi)).flatten()
}

/// Every theme the pickers offer: built-in presets, then plugin themes.
/// `(id, label, dark, light)`.
pub(crate) fn theme_options() -> Vec<(String, String, Palette, Palette)> {
    let mut options: Vec<_> = PALETTES
        .iter()
        .map(|&(id, label, dark, light)| (id.to_owned(), label.to_owned(), dark, light))
        .collect();
    if let Ok(themes) = PLUGIN_THEMES.read() {
        options.extend(themes.iter().map(|t| {
            (
                t.id.clone(),
                t.label.clone(),
                t.palette(false),
                t.palette(true),
            )
        }));
    }
    options
}
