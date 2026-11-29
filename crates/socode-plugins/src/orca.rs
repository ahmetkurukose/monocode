//! Orca compatibility (docs/native/plugins/orca-comparison.md): a folder
//! with an `orca-plugin.json` and no `socode-plugin.json` is read as the
//! SOCode manifest it amounts to. Only what runs without Orca's workers is
//! accepted: content (`data`) and isolated editors (`sandboxed-ui` custom
//! editors and new-file templates). Their pages get `window.orca` from the
//! editor bridge.

use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::contributions::{
    ContentKind, Contributes, CustomEditorEntry, EditorPriority, NewFileEntry, ThemeEntry,
};
use crate::manifest::{Author, Engines, Image, Manifest};
use crate::{Error, Result, Tier};

pub const ORCA_MANIFEST_FILE: &str = "orca-plugin.json";

/// The Orca manifest fields SOCode reads; everything else is checked by
/// name below so a plugin that needs Orca's runtime is refused, not
/// half-loaded.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrcaManifest {
    id: String,
    name: String,
    version: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default)]
    author: Option<Value>,
    #[serde(default)]
    execution: Option<String>,
    #[serde(default)]
    main: Option<Value>,
    #[serde(default)]
    contributes: serde_json::Map<String, Value>,
    #[serde(default)]
    capabilities: Vec<Value>,
    #[serde(default)]
    cover: Option<OrcaImage>,
    #[serde(default)]
    screenshots: Vec<OrcaImage>,
}

#[derive(Deserialize)]
struct OrcaImage {
    path: String,
    #[serde(default)]
    alt: Option<String>,
    #[serde(default)]
    caption: Option<String>,
}

/// Whether `root` holds an Orca plugin and no SOCode manifest.
pub fn is_orca_plugin(root: &Path) -> bool {
    !root.join(crate::MANIFEST_FILE).exists() && root.join(ORCA_MANIFEST_FILE).is_file()
}

/// Reads `<root>/orca-plugin.json` as a SOCode manifest.
pub fn read(root: &Path) -> Result<Manifest> {
    let path = root.join(ORCA_MANIFEST_FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| Error::io(path.display(), e))?;
    convert(&text)
}

pub fn convert(json: &str) -> Result<Manifest> {
    let orca: OrcaManifest = serde_json::from_str(json)
        .map_err(|e| Error::invalid(format!("{ORCA_MANIFEST_FILE}: {e}")))?;
    let refuse = |what: &str| {
        Error::new(
            "orca_unsupported",
            format!(
                "{} uses {what}, which needs Orca's own runtime; SOCode runs Orca plugins that are content or editors only",
                orca.name
            ),
        )
    };
    if orca.main.is_some() {
        return Err(refuse("a worker (main)"));
    }
    if !orca.capabilities.is_empty() {
        return Err(refuse("capabilities"));
    }
    let mut contributes = Contributes::default();
    for (point, entries) in &orca.contributes {
        let empty = entries.as_array().is_none_or(Vec::is_empty);
        match point.as_str() {
            "themes" => contributes.themes = entries_of(entries, theme)?,
            "customEditors" => contributes.custom_editors = entries_of(entries, editor)?,
            "newFiles" => contributes.new_files = entries_of(entries, new_file)?,
            // Content SOCode has no place for yet: skipped, not refused.
            "terminalThemes" | "iconThemes" | "fonts" | "languagePacks" | "syntaxes" => {}
            _ if empty => {}
            other => return Err(refuse(&format!("contributes.{other}"))),
        }
    }
    let tier = match orca.execution.as_deref() {
        None | Some("data") => Tier::Data,
        Some("declarative") | Some("sandboxed-ui") if contributes.custom_editors.is_empty() => {
            Tier::Data
        }
        Some("declarative") | Some("sandboxed-ui") => Tier::Web,
        Some(other) => return Err(refuse(&format!("execution \"{other}\""))),
    };
    let author = orca.author.as_ref().and_then(|a| match a {
        Value::String(name) => Some(Author {
            name: name.clone(),
            url: None,
        }),
        Value::Object(o) => Some(Author {
            name: o.get("name")?.as_str()?.to_owned(),
            url: o.get("url").and_then(Value::as_str).map(str::to_owned),
        }),
        _ => None,
    });
    let image = |i: &OrcaImage| Image {
        path: i.path.clone(),
        alt: i.alt.clone().unwrap_or_else(|| orca.name.clone()),
        caption: i.caption.clone(),
    };
    let manifest = Manifest {
        schema: None,
        manifest_version: 1,
        id: orca.id.trim_start_matches("orca-").to_owned(),
        name: orca.name.clone(),
        version: orca.version.clone(),
        description: orca.description.clone(),
        author,
        repository: orca.repository.filter(|r| r.starts_with("https://")),
        license: orca.license.clone(),
        homepage: orca.homepage.filter(|h| h.starts_with("https://")),
        keywords: Vec::new(),
        categories: Vec::new(),
        icon: None,
        cover: orca.cover.as_ref().map(image),
        screenshots: orca.screenshots.iter().take(6).map(image).collect(),
        // Orca's engine range speaks of Orca versions; it says nothing
        // about SOCode's.
        engines: Engines {
            socode: ">=0.0.0".into(),
        },
        execution: tier,
        plugin_api: None,
        main: None,
        runtime: None,
        artifacts: Default::default(),
        env: Vec::new(),
        limits: None,
        isolate: false,
        contributes,
        capabilities: Vec::new(),
        orca: true,
    };
    Ok(manifest)
}

fn entries_of<T>(value: &Value, read: impl Fn(&Value) -> Option<T>) -> Result<Vec<T>> {
    value
        .as_array()
        .map(|list| {
            list.iter()
                .map(|v| read(v).ok_or(()))
                .collect::<std::result::Result<Vec<T>, ()>>()
        })
        .unwrap_or(Ok(Vec::new()))
        .map_err(|()| Error::invalid(format!("{ORCA_MANIFEST_FILE}: an entry is missing a field")))
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key)?.as_str().map(str::to_owned)
}

fn theme(value: &Value) -> Option<ThemeEntry> {
    Some(ThemeEntry {
        id: text(value, "id")?,
        title: text(value, "title").or_else(|| text(value, "label"))?,
        path: text(value, "path")?,
    })
}

fn strings(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn editor(value: &Value) -> Option<CustomEditorEntry> {
    Some(CustomEditorEntry {
        id: text(value, "id")?,
        title: text(value, "title")?,
        extensions: strings(value, "extensions"),
        filenames: strings(value, "filenames"),
        entry: text(value, "entry")?,
        priority: match value.get("priority").and_then(Value::as_str) {
            Some("option") => EditorPriority::Option,
            _ => EditorPriority::Default,
        },
        content_kind: match value.get("contentKind").and_then(Value::as_str) {
            Some("bytes") => ContentKind::Bytes,
            _ => ContentKind::Text,
        },
        icon: text(value, "icon"),
    })
}

fn new_file(value: &Value) -> Option<NewFileEntry> {
    Some(NewFileEntry {
        id: text(value, "id")?,
        title: text(value, "title")?,
        extension: text(value, "extension")?,
        template: text(value, "template")?,
        icon: text(value, "icon"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXCALIDRAW: &str = r#"{
      "manifestVersion": 2, "id": "orca-excalidraw", "publisher": "stablyai",
      "name": "Excalidraw", "version": "2.5.0", "execution": "sandboxed-ui",
      "license": "MIT", "engines": { "orca": ">=1.4.248" },
      "contributes": {
        "customEditors": [
          { "id": "excalidraw", "title": "Excalidraw", "icon": "images/tab-icon.png",
            "extensions": [".excalidraw", ".excalidraw.json"], "entry": "editor/index.html",
            "priority": "default", "frame": "isolated" },
          { "id": "excalidraw-png", "title": "Excalidraw", "extensions": [".excalidraw.png"],
            "entry": "editor/image.html", "priority": "default", "contentKind": "bytes", "frame": "isolated" }
        ],
        "newFiles": [{ "id": "drawing", "title": "New Excalidraw drawing", "extension": ".excalidraw",
                       "template": "templates/empty.excalidraw", "icon": "images/tab-icon.png" }]
      },
      "capabilities": [],
      "cover": { "path": "images/cover.png", "alt": "A sketch" }
    }"#;

    #[test]
    fn excalidraw_becomes_a_web_plugin() {
        let manifest = convert(EXCALIDRAW).unwrap();
        manifest.validate().unwrap();
        assert_eq!(manifest.id, "excalidraw");
        assert_eq!(manifest.execution, Tier::Web);
        assert!(manifest.orca);
        assert_eq!(manifest.contributes.custom_editors.len(), 2);
        assert_eq!(
            manifest.contributes.custom_editors[1].content_kind,
            ContentKind::Bytes
        );
        assert_eq!(
            manifest.contributes.new_files[0].title,
            "New Excalidraw drawing"
        );
    }

    #[test]
    fn plugins_needing_orca_are_refused() {
        let worker = EXCALIDRAW.replace("\"capabilities\": []", "\"main\": \"main.mjs\"");
        assert_eq!(convert(&worker).unwrap_err().code, "orca_unsupported");
        let panel =
            EXCALIDRAW.replace("\"newFiles\"", "\"panels\": [{\"id\":\"p\"}], \"newFiles\"");
        assert_eq!(convert(&panel).unwrap_err().code, "orca_unsupported");
    }
}
