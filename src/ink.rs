use eframe::egui::{self, Color32, Painter, Pos2, Rect, TextureHandle, Vec2, pos2, vec2};
use std::{
    collections::{HashSet, VecDeque},
    hash::{Hash, Hasher},
};
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Nib {
    Ball,
    Fountain,
    Brush,
    Pencil,
    Mono,
    Marker,
    Pixel,
}

impl Nib {
    fn from_tool(tool: &str) -> Self {
        match tool {
            "fountain" => Self::Fountain,
            "brush" => Self::Brush,
            "pencil" => Self::Pencil,
            "monoline" => Self::Mono,
            "highlighter" => Self::Marker,
            "pixel" => Self::Pixel,
            _ => Self::Ball,
        }
    }
    fn width(self, p: f32, direction: Vec2, progress: f32, length: f32) -> f32 {
        match self {
            Self::Ball => 0.92,
            Self::Fountain => {
                0.51 + 0.51 * p + 0.30 * (direction.x * 0.82 + direction.y * 0.57).abs()
            }
            Self::Brush => {
                let near = (progress.min(1. - progress) * length / 13.).clamp(0., 1.);
                (0.28 + 0.92 * p) * (0.42 + 0.58 * near.sqrt())
            }
            Self::Pencil => 0.58 + 0.42 * p,
            _ => 1.,
        }
    }
}

#[derive(Clone, Default)]
struct Cache {
    entries: VecDeque<(u64, TextureHandle, usize)>,
    pixels: usize,
}

fn smooth(points: &mut [[f32; 3]], nib: Nib) {
    if points.len() < 3 || nib == Nib::Pixel {
        return;
    }
    for _ in 0..2 {
        let mut before = points[0];
        for i in 1..points.len() - 1 {
            let current = points[i];
            let after = points[i + 1];
            let incoming = vec2(current[0] - before[0], current[1] - before[1]);
            let outgoing = vec2(after[0] - current[0], after[1] - current[1]);
            let turn = incoming.normalized().dot(outgoing.normalized()).max(0.);
            let weight = 0.18 * turn;
            for axis in 0..2 {
                points[i][axis] += ((before[axis] + after[axis]) * 0.5 - current[axis]) * weight;
            }
            points[i][2] = 0.26 * before[2] + 0.48 * current[2] + 0.26 * after[2];
            before = current;
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared ink renderer takes view transform and style"
)]
pub fn paint(
    painter: &Painter,
    origin: Pos2,
    zoom: f32,
    mut points: Vec<[f32; 3]>,
    tool: &str,
    tint: Color32,
    size: f32,
    style: &str,
) {
    let nib = Nib::from_tool(tool);
    let Some(first) = points.first().copied() else {
        return;
    };
    let screen = |p: [f32; 3]| origin + vec2(p[0], p[1]) * zoom;
    if nib == Nib::Pixel {
        pixels(painter, origin, zoom, &points, tint, size);
        return;
    }
    smooth(&mut points, nib);
    if style != "solid" && points.len() > 1 {
        crate::canvas::line(
            painter,
            points.into_iter().map(screen).collect(),
            egui::Stroke::new(size * zoom, tint),
            style,
        );
        return;
    }
    let bounds = Rect::from_points(&points.iter().map(|p| pos2(p[0], p[1])).collect::<Vec<_>>())
        .expand(size + 2.);
    let on_screen = Rect::from_min_max(
        origin + bounds.min.to_vec2() * zoom,
        origin + bounds.max.to_vec2() * zoom,
    );
    if !painter.clip_rect().intersects(on_screen) {
        return;
    }
    let desired = (zoom * painter.ctx().pixels_per_point()).clamp(0.25, 8.);
    let sample_scale = 2.0_f32.powf((desired.log2() * 2.).ceil() / 2.);
    let scale = sample_scale
        .min(3072. / bounds.width())
        .min(3072. / bounds.height())
        .min((2_000_000. / bounds.area()).sqrt());
    let width = (bounds.width() * scale).ceil().max(1.) as u32;
    let height = (bounds.height() * scale).ceil().max(1.) as u32;
    let pixel_count = width as usize * height as usize;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    nib.hash(&mut hash);
    size.to_bits().hash(&mut hash);
    scale.to_bits().hash(&mut hash);
    for p in &points {
        for value in p {
            value.to_bits().hash(&mut hash);
        }
    }
    let key = hash.finish();
    let cache_id = egui::Id::new("qnotes-ink-masks");
    let cached = painter.ctx().data_mut(|data| {
        let cache = data.get_temp_mut_or_default::<Cache>(cache_id);
        let index = cache.entries.iter().position(|(id, _, _)| *id == key)?;
        let entry = cache.entries.remove(index)?;
        let id = entry.1.id();
        cache.entries.push_back(entry);
        Some(id)
    });
    let texture = if let Some(texture) = cached {
        texture
    } else {
        let Some(mask) = raster(&points, nib, bounds.min, scale, size, width, height) else {
            painter.circle_filled(screen(first), size * zoom * 0.5, tint);
            return;
        };
        let mut color =
            egui::ColorImage::filled([width as usize, height as usize], Color32::TRANSPARENT);
        for (dst, pixel) in color.pixels.iter_mut().zip(mask.data().as_chunks::<4>().0) {
            *dst = Color32::from_white_alpha(pixel[3]);
        }
        let texture =
            painter
                .ctx()
                .load_texture("ink coverage", color, egui::TextureOptions::LINEAR);
        let id = texture.id();
        painter.ctx().data_mut(|data| {
            let cache = data.get_temp_mut_or_default::<Cache>(cache_id);
            while cache.entries.len() >= 192 || cache.pixels + pixel_count > 8_000_000 {
                let Some((_, _, pixels)) = cache.entries.pop_front() else {
                    break;
                };
                cache.pixels -= pixels;
            }
            cache.pixels += pixel_count;
            cache.entries.push_back((key, texture, pixel_count));
        });
        id
    };
    let actual_size = vec2(width as f32, height as f32) * (zoom / scale);
    painter.image(
        texture,
        Rect::from_min_size(on_screen.min, actual_size),
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        tint,
    );
}

fn raster(
    points: &[[f32; 3]],
    nib: Nib,
    origin: Pos2,
    scale: f32,
    size: f32,
    width: u32,
    height: u32,
) -> Option<Pixmap> {
    let mut mask = Pixmap::new(width, height)?;
    let mut paint = Paint {
        anti_alias: true,
        ..Default::default()
    };
    paint.set_color_rgba8(255, 255, 255, 255);
    let pos = |p: [f32; 3]| (pos2(p[0], p[1]) - origin) * scale;
    let first = pos(*points.first()?);
    let radius = (size * scale * 0.5).max(0.14);
    let mut path = PathBuilder::new();
    if points.len() == 1 {
        path.push_circle(first.x, first.y, radius);
        mask.fill_path(
            &path.finish()?,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    } else if matches!(nib, Nib::Marker | Nib::Mono) {
        path.move_to(first.x, first.y);
        for &point in &points[1..] {
            let p = pos(point);
            path.line_to(p.x, p.y);
        }
        mask.stroke_path(
            &path.finish()?,
            &paint,
            &Stroke {
                width: radius * 2.,
                line_cap: if nib == Nib::Marker {
                    LineCap::Butt
                } else {
                    LineCap::Round
                },
                line_join: LineJoin::Round,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
    } else {
        let total = points
            .windows(2)
            .map(|p| (pos(p[1]) - pos(p[0])).length())
            .sum::<f32>()
            .max(f32::EPSILON);
        let mut travelled = 0.;
        let mut previous = first;
        let mut last_radius = radius
            * nib.width(
                points[0][2].clamp(0., 1.),
                (pos(points[1]) - first).normalized(),
                0.,
                total / scale,
            );
        for &point in &points[1..] {
            let next = pos(point);
            let tangent = next - previous;
            let distance = tangent.length();
            if distance <= f32::EPSILON {
                continue;
            }
            travelled += distance;
            let direction = tangent / distance;
            let r = radius
                * nib.width(
                    point[2].clamp(0., 1.),
                    direction,
                    (travelled / total).min(1.),
                    total / scale,
                );
            let perpendicular = vec2(-direction.y, direction.x);
            let corners = [
                previous + perpendicular * last_radius,
                previous - perpendicular * last_radius,
                next - perpendicular * r,
                next + perpendicular * r,
            ];
            path.move_to(corners[0].x, corners[0].y);
            for p in &corners[1..] {
                path.line_to(p.x, p.y);
            }
            path.close();
            previous = next;
            last_radius = r;
        }
        if let Some(path) = path.finish() {
            mask.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        let mut caps = PathBuilder::new();
        let mut previous = first;
        let mut travelled = 0.;
        for (i, &point) in points.iter().enumerate() {
            let p = pos(point);
            travelled += (p - previous).length();
            let tangent = if i == 0 {
                (pos(points[1]) - p).normalized()
            } else {
                (p - previous).normalized()
            };
            let r = radius
                * nib.width(
                    point[2].clamp(0., 1.),
                    tangent,
                    (travelled / total).min(1.),
                    total / scale,
                );
            caps.push_circle(p.x, p.y, r);
            previous = p;
        }
        if let Some(caps) = caps.finish() {
            mask.fill_path(
                &caps,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        if nib == Nib::Pencil {
            let pressure =
                points.iter().map(|p| p[2].clamp(0., 1.)).sum::<f32>() / points.len() as f32;
            for (i, pixel) in mask
                .data_mut()
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .enumerate()
            {
                if pixel[3] == 0 {
                    continue;
                }
                let x = ((i as u32 % width) as f32 / scale + origin.x) * 2.;
                let y = ((i as u32 / width) as f32 / scale + origin.y) * 2.;
                let seed = (x.floor() as i32 as u32).wrapping_mul(0x27d4eb2d)
                    ^ (y.floor() as i32 as u32).wrapping_mul(0x85ebca6b);
                let noise = ((seed ^ (seed >> 15)).wrapping_mul(0x2c1b3c6d) & 255) as f32 / 255.;
                let value = (pixel[3] as f32 * (0.25 + 0.46 * noise + 0.28 * pressure)) as u8;
                pixel.fill(value);
            }
        }
    }
    Some(mask)
}

fn pixels(
    painter: &Painter,
    origin: Pos2,
    zoom: f32,
    points: &[[f32; 3]],
    tint: Color32,
    size: f32,
) {
    let cell = (size * 0.70).clamp(1., 32.);
    let clip = painter.clip_rect().expand(cell * zoom);
    let tile = |p: [f32; 3]| (p[0] / cell, p[1] / cell);
    let mut visited = HashSet::new();
    let mut emit = |x: f32, y: f32| {
        let grid = (x.floor() as i32, y.floor() as i32);
        let p = origin + vec2(grid.0 as f32, grid.1 as f32) * (cell * zoom);
        if clip.contains(p) && visited.insert(grid) {
            painter.rect_filled(Rect::from_min_size(p, Vec2::splat(cell * zoom)), 0., tint);
        }
    };
    let first = tile(points[0]);
    emit(first.0, first.1);
    for pair in points.windows(2) {
        let (a, b) = (tile(pair[0]), tile(pair[1]));
        let steps =
            (((b.0 - a.0).abs().max((b.1 - a.1).abs()) * 2.).ceil() as usize).clamp(1, 4096);
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            emit(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        }
    }
}

#[cfg(test)]
#[path = "ink_tests.rs"]
mod tests;
