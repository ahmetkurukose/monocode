//! What the surfaces keep in the app's settings store:
//!
//! - `plugins.modePins`: `[{ "slot": 3, "mode": "plugin:<key>/<id>" }]`,
//!   the plugin modes pinned to the mode bar (slots 1–4, ⌃1–⌃4).
//! - `plugins.keepWarm.<key>`: `false` when the user chose "stop when
//!   hidden" for the plugin; absent keeps its worker running once one of
//!   its modes was opened.
//! - `plugins.viewState.<key>/<contribution>`: what a mode or panel view
//!   last saved with `view.saveState` (at most 64 KiB), given back to the
//!   view when it opens after a restart.

use std::collections::{HashMap, HashSet};

use gpui::App;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Kind, Surfaces, find};

const PINS: &str = "plugins.modePins";
const KEEP_WARM: &str = "plugins.keepWarm.";
const VIEW_STATE: &str = "plugins.viewState.";

/// A plugin mode pinned to a slot of the mode bar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Pin {
    /// 1-based: ⌃1–⌃4.
    pub slot: usize,
    /// `plugin:<key>/<id>`.
    pub mode: String,
}

#[derive(Default)]
pub(super) struct Records {
    /// The records have been read.
    pub loaded: bool,
    /// `plugins.modePins` as read at startup; `None` without a record.
    pub pins_read: Option<Vec<Pin>>,
    /// The read pins are on the bar; from then on the record follows it.
    pub pins_applied: bool,
    /// The pins as last written (or applied).
    pub pins: Vec<Pin>,
    /// Plugins set to "stop when hidden".
    pub stop_when_hidden: HashSet<String>,
    /// View states as last written, by (plugin key, contribution).
    pub view_states: HashMap<(String, String), Value>,
}

type Read = (Option<String>, Vec<(String, String)>, Vec<(String, String)>);

/// Reads the records off the main thread, then hands them to the surfaces
/// and the views.
pub(super) fn load(cx: &mut App) {
    let Some(store) = crate::plugins::store(cx) else {
        loaded(Err("no store".into()), cx);
        return;
    };
    let task = cx.background_executor().spawn(async move {
        let db = crate::runtime::locked(&store)?;
        let pins = db.setting(PINS)?;
        let warm = db.settings_by_prefix(KEEP_WARM)?;
        let states = db.settings_by_prefix(VIEW_STATE)?;
        Ok::<Read, String>((pins, warm, states))
    });
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| loaded(result, cx));
    })
    .detach();
}

fn loaded(result: Result<Read, String>, cx: &mut App) {
    let (pins, warm, states) = match result {
        Ok(read) => read,
        Err(error) => {
            log::warn!("plugins: view records: {error}");
            (None, Vec::new(), Vec::new())
        }
    };
    let states: Vec<((String, String), Value)> = states
        .into_iter()
        .filter_map(|(name, text)| {
            let (key, contribution) = name.get(VIEW_STATE.len()..)?.rsplit_once('/')?;
            let value = serde_json::from_str(&text).ok()?;
            Some(((key.to_owned(), contribution.to_owned()), value))
        })
        .collect();
    let records = &mut cx.default_global::<Surfaces>().records;
    records.loaded = true;
    records.pins_read = pins.and_then(|text| serde_json::from_str(&text).ok());
    records.stop_when_hidden = warm
        .into_iter()
        .filter(|(_, value)| value.trim() == "false")
        .filter_map(|(name, _)| name.get(KEEP_WARM.len()..).map(str::to_owned))
        .collect();
    records.view_states = states.iter().cloned().collect();
    let views = cx.default_global::<crate::plugin_views::Views>();
    for (at, state) in states {
        views.saved.entry(at).or_insert(state);
    }
    cx.refresh_windows();
}

/// Writes (`Some`) or removes (`None`) setting `name`, off the main thread.
fn write(name: String, value: Option<String>, cx: &mut App) {
    let Some(store) = crate::plugins::store(cx) else {
        return;
    };
    cx.background_executor()
        .spawn(async move {
            let result = crate::runtime::locked(&store).and_then(|db| match &value {
                Some(value) => db.save_setting(&name, value),
                None => db.delete_setting(&name),
            });
            if let Err(error) = result {
                log::warn!("plugins: {name}: {error}");
            }
        })
        .detach();
}

pub(super) fn write_pins(pins: &[Pin], cx: &mut App) {
    match serde_json::to_string(pins) {
        Ok(text) => write(PINS.to_owned(), Some(text), cx),
        Err(error) => log::warn!("plugins: {PINS}: {error}"),
    }
}

/// Whether `key`'s worker stops when its modes are hidden.
pub(crate) fn stops_when_hidden(key: &str, cx: &App) -> bool {
    cx.try_global::<Surfaces>()
        .is_some_and(|s| s.records.stop_when_hidden.contains(key))
}

/// Sets "stop when hidden" for plugin `key`.
pub(crate) fn set_stop_when_hidden(key: &str, stop: bool, cx: &mut App) {
    let records = &mut cx.default_global::<Surfaces>().records;
    let changed = if stop {
        records.stop_when_hidden.insert(key.to_owned())
    } else {
        records.stop_when_hidden.remove(key)
    };
    if changed {
        write(
            format!("{KEEP_WARM}{key}"),
            stop.then(|| "false".to_owned()),
            cx,
        );
        super::update_warm(cx);
        cx.refresh_windows();
    }
}

/// Writes what modes and panels saved since the last write. Title tabs
/// keep theirs in the workspace instead.
pub(super) fn save_view_states(cx: &mut App) {
    let (Some(views), Some(surfaces)) = (
        cx.try_global::<crate::plugin_views::Views>(),
        cx.try_global::<Surfaces>(),
    ) else {
        return;
    };
    if !surfaces.records.loaded {
        return;
    }
    let changed: Vec<((String, String), Value)> = (views.saved.iter())
        .filter(|(at, value)| surfaces.records.view_states.get(*at) != Some(*value))
        .filter(|((key, contribution), _)| {
            find(&format!("plugin:{key}/{contribution}")).is_some_and(|(_, e)| e.kind != Kind::Tab)
        })
        .map(|(at, value)| (at.clone(), value.clone()))
        .collect();
    for ((key, contribution), value) in changed {
        let text = serde_json::to_string(&value).ok();
        write(format!("{VIEW_STATE}{key}/{contribution}"), text, cx);
        cx.default_global::<Surfaces>()
            .records
            .view_states
            .insert((key, contribution), value);
    }
}
