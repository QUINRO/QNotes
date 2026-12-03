//! Arrows that connect shapes, as in Goodnotes: an arrow, a curved arrow or an elbow
//! arrow that starts or ends on a shape snaps to the side of that shape, and keeps
//! following it when the shape moves or is resized.

use crate::canvas::num;
use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};
use serde_json::{Value, json};
use kurbo::{CubicBez, ParamCurve, Point, QuadBez};

fn curve_point(p: Pos2) -> Point {
    Point::new(p.x as f64, p.y as f64)
}

fn screen_point(p: Point) -> Pos2 {
    pos2(p.x as f32, p.y as f32)
}

pub(crate) fn quadratic(a: Pos2, control: Pos2, b: Pos2) -> QuadBez {
    QuadBez::new(curve_point(a), curve_point(control), curve_point(b))
}

pub(crate) fn sample_curve(curve: impl ParamCurve, steps: usize) -> impl Iterator<Item = Pos2> {
    (0..=steps).map(move |step| screen_point(curve.eval(step as f64 / steps.max(1) as f64)))
}

pub fn is_connector(item: &Value) -> bool {
    item["type"] == "shape"
        && matches!(
            item["kind"].as_str(),
            Some("arrow" | "curved-arrow" | "elbow-arrow")
        )
}

/// The box of a closed shape that an arrow can attach to.
fn shape_rect(item: &Value) -> Option<Rect> {
    if item["type"] != "shape"
        || item["tape"] == true
        || item["kind"]
            .as_str()
            .is_none_or(|kind| !crate::edit_geometry::closed_kind(kind))
    {
        return None;
    }
    Some(Rect::from_two_pos(
        pos2(num(item, "x1", 0.), num(item, "y1", 0.)),
        pos2(num(item, "x2", 0.), num(item, "y2", 0.)),
    ))
}

/// The side of `rect` that faces `toward`.
fn facing_side(rect: Rect, toward: Pos2) -> &'static str {
    let v = toward - rect.center();
    if v.x.abs() * rect.height().max(1.) >= v.y.abs() * rect.width().max(1.) {
        if v.x >= 0. { "right" } else { "left" }
    } else if v.y >= 0. {
        "bottom"
    } else {
        "top"
    }
}

fn side_point(rect: Rect, side: &str) -> Pos2 {
    match side {
        "left" => rect.left_center(),
        "right" => rect.right_center(),
        "top" => rect.center_top(),
        _ => rect.center_bottom(),
    }
}

/// The direction a line leaves a shape through the given side.
pub fn side_direction(side: Option<&str>) -> Option<Vec2> {
    match side? {
        "left" => Some(vec2(-1., 0.)),
        "right" => Some(vec2(1., 0.)),
        "top" => Some(vec2(0., -1.)),
        "bottom" => Some(vec2(0., 1.)),
        _ => None,
    }
}

fn topmost_shape_at(items: &[Value], point: Pos2, skip: usize) -> Option<usize> {
    items.iter().enumerate().rev().find_map(|(n, item)| {
        (n != skip
            && item["id"].is_string()
            && shape_rect(item).is_some_and(|rect| rect.expand(12.).contains(point)))
        .then_some(n)
    })
}

fn rect_by_id(items: &[Value], id: &str) -> Option<Rect> {
    items
        .iter()
        .find(|item| item["id"] == id)
        .and_then(shape_rect)
}

/// Binds the arrow that was just added (the last item) to the shapes under its ends.
pub fn attach_last(items: &mut [Value]) {
    let Some(last) = items.len().checked_sub(1) else {
        return;
    };
    if !is_connector(&items[last]) {
        return;
    }
    let a = pos2(num(&items[last], "x1", 0.), num(&items[last], "y1", 0.));
    let b = pos2(num(&items[last], "x2", 0.), num(&items[last], "y2", 0.));
    let from =
        topmost_shape_at(items, a, last).and_then(|n| items[n]["id"].as_str().map(str::to_owned));
    let to =
        topmost_shape_at(items, b, last).and_then(|n| items[n]["id"].as_str().map(str::to_owned));
    if from.is_none() && to.is_none() {
        return;
    }
    if let Some(id) = from {
        items[last]["from"] = json!(id);
    }
    if let Some(id) = to {
        items[last]["to"] = json!(id);
    }
    refresh(items, last);
}

/// Moves attached arrows to follow their shapes. Arrows whose shape is gone become
/// free again.
pub fn reroute(items: &mut [Value]) {
    for n in 0..items.len() {
        if is_connector(&items[n]) && (items[n]["from"].is_string() || items[n]["to"].is_string()) {
            refresh(items, n);
        }
    }
}

fn refresh(items: &mut [Value], n: usize) {
    let lookup = |key: &str| items[n][key].as_str().and_then(|id| rect_by_id(items, id));
    let (from, to) = (lookup("from"), lookup("to"));
    let mut a = pos2(num(&items[n], "x1", 0.), num(&items[n], "y1", 0.));
    let mut b = pos2(num(&items[n], "x2", 0.), num(&items[n], "y2", 0.));
    let mut sides = (None, None);
    if let Some(rect) = from {
        let side = facing_side(rect, to.map_or(b, |other| other.center()));
        a = side_point(rect, side);
        sides.0 = Some(side);
    }
    if let Some(rect) = to {
        let side = facing_side(rect, from.map_or(a, |other| other.center()));
        b = side_point(rect, side);
        sides.1 = Some(side);
    }
    let item = &mut items[n];
    item["x1"] = json!(a.x);
    item["y1"] = json!(a.y);
    item["x2"] = json!(b.x);
    item["y2"] = json!(b.y);
    for (key, side, wanted) in [("from", sides.0, from), ("to", sides.1, to)] {
        let side_key = format!("{key}Side");
        match (side, wanted) {
            (Some(side), Some(_)) => item[side_key] = json!(side),
            _ => {
                if let Some(fields) = item.as_object_mut() {
                    fields.remove(key);
                    fields.remove(&side_key);
                }
            }
        }
    }
}

/// The corner points of an elbow arrow from `a` to `b`, in the order they are drawn.
pub fn elbow_corners(a: Pos2, b: Pos2, start: Option<&str>, end: Option<&str>) -> Vec<Pos2> {
    let delta = b - a;
    let default = if delta.x.abs() >= delta.y.abs() {
        vec2(delta.x.signum(), 0.)
    } else {
        vec2(0., delta.y.signum())
    };
    let leave = side_direction(start).unwrap_or(default);
    let arrive_out = side_direction(end).unwrap_or(-leave);
    let mut corners = vec![a];
    match (leave.x != 0., arrive_out.x != 0.) {
        (true, true) => {
            let middle = (a.x + b.x) / 2.;
            corners.extend([pos2(middle, a.y), pos2(middle, b.y)]);
        }
        (false, false) => {
            let middle = (a.y + b.y) / 2.;
            corners.extend([pos2(a.x, middle), pos2(b.x, middle)]);
        }
        (true, false) => corners.push(pos2(b.x, a.y)),
        (false, true) => corners.push(pos2(a.x, b.y)),
    }
    corners.push(b);
    corners.dedup_by(|next, prev| next.distance(*prev) < 0.01);
    corners
}

/// Rounds the corners of an open polyline with small quadratic curves.
pub fn round_corners(corners: &[Pos2], radius: f32) -> Vec<Pos2> {
    let (Some(&first), Some(&last)) = (corners.first(), corners.last()) else {
        return Vec::new();
    };
    let mut path = vec![first];
    for window in corners.windows(3) {
        let (before, corner, after) = (window[0], window[1], window[2]);
        let (to_before, to_after) = (before - corner, after - corner);
        let r = radius
            .min(to_before.length() / 2.)
            .min(to_after.length() / 2.);
        let start = corner + to_before.normalized() * r;
        let end = corner + to_after.normalized() * r;
        path.extend(sample_curve(quadratic(start, corner, end), 8));
    }
    path.push(last);
    path
}

/// A smooth curve that leaves and enters the shapes straight out of their sides.
pub fn curve_through_sides(a: Pos2, b: Pos2, start: Option<&str>, end: Option<&str>) -> Vec<Pos2> {
    let reach = a.distance(b) * 0.45;
    let c1 = a + side_direction(start).unwrap_or(Vec2::ZERO) * reach;
    let c2 = b + side_direction(end).unwrap_or(Vec2::ZERO) * reach;
    let steps = (a.distance(b) / 10.).ceil().clamp(28., 128.) as usize;
    let curve = CubicBez::new(curve_point(a), curve_point(c1), curve_point(c2), curve_point(b));
    sample_curve(curve, steps).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(id: &str, x1: f32, y1: f32, x2: f32, y2: f32) -> Value {
        json!({"id":id,"type":"shape","kind":"rect","x1":x1,"y1":y1,"x2":x2,"y2":y2})
    }

    #[test]
    fn an_arrow_snaps_to_the_shapes_under_its_ends_and_follows_them() {
        let mut items = vec![
            rect("a", 0., 0., 100., 100.),
            rect("b", 300., 0., 400., 100.),
            json!({"id":"c","type":"shape","kind":"elbow-arrow","x1":90.,"y1":40.,"x2":310.,"y2":60.}),
        ];
        attach_last(&mut items);
        assert_eq!(items[2]["from"], "a");
        assert_eq!(items[2]["to"], "b");
        assert_eq!(items[2]["fromSide"], "right");
        assert_eq!(items[2]["toSide"], "left");
        assert_eq!(num(&items[2], "x1", 0.), 100.);
        assert_eq!(num(&items[2], "x2", 0.), 300.);
        // The target moves down: the arrow end moves with it.
        items[1]["y1"] = json!(200.);
        items[1]["y2"] = json!(300.);
        reroute(&mut items);
        assert_eq!(num(&items[2], "y2", 0.), 250.);
        // The target is deleted: the arrow keeps its last end and lets go.
        items.remove(1);
        reroute(&mut items);
        assert!(items[1]["to"].is_null());
        assert_eq!(num(&items[1], "x2", 0.), 300.);
    }

    #[test]
    fn an_arrow_between_free_points_stays_free() {
        let mut items = vec![
            rect("a", 0., 0., 10., 10.),
            json!({"id":"c","type":"shape","kind":"arrow","x1":200.,"y1":200.,"x2":300.,"y2":300.}),
        ];
        attach_last(&mut items);
        assert!(items[1]["from"].is_null() && items[1]["to"].is_null());
    }

    #[test]
    fn elbow_routes_turn_only_at_right_angles() {
        let z = elbow_corners(pos2(0., 0.), pos2(100., 60.), Some("right"), Some("left"));
        assert_eq!(z.len(), 4);
        let l = elbow_corners(pos2(0., 0.), pos2(100., 60.), Some("bottom"), Some("left"));
        assert_eq!(l, vec![pos2(0., 0.), pos2(0., 60.), pos2(100., 60.)]);
        for pair in z.windows(2) {
            assert!(pair[0].x == pair[1].x || pair[0].y == pair[1].y);
        }
    }
}

#[cfg(test)]
mod head_tests {
    use crate::edit_geometry::arrow_heads;
    use eframe::egui::pos2;
    use serde_json::json;

    #[test]
    fn a_plain_arrow_gets_a_filled_head_and_a_shorter_shaft() {
        let item = json!({"type":"shape","kind":"arrow","size":3.});
        let mut path = vec![pos2(0., 0.), pos2(300., 0.)];
        let heads = arrow_heads(&item, &mut path, 1.);
        assert_eq!(heads.len(), 1);
        assert_eq!(heads[0].style, "triangle");
        assert!(path[1].x < 300., "the shaft stops under the head");
        let item =
            json!({"type":"shape","kind":"arrow","size":3.,"headEnd":"none","headStart":"dot"});
        let mut path = vec![pos2(0., 0.), pos2(300., 0.)];
        let heads = arrow_heads(&item, &mut path, 1.);
        assert_eq!(heads.len(), 1);
        assert_eq!(heads[0].style, "dot");
        assert!(path[0].x > 0. && path[1].x == 300.);
    }
}

#[cfg(test)]
#[test]
fn library_curves_keep_endpoints_and_sample_count() {
    let (a, b) = (pos2(10., 20.), pos2(110., 80.));
    let q: Vec<_> = sample_curve(quadratic(a, pos2(50., 0.), b), 8).collect();
    assert_eq!((q.len(), q[0], q[8]), (9, a, b));
    let c = curve_through_sides(a, b, Some("right"), Some("left"));
    assert_eq!(c.first(), Some(&a));
    assert_eq!(c.last(), Some(&b));
}
