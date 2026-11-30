//! A small line chart: the last values of one series, filled beneath.

use gpui::{Hsla, IntoElement, PathBuilder, canvas, point, px};

/// `values` from oldest to newest, scaled to the largest (or `ceiling`).
pub(super) fn line(values: Vec<f64>, color: Hsla, ceiling: Option<f64>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            if values.len() < 2 {
                return;
            }
            let top = ceiling
                .unwrap_or_else(|| values.iter().copied().fold(0., f64::max) * 1.15)
                .max(1e-9);
            let (x0, y0) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let step = w / (values.len() - 1) as f32;
            let points: Vec<_> = values
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let y = y0 + h - (*v / top).clamp(0., 1.) as f32 * (h - 2.) - 1.;
                    point(px(x0 + i as f32 * step), px(y))
                })
                .collect();
            let mut area = points.clone();
            area.push(point(px(x0 + w), px(y0 + h)));
            area.push(point(px(x0), px(y0 + h)));
            let mut fill = PathBuilder::fill();
            fill.add_polygon(&area, true);
            if let Ok(path) = fill.build() {
                window.paint_path(path, color.opacity(0.14));
            }
            let mut stroke = PathBuilder::stroke(px(1.5));
            stroke.add_polygon(&points, false);
            if let Ok(path) = stroke.build() {
                window.paint_path(path, color);
            }
        },
    )
}
