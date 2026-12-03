//! Continuous ("squircle") corners.
//!
//! Apple's rounded rectangles are not circular arcs: the curvature eases in, so the
//! corner melts into the side instead of meeting it at a visible seam. The curve is a
//! superellipse |x|^n + |y|^n = 1 with n around 4.5. egui's own `CornerRadius` is a
//! whole number of points and strictly circular, so every surface that wants the real
//! shape is built here as a mesh.

use eframe::egui::{Color32, Mesh, Pos2, Rect, Shape, Vec2, pos2, vec2};

/// Points around a superellipse-cornered rectangle, clockwise from the top-left
/// corner. `n == 2` gives an ordinary rounded rectangle.
pub fn squircle_points(rect: Rect, radius: f32, n: f32, per_corner: usize) -> Vec<Pos2> {
    let limit = (rect.width().min(rect.height()) / 2.).max(0.);
    let r = radius.clamp(0., limit);
    let per_corner = per_corner.max(2);
    let inverse = 1. / n.max(1.);
    let corners = [
        (rect.left_top() + vec2(r, r), vec2(-1., -1.)),
        (rect.right_top() + vec2(-r, r), vec2(1., -1.)),
        (rect.right_bottom() + vec2(-r, -r), vec2(1., 1.)),
        (rect.left_bottom() + vec2(r, -r), vec2(-1., 1.)),
    ];
    let mut points = Vec::with_capacity(per_corner * 4);
    for (centre, sign) in corners {
        for step in 0..per_corner {
            let angle = std::f32::consts::FRAC_PI_2 * step as f32 / (per_corner - 1) as f32;
            let (sin, cos) = angle.sin_cos();
            // Renormalise the unit circle onto the L^n circle.
            let scale = (cos.abs().powf(n) + sin.abs().powf(n)).powf(inverse);
            // Sweep the quadrant in the direction that keeps the ring clockwise.
            let (dx, dy) = if sign.x * sign.y > 0. {
                (cos, sin)
            } else {
                (sin, cos)
            };
            points.push(centre + vec2(sign.x * dx, sign.y * dy) * (r / scale.max(1e-4)));
        }
    }
    points
}

/// A filled squircle.
pub fn squircle_mesh(rect: Rect, radius: f32, n: f32, fill: Color32) -> Shape {
    let points = squircle_points(rect, radius, n, 14);
    if points.len() < 3 || fill == Color32::TRANSPARENT {
        return Shape::Noop;
    }
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.center(), fill);
    for point in &points {
        mesh.colored_vertex(*point, fill);
    }
    let count = points.len() as u32;
    for n in 0..count {
        mesh.add_triangle(0, n + 1, (n + 1) % count + 1);
    }
    Shape::mesh(mesh)
}

/// Builds a triangle strip between two rings of equal length. `colour` is asked for
/// the outer and inner colour of each pair, which is what makes an angular gradient
/// or a fade possible.
pub fn ring(
    outer: Vec<Pos2>,
    inner: Vec<Pos2>,
    colour: impl Fn(usize) -> (Color32, Color32),
) -> Shape {
    if outer.len() < 3 || outer.len() != inner.len() {
        return Shape::Noop;
    }
    let count = outer.len();
    let mut mesh = Mesh::default();
    for index in 0..count {
        let (out, inn) = colour(index);
        mesh.colored_vertex(outer[index], out);
        mesh.colored_vertex(inner[index], inn);
    }
    for index in 0..count {
        let (a, b) = (2 * index as u32, 2 * index as u32 + 1);
        let next = (index + 1) % count;
        let (c, d) = (2 * next as u32, 2 * next as u32 + 1);
        mesh.add_triangle(a, b, c);
        mesh.add_triangle(b, d, c);
    }
    Shape::mesh(mesh)
}

/// The outward normal at each point of a closed ring, from the edge tangent so that
/// flat sides get an axis-aligned normal instead of a radial one.
pub fn normals(points: &[Pos2]) -> Vec<Vec2> {
    let count = points.len();
    let centre = centre_of(points);
    (0..count)
        .map(|index| {
            let previous = points[(index + count - 1) % count];
            let next = points[(index + 1) % count];
            let tangent = (next - previous).normalized();
            let mut normal = vec2(tangent.y, -tangent.x);
            if normal.dot(points[index] - centre) < 0. {
                normal = -normal;
            }
            normal
        })
        .collect()
}

fn centre_of(points: &[Pos2]) -> Pos2 {
    let sum = points
        .iter()
        .fold(Vec2::ZERO, |total, point| total + point.to_vec2());
    pos2(
        sum.x / points.len().max(1) as f32,
        sum.y / points.len().max(1) as f32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_squircle_stays_inside_its_rectangle_and_closes() {
        let rect = Rect::from_min_size(pos2(10., 20.), vec2(200., 120.));
        for n in [2.0_f32, 3.2, 4.5] {
            let points = squircle_points(rect, 24., n, 14);
            assert_eq!(points.len(), 56);
            for point in &points {
                assert!(
                    rect.expand(0.01).contains(*point),
                    "{point:?} outside at n={n}"
                );
            }
            // Every side midpoint is reached, so the ring really wraps the rectangle.
            assert!(points.iter().any(|p| (p.x - rect.left()).abs() < 0.01));
            assert!(points.iter().any(|p| (p.x - rect.right()).abs() < 0.01));
            assert!(points.iter().any(|p| (p.y - rect.top()).abs() < 0.01));
            assert!(points.iter().any(|p| (p.y - rect.bottom()).abs() < 0.01));
        }
    }

    #[test]
    fn a_higher_exponent_fills_more_of_the_corner() {
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(100., 100.));
        let area = |n: f32| {
            let points = squircle_points(rect, 50., n, 24);
            // Shoelace: a fatter corner encloses more area.
            let mut sum = 0.;
            for pair in points.windows(2) {
                sum += pair[0].x * pair[1].y - pair[1].x * pair[0].y;
            }
            let last = points[points.len() - 1];
            sum += last.x * points[0].y - points[0].x * last.y;
            sum.abs() / 2.
        };
        let (circular, continuous) = (area(2.), area(4.5));
        assert!(continuous > circular * 1.05, "{continuous} vs {circular}");
        assert!(continuous < 100. * 100.);
    }

    #[test]
    fn a_radius_larger_than_the_rectangle_is_clamped_not_inverted() {
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(40., 20.));
        for point in squircle_points(rect, 500., 4.5, 8) {
            assert!(rect.expand(0.01).contains(point));
        }
    }

    #[test]
    fn normals_point_outwards() {
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(100., 60.));
        let points = squircle_points(rect, 12., 4.5, 10);
        for (point, normal) in points.iter().zip(normals(&points)) {
            assert!(normal.dot(*point - rect.center()) > 0.);
            assert!((normal.length() - 1.).abs() < 0.01);
        }
    }
}
