use crate::{
    Canvas,
    canvas::{num, point},
    model::id,
};
use eframe::egui::{Pos2, Rect, pos2, vec2};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const HOLD_DELAY: Duration = Duration::from_millis(540);

#[derive(Default)]
pub struct HoldMotion {
    samples: VecDeque<(Instant, Option<u32>, Pos2)>,
    stationary: Option<(Instant, Pos2)>,
    pub last_position: Option<Pos2>,
}

impl HoldMotion {
    pub fn observe(&mut self, now: Instant, tick: Option<u32>, pos: Pos2) {
        self.last_position = Some(pos);
        let elapsed = |past: Instant, old_tick: Option<u32>| {
            tick.zip(old_tick)
                .map(|(new, old)| Duration::from_millis(new.wrapping_sub(old).into()))
                .unwrap_or_else(|| now.saturating_duration_since(past))
        };
        while self
            .samples
            .front()
            .is_some_and(|&(past, tick, _)| elapsed(past, tick) > Duration::from_millis(120))
        {
            self.samples.pop_front();
        }
        if self
            .samples
            .back()
            .is_some_and(|&(_, _, previous)| previous.distance(pos) < 0.15)
        {
            return;
        }
        let fast = self
            .samples
            .front()
            .is_some_and(|&(past, old_tick, first)| {
                let duration = elapsed(past, old_tick).as_secs_f32();
                let length = self
                    .samples
                    .iter()
                    .zip(self.samples.iter().skip(1))
                    .map(|(a, b)| a.2.distance(b.2))
                    .sum::<f32>()
                    + self
                        .samples
                        .back()
                        .map_or(0., |sample| sample.2.distance(pos));
                first.distance(pos) > 2.6 && length > 12. * duration
            });
        if fast
            || self
                .stationary
                .is_none_or(|(_, origin)| origin.distance(pos) > 3.6)
        {
            self.stationary = Some((now, pos));
        }
        if self.samples.len() >= 128 {
            self.samples.pop_front();
        }
        self.samples.push_back((now, tick, pos));
    }

    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.stationary
            .map(|(start, _)| HOLD_DELAY.saturating_sub(now.saturating_duration_since(start)))
    }
}

pub(crate) fn distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let delta = b - a;
    let length = delta.length_sq();
    let t = if length > 0. {
        ((p - a).dot(delta) / length).clamp(0., 1.)
    } else {
        0.
    };
    p.distance(a + delta * t)
}

/// Simplifies a sampled arrow path without revising points already accepted as bends.
/// A streaming, one-sample look-ahead avoids the whole prefix shifting as the pen moves.
pub fn simplify_arrow_path(points: &[[f32; 3]], tolerance: f32) -> Vec<[f32; 3]> {
    let mut path = Vec::with_capacity(points.len());
    for point in points
        .iter()
        .copied()
        .filter(|p| p[0].is_finite() && p[1].is_finite() && p[2].is_finite())
    {
        if path
            .last()
            .is_none_or(|last: &[f32; 3]| last[0] != point[0] || last[1] != point[1])
        {
            path.push(point);
        } else if let Some(last) = path.last_mut() {
            *last = point;
        }
    }
    if path.len() <= 2 {
        return path;
    }

    let tolerance = if tolerance.is_finite() {
        tolerance.max(0.)
    } else {
        2.
    };
    let mut simplified = Vec::with_capacity(path.len().min(256));
    let (mut anchor, mut candidate) = (path[0], path[1]);
    let mut pending = vec![candidate];
    simplified.push(anchor);
    for &point in &path[2..] {
        let chord_start = pos2(anchor[0], anchor[1]);
        let chord_end = pos2(point[0], point[1]);
        if chord_start.distance(chord_end) >= tolerance.max(0.25) * 8.
            || pending
                .iter()
                .any(|p| distance(pos2(p[0], p[1]), chord_start, chord_end) > tolerance)
        {
            simplified.push(candidate);
            anchor = candidate;
            pending.clear();
        }
        candidate = point;
        pending.push(point);
    }
    let last = *path.last().unwrap_or(&candidate);
    if simplified
        .last()
        .is_none_or(|kept| kept[0] != last[0] || kept[1] != last[1])
    {
        simplified.push(last);
    }
    simplified
}

/// Draws a lightly smoothed Catmull–Rom curve through editable path points.
/// Samples are clamped near each control segment to avoid overshooting sharp bends.
pub fn smooth_arrow_path(points: &[Pos2]) -> Vec<Pos2> {
    if points.len() <= 2 {
        return points.to_vec();
    }
    let mut output = vec![points[0]];
    for segment in 0..points.len() - 1 {
        let p0 = points[segment.saturating_sub(1)].to_vec2();
        let p1 = points[segment].to_vec2();
        let p2 = points[segment + 1].to_vec2();
        let p3 = points[(segment + 2).min(points.len() - 1)].to_vec2();
        for step in 1..=8 {
            let t = step as f32 / 8.;
            let t2 = t * t;
            let t3 = t2 * t;
            let value = (p1 * 2.
                + (p2 - p0) * t
                + (p0 * 2. - p1 * 5. + p2 * 4. - p3) * t2
                + (-p0 + p1 * 3. - p2 * 3. + p3) * t3)
                * 0.5;
            let padding = 1.0_f32.min((p2 - p1).length() * 0.08);
            let x = value
                .x
                .clamp(p1.x.min(p2.x) - padding, p1.x.max(p2.x) + padding);
            let y = value
                .y
                .clamp(p1.y.min(p2.y) - padding, p1.y.max(p2.y) + padding);
            output.push(pos2(x, y));
        }
    }
    if let (Some(last), Some(endpoint)) = (output.last_mut(), points.last()) {
        *last = *endpoint;
    }
    output
}

/// Round the completed gesture without moving its endpoints or changing the live preview.
pub fn finish_arrow_path(points: &[[f32; 3]]) -> Vec<[f32; 3]> {
    let mut path = points.to_vec();
    if path.len() < 3 {
        return path;
    }
    let lengths: Vec<f32> = path
        .windows(2)
        .map(|p| (p[1][0] - p[0][0]).hypot(p[1][1] - p[0][1]))
        .collect();
    let total: f32 = lengths.iter().sum();
    if total <= f32::EPSILON {
        return path;
    }
    let mut sampled = vec![path[0]];
    let (mut segment, mut before) = (0, 0.);
    for step in 1..32 {
        let distance = total * step as f32 / 32.;
        while segment + 1 < lengths.len() && before + lengths[segment] < distance {
            before += lengths[segment];
            segment += 1;
        }
        let t = ((distance - before) / lengths[segment].max(f32::EPSILON)).clamp(0., 1.);
        sampled.push(std::array::from_fn(|axis| {
            path[segment][axis] * (1. - t) + path[segment + 1][axis] * t
        }));
    }
    sampled.push(*path.last().unwrap());
    path = sampled;
    for _ in 0..4 {
        let previous = path.clone();
        for i in 1..path.len() - 1 {
            for axis in 0..2 {
                path[i][axis] =
                    (previous[i - 1][axis] + 2. * previous[i][axis] + previous[i + 1][axis]) * 0.25;
            }
        }
    }
    for _ in 0..3 {
        let mut rounded = Vec::with_capacity(path.len() * 2);
        rounded.push(path[0]);
        for pair in path.windows(2) {
            for t in [0.25, 0.75] {
                rounded.push(std::array::from_fn(|axis| {
                    pair[0][axis] * (1. - t) + pair[1][axis] * t
                }));
            }
        }
        rounded.push(*path.last().unwrap());
        path = rounded;
    }
    path
}

fn crosses(a: Pos2, b: Pos2, c: Pos2, d: Pos2) -> bool {
    let side = |a: Pos2, b: Pos2, p: Pos2| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
    let first = side(a, b, c);
    let second = side(a, b, d);
    let third = side(c, d, a);
    let fourth = side(c, d, b);
    first * second < 0. && third * fourth < 0.
}

fn edges(poly: &[Pos2]) -> impl Iterator<Item = (Pos2, Pos2)> + '_ {
    poly.iter()
        .copied()
        .zip(poly.iter().copied().cycle().skip(1))
}

fn inside(p: Pos2, poly: &[Pos2]) -> bool {
    edges(poly).fold(false, |inside, (a, b)| {
        inside ^ ((a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x)
    })
}

pub(crate) fn corners(rect: Rect) -> [Pos2; 4] {
    [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ]
}

pub(crate) fn geometry(item: &Value, canvas: Canvas) -> (Vec<Pos2>, bool) {
    match item["type"].as_str() {
        Some("stroke") => (
            item["pts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(point)
                .map(|p| canvas.screen(p[0], p[1]))
                .collect(),
            false,
        ),
        Some("shape") => {
            if item["kind"] == "freehand-arrow" {
                let controls: Vec<_> = item["pts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(point)
                    .map(|p| canvas.screen(p[0], p[1]))
                    .collect();
                return (smooth_arrow_path(&controls), false);
            }
            let a = canvas.screen(num(item, "x1", 0.), num(item, "y1", 0.));
            let b = canvas.screen(num(item, "x2", 0.), num(item, "y2", 0.));
            let r = Rect::from_two_pos(a, b);
            let vertices = match item["kind"].as_str() {
                Some("elbow-arrow") => {
                    let (start, end) = (item["fromSide"].as_str(), item["toSide"].as_str());
                    let corners = crate::connector::elbow_corners(a, b, start, end);
                    let path = crate::connector::round_corners(&corners, 14. * canvas.zoom);
                    return (path, false);
                }
                Some("curved-arrow")
                    if item["fromSide"].is_string() || item["toSide"].is_string() =>
                {
                    let (start, end) = (item["fromSide"].as_str(), item["toSide"].as_str());
                    let path = crate::connector::curve_through_sides(a, b, start, end);
                    return (path, false);
                }
                Some("curved-arrow" | "arc") => {
                    let vector = b - a;
                    let control = a
                        + vector * 0.5
                        + eframe::egui::vec2(-vector.y, vector.x) * num(item, "curve", 0.52);
                    // Scale sampling with the on-screen span so large arrows keep a
                    // smooth arc instead of exposing the straight line segments.
                    let steps = (vector.length() / 10.).ceil().clamp(24., 128.) as usize;
                    let curve = crate::connector::quadratic(a, control, b);
                    let path = crate::connector::sample_curve(curve, steps)
                        .map(|p| rotate(p, r.center(), num(item, "rotation", 0.)))
                        .collect();
                    return (path, false);
                }
                Some("line" | "arrow") => {
                    let path: Vec<_> = [a, b]
                        .into_iter()
                        .map(|p| rotate(p, r.center(), num(item, "rotation", 0.)))
                        .collect();
                    return (path, false);
                }
                Some("triangle") if item["flipY"] == true => {
                    vec![r.center_bottom(), r.left_top(), r.right_top()]
                }
                Some("triangle") => vec![r.center_top(), r.right_bottom(), r.left_bottom()],
                Some("diamond") => vec![
                    r.center_top(),
                    r.right_center(),
                    r.center_bottom(),
                    r.left_center(),
                ],
                Some("speech") => {
                    let x = r.left();
                    let y = r.top();
                    let w = r.width();
                    let h = r.height();
                    let vertices = [
                        (0., 0.08),
                        (0.06, 0.),
                        (0.94, 0.),
                        (1., 0.08),
                        (1., 0.69),
                        (0.94, 0.77),
                        (0.50, 0.77),
                        (0.28, 1.),
                        (0.31, 0.77),
                        (0.06, 0.77),
                        (0., 0.69),
                    ]
                    .into_iter()
                    .map(|(u, v)| pos2(x + w * u, y + h * v))
                    .collect::<Vec<_>>();
                    rounded_outline(&vertices, usize::MAX)
                }
                Some("cloud") => (0..96)
                    .map(|i| {
                        let angle = i as f32 * std::f32::consts::TAU / 96.;
                        let lobe = 0.44 + 0.06 * (angle * 8.).cos();
                        r.center()
                            + eframe::egui::vec2(angle.cos() * r.width(), angle.sin() * r.height())
                                * lobe
                    })
                    .collect(),
                Some("ellipse" | "circle" | "star") => {
                    let star = item["kind"] == "star";
                    let count = if star { 10 } else { 48 };
                    (0..count)
                        .map(|i| {
                            let angle = i as f32 * std::f32::consts::TAU / count as f32
                                - std::f32::consts::FRAC_PI_2;
                            let radius = if star && i % 2 == 1 { 0.21 } else { 0.5 };
                            r.center()
                                + eframe::egui::vec2(
                                    angle.cos() * r.width(),
                                    angle.sin() * r.height(),
                                ) * radius
                        })
                        .collect()
                }
                _ => corners(r).to_vec(),
            };
            let vertices = if matches!(
                item["kind"].as_str(),
                Some("ellipse" | "circle" | "cloud" | "speech")
            ) {
                vertices
            } else {
                rounded_outline(&vertices, usize::MAX)
            };
            (
                vertices
                    .into_iter()
                    .map(|p| rotate(p, r.center(), num(item, "rotation", 0.)))
                    .collect(),
                true,
            )
        }
        Some("image") => (
            canvas
                .bounds(item)
                .map_or_else(Vec::new, |r| item_corners(r, item).to_vec()),
            true,
        ),
        _ => (
            canvas
                .bounds(item)
                .map_or_else(Vec::new, |r| corners(r).to_vec()),
            true,
        ),
    }
}

fn rounded_outline(vertices: &[Pos2], sharp_corner: usize) -> Vec<Pos2> {
    vertices
        .iter()
        .copied()
        .enumerate()
        .flat_map(|(i, center)| {
            let previous = vertices[(i + vertices.len() - 1) % vertices.len()];
            let next = vertices[(i + 1) % vertices.len()];
            let radius = if i == sharp_corner {
                0.
            } else {
                previous.distance(center).min(next.distance(center)) * 0.26
            };
            let from = center + (previous - center).normalized() * radius;
            let to = center + (next - center).normalized() * radius;
            crate::connector::sample_curve(crate::connector::quadratic(from, center, to), 8)
                .take(if radius == 0. { 1 } else { 9 })
        })
        .collect()
}

pub fn is_arrow_kind(kind: &str) -> bool {
    matches!(
        kind,
        "line" | "arrow" | "curved-arrow" | "elbow-arrow" | "freehand-arrow"
    )
}

/// One arrow head: its outline, or a centre and radius for a dot.
pub struct Head {
    pub style: &'static str,
    pub points: Vec<Pos2>,
    pub radius: f32,
}

fn head_style(item: &Value, key: &str, default: &'static str) -> &'static str {
    match item[key].as_str() {
        Some("none") => "none",
        Some("open") => "open",
        Some("dot") => "dot",
        Some("triangle") => "triangle",
        _ => default,
    }
}

fn head_points_forward(item: &Value, key: &str, default: bool) -> bool {
    match item[key].as_str() {
        Some("forward") => true,
        Some("reverse") => false,
        _ => default,
    }
}

/// The point reached by walking `distance` along the path from its first point.
fn walk(path: &[Pos2], distance: f32) -> Pos2 {
    let mut left = distance;
    for pair in path.windows(2) {
        let segment = pair[0].distance(pair[1]);
        if segment >= left && segment > f32::EPSILON {
            return pair[0].lerp(pair[1], left / segment);
        }
        left -= segment;
    }
    path.last().copied().unwrap_or(Pos2::ZERO)
}

/// Shortens the end of the path by `distance`.
fn trim_end(path: &mut Vec<Pos2>, distance: f32) {
    let mut left = distance;
    while path.len() > 2 {
        let (last, before) = (path[path.len() - 1], path[path.len() - 2]);
        let segment = last.distance(before);
        if segment > left {
            let at = path.len() - 1;
            path[at] = before.lerp(last, (segment - left) / segment);
            return;
        }
        left -= segment;
        path.pop();
    }
    if let [first, last] = path.as_mut_slice() {
        let segment = first.distance(*last);
        if segment > left && segment > f32::EPSILON {
            *last = first.lerp(*last, (segment - left) / segment);
        }
    }
}

/// The heads of an arrow, and the shaft shortened so it ends under them. A head is
/// as big as the line is thick, scaled by `headEndSize` / `headStartSize`.
pub fn arrow_heads(item: &Value, path: &mut Vec<Pos2>, zoom: f32) -> Vec<Head> {
    let kind = item["kind"].as_str().unwrap_or("");
    if !is_arrow_kind(kind) || path.len() < 2 {
        return Vec::new();
    }
    let total: f32 = path.windows(2).map(|pair| pair[0].distance(pair[1])).sum();
    if total < 1. {
        return Vec::new();
    }
    let thickness = num(item, "size", 2.).clamp(0.1, 400.) * zoom;
    let end_default = if kind == "line" { "none" } else { "triangle" };
    let mut heads = Vec::new();
    let mut cuts = [0_f32; 2];
    for (n, (key, default, scale_key, direction_key, points_forward)) in [
        (
            "headEnd",
            end_default,
            "headEndSize",
            "headEndDirection",
            true,
        ),
        (
            "headStart",
            "none",
            "headStartSize",
            "headStartDirection",
            false,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let style = head_style(item, key, default);
        if style == "none" {
            continue;
        }
        let scale = num(item, scale_key, 1.).clamp(0.4, 3.);
        let length = ((thickness * 3. + 10. * zoom) * scale).min(total * 0.45);
        let mut walked: Vec<Pos2> = path.clone();
        if n == 0 {
            walked.reverse();
        }
        // `walked` now starts at the endpoint that carries this head.
        let anchor = walked[0];
        let outward = (anchor - walk(&walked, length * 0.7)).normalized();
        let flipped = head_points_forward(item, direction_key, points_forward) != points_forward;
        let direction = if flipped { -outward } else { outward };
        // A reversed head meets the shaft at its base and points back along it.
        let tip = if flipped && style != "dot" {
            anchor + direction * length
        } else {
            anchor
        };
        let base = tip - direction * length;
        let side = vec2(-direction.y, direction.x) * (length * 0.5);
        let head = match style {
            "open" => Head {
                style,
                points: crate::connector::round_corners(
                    &[base + side, tip, base - side],
                    length * 0.2,
                ),
                radius: 0.,
            },
            "dot" => Head {
                style,
                points: vec![tip - direction * (length * 0.35)],
                radius: length * 0.35,
            },
            _ => Head {
                style: "triangle",
                points: rounded_outline(&[tip, base + side, base - side], usize::MAX),
                radius: 0.,
            },
        };
        cuts[n] = match (style, flipped) {
            ("triangle", false) => length * 0.9,
            ("triangle", true) => 0.,
            ("dot", _) => length * 0.35,
            _ => 0.,
        };
        heads.push(head);
    }
    trim_end(path, cuts[0]);
    if cuts[1] > 0. {
        path.reverse();
        trim_end(path, cuts[1]);
        path.reverse();
    }
    heads
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FillMode {
    Outline,
    Full,
    Half,
}

pub fn fill_mode(item: &Value) -> FillMode {
    match item["fillMode"].as_str() {
        Some("outline") => FillMode::Outline,
        Some("half") => FillMode::Half,
        Some("full") => FillMode::Full,
        _ if item["fill"] == true => FillMode::Full,
        _ => FillMode::Outline,
    }
}

pub fn closed_kind(kind: &str) -> bool {
    !matches!(
        kind,
        "line" | "arrow" | "curved-arrow" | "elbow-arrow" | "freehand-arrow" | "arc"
    )
}

/// Fill opacity: an explicit `fillAlpha` wins; otherwise "full" is solid, "half" is
/// translucent, and shapes saved before fill modes keep their old faint tint.
pub fn fill_alpha(item: &Value) -> f32 {
    let fallback = match item["fillMode"].as_str() {
        Some("full") => 1.,
        Some("half") => 0.4,
        _ => 0.2,
    };
    num(item, "fillAlpha", fallback).clamp(0., 1.)
}

fn filled_at(point: Pos2, vertices: &[Pos2], item: &Value) -> bool {
    fill_mode(item) != FillMode::Outline && fill_alpha(item) > 0. && inside(point, vertices)
}

pub fn fill_triangles(vertices: &[Pos2], item: &Value) -> Vec<[Pos2; 3]> {
    if fill_mode(item) == FillMode::Outline || vertices.len() < 3
        || vertices.iter().any(|p| !p.x.is_finite() || !p.y.is_finite())
    {
        return Vec::new();
    }
    let coordinates: Vec<f64> = vertices.iter().flat_map(|p| [p.x as f64, p.y as f64]).collect();
    earcutr::earcut(&coordinates, &[], 2).unwrap_or_default()
        .chunks_exact(3)
        .map(|t| [vertices[t[0]], vertices[t[1]], vertices[t[2]]])
        .collect()
}

/// Whether a tap at `position` lands on the item rather than on empty paper. Ink and
/// outlined shapes count only near their lines, so a tap inside a big loop or beside a
/// slanted stroke is still "empty"; everything else uses its box.
pub fn occupies(item: &Value, canvas: Canvas, position: Pos2, reach: f32) -> bool {
    let Some(bounds) = canvas.bounds(item) else {
        return false;
    };
    if !bounds.expand(reach).contains(position) {
        return false;
    }
    let kind = item["type"].as_str();
    if !matches!(kind, Some("stroke" | "shape")) {
        return true;
    }
    let (points, closed) = geometry(item, canvas);
    if kind == Some("shape") && closed && filled_at(position, &points, item) {
        return true;
    }
    let reach = reach + num(item, "size", 2.).clamp(0.1, 400.) * canvas.zoom / 2.;
    points.iter().any(|&p| p.distance(position) < reach)
        || points
            .windows(2)
            .map(|p| (p[0], p[1]))
            .chain((closed && points.len() > 2).then(|| (points[points.len() - 1], points[0])))
            .any(|(a, b)| distance(position, a, b) < reach)
}

pub fn select(item: &Value, canvas: Canvas, path: &[[f32; 3]], rectangle: bool) -> bool {
    let (points, closed) = geometry(item, canvas);
    let Some(first) = path.first().map(|p| canvas.screen(p[0], p[1])) else {
        return false;
    };
    let last = path.last().map_or(first, |p| canvas.screen(p[0], p[1]));
    let filled = |p| {
        closed
            && if item["type"] == "shape" {
                filled_at(p, &points, item)
            } else {
                inside(p, &points)
            }
    };
    let segments = || {
        points
            .windows(2)
            .map(|p| (p[0], p[1]))
            .chain((closed && points.len() > 2).then(|| (points[points.len() - 1], points[0])))
    };
    let width = num(item, "size", 2.).clamp(0.1, 400.) * canvas.zoom / 2.;
    if path
        .iter()
        .all(|p| first.distance(canvas.screen(p[0], p[1])) < 3.)
    {
        return filled(last)
            || segments().any(|(a, b)| distance(last, a, b) < width.max(4.))
            || points.iter().any(|&p| p.distance(last) < width.max(4.));
    }
    let region = if rectangle {
        corners(Rect::from_two_pos(first, last)).to_vec()
    } else {
        path.iter().map(|p| canvas.screen(p[0], p[1])).collect()
    };
    if region.len() < 3 {
        return false;
    }
    points.iter().any(|&p| inside(p, &region))
        || region.iter().copied().any(filled)
        || segments().any(|(a, b)| {
            edges(&region).any(|(c, d)| {
                crosses(a, b, c, d)
                    || distance(a, c, d) < width
                    || distance(b, c, d) < width
                    || distance(c, a, b) < width
                    || distance(d, a, b) < width
            })
        })
}

#[cfg(test)]
pub fn erase(items: &mut Vec<Value>, trail: &[[f32; 3]], radius: f32, partial: bool) {
    erase_where(items, trail, radius, partial, |_| true);
}

/// Erases only items accepted by `erasable`, for example highlighter ink alone.
pub fn erase_where(
    items: &mut Vec<Value>,
    trail: &[[f32; 3]],
    radius: f32,
    partial: bool,
    erasable: impl Fn(&Value) -> bool,
) {
    let trail = trail.iter().map(|p| pos2(p[0], p[1])).collect::<Vec<_>>();
    let Some(&first) = trail.first() else {
        return;
    };
    let mask = |p: Pos2, reach: f32| {
        p.distance(first) <= reach || trail.windows(2).any(|s| distance(p, s[0], s[1]) <= reach)
    };
    let trail_bounds = Rect::from_points(&trail);
    let canvas = Canvas {
        rect: Rect::from_min_max(Pos2::ZERO, Pos2::ZERO),
        zoom: 1.,
    };
    let mut output = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        let stroke = item["type"] == "stroke";
        if item["locked"] == true || (!stroke && item["type"] != "shape") || !erasable(&item) {
            output.push(item);
            continue;
        }
        let shape = (!stroke).then(|| geometry(&item, canvas));
        let bounds = shape.as_ref().map_or_else(
            || canvas.bounds(&item),
            |(vertices, _)| Some(Rect::from_points(vertices)),
        );
        if !bounds.is_some_and(|r| {
            r.expand(radius + num(&item, "size", 2.))
                .intersects(trail_bounds)
        }) {
            output.push(item);
            continue;
        }
        let reach = radius + num(&item, "size", 2.).clamp(0.1, 400.) / 2.;
        if let Some((vertices, closed)) = shape {
            let hit = trail
                .iter()
                .any(|&p| closed && filled_at(p, &vertices, &item))
                || vertices.iter().any(|&p| mask(p, reach))
                || edges(&vertices)
                    .take(vertices.len().saturating_sub(usize::from(!closed)))
                    .any(|(a, b)| {
                        trail.iter().any(|&p| distance(p, a, b) <= reach)
                            || trail.windows(2).any(|s| crosses(a, b, s[0], s[1]))
                    });
            if !hit {
                output.push(item);
            }
            continue;
        }
        let Some(values) = item["pts"].as_array() else {
            output.push(item);
            continue;
        };
        let pts = values.iter().filter_map(point).collect::<Vec<_>>();
        let screen = |p: [f32; 3]| pos2(p[0], p[1]);
        let intersects = pts.iter().any(|&p| mask(screen(p), reach))
            || pts.windows(2).any(|s| {
                let (a, b) = (screen(s[0]), screen(s[1]));
                trail.iter().any(|&p| distance(p, a, b) <= reach)
                    || trail.windows(2).any(|s| crosses(a, b, s[0], s[1]))
            });
        if !intersects {
            output.push(item);
            continue;
        }
        if !partial || pts.len() < 2 {
            continue;
        }
        let mut run = Vec::new();
        let mut push = |p: [f32; 3]| {
            if mask(screen(p), reach) {
                finish_run(&item, &mut run, &mut output);
            } else {
                run.push(p);
            }
        };
        push(pts[0]);
        for pair in pts.windows(2) {
            let [a, b] = [pair[0], pair[1]];
            let steps = ((screen(a).distance(screen(b)) / 0.75).ceil() as usize).clamp(1, 4096);
            for n in 1..=steps {
                let t = n as f32 / steps as f32;
                push(std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t));
            }
        }
        finish_run(&item, &mut run, &mut output);
    }
    *items = output;
}

fn finish_run(item: &Value, run: &mut Vec<[f32; 3]>, output: &mut Vec<Value>) {
    if run.len() > 1 {
        let mut fragment = item.clone();
        fragment["id"] = json!(id("s"));
        fragment["pts"] = json!(run);
        output.push(fragment);
    }
    run.clear();
}

#[derive(Clone, Copy, Debug)]
pub struct RecognizedShape {
    pub kind: &'static str,
    pub coords: [f32; 4],
    pub rotation: f32,
    pub curve: f32,
    pub flip_y: bool,
}

#[cfg(test)]
pub fn held_shape(points: &[[f32; 3]]) -> Option<(&'static str, [f32; 4])> {
    recognize_shape(points).map(|shape| (shape.kind, shape.coords))
}

pub fn recognize_shape(points: &[[f32; 3]]) -> Option<RecognizedShape> {
    if points.len() < 8 {
        return None;
    }
    let xy = |p: [f32; 3]| pos2(p[0], p[1]);
    let start = xy(points[0]);
    let end = xy(*points.last()?);
    let length = points
        .windows(2)
        .map(|p| xy(p[0]).distance(xy(p[1])))
        .sum::<f32>();
    let direct = start.distance(end);
    if let Some((tip, curve)) = arrow_head(points) {
        return Some(RecognizedShape {
            kind: if curve == 0. { "arrow" } else { "curved-arrow" },
            coords: [start.x, start.y, tip.x, tip.y],
            rotation: 0.,
            curve,
            flip_y: false,
        });
    }
    if direct > 28.
        && direct > length * 0.91
        && points
            .iter()
            .all(|&p| distance(xy(p), start, end) < (direct * 0.055).clamp(2., 11.))
    {
        return Some(RecognizedShape {
            kind: "line",
            coords: [start.x, start.y, end.x, end.y],
            rotation: 0.,
            curve: 0.,
            flip_y: false,
        });
    }
    let mut bounds = Rect::NOTHING;
    for &p in points {
        bounds.extend_with(xy(p));
    }
    let center = bounds.center();
    let radii = bounds.size() / 2.;
    let arc = || {
        fitted_curve(points).map(|curve| RecognizedShape {
            kind: "arc",
            coords: [start.x, start.y, end.x, end.y],
            rotation: 0.,
            curve,
            flip_y: false,
        })
    };
    // A closed shape may stop well short of its start: up to about a quarter of the
    // outline can be missing as long as the drawn part still spans the whole shape.
    let open = direct > radii.length();
    let small = radii.x.min(radii.y) < 12. || length < radii.length() * 3.2;
    if open || small {
        return (direct > radii.length() * 0.50).then(arc).flatten();
    }
    let mut scores = [0.; 5];
    let triangle = [pos2(0., -1.), pos2(1., 1.), pos2(-1., 1.)];
    for &p in points {
        let delta = xy(p) - center;
        let q = pos2(delta.x / radii.x, delta.y / radii.y);
        let (u, v) = (q.x.abs(), q.y.abs());
        scores[0] += (u.hypot(v) - 1.).abs();
        scores[1] += (u.max(v) - 1.).abs();
        scores[2] += (u + v - 1.).abs() / std::f32::consts::SQRT_2;
        for (slot, point) in [(3, q), (4, pos2(q.x, -q.y))] {
            scores[slot] += edges(&triangle)
                .map(|(a, b)| distance(point, a, b))
                .fold(f32::INFINITY, f32::min);
        }
    }
    let count = points.len() as f32;
    let unrotated = ["ellipse", "rect", "diamond", "triangle", "triangle"]
        .into_iter()
        .zip(scores.map(|score| score / count))
        .enumerate()
        .filter(|&(_, (kind, score))| score < if kind == "ellipse" { 0.12 } else { 0.10 })
        .min_by(|a, b| a.1.1.total_cmp(&b.1.1));
    if let Some(rotated) = tilted_square(points, center)
        && unrotated.is_none_or(|(_, (_, score))| rotated.1 + 0.025 < score)
    {
        return Some(rotated.0);
    }
    let Some((variant, (kind, _))) = unrotated else {
        return (direct > radii.length() * 0.50).then(arc).flatten();
    };
    if matches!(kind, "ellipse" | "rect") && aspect(bounds) <= 1.20 {
        bounds = regular_bounds(bounds);
    }
    Some(RecognizedShape {
        kind,
        coords: [bounds.min.x, bounds.min.y, bounds.max.x, bounds.max.y],
        rotation: 0.,
        curve: 0.,
        flip_y: variant == 4,
    })
}

/// Recognizes a stroke by its size on screen, so the same gesture works at every zoom.
pub fn recognize_shape_at_zoom(points: &[[f32; 3]], zoom: f32) -> Option<RecognizedShape> {
    let zoom = zoom.max(0.01);
    let scaled: Vec<_> = points
        .iter()
        .map(|&[x, y, p]| [x * zoom, y * zoom, p])
        .collect();
    let mut shape = recognize_shape(&scaled)?;
    shape.coords = shape.coords.map(|value| value / zoom);
    Some(shape)
}

pub fn held_shape_path(item: &Value) -> Vec<[f32; 3]> {
    let canvas = Canvas {
        rect: Rect::ZERO,
        zoom: 1.,
    };
    let (mut path, closed) = geometry(item, canvas);
    if closed && let Some(first) = path.first().copied() {
        path.push(first);
    }
    path.into_iter().map(|p| [p.x, p.y, 0.5]).collect()
}

fn fitted_curve(points: &[[f32; 3]]) -> Option<f32> {
    let xy = |p: [f32; 3]| pos2(p[0], p[1]);
    let start = xy(*points.first()?);
    let chord = xy(*points.last()?) - start;
    let scale = chord.length_sq();
    if scale < 45_f32.powi(2) || points.len() < 8 {
        return None;
    }
    let normal = eframe::egui::vec2(-chord.y, chord.x);
    let samples = points.iter().map(|&p| {
        let v = xy(p) - start;
        (v.dot(chord) / scale, v.dot(normal) / scale)
    });
    let mut prior = 0.;
    let mut weighted = 0.;
    let mut weights = 0.;
    let mut squared = 0.;
    for (t, y) in samples {
        if !(-0.06..=1.06).contains(&t) || t < prior - 0.06 {
            return None;
        }
        prior = prior.max(t);
        let basis = 2. * t * (1. - t);
        weighted += y * basis;
        weights += basis * basis;
        squared += y * y;
    }
    let curve = weighted / weights.max(0.01);
    let error = ((squared - weighted * curve).max(0.) / points.len() as f32).sqrt();
    ((0.22..=1.25).contains(&curve.abs()) && error < 0.032).then_some(curve)
}

fn arrow_head(points: &[[f32; 3]]) -> Option<(Pos2, f32)> {
    let xy = |p: [f32; 3]| pos2(p[0], p[1]);
    let start = xy(points[0]);
    let (tip_index, tip) = points
        .iter()
        .copied()
        .map(xy)
        .enumerate()
        .max_by(|a, b| a.1.distance_sq(start).total_cmp(&b.1.distance_sq(start)))?;
    if tip_index < 6 || tip_index + 3 >= points.len() {
        return None;
    }
    let chord = tip - start;
    let length = chord.length();
    if length < 45. {
        return None;
    }
    let shaft = &points[..=tip_index];
    let curve = fitted_curve(shaft).unwrap_or(0.);
    if curve == 0.
        && shaft
            .iter()
            .any(|&p| distance(xy(p), start, tip) > length * 0.05)
    {
        return None;
    }
    let forward = chord.normalized();
    let normal = eframe::egui::vec2(-forward.y, forward.x);
    let forward = (forward - normal * curve).normalized();
    let normal = eframe::egui::vec2(-forward.y, forward.x);
    let mut sides = [0_f32; 2];
    for &p in &points[tip_index + 1..] {
        let delta = xy(p) - tip;
        let rear = -delta.dot(forward);
        let side = delta.dot(normal);
        if delta.length() > length * 0.45 || rear < -length * 0.04 {
            return None;
        }
        if (length * 0.08..length * 0.35).contains(&rear)
            && (rear * 0.25..rear * 1.5).contains(&side.abs())
        {
            let slot = usize::from(side > 0.);
            sides[slot] = sides[slot].max(side.abs());
        }
    }
    (sides[0].min(sides[1]) > length * 0.045).then_some((tip, curve))
}

fn tilted_square(points: &[[f32; 3]], center: Pos2) -> Option<(RecognizedShape, f32)> {
    let fit = |angle: f32| {
        let projected = || {
            points
                .iter()
                .map(|p| rotate(pos2(p[0], p[1]), center, -angle))
        };
        let bounds = Rect::from_points(&projected().collect::<Vec<_>>());
        if aspect(bounds) > 1.18 {
            return None;
        }
        let normalized = bounds.size() / 2.;
        let score = projected()
            .map(|p| {
                let delta = p - bounds.center();
                ((delta.x.abs() / normalized.x).max(delta.y.abs() / normalized.y) - 1.).abs()
            })
            .sum::<f32>()
            / points.len() as f32;
        let bounds = regular_bounds(bounds);
        let shifted_center = rotate(bounds.center(), center, angle);
        let bounds = Rect::from_center_size(shifted_center, bounds.size());
        (score < 0.065).then_some((
            RecognizedShape {
                kind: "rect",
                coords: [bounds.min.x, bounds.min.y, bounds.max.x, bounds.max.y],
                rotation: angle,
                curve: 0.,
                flip_y: false,
            },
            score,
        ))
    };
    [-36., -30., -24., -18., -12., 12., 18., 24., 30., 36.]
        .into_iter()
        .filter_map(fit)
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

fn aspect(bounds: Rect) -> f32 {
    bounds.width().max(bounds.height()) / bounds.width().min(bounds.height()).max(0.01)
}

fn regular_bounds(bounds: Rect) -> Rect {
    let side = (bounds.width() + bounds.height()) / 2.;
    Rect::from_center_size(bounds.center(), eframe::egui::Vec2::splat(side))
}

pub struct HeldShape {
    pub kind: &'static str,
    original: [f32; 4],
    contact: Pos2,
    original_curve: f32,
    original_flip_y: bool,
    pub rotation: f32,
    pub curve: f32,
    pub flip_y: bool,
    regular: bool,
    pub coords: [f32; 4],
}

impl HeldShape {
    #[cfg(test)]
    pub fn new(kind: &'static str, coords: [f32; 4], anchor: Pos2) -> Self {
        Self::from_recognition(
            RecognizedShape {
                kind,
                coords,
                rotation: 0.,
                curve: 0.,
                flip_y: false,
            },
            anchor,
        )
    }

    pub fn from_recognition(shape: RecognizedShape, contact: Pos2) -> Self {
        let [x1, y1, x2, y2] = shape.coords;
        Self {
            kind: shape.kind,
            original: shape.coords,
            contact,
            original_curve: shape.curve,
            original_flip_y: shape.flip_y,
            rotation: shape.rotation,
            curve: shape.curve,
            flip_y: shape.flip_y,
            regular: ((x2 - x1) - (y2 - y1)).abs() < 0.01,
            coords: shape.coords,
        }
    }

    pub fn drag(&mut self, pointer: Pos2) {
        let [x1, y1, x2, y2] = self.original;
        if pointer == self.contact {
            self.coords = self.original;
            self.curve = self.original_curve;
            self.flip_y = self.original_flip_y;
            return;
        }
        let delta = pointer - self.contact;
        if matches!(
            self.kind,
            "line" | "arrow" | "curved-arrow" | "elbow-arrow" | "arc"
        ) {
            self.coords = [x1, y1, x2 + delta.x, y2 + delta.y];
            return;
        }
        let original = Rect::from_two_pos(pos2(x1, y1), pos2(x2, y2));
        let center = original.center();
        let contact = rotate(self.contact, center, -self.rotation);
        let pointer = rotate(pointer, center, -self.rotation);
        let handle = pos2(
            if contact.x < center.x { x1 } else { x2 },
            if contact.y < center.y { y1 } else { y2 },
        );
        let anchor = center + (center - handle);
        // Scale about the far corner so the point under the pen stays under the pen;
        // crossing that corner's edge mirrors the shape.
        let reach = contact - anchor;
        let span = handle - anchor;
        let factor = |pointer: f32, anchor: f32, reach: f32| {
            if reach.abs() < 1. {
                1.
            } else {
                (pointer - anchor) / reach
            }
        };
        let mut size = eframe::egui::vec2(
            span.x * factor(pointer.x, anchor.x, reach.x),
            span.y * factor(pointer.y, anchor.y, reach.y),
        );
        self.flip_y = self.original_flip_y ^ (size.y * (handle.y - anchor.y) < 0.);
        let unsigned = Rect::from_two_pos(anchor, anchor + size);
        if self.kind == "ellipse" {
            self.regular = aspect(unsigned) <= if self.regular { 1.28 } else { 1.18 };
        }
        if self.regular || matches!(self.kind, "triangle" | "diamond") {
            let ratio = original.size().normalized();
            let magnitude = size.abs().dot(ratio);
            size = eframe::egui::vec2(
                (magnitude * ratio.x).copysign(size.x),
                (magnitude * ratio.y).copysign(size.y),
            );
        }
        let bounds = Rect::from_two_pos(anchor, anchor + size);
        let bounds = Rect::from_center_size(
            rotate(bounds.center(), center, self.rotation),
            bounds.size(),
        );
        self.coords = [bounds.min.x, bounds.min.y, bounds.max.x, bounds.max.y];
    }
}

pub(crate) fn rotate(position: Pos2, center: Pos2, degrees: f32) -> Pos2 {
    if degrees == 0. {
        return position;
    }
    let (sin, cos) = degrees.to_radians().sin_cos();
    let delta = position - center;
    center + eframe::egui::vec2(delta.x * cos - delta.y * sin, delta.x * sin + delta.y * cos)
}

/// Scales a point in a rotated frame while keeping `origin` fixed.
pub(crate) fn scale_in_axes(
    position: Pos2,
    origin: Pos2,
    factors: eframe::egui::Vec2,
    degrees: f32,
) -> Pos2 {
    let local = rotate(position, origin, -degrees);
    let scaled = origin
        + vec2(
            (local.x - origin.x) * factors.x,
            (local.y - origin.y) * factors.y,
        );
    rotate(scaled, origin, degrees)
}

/// The axis-aligned size factors that best preserve an item's rotation after a frame resize.
pub(crate) fn scale_factors_in_local_axes(
    factors: eframe::egui::Vec2,
    frame_degrees: f32,
    item_degrees: f32,
) -> eframe::egui::Vec2 {
    let (sin, cos) = (item_degrees - frame_degrees).to_radians().sin_cos();
    vec2(
        (factors.x * cos).hypot(factors.y * sin),
        (factors.x * sin).hypot(factors.y * cos),
    )
}

pub(crate) fn item_corners(bounds: Rect, item: &Value) -> [Pos2; 4] {
    let degrees = num(item, "rotation", 0.);
    corners(bounds).map(|p| rotate(p, bounds.center(), degrees))
}

/// A dense back-and-forth zigzag drawn over writing, used for Scribble to Erase.
pub fn is_scribble(points: &[[f32; 3]]) -> bool {
    if points.len() < 12 {
        return false;
    }
    let bounds = Rect::from_points(&points.iter().map(|p| pos2(p[0], p[1])).collect::<Vec<_>>());
    let length: f32 = points
        .windows(2)
        .map(|p| pos2(p[0][0], p[0][1]).distance(pos2(p[1][0], p[1][1])))
        .sum();
    let span = bounds.width().max(8.);
    // Count horizontal direction reversals that travel a real distance.
    let mut reversals = 0;
    let mut direction = 0_f32;
    let mut anchor = points[0][0];
    for p in points {
        let travel = p[0] - anchor;
        if travel.abs() >= span * 0.18 {
            let sign = travel.signum();
            if direction != 0. && sign != direction {
                reversals += 1;
            }
            direction = sign;
            anchor = p[0];
        }
    }
    reversals >= 4 && length >= span * 3.5 && bounds.height() <= span * 1.6
}

/// Pen strokes covered by a scribble: most of their ink lies inside it and it touches them.
pub fn scribbled(items: &[Value], scribble: &[[f32; 3]]) -> Vec<usize> {
    let path: Vec<Pos2> = scribble.iter().map(|p| pos2(p[0], p[1])).collect();
    let area = Rect::from_points(&path).expand(4.);
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            item["type"] == "stroke" && item["locked"] != true && item["tool"] != "highlighter"
        })
        .filter_map(|(n, item)| {
            let pts: Vec<Pos2> = item["pts"]
                .as_array()?
                .iter()
                .filter_map(point)
                .map(|p| pos2(p[0], p[1]))
                .collect();
            if pts.is_empty() {
                return None;
            }
            let inside = pts.iter().filter(|p| area.contains(**p)).count();
            let reach = num(item, "size", 2.) / 2. + 6.;
            let touched = pts
                .iter()
                .any(|p| path.windows(2).any(|s| distance(*p, s[0], s[1]) <= reach));
            (inside * 10 >= pts.len() * 6 && touched).then_some(n)
        })
        .collect()
}

/// A stroke that comes back near its start, so it can become a Circle to Lasso.
pub fn is_closed_loop(points: &[[f32; 3]]) -> bool {
    if points.len() < 12 {
        return false;
    }
    let path: Vec<Pos2> = points.iter().map(|p| pos2(p[0], p[1])).collect();
    let bounds = Rect::from_points(&path);
    let gap = path[0].distance(path[path.len() - 1]);
    bounds.width().min(bounds.height()) >= 24. && gap <= (bounds.size().length() * 0.25).max(18.)
}

/// Rounds a lasso path into an even, smooth outline (Chaikin corner cutting).
pub fn smooth_outline(points: &[[f32; 3]]) -> Vec<[f32; 2]> {
    let mut path: Vec<Pos2> = Vec::new();
    for p in points {
        let q = pos2(p[0], p[1]);
        if path.last().is_none_or(|last| last.distance(q) >= 4.) {
            path.push(q);
        }
    }
    for _ in 0..3 {
        if path.len() < 3 {
            break;
        }
        let mut next = Vec::with_capacity(path.len() * 2);
        for i in 0..path.len() {
            let a = path[i];
            let b = path[(i + 1) % path.len()];
            next.push(a.lerp(b, 0.25));
            next.push(a.lerp(b, 0.75));
        }
        path = next;
    }
    if let Some(&first) = path.first() {
        path.push(first);
    }
    path.into_iter().map(|p| [p.x, p.y]).collect()
}

#[cfg(test)]
mod gesture_tests {
    use super::*;

    fn zigzag(x: f32, y: f32, w: f32, passes: usize) -> Vec<[f32; 3]> {
        (0..=passes * 8)
            .map(|i| {
                let t = i as f32 / 8.;
                let phase = t.fract();
                let forward = (t as usize).is_multiple_of(2);
                let px = if forward { phase } else { 1. - phase };
                [x + px * w, y + (i as f32 * 0.7) % 10., 0.5]
            })
            .collect()
    }

    #[test]
    fn a_zigzag_over_words_erases_them_but_writing_does_not() {
        let word = json!({"type":"stroke","tool":"ballpoint","size":2,
            "pts":[[10.,10.,0.5],[20.,0.,0.5],[30.,12.,0.5],[40.,2.,0.5],[50.,10.,0.5]]});
        let other = json!({"type":"stroke","tool":"ballpoint","size":2,
            "pts":[[200.,10.,0.5],[220.,10.,0.5]]});
        let marker = json!({"type":"stroke","tool":"highlighter","size":12,
            "pts":[[10.,6.,0.5],[50.,6.,0.5]]});
        let scribble = zigzag(5., 2., 50., 6);
        assert!(is_scribble(&scribble));
        let items = vec![word, other, marker];
        assert_eq!(scribbled(&items, &scribble), vec![0]);
        // Ordinary handwriting moves forward, so it is never a scribble.
        let cursive: Vec<_> = (0..60)
            .map(|i| [i as f32 * 3., ((i as f32) * 0.9).sin() * 12., 0.5])
            .collect();
        assert!(!is_scribble(&cursive));
    }

    #[test]
    fn loops_and_outlines() {
        let circle: Vec<_> = (0..=40)
            .map(|i| {
                let a = i as f32 / 40. * std::f32::consts::TAU * 0.95;
                [100. + 60. * a.cos(), 100. + 40. * a.sin(), 0.5]
            })
            .collect();
        assert!(is_closed_loop(&circle));
        let line: Vec<_> = (0..20).map(|i| [i as f32 * 10., 0., 0.5]).collect();
        assert!(!is_closed_loop(&line));
        let outline = smooth_outline(&circle);
        assert!(outline.len() > circle.len());
        assert_eq!(outline.first(), outline.last());
    }
}

#[cfg(test)]
mod held_shape_tests {
    use super::*;

    #[test]
    fn slightly_uneven_circle_snaps_but_stretched_loop_does_not() {
        let loop_points = |width: f32| {
            (0..=64)
                .map(|i| {
                    let a = i as f32 * std::f32::consts::TAU / 64.;
                    [width * a.cos(), 40. * a.sin(), 1.]
                })
                .collect::<Vec<_>>()
        };
        let (kind, [x1, y1, x2, y2]) = held_shape(&loop_points(45.)).unwrap();
        assert_eq!(kind, "ellipse");
        assert!(((x2 - x1) - (y2 - y1)).abs() < 0.01);
        let (_, [x1, y1, x2, y2]) = held_shape(&loop_points(67.)).unwrap();
        assert!(x2 - x1 > (y2 - y1) * 1.5);
    }

    #[test]
    fn hold_drag_updates_line_and_uses_hysteresis_for_circles() {
        let mut line = HeldShape::new("line", [10., 15., 50., 15.], pos2(50., 15.));
        line.drag(pos2(76., 33.));
        assert_eq!(line.coords, [10., 15., 76., 33.]);
        let mut circle = HeldShape::new("ellipse", [0., 0., 100., 100.], pos2(0., 0.));
        circle.drag(pos2(-24., 0.));
        assert!(circle.regular);
        circle.drag(pos2(-31., 0.));
        assert!(!circle.regular);
        circle.drag(pos2(-24., 0.));
        assert!(!circle.regular);
        circle.drag(pos2(-12., 0.));
        assert!(circle.regular);
    }

    #[test]
    fn recognizes_triangles_and_diamonds() {
        let trace = |corners: &[[f32; 2]]| {
            corners
                .iter()
                .zip(corners.iter().cycle().skip(1))
                .flat_map(|(a, b)| {
                    (0..=12).map(move |i| {
                        let t = i as f32 / 12.;
                        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, 1.]
                    })
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            held_shape(&trace(&[[40., 0.], [80., 80.], [0., 80.]]))
                .unwrap()
                .0,
            "triangle"
        );
        assert_eq!(
            held_shape(&trace(&[[40., 0.], [80., 40.], [40., 80.], [0., 40.]]))
                .unwrap()
                .0,
            "diamond"
        );
        let inverted = recognize_shape(&trace(&[[40., 80.], [80., 0.], [0., 0.]])).unwrap();
        assert_eq!(inverted.kind, "triangle");
        assert!(inverted.flip_y);
        let tilted = trace(&[[0., 0.], [80., 0.], [80., 80.], [0., 80.]])
            .into_iter()
            .map(|[x, y, p]| {
                let xy = rotate(pos2(x, y), pos2(40., 40.), 24.);
                [xy.x, xy.y, p]
            })
            .collect::<Vec<_>>();
        let tilted = recognize_shape(&tilted).unwrap();
        assert_eq!(tilted.kind, "rect");
        assert!((tilted.rotation - 24.).abs() < 0.1);
    }

    #[test]
    fn hold_uses_screen_motion_and_native_time_even_when_packets_arrive_together() {
        let mut motion = HoldMotion::default();
        let now = Instant::now();
        for i in 0..=20 {
            motion.observe(now, Some(i * 30), pos2(i as f32 * 0.7, 5.));
        }
        assert_eq!(motion.remaining(now), Some(HOLD_DELAY));
        let stationary = now + Duration::from_millis(540);
        motion.observe(stationary, Some(1140), pos2(14.2, 5.1));
        assert_eq!(motion.remaining(stationary), Some(Duration::ZERO));
    }

    #[test]
    fn open_strokes_require_a_curve_or_both_arrow_wings() {
        let trace = |curve: f32| {
            (0..=32)
                .map(|i| {
                    let t = i as f32 / 32.;
                    [100. * t, 200. * curve * t * (1. - t), 0.5]
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(recognize_shape(&trace(0.)).unwrap().kind, "line");
        let arc = recognize_shape(&trace(0.50)).unwrap();
        assert_eq!(arc.kind, "arc");
        assert!((arc.curve - 0.50).abs() < 0.01);
        for (curve, kind, wings) in [
            (0., "arrow", [[80., -10., 0.5], [80., 10., 0.5]]),
            (0.50, "curved-arrow", [[75., 0., 0.5], [85., 20., 0.5]]),
        ] {
            let mut stroke = trace(curve);
            stroke.extend([wings[0], [99., 0., 0.5], wings[1], [86., 10., 0.5]]);
            assert_eq!(recognize_shape(&stroke).unwrap().kind, kind);
        }
        let mut stroke = trace(0.);
        stroke.extend([
            [90., 5., 0.5],
            [85., 8., 0.5],
            [80., 10., 0.5],
            [79., 11., 0.5],
        ]);
        assert!(recognize_shape(&stroke).is_none());
    }

    fn ring(radius: f32, drawn: f32) -> Vec<[f32; 3]> {
        (0..=80)
            .map(|i| {
                let a = drawn * std::f32::consts::TAU * i as f32 / 80.;
                [500. + radius * a.cos(), 500. + radius * a.sin(), 0.5]
            })
            .collect()
    }

    #[test]
    fn a_circle_left_a_quarter_open_is_still_a_circle() {
        for drawn in [1., 0.9, 0.8, 0.76] {
            let shape = recognize_shape(&ring(60., drawn)).expect("mostly closed circle");
            assert_eq!(shape.kind, "ellipse", "drawn {drawn}");
        }
        assert_ne!(
            recognize_shape(&ring(60., 0.5)).map(|shape| shape.kind),
            Some("ellipse")
        );
    }

    #[test]
    fn recognition_follows_screen_size_at_every_zoom() {
        for zoom in [0.5, 1., 2., 4., 8.] {
            let shape = recognize_shape_at_zoom(&ring(60. / zoom, 1.), zoom)
                .unwrap_or_else(|| panic!("60 px circle at zoom {zoom}"));
            assert_eq!(shape.kind, "ellipse");
            let [x1, _, x2, _] = shape.coords;
            assert!(((x2 - x1) - 120. / zoom).abs() < 1.5 / zoom);
            let line: Vec<_> = (0..=30)
                .map(|i| [100. + 80. / zoom * i as f32 / 30., 100., 0.5])
                .collect();
            assert_eq!(recognize_shape_at_zoom(&line, zoom).unwrap().kind, "line");
        }
        // A scribble that is tiny on screen stays ink even when the page is zoomed out.
        assert!(recognize_shape_at_zoom(&ring(16., 1.), 0.5).is_none());
    }

    #[test]
    fn the_held_point_follows_the_pen_and_mirrors_past_the_far_edge() {
        // Held at the top middle of a 200 x 100 box: the far edge is the bottom.
        let mut shape = HeldShape::new("rect", [0., 0., 200., 100.], pos2(100., 0.));
        shape.drag(pos2(100., 50.));
        assert_eq!(shape.coords[1], 50.);
        assert_eq!(shape.coords[3], 100.);
        shape.drag(pos2(100., 160.));
        assert_eq!(shape.coords[1], 100.);
        assert_eq!(shape.coords[3], 160.);
        assert!(shape.flip_y);
    }

    #[test]
    fn empty_paper_inside_a_loop_or_beside_a_slanted_stroke_is_not_occupied() {
        let canvas = Canvas {
            rect: Rect::ZERO,
            zoom: 1.,
        };
        let slash = json!({"type":"stroke","size":2,"pts":[[0.,0.,0.5],[200.,200.,0.5]]});
        assert!(occupies(&slash, canvas, pos2(100., 104.), 10.));
        assert!(!occupies(&slash, canvas, pos2(160., 40.), 10.));
        let loop_item =
            json!({"type":"shape","kind":"ellipse","x1":0,"y1":0,"x2":200,"y2":200,"size":2});
        assert!(!occupies(&loop_item, canvas, pos2(100., 100.), 10.));
        assert!(occupies(&loop_item, canvas, pos2(100., 3.), 10.));
        let mut filled = loop_item.clone();
        filled["fillMode"] = json!("full");
        assert!(occupies(&filled, canvas, pos2(100., 100.), 10.));
        let text = json!({"type":"text","text":"hello","x":0,"y":0,"size":20});
        if let Some(bounds) = canvas.bounds(&text) {
            assert!(occupies(&text, canvas, bounds.center(), 10.));
        }
    }

    #[test]
    fn closed_shape_keeps_the_opposite_corner_and_flips_through_it() {
        let mut triangle = HeldShape::new("triangle", [0., 0., 80., 60.], pos2(76., 56.));
        triangle.drag(pos2(76., 56.));
        assert_eq!(triangle.coords, [0., 0., 80., 60.]);
        triangle.drag(pos2(-84., -64.));
        assert_eq!(triangle.coords[2..], [0., 0.]);
        assert!(triangle.coords[0] < -79. && triangle.coords[1] < -59.);
        assert!(triangle.flip_y);
    }
}

#[cfg(test)]
mod shape_fill_tests {
    use super::*;

    fn canvas() -> Canvas {
        Canvas {
            rect: Rect::ZERO,
            zoom: 1.,
        }
    }

    #[test]
    fn half_fill_is_translucent_over_the_whole_shape_and_full_fill_is_solid() {
        let mut item = json!({"type":"shape","kind":"star","x1":0,"y1":0,"x2":100,"y2":100,
            "rotation":30,"fillMode":"half","size":1});
        let canvas = canvas();
        let center = canvas.bounds(&item).unwrap().center();
        let (path, closed) = geometry(&item, canvas);
        assert!(closed);
        assert_eq!(fill_triangles(&path, &item).len(), path.len() - 2);
        assert!((fill_alpha(&item) - 0.4).abs() < 0.001);
        let hit = |item: &Value, point: Pos2| {
            let point = rotate(point, center, 30.);
            select(item, canvas, &[[point.x, point.y, 0.5]], false)
        };
        assert!(hit(&item, pos2(50., 43.)));
        assert!(hit(&item, pos2(50., 57.)));
        item["fillMode"] = json!("full");
        assert_eq!(fill_alpha(&item), 1.);
        item["fillAlpha"] = json!(0.25);
        assert_eq!(fill_alpha(&item), 0.25);
        item["fillMode"] = json!("outline");
        assert!(!hit(&item, pos2(50., 43.)));
        let legacy = json!({"type":"shape","kind":"rect","x1":0,"y1":0,"x2":9,"y2":9,"fill":true});
        assert!((fill_alpha(&legacy) - 0.2).abs() < 0.001);
    }

    #[test]
    fn concave_bubbles_and_clouds_fill_and_legacy_fill_remains_supported() {
        let canvas = canvas();
        for kind in ["speech", "cloud", "star"] {
            let mut item =
                json!({"type":"shape","kind":kind,"x1":0,"y1":0,"x2":120,"y2":100,"fill":true});
            let (path, _) = geometry(&item, canvas);
            assert_eq!(fill_triangles(&path, &item).len(), path.len() - 2);
            item["fillMode"] = json!("outline");
            assert!(fill_triangles(&path, &item).is_empty());
            item["fillMode"] = json!("half");
            assert!(!fill_triangles(&path, &item).is_empty());
        }
    }
}

/// How far each box moves to line up or spread out. `action` is `align-left`,
/// `align-center`, `align-right`, `align-top`, `align-middle`, `align-bottom`,
/// `distribute-h` or `distribute-v` (the last two need three boxes).
pub fn arrange_shifts(action: &str, boxes: &[Rect]) -> Vec<eframe::egui::Vec2> {
    use eframe::egui::{Vec2, vec2};
    let none = vec![Vec2::ZERO; boxes.len()];
    let Some(union) = boxes.iter().copied().reduce(Rect::union) else {
        return none;
    };
    match action {
        "align-left" => boxes
            .iter()
            .map(|b| vec2(union.left() - b.left(), 0.))
            .collect(),
        "align-right" => boxes
            .iter()
            .map(|b| vec2(union.right() - b.right(), 0.))
            .collect(),
        "align-center" => boxes
            .iter()
            .map(|b| vec2(union.center().x - b.center().x, 0.))
            .collect(),
        "align-top" => boxes
            .iter()
            .map(|b| vec2(0., union.top() - b.top()))
            .collect(),
        "align-bottom" => boxes
            .iter()
            .map(|b| vec2(0., union.bottom() - b.bottom()))
            .collect(),
        "align-middle" => boxes
            .iter()
            .map(|b| vec2(0., union.center().y - b.center().y))
            .collect(),
        "distribute-h" | "distribute-v" if boxes.len() >= 3 => {
            let horizontal = action == "distribute-h";
            let start = |b: &Rect| if horizontal { b.left() } else { b.top() };
            let end = |b: &Rect| if horizontal { b.right() } else { b.bottom() };
            let size = |b: &Rect| end(b) - start(b);
            let mut order: Vec<usize> = (0..boxes.len()).collect();
            order.sort_by(|&a, &b| start(&boxes[a]).total_cmp(&start(&boxes[b])));
            let (first, last) = (order[0], order[order.len() - 1]);
            let span = end(&boxes[last]) - start(&boxes[first]);
            let filled: f32 = boxes.iter().map(size).sum();
            let gap = (span - filled) / (boxes.len() - 1) as f32;
            let mut shifts = none;
            let mut cursor = start(&boxes[first]);
            for &i in &order {
                let shift = cursor - start(&boxes[i]);
                shifts[i] = if horizontal {
                    vec2(shift, 0.)
                } else {
                    vec2(0., shift)
                };
                cursor += size(&boxes[i]) + gap;
            }
            shifts
        }
        _ => none,
    }
}

/// Mirrors an item about the vertical (`horizontal`) or horizontal line through
/// `center`. Strokes and shapes are mirrored; boxes such as text and images only
/// change position, because their content cannot be mirrored yet.
pub fn flip_item(item: &mut Value, center: Pos2, horizontal: bool) {
    let (axis, low, high, span) = if horizontal {
        (center.x, "x1", "x2", "w")
    } else {
        (center.y, "y1", "y2", "h")
    };
    let at = usize::from(!horizontal);
    match item["type"].as_str() {
        Some("stroke") => {
            if let Some(points) = item["pts"].as_array_mut() {
                for point in points {
                    if let Some(value) = point[at].as_f64() {
                        point[at] = json!(2. * f64::from(axis) - value);
                    }
                }
            }
        }
        Some("shape") => {
            if item["kind"] == "freehand-arrow"
                && let Some(points) = item["pts"].as_array_mut()
            {
                for point in points {
                    if let Some(value) = point[at].as_f64() {
                        point[at] = json!(2. * f64::from(axis) - value);
                    }
                }
                return;
            }
            for key in [low, high] {
                if let Some(value) = item[key].as_f64() {
                    item[key] = json!(2. * f64::from(axis) - value);
                }
            }
            if let Some(rotation) = item["rotation"].as_f64() {
                item["rotation"] = json!(-rotation);
            }
        }
        _ => {
            let (key, size) = if horizontal { ("x", "w") } else { ("y", "h") };
            let _ = span;
            if let (Some(start), Some(length)) = (item[key].as_f64(), item[size].as_f64()) {
                item[key] = json!(2. * f64::from(axis) - start - length);
            }
        }
    }
}

#[cfg(test)]
mod arrange_tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    fn boxes() -> Vec<Rect> {
        vec![
            Rect::from_min_size(pos2(10., 10.), vec2(20., 10.)),
            Rect::from_min_size(pos2(50., 40.), vec2(30., 10.)),
            Rect::from_min_size(pos2(90., 25.), vec2(10., 10.)),
        ]
    }

    #[test]
    fn aligning_moves_every_box_to_the_shared_edge() {
        let shifts = arrange_shifts("align-left", &boxes());
        assert_eq!(
            shifts.iter().map(|s| s.x).collect::<Vec<_>>(),
            [0., -40., -80.]
        );
        let tops = arrange_shifts("align-bottom", &boxes());
        assert_eq!(tops.iter().map(|s| s.y).collect::<Vec<_>>(), [30., 0., 15.]);
    }

    #[test]
    fn distributing_leaves_equal_gaps_and_keeps_the_ends() {
        let b = boxes();
        let shifts = arrange_shifts("distribute-h", &b);
        let moved: Vec<Rect> = b
            .iter()
            .zip(&shifts)
            .map(|(r, s)| r.translate(*s))
            .collect();
        assert_eq!(moved[0].left(), 10.);
        assert_eq!(moved[2].right(), 100.);
        let gap_a = moved[1].left() - moved[0].right();
        let gap_b = moved[2].left() - moved[1].right();
        assert!((gap_a - gap_b).abs() < 0.001, "{gap_a} {gap_b}");
        assert!(
            arrange_shifts("distribute-h", &b[..2])
                .iter()
                .all(|s| *s == vec2(0., 0.))
        );
    }

    #[test]
    fn flipping_mirrors_strokes_and_shapes_and_twice_restores_them() {
        let mut stroke = json!({"type":"stroke","pts":[[10.,5.,0.5],[30.,9.,0.5]]});
        let original = stroke.clone();
        flip_item(&mut stroke, pos2(50., 0.), true);
        assert_eq!(stroke["pts"][0][0], 90.);
        assert_eq!(stroke["pts"][0][1], 5., "height is untouched");
        flip_item(&mut stroke, pos2(50., 0.), true);
        assert_eq!(stroke, original);
        let mut shape = json!({"type":"shape","x1":10.,"y1":0.,"x2":30.,"y2":20.,"rotation":20.});
        flip_item(&mut shape, pos2(50., 0.), true);
        assert_eq!(
            (shape["x1"].as_f64(), shape["rotation"].as_f64()),
            (Some(90.), Some(-20.))
        );
    }
}

#[cfg(test)]
mod freehand_arrow_tests {
    use super::{simplify_arrow_path, smooth_arrow_path};

    #[test]
    fn rounded_polygon_replaces_sharp_vertices_with_finite_curves() {
        let corners = [
            eframe::egui::pos2(0., 0.),
            eframe::egui::pos2(100., 0.),
            eframe::egui::pos2(50., 80.),
        ];
        let outline = super::rounded_outline(&corners, usize::MAX);
        assert_eq!(outline.len(), 27);
        assert!(outline.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
        assert!(corners.iter().all(|corner| !outline.contains(corner)));
    }

    #[test]
    fn finishing_rounds_corners_and_preserves_endpoints() {
        let points = [[0., 0., 0.5], [50., 50., 0.5], [100., 0., 0.5]];
        let rounded = super::finish_arrow_path(&points);
        assert_eq!(rounded.first(), points.first());
        assert_eq!(rounded.last(), points.last());
        assert!(rounded.iter().all(|p| p[1] < 50.));
        assert!(rounded.iter().any(|p| p[1] > 30.));
        assert!(rounded.windows(2).all(|pair| pair[0][0] <= pair[1][0]));
        assert!(super::finish_arrow_path(&[]).is_empty());
    }

    #[test]
    fn ramer_douglas_peucker_preserves_endpoints_and_bends() {
        let straight: Vec<_> = (0..101).map(|x| [x as f32, 0., 0.5]).collect();
        let reduced = simplify_arrow_path(&straight, 2.);
        assert_eq!(reduced.first(), straight.first());
        assert_eq!(reduced.last(), straight.last());
        assert!(reduced.iter().all(|point| point[1] == 0.));

        let bent = [
            [0., 0., 0.5],
            [20., 0., 0.5],
            [20., 20., 0.5],
            [40., 20., 0.5],
        ];
        let reduced = simplify_arrow_path(&bent, 2.);
        assert_eq!(reduced.first(), bent.first());
        assert_eq!(reduced.last(), bent.last());
        assert!(reduced.len() >= 4, "a meaningful bend is retained");
    }

    #[test]
    fn gradual_arc_keeps_its_bend() {
        let arc: Vec<_> = (0..=100)
            .map(|x| {
                let t = x as f32 / 100.;
                [100. * t, 160. * t * (1. - t), 0.5]
            })
            .collect();
        let reduced = simplify_arrow_path(&arc, 2.);
        assert!(reduced.iter().any(|point| point[1] > 35.));
        assert_eq!(reduced.first(), arc.first());
        assert_eq!(reduced.last(), arc.last());
    }

    #[test]
    fn duplicate_and_very_short_paths_are_safe() {
        let same = [[4., 7., 0.5], [4., 7., 0.5], [4., 7., 0.5]];
        assert_eq!(simplify_arrow_path(&same, 2.), [[4., 7., 0.5]]);
        let short = [[0., 0., 0.5], [0.2, 0.1, 0.5]];
        let result = simplify_arrow_path(&short, 2.);
        assert_eq!(result.first(), short.first());
        assert_eq!(result.last(), short.last());
    }

    #[test]
    fn smoothing_preserves_arrow_endpoints_and_samples_the_curve() {
        let points = [
            eframe::egui::pos2(0., 0.),
            eframe::egui::pos2(20., 0.),
            eframe::egui::pos2(20., 20.),
        ];
        let smooth = smooth_arrow_path(&points);
        assert_eq!(smooth.first(), points.first());
        assert_eq!(smooth.last(), points.last());
        assert!(smooth.len() > points.len());
        assert!(
            smooth
                .iter()
                .all(|point| point.x.is_finite() && point.y.is_finite())
        );
    }
}

#[cfg(test)]
mod resize_axis_tests {
    use super::{scale_factors_in_local_axes, scale_in_axes};
    use eframe::egui::{pos2, vec2};

    #[test]
    fn axis_scale_keeps_the_origin_and_rotates_with_the_frame() {
        let origin = pos2(3., 4.);
        assert_eq!(scale_in_axes(origin, origin, vec2(2., 1.), 37.), origin);
        let along_local_x = scale_in_axes(pos2(3., 9.), origin, vec2(2., 1.), 90.);
        assert!((along_local_x.x - 3.).abs() < 0.001);
        assert!((along_local_x.y - 14.).abs() < 0.001);
        let along_local_y = scale_in_axes(pos2(8., 4.), origin, vec2(2., 1.), 90.);
        assert!((along_local_y.x - 8.).abs() < 0.001);
        assert!((along_local_y.y - 4.).abs() < 0.001);
    }

    #[test]
    fn group_axis_factors_keep_a_rotated_items_local_axes() {
        let factors = scale_factors_in_local_axes(vec2(2., 1.), 0., 90.);
        assert!((factors.x - 1.).abs() < 0.001);
        assert!((factors.y - 2.).abs() < 0.001);
    }
}
