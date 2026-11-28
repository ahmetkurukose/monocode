//! A page's emulated screen (`browser_resize`) and touch swipes
//! (`browser_swipe`): Chromium's device mode over CDP `Emulation.*`, as
//! DevTools' device toolbar sets it.
//!
//! The size stays the page's whatever its tab's size: across navigations
//! (CDP keeps it), and across a new CDP client (a renderer that went, a
//! page Memory Saver discarded), where [`reapply`] sets it again before the
//! next command. The app is told ([`crate::browser::Page::viewport_changed`])
//! so the user sees why the page looks like a phone, and can reset it.

use serde_json::{Value, json};

use super::{Ctx, Reply, act, effects, invalid, nav, state};
use crate::browser::ToolOutput;

/// The screen a page is given.
#[derive(Clone, Debug, PartialEq)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    /// Device pixels per CSS pixel (`devicePixelRatio`).
    pub scale: f64,
    /// A phone or tablet: the page's `<meta name="viewport">` counts and
    /// scrollbars overlay the page.
    pub mobile: bool,
    /// Touch events, `(pointer: coarse)`, and clicks sent as taps.
    pub touch: bool,
    pub user_agent: Option<String>,
    /// The preset it came from, if any.
    pub preset: Option<&'static str>,
}

impl Viewport {
    /// "390×844 at 3×, mobile, touch", for answers and the app's label.
    pub fn describe(&self) -> String {
        let mut out = format!("{}×{}", self.width, self.height);
        if self.scale != 1.0 {
            out.push_str(&format!(" at {}×", trim(self.scale)));
        }
        if self.mobile {
            out.push_str(", mobile");
        }
        if self.touch {
            out.push_str(", touch");
        }
        if self.user_agent.is_some() {
            out.push_str(", own user agent");
        }
        out
    }
}

fn trim(n: f64) -> String {
    let text = format!("{n:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Named screens: name, width, height, scale, mobile (touch goes with it).
pub const PRESETS: &[(&str, u32, u32, f64, bool)] = &[
    ("iphone-se", 375, 667, 2.0, true),
    ("iphone-14", 390, 844, 3.0, true),
    ("iphone-14-pro-max", 430, 932, 3.0, true),
    ("iphone-5", 320, 568, 2.0, true),
    ("pixel-7", 412, 915, 2.625, true),
    ("galaxy-s8", 360, 740, 4.0, true),
    ("android-small", 360, 640, 3.0, true),
    ("ipad-mini", 768, 1024, 2.0, true),
    ("ipad-pro-11", 834, 1194, 2.0, true),
    ("laptop", 1280, 800, 2.0, false),
    ("desktop", 1440, 900, 1.0, false),
    ("desktop-hd", 1920, 1080, 1.0, false),
];

/// The preset names, for the schema and errors.
pub fn preset_names() -> String {
    PRESETS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")
}

const MIN_SIDE: u32 = 100;
const MAX_SIDE: u32 = 10_000;

/// The viewport `args` asks for: a preset, its fields overridden by the
/// ones given, or width and height of their own.
pub fn parse(args: &Value) -> Result<Viewport, ToolOutput> {
    let preset = match args.get("preset").and_then(Value::as_str) {
        Some(name) => {
            let key = name.trim().to_ascii_lowercase();
            Some(*PRESETS.iter().find(|p| p.0 == key).ok_or_else(|| {
                invalid(format!(
                    "there is no preset {name}; there are {}",
                    preset_names()
                ))
            })?)
        }
        None => None,
    };
    let side = |key: &str| -> Result<Option<u32>, ToolOutput> {
        match args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => {
                let n = value
                    .as_f64()
                    .ok_or_else(|| invalid(format!("{key} is a number of CSS pixels")))?;
                if !(MIN_SIDE as f64..=MAX_SIDE as f64).contains(&n) {
                    return Err(invalid(format!(
                        "{key} is between {MIN_SIDE} and {MAX_SIDE} CSS pixels"
                    )));
                }
                Ok(Some(n.round() as u32))
            }
        }
    };
    let width = side("width")?.or(preset.map(|p| p.1));
    let height = side("height")?.or(preset.map(|p| p.2));
    let (Some(width), Some(height)) = (width, height) else {
        return Err(invalid(format!(
            "give width and height, or a preset ({})",
            preset_names()
        )));
    };
    let scale = match args.get("device_scale_factor").and_then(Value::as_f64) {
        Some(s) if (0.5..=5.0).contains(&s) => s,
        Some(_) => return Err(invalid("device_scale_factor is between 0.5 and 5")),
        None => preset.map_or(1.0, |p| p.3),
    };
    let mobile = args
        .get("mobile")
        .and_then(Value::as_bool)
        .unwrap_or(preset.is_some_and(|p| p.4));
    let touch = args.get("touch").and_then(Value::as_bool).unwrap_or(mobile);
    let user_agent = args
        .get("user_agent")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|ua| !ua.is_empty())
        .map(str::to_owned);
    Ok(Viewport {
        width,
        height,
        scale,
        mobile,
        touch,
        user_agent,
        preset: preset.map(|p| p.0),
    })
}

/// Sets `viewport` on the page's CDP session.
async fn apply(ctx: &Ctx, viewport: &Viewport) -> Result<(), ToolOutput> {
    ctx.call(
        "Emulation.setDeviceMetricsOverride",
        json!({
            "width": viewport.width,
            "height": viewport.height,
            "deviceScaleFactor": viewport.scale,
            "mobile": viewport.mobile,
            "screenWidth": viewport.width,
            "screenHeight": viewport.height,
        }),
    )
    .await?;
    set_touch(ctx, viewport.touch).await?;
    ctx.call(
        "Emulation.setUserAgentOverride",
        json!({"userAgent": viewport.user_agent.as_deref().unwrap_or("")}),
    )
    .await?;
    Ok(())
}

/// Touch support for the page. Mouse events are never turned into touch
/// (`Emulation.setEmitTouchEventsForMouse`): Chromium's converted press
/// never acks over CDP and stalls the page's input. Clicks on a touch
/// screen are taps of their own ([`tap`]).
async fn set_touch(ctx: &Ctx, touch: bool) -> Result<(), ToolOutput> {
    ctx.call(
        "Emulation.setTouchEmulationEnabled",
        json!({"enabled": touch, "maxTouchPoints": if touch { 5 } else { 1 }}),
    )
    .await?;
    Ok(())
}

/// Whether clicks on the page are taps: it has a touch screen.
pub fn touch_screen(ctx: &Ctx) -> bool {
    state::viewport(ctx.id).is_some_and(|v| v.touch)
}

/// Touches go only to a page that knows it is visible: Chromium never
/// answers one sent to a hidden page, and the command would hang.
async fn touchable(ctx: &Ctx) -> Result<(), ToolOutput> {
    nav::until_visible(ctx).await?;
    match nav::probe(ctx, "document.visibilityState").await? {
        Ok(Value::String(state)) if state == "hidden" => Err(ToolOutput::error(
            "browser_page_hidden",
            format!(
                "page {} counts as hidden (its window is covered or off screen), and a hidden page takes no touch input; try again, or show it with browser_tab_show",
                ctx.id
            ),
        )),
        _ => Ok(()),
    }
}

/// One finger down and up at a point: Chromium makes the tap's click.
pub async fn tap(ctx: &Ctx, x: f64, y: f64) -> Result<(), ToolOutput> {
    touchable(ctx).await?;
    touch_event(ctx, "touchStart", x, y).await?;
    touch_event(ctx, "touchEnd", x, y).await
}

async fn touch_event(ctx: &Ctx, kind: &str, x: f64, y: f64) -> Result<(), ToolOutput> {
    let points = if kind == "touchEnd" {
        json!([])
    } else {
        json!([{"x": x, "y": y, "id": 1, "radiusX": 1, "radiusY": 1, "force": 1}])
    };
    ctx.act(
        "Input.dispatchTouchEvent",
        json!({"type": kind, "touchPoints": points}),
    )
    .await
    .map(drop)
}

/// The page's own screen again.
async fn clear(ctx: &Ctx) -> Result<(), ToolOutput> {
    ctx.call("Emulation.clearDeviceMetricsOverride", json!({}))
        .await?;
    set_touch(ctx, false).await?;
    ctx.call("Emulation.setUserAgentOverride", json!({"userAgent": ""}))
        .await?;
    Ok(())
}

/// Sets the page's remembered viewport again on a CDP client that does not
/// have it yet (K: the size stays the page's). Errors are left for the
/// command to meet.
pub async fn reapply(ctx: &Ctx) {
    let Some(viewport) = state::viewport(ctx.id) else {
        return;
    };
    if ctx.state.viewport_applied.replace(true) {
        return;
    }
    if apply(ctx, &viewport).await.is_err() {
        ctx.state.viewport_applied.set(false);
    }
}

/// What the page measures now: `[innerWidth, innerHeight, dpr, coarse, touch]`.
const MEASURE: &str = "[innerWidth, innerHeight, devicePixelRatio, \
matchMedia('(pointer: coarse)').matches, 'ontouchstart' in window]";

pub async fn resize(ctx: &Ctx, args: &Value) -> Reply {
    let reset = args.get("reset").and_then(Value::as_bool).unwrap_or(false);
    let mut out = if reset {
        clear(ctx).await?;
        state::set_viewport(ctx.id, None);
        ctx.state.viewport_applied.set(false);
        ctx.page.viewport_changed(None);
        format!("Page {} has its tab's own size again.", ctx.id)
    } else {
        let viewport = parse(args)?;
        apply(ctx, &viewport).await?;
        state::set_viewport(ctx.id, Some(viewport.clone()));
        ctx.state.viewport_applied.set(true);
        ctx.page.viewport_changed(Some(viewport.describe()));
        let mut out = format!(
            "Page {} now has a {} screen{}, whatever its tab's size; it stays across navigations until browser_resize reset.",
            ctx.id,
            viewport.describe(),
            viewport
                .preset
                .map(|p| format!(" ({p})"))
                .unwrap_or_default()
        );
        if viewport.touch {
            out.push_str(" Clicks are sent as taps; browser_swipe swipes.");
        }
        out
    };
    if let Ok(Value::Array(m)) = nav::probe(ctx, MEASURE).await? {
        let n = |i: usize| m.get(i).and_then(Value::as_f64).unwrap_or(0.0);
        let b = |i: usize| m.get(i).and_then(Value::as_bool).unwrap_or(false);
        out.push_str(&format!(
            " The page measures innerWidth {}, innerHeight {}, devicePixelRatio {}, pointer {}, touch events {}.",
            trim(n(0)),
            trim(n(1)),
            trim(n(2)),
            if b(3) { "coarse" } else { "fine" },
            if b(4) { "on" } else { "off" }
        ));
    }
    out.push_str(
        " x/y of browser_click and browser_swipe are in these CSS pixels. Apps that read the user agent or touch support only when they start need browser_reload.",
    );
    Ok(ToolOutput::text(out))
}

/// How many moves a swipe takes.
const SWIPE_STEPS: u32 = 12;

pub async fn swipe(ctx: &Ctx, args: &Value) -> Reply {
    let direction = args
        .get("direction")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("direction is left, right, up or down"))?;
    let (ux, uy) = match direction {
        "left" => (-1.0, 0.0),
        "right" => (1.0, 0.0),
        "up" => (0.0, -1.0),
        "down" => (0.0, 1.0),
        _ => return Err(invalid("direction is left, right, up or down")),
    };
    let duration = args
        .get("duration_ms")
        .and_then(Value::as_u64)
        .unwrap_or(300)
        .clamp(50, 5_000);
    let (x, y, what) =
        if act::ref_arg(args).is_some() || (args.get("x").is_some() && args.get("y").is_some()) {
            act::target(ctx, args).await?
        } else {
            let metrics = ctx.call("Page.getLayoutMetrics", json!({})).await?;
            let view = &metrics["cssVisualViewport"];
            let (w, h) = (
                view["clientWidth"].as_f64().unwrap_or(800.0),
                view["clientHeight"].as_f64().unwrap_or(600.0),
            );
            (w / 2.0, h / 2.0, "the middle of the page".to_owned())
        };
    let distance = match args.get("distance").and_then(Value::as_f64) {
        Some(d) if d > 0.0 => d,
        Some(_) => return Err(invalid("distance is a positive number of CSS pixels")),
        None => {
            let metrics = ctx.call("Page.getLayoutMetrics", json!({})).await?;
            let view = &metrics["cssVisualViewport"];
            let side = if ux != 0.0 {
                view["clientWidth"].as_f64().unwrap_or(800.0)
            } else {
                view["clientHeight"].as_f64().unwrap_or(600.0)
            };
            (side * 0.4).round()
        }
    };
    touchable(ctx).await?;
    let before = effects::before(ctx).await?;
    let touch = |kind: &'static str, x: f64, y: f64| touch_event(ctx, kind, x, y);
    touch("touchStart", x, y).await?;
    let step_ms = duration / SWIPE_STEPS as u64;
    let (mut ex, mut ey) = (x, y);
    for step in 1..=SWIPE_STEPS {
        ctx.sleep(step_ms).await;
        let done = step as f64 / SWIPE_STEPS as f64;
        (ex, ey) = (x + ux * distance * done, y + uy * distance * done);
        touch("touchMove", ex, ey).await?;
    }
    touch("touchEnd", ex, ey).await?;
    let effects = effects::settle(ctx, before).await?;
    let start = format!("({}, {})", trim(x), trim(y));
    // A point given is its own name.
    let from = if what.starts_with('(') {
        start
    } else {
        format!("{what} {start}")
    };
    Ok(effects.with(
        format!(
            "Swiped {direction} {} px from {from} to ({}, {}) in {duration} ms.",
            trim(distance),
            trim(ex),
            trim(ey)
        ),
        true,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_and_overrides() {
        let phone = parse(&json!({"preset": "iPhone-14"})).unwrap();
        assert_eq!((phone.width, phone.height, phone.scale), (390, 844, 3.0));
        assert!(phone.mobile && phone.touch);
        assert_eq!(phone.describe(), "390×844 at 3×, mobile, touch");
        // A field given wins over the preset's.
        let wide =
            parse(&json!({"preset": "iphone-14", "width": 360, "height": 640, "touch": false}))
                .unwrap();
        assert_eq!((wide.width, wide.height), (360, 640));
        assert!(wide.mobile && !wide.touch);
        // Without a preset: desktop unless said.
        let plain = parse(&json!({"width": 320, "height": 568})).unwrap();
        assert_eq!(plain.describe(), "320×568");
        assert!(!plain.mobile && !plain.touch);
        let pixel = parse(&json!({"preset": "pixel-7"})).unwrap();
        assert_eq!(pixel.describe(), "412×915 at 2.625×, mobile, touch");
        let ua =
            parse(&json!({"width": 400, "height": 800, "mobile": true, "user_agent": " X/1 "}))
                .unwrap();
        assert_eq!(ua.user_agent.as_deref(), Some("X/1"));
        assert!(ua.touch);

        for bad in [
            json!({}),
            json!({"width": 390}),
            json!({"preset": "nokia"}),
            json!({"width": 50, "height": 800}),
            json!({"width": 390, "height": 844, "device_scale_factor": 9}),
            json!({"width": "wide", "height": 844}),
        ] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
    }
}
