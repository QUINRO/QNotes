//! The parts of a glass surface that the painter can draw on its own: the lit rim,
//! the two shadows, the inner shadow and the hairline.

use super::{
    material::{InnerShadow, Rim},
    shape,
    tokens::{Elevation, Tokens},
};
use eframe::egui::{Color32, Painter, Rect, Shape, Vec2};

/// A rim whose brightness travels around the edge, bright where the light falls and
/// dark on the far side. A rim of one even colour is the clearest tell of fake glass:
/// it reads as a border, not as a lit edge.
pub fn specular_shape(rect: Rect, radius: f32, n: f32, rim: Rim) -> Shape {
    if rim.width <= 0. {
        return Shape::Noop;
    }
    let outer = shape::squircle_points(rect, radius, n, 14);
    let inner =
        shape::squircle_points(rect.shrink(rim.width), (radius - rim.width).max(0.5), n, 14);
    if outer.len() != inner.len() {
        return Shape::Noop;
    }
    let normals = shape::normals(&outer);
    shape::ring(outer, inner, move |index| {
        let lambert = normals[index].dot(rim.light).clamp(-1., 1.);
        let lit = lambert.max(0.).powf(1.6);
        let shaded = (-lambert).max(0.).powf(1.4);
        let white = rim.floor + (rim.peak - rim.floor) * lit;
        let black = rim.dark * shaded;
        let edge = if white >= black {
            Color32::from_white_alpha((white * 255.).round().clamp(0., 255.) as u8)
        } else {
            Color32::from_black_alpha((black * 255.).round().clamp(0., 255.) as u8)
        };
        (edge, Color32::TRANSPARENT)
    })
}

/// A soft dark band just inside the lit edge: the thickness of the glass. Without it
/// the surface reads as a decal stuck on the screen.
pub fn inner_shadow_shape(rect: Rect, radius: f32, n: f32, inner: InnerShadow) -> Shape {
    if inner.depth <= 0. || inner.alpha <= 0. {
        return Shape::Noop;
    }
    const BANDS: usize = 4;
    let mut shapes = Vec::with_capacity(BANDS);
    for band in 0..BANDS {
        let depth = inner.depth * (band + 1) as f32 / BANDS as f32;
        let fade = 1. - band as f32 / BANDS as f32;
        let outer = shape::squircle_points(
            rect.shrink(depth - inner.depth / BANDS as f32),
            (radius - depth + inner.depth / BANDS as f32).max(0.5),
            n,
            12,
        );
        let within = shape::squircle_points(rect.shrink(depth), (radius - depth).max(0.5), n, 12);
        let normals = shape::normals(&outer);
        let alpha = inner.alpha * fade / BANDS as f32;
        shapes.push(shape::ring(outer, within, move |index| {
            let facing = normals[index].dot(inner.direction).clamp(0., 1.);
            let value = (alpha * facing * 255.).round().clamp(0., 255.) as u8;
            let tint = Color32::from_black_alpha(value);
            (tint, tint)
        }));
    }
    Shape::Vec(shapes)
}

/// Contact plus ambient, always as a pair.
pub fn shadow_shape(rect: Rect, radius: f32, elevation: &Elevation) -> Shape {
    let corner = radius.round().clamp(0., 255.) as u8;
    let mut shapes = Vec::with_capacity(2);
    for spec in [elevation.ambient, elevation.contact] {
        if spec.alpha > 0. {
            shapes.push(Shape::from(spec.to_egui().as_shape(rect, corner)));
        }
    }
    Shape::Vec(shapes)
}

/// One hairline along an edge, the separator between two surfaces.
pub fn hairline(
    painter: &Painter,
    from: eframe::egui::Pos2,
    to: eframe::egui::Pos2,
    tokens: &Tokens,
) {
    painter.line_segment([from, to], (1., tokens.bg.hairline));
}

/// The direction the light comes from, in screen space: from above.
pub fn light() -> Vec2 {
    Vec2::new(0., -1.)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Pos2, vec2};

    #[test]
    fn the_rim_is_brightest_where_the_light_falls_and_dark_opposite() {
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(200., 100.));
        let rim = Rim {
            width: 1.,
            peak: 0.42,
            floor: 0.06,
            dark: 0.14,
            light: light(),
        };
        let Shape::Mesh(mesh) = specular_shape(rect, 14., 4.5, rim) else {
            panic!("the rim is a mesh");
        };
        // Vertices come in outer/inner pairs; only the outer one is coloured.
        let top = mesh
            .vertices
            .iter()
            .filter(|v| v.pos.y < rect.top() + 2.)
            .map(|v| v.color.a())
            .max()
            .unwrap();
        let bottom = mesh
            .vertices
            .iter()
            .filter(|v| v.pos.y > rect.bottom() - 2.)
            .map(|v| v.color.a())
            .max()
            .unwrap();
        assert!(
            top > bottom,
            "lit edge {top} should beat the far edge {bottom}"
        );
        assert!(top > 80, "the lit edge is clearly visible: {top}");
    }

    #[test]
    fn a_zero_width_rim_draws_nothing() {
        let rim = Rim {
            width: 0.,
            peak: 0.4,
            floor: 0.,
            dark: 0.,
            light: light(),
        };
        assert!(matches!(
            specular_shape(
                Rect::from_min_size(Pos2::ZERO, vec2(10., 10.)),
                2.,
                4.5,
                rim
            ),
            Shape::Noop
        ));
    }

    #[test]
    fn elevation_always_draws_two_shadows() {
        let tokens = Tokens::default();
        let Shape::Vec(shapes) = shadow_shape(
            Rect::from_min_size(Pos2::ZERO, vec2(100., 40.)),
            14.,
            &tokens.elevation[2],
        ) else {
            panic!("a pair of shadows");
        };
        assert_eq!(shapes.len(), 2);
    }
}
