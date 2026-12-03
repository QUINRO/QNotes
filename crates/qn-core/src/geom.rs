//! Coordinate helpers shared by the ported editing modules.
//!
//! `Canvas` maps document coordinates to screen coordinates (origin plus zoom). It carries no painting
//! code, so it is usable from tests and background threads.

use emath::{Pos2, Rect, Vec2, pos2, vec2};
use serde_json::Value;

/// A finite number stored under `key`, or `fallback`. Values beyond a million are treated as damage.
pub fn num(value: &Value, key: &str, fallback: f32) -> f32 {
    value[key]
        .as_f64()
        .filter(|v| v.abs() <= 1_000_000.)
        .map_or(fallback, |v| v as f32)
}

/// A legacy `[x, y, pressure]` point. Rejects absurd coordinates and non-finite pressure.
pub fn point(value: &Value) -> Option<[f32; 3]> {
    let p = [
        value.get(0)?.as_f64()? as f32,
        value.get(1)?.as_f64()? as f32,
        value.get(2)?.as_f64()? as f32,
    ];
    (p[0].abs() <= 1_000_000. && p[1].abs() <= 1_000_000. && p[2].is_finite()).then_some(p)
}

#[derive(Clone, Copy, Debug)]
pub struct Canvas {
    pub rect: Rect,
    pub zoom: f32,
}

impl Canvas {
    pub fn screen(self, x: f32, y: f32) -> Pos2 {
        self.rect.min + vec2(x, y) * self.zoom
    }

    pub fn document(self, p: Pos2) -> [f32; 2] {
        let v = (p - self.rect.min) / self.zoom;
        [v.x, v.y]
    }

    /// Screen-space bounds of an item. Text uses a width estimate here; the render layer replaces it with
    /// measured layout once text is drawn by the real text engine.
    pub fn bounds(self, item: &Value) -> Option<Rect> {
        match item["type"].as_str()? {
            "stroke" => stroke_bounds(self, item),
            "shape" if item["kind"] == "freehand-arrow" => stroke_bounds(self, item),
            "shape" => Some(Rect::from_two_pos(
                self.screen(num(item, "x1", 0.), num(item, "y1", 0.)),
                self.screen(num(item, "x2", 0.), num(item, "y2", 0.)),
            )),
            kind => {
                let size = num(item, "size", 22.);
                let (w, h) = if kind == "text" {
                    let text = item["text"].as_str().unwrap_or("");
                    let longest = text.lines().map(str::len).max().unwrap_or(1) as f32;
                    (longest * size * 0.58, text.lines().count().max(1) as f32 * size * 1.25)
                } else {
                    (num(item, "w", 100.), num(item, "h", 100.))
                };
                Some(Rect::from_min_size(
                    self.screen(num(item, "x", 0.), num(item, "y", 0.)),
                    vec2(w, h) * self.zoom,
                ))
            }
        }
    }
}

fn stroke_bounds(canvas: Canvas, item: &Value) -> Option<Rect> {
    item["pts"]
        .as_array()?
        .iter()
        .filter_map(point)
        .map(|p| Rect::from_center_size(canvas.screen(p[0], p[1]), Vec2::splat(num(item, "size", 2.) * canvas.zoom)))
        .reduce(Rect::union)
}

#[allow(dead_code)]
fn _keep(_: Pos2) -> Pos2 {
    pos2(0., 0.)
}
