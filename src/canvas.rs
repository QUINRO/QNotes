use eframe::egui::{
    self, Align, Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, Vec2, pos2, vec2,
};
use serde_json::Value;

pub const TEMPLATES: &[&str] = &[
    "blank",
    "ruled",
    "narrow-ruled",
    "grid",
    "small-grid",
    "dotted",
    "cornell",
    "graph",
    "planner",
    "music",
    "engineering",
    "custom",
];

pub fn color(hex: &str, fallback: Color32) -> Color32 {
    let hex = hex.strip_prefix('#').unwrap_or(hex);
    if hex.len() != 6 {
        return fallback;
    }
    let Ok(rgb) = u32::from_str_radix(hex, 16) else {
        return fallback;
    };
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

pub fn num(value: &Value, key: &str, fallback: f32) -> f32 {
    value[key]
        .as_f64()
        .filter(|v| v.abs() <= 1_000_000.)
        .map_or(fallback, |v| v as f32)
}

pub fn point(value: &Value) -> Option<[f32; 3]> {
    let p = [
        value.get(0)?.as_f64()? as f32,
        value.get(1)?.as_f64()? as f32,
        value.get(2)?.as_f64()? as f32,
    ];
    (p[0].abs() <= 1_000_000. && p[1].abs() <= 1_000_000. && p[2].is_finite()).then_some(p)
}

pub fn pressure(raw: f32, sensitivity: f32, curve: &str) -> f32 {
    let exponent = match curve {
        "soft" => 0.65,
        "firm" => 1.6,
        _ => 1.,
    };
    let curved = raw.clamp(0., 1.).powf(exponent);
    (0.5 + (curved - 0.5) * sensitivity / 50.).clamp(0.05, 1.)
}

pub fn interpolate(a: [f32; 3], b: [f32; 3], points: &mut Vec<[f32; 3]>) {
    let distance = (b[0] - a[0]).hypot(b[1] - a[1]);
    let count = if distance <= 2.5 {
        1
    } else {
        let step = (3. - distance * 0.005).clamp(1.2, 2.5);
        ((distance / step).ceil() as usize).clamp(2, 36)
    };
    points.extend((1..=count).map(|index| {
        let t = index as f32 / count as f32;
        let smooth = 0.5 - 0.5 * (t * std::f32::consts::PI).cos();
        [
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * smooth,
        ]
    }));
}

#[derive(Clone, Copy)]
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

    pub fn paper(self, painter: &Painter, page: &crate::model::Page) {
        self.paper_styled(painter, page, false);
    }

    /// `preview` keeps rules readable in thumbnails, where true-scale lines vanish.
    pub fn paper_styled(self, painter: &Painter, page: &crate::model::Page, preview: bool) {
        let background = color(&page.color, Color32::WHITE);
        painter.rect_filled(self.rect, 0., background);
        let w = self.rect.width() / self.zoom;
        let h = self.rect.height() / self.zoom;
        let dark = (0.299 * f32::from(background.r())
            + 0.587 * f32::from(background.g())
            + 0.114 * f32::from(background.b()))
            / 255.
            < 0.38;
        let line = match (dark, preview) {
            (true, false) => Color32::from_white_alpha(31),
            (true, true) => Color32::from_white_alpha(110),
            (false, false) => Color32::from_rgba_unmultiplied(40, 60, 110, 36),
            (false, true) => Color32::from_rgba_unmultiplied(40, 60, 110, 130),
        };
        let width = if preview {
            self.zoom.max(1.)
        } else {
            self.zoom
        };
        let draw = |x1, y1, x2, y2, c| {
            painter.line_segment(
                [self.screen(x1, y1), self.screen(x2, y2)],
                Stroke::new(width, c),
            );
        };
        let config = page
            .extra
            .get("customTemplateConfig")
            .unwrap_or(&Value::Null);
        let template = if page.template == "custom" {
            config["baseTemplate"]
                .as_str()
                .or_else(|| config["base"].as_str())
                .unwrap_or("ruled")
        } else {
            &page.template
        };
        let grid = |spacing: usize, tint| {
            for x in (spacing..w as usize).step_by(spacing) {
                draw(x as f32, 0., x as f32, h, tint);
            }
            for y in (spacing..h as usize).step_by(spacing) {
                draw(0., y as f32, w, y as f32, tint);
            }
        };
        match template {
            "ruled" | "narrow-ruled" | "cornell" => {
                let spacing = if template == "narrow-ruled" { 20 } else { 32 };
                let spacing = num(config, "lineSpacing", spacing as f32).clamp(4., 200.) as usize;
                for y in (96..(h - 30.) as usize).step_by(spacing) {
                    draw(0., y as f32 + 0.5, w, y as f32 + 0.5, line);
                }
                let x = if template == "cornell" { w * 0.3 } else { 84.5 };
                draw(
                    x,
                    0.,
                    x,
                    h,
                    Color32::from_rgba_unmultiplied(224, 72, 72, 127),
                );
                if template == "cornell" {
                    draw(
                        0.,
                        h - 160.,
                        w,
                        h - 160.,
                        Color32::from_rgba_unmultiplied(224, 72, 72, 127),
                    );
                }
            }
            "grid" => grid(
                num(config, "gridSpacing", 28.).clamp(4., 200.) as usize,
                line,
            ),
            "small-grid" => grid(14, line),
            "graph" | "engineering" => {
                grid(10, line);
                grid(50, line);
            }
            "dotted" => {
                for x in (24..w as usize).step_by(24) {
                    for y in (24..h as usize).step_by(24) {
                        painter.circle_filled(
                            self.screen(x as f32, y as f32),
                            (self.zoom * 1.2).max(if preview { 1. } else { 0. }),
                            line,
                        );
                    }
                }
            }
            "planner" => {
                let cell = vec2((w - 102.) / 2., (h - 206.) / 4.);
                for (i, day) in [
                    "Monday",
                    "Tuesday",
                    "Wednesday",
                    "Thursday",
                    "Friday",
                    "Saturday",
                    "Sunday",
                    "Notes",
                ]
                .iter()
                .enumerate()
                {
                    let origin = self.screen(
                        44. + (i % 2) as f32 * (cell.x + 14.),
                        120. + (i / 2) as f32 * (cell.y + 14.),
                    );
                    painter.rect_stroke(
                        Rect::from_min_size(origin, cell * self.zoom),
                        5.,
                        Stroke::new(1_f32, line),
                        egui::StrokeKind::Inside,
                    );
                    painter.text(
                        origin + vec2(10., 10.) * self.zoom,
                        Align2::LEFT_TOP,
                        day,
                        FontId::proportional(16. * self.zoom),
                        if dark {
                            Color32::LIGHT_GRAY
                        } else {
                            Color32::DARK_GRAY
                        },
                    );
                }
            }
            "music" => {
                for y in (110..(h - 65.) as usize).step_by(118) {
                    for staff in 0..5 {
                        let y = (y + staff * 12) as f32;
                        draw(44., y, w - 44., y, line);
                    }
                }
            }
            _ => {}
        }
    }

    pub fn ink(
        self,
        painter: &Painter,
        points: impl IntoIterator<Item = [f32; 3]>,
        tool: &str,
        tint: Color32,
        size: f32,
        style: &str,
    ) {
        crate::ink::paint(
            painter,
            self.rect.min,
            self.zoom,
            points.into_iter().collect(),
            tool,
            tint,
            size,
            style,
        );
    }

    pub fn bounds(self, item: &Value) -> Option<Rect> {
        match item["type"].as_str()? {
            "stroke" => item["pts"]
                .as_array()?
                .iter()
                .filter_map(point)
                .map(|p| {
                    Rect::from_center_size(
                        self.screen(p[0], p[1]),
                        Vec2::splat(num(item, "size", 2.) * self.zoom),
                    )
                })
                .reduce(Rect::union),
            "shape" if item["kind"] == "freehand-arrow" => item["pts"]
                .as_array()?
                .iter()
                .filter_map(point)
                .map(|p| {
                    Rect::from_center_size(
                        self.screen(p[0], p[1]),
                        Vec2::splat(num(item, "size", 2.) * self.zoom),
                    )
                })
                .reduce(Rect::union),
            "shape" => Some(Rect::from_two_pos(
                self.screen(num(item, "x1", 0.), num(item, "y1", 0.)),
                self.screen(num(item, "x2", 0.), num(item, "y2", 0.)),
            )),
            kind => {
                #[cfg(windows)]
                if kind == "text"
                    && let Some(bounds) = crate::text_editor::bounds(item, self)
                {
                    return Some(bounds);
                }
                let size = num(item, "size", 22.);
                let w = if kind == "text" {
                    item["text"]
                        .as_str()
                        .unwrap_or("")
                        .lines()
                        .map(str::len)
                        .max()
                        .unwrap_or(1) as f32
                        * size
                        * 0.58
                } else {
                    num(item, "w", 100.)
                };
                let h = if kind == "text" {
                    item["text"].as_str().unwrap_or("").lines().count().max(1) as f32 * size * 1.25
                } else {
                    num(item, "h", 100.)
                };
                Some(Rect::from_min_size(
                    self.screen(num(item, "x", 0.), num(item, "y", 0.)),
                    vec2(w, h) * self.zoom,
                ))
            }
        }
    }

    /// Arabic needs letter joining, which only the native text renderer does. Lines are
    /// wrapped here, then drawn natively, right-aligned or centred inside `area`.
    #[cfg(windows)]
    fn paint_rtl_text(
        self,
        painter: &Painter,
        area: Rect,
        text: &str,
        size: f32,
        tint: Color32,
        centered: bool,
    ) -> bool {
        if !is_rtl(text) || area.width() < 4. {
            return false;
        }
        let per_line = ((area.width() / (size * 0.55)).floor() as usize).max(4);
        let mut lines: Vec<String> = Vec::new();
        for paragraph in text.lines() {
            let mut current = String::new();
            for word in paragraph.split_whitespace() {
                let candidate = if current.is_empty() {
                    word.to_owned()
                } else {
                    format!("{current} {word}")
                };
                if candidate.chars().count() > per_line && !current.is_empty() {
                    lines.push(std::mem::take(&mut current));
                    current = word.to_owned();
                } else {
                    current = candidate;
                }
            }
            lines.push(current);
        }
        let hex = format!("#{:02x}{:02x}{:02x}", tint.r(), tint.g(), tint.b());
        let mut sample = serde_json::json!({"type":"text","x":0,"y":0,"text":lines.join("
"),
            "size":size,"color":hex,"font":"sans"});
        let Some(measured) = crate::text_editor::bounds(
            &sample,
            Canvas {
                rect: Rect::ZERO,
                zoom: 1.,
            },
        ) else {
            return false;
        };
        let width = measured.width().min(area.width());
        let height = measured.height();
        let x = if centered {
            area.center().x - width / 2.
        } else {
            area.right() - width
        };
        let y = if centered {
            area.center().y - height / 2.
        } else {
            area.top()
        };
        sample["x"] = serde_json::json!(x);
        sample["y"] = serde_json::json!(y);
        let screen = Rect::from_min_max(
            self.screen(area.left(), area.top()),
            self.screen(area.right(), area.bottom()),
        );
        crate::text_editor::paint(
            &painter.with_clip_rect(screen.expand(2.).intersect(painter.clip_rect())),
            &sample,
            self,
        )
    }

    #[cfg(not(windows))]
    fn paint_rtl_text(self, _: &Painter, _: Rect, _: &str, _: f32, _: Color32, _: bool) -> bool {
        false
    }

    pub fn item(self, painter: &Painter, item: &Value, image: Option<egui::TextureId>) {
        let mut tint = color(item["color"].as_str().unwrap_or(""), Color32::BLACK);
        let size = num(item, "size", 2.).clamp(0.1, 400.);
        if item["type"] == "shape" {
            tint = tint.gamma_multiply(num(item, "opacity", 1.).clamp(0., 1.));
        }
        match item["type"].as_str() {
            Some("stroke") => {
                if let Some(points) = item["pts"].as_array() {
                    self.ink(
                        painter,
                        points.iter().filter_map(point),
                        item["tool"].as_str().unwrap_or("ballpoint"),
                        tint.gamma_multiply(num(item, "opacity", 1.).clamp(0., 1.)),
                        size,
                        item["style"].as_str().unwrap_or("solid"),
                    );
                }
            }
            Some("shape") => {
                if self.bounds(item).is_none() {
                    return;
                }
                let (mut path, closed) = crate::edit_geometry::geometry(item, self);
                if closed {
                    let fill = item["fillColor"]
                        .as_str()
                        .map_or(tint, |hex| color(hex, tint))
                        .gamma_multiply(crate::edit_geometry::fill_alpha(item));
                    if fill != Color32::TRANSPARENT {
                        let triangles = crate::edit_geometry::fill_triangles(&path, item);
                        if !triangles.is_empty() {
                            let mut mesh = egui::Mesh::default();
                            for triangle in triangles {
                                let index = mesh.vertices.len() as u32;
                                for point in triangle {
                                    mesh.colored_vertex(point, fill);
                                }
                                mesh.add_triangle(index, index + 1, index + 2);
                            }
                            painter.add(egui::Shape::mesh(mesh));
                        }
                    }
                    if let Some(first) = path.first().copied() {
                        path.push(first);
                    }
                }
                let stroke = Stroke::new(size * self.zoom, tint);
                let style = item["style"].as_str().unwrap_or("solid");
                let heads = if closed {
                    Vec::new()
                } else {
                    crate::edit_geometry::arrow_heads(item, &mut path, self.zoom)
                };
                line(painter, path, stroke, style);
                for head in heads {
                    match head.style {
                        "dot" => {
                            painter.circle_filled(head.points[0], head.radius, tint);
                        }
                        "open" => {
                            painter.add(egui::Shape::line(head.points, stroke));
                        }
                        _ => {
                            painter.add(egui::Shape::convex_polygon(
                                head.points,
                                tint,
                                Stroke::new(stroke.width * 0.45, tint),
                            ));
                        }
                    }
                }
                if let Some(label) = item["label"].as_str().filter(|label| !label.is_empty()) {
                    let text_color = item["labelColor"]
                        .as_str()
                        .map_or(tint, |hex| color(hex, tint));
                    let doc = Rect::from_two_pos(
                        pos2(num(item, "x1", 0.), num(item, "y1", 0.)),
                        pos2(num(item, "x2", 0.), num(item, "y2", 0.)),
                    )
                    .shrink(8.);
                    if self.paint_rtl_text(painter, doc, label, 16., text_color, true) {
                        return;
                    }
                    paint_wrapped(
                        painter,
                        self.bounds(item)
                            .unwrap_or(Rect::NOTHING)
                            .shrink(8. * self.zoom),
                        label,
                        16. * self.zoom,
                        text_color,
                        true,
                    );
                }
            }
            Some("note") => {
                let Some(rect) = self.bounds(item) else {
                    return;
                };
                let paper = color(
                    item["color"].as_str().unwrap_or("#fde68a"),
                    Color32::from_rgb(253, 230, 138),
                );
                let radius = 4. * self.zoom;
                painter.rect_filled(
                    rect.translate(vec2(0., 3. * self.zoom)),
                    radius,
                    Color32::from_black_alpha(46),
                );
                painter.rect_filled(rect, radius, paper);
                // A folded corner, like a real sticky note.
                let fold = 18. * self.zoom;
                let corner = rect.right_bottom();
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        corner - vec2(fold, 0.),
                        corner - vec2(0., fold),
                        corner - vec2(fold, fold),
                    ],
                    paper.gamma_multiply(0.82),
                    Stroke::NONE,
                ));
                let text = item["text"].as_str().unwrap_or("");
                let doc = Rect::from_min_size(
                    pos2(num(item, "x", 0.), num(item, "y", 0.)),
                    vec2(num(item, "w", 180.), num(item, "h", 180.)),
                )
                .shrink(12.);
                let ink = Color32::from_rgb(31, 41, 55);
                if self.paint_rtl_text(painter, doc, text, num(item, "size", 16.), ink, false) {
                    return;
                }
                paint_wrapped(
                    painter,
                    rect.shrink(12. * self.zoom),
                    if text.is_empty() {
                        "Tap to write"
                    } else {
                        text
                    },
                    num(item, "size", 16.).clamp(8., 64.) * self.zoom,
                    if text.is_empty() {
                        Color32::from_black_alpha(90)
                    } else {
                        Color32::from_rgb(31, 41, 55)
                    },
                    false,
                );
            }
            Some("text" | "sticker") => {
                if let Some(background) = item["bg"].as_str()
                    && let Some(rect) = self.bounds(item)
                {
                    painter.rect_filled(
                        rect.expand(6. * self.zoom),
                        6. * self.zoom,
                        color(background, Color32::TRANSPARENT),
                    );
                }
                #[cfg(windows)]
                if item["type"] == "text" && crate::text_editor::paint(painter, item, self) {
                    return;
                }
                let Some(rect) = self.bounds(item) else {
                    return;
                };
                let text = item["text"]
                    .as_str()
                    .or_else(|| item["emoji"].as_str())
                    .or_else(|| item["title"].as_str())
                    .unwrap_or("");
                let family = if item["font"] == "mono" {
                    egui::FontFamily::Monospace
                } else {
                    egui::FontFamily::Name("Arial".into())
                };
                painter.text(
                    rect.min,
                    Align2::LEFT_TOP,
                    text,
                    FontId::new(size * self.zoom, family),
                    tint,
                );
            }
            Some("image") => {
                if let (Some(texture), Some(rect)) = (image, self.bounds(item)) {
                    let points = crate::edit_geometry::item_corners(rect, item);
                    let mut mesh = egui::Mesh::with_texture(texture);
                    for (pos, uv) in points.into_iter().zip([
                        Pos2::ZERO,
                        pos2(1., 0.),
                        pos2(1., 1.),
                        pos2(0., 1.),
                    ]) {
                        mesh.vertices.push(egui::epaint::Vertex {
                            pos,
                            uv,
                            color: Color32::WHITE,
                        });
                    }
                    mesh.add_triangle(0, 1, 2);
                    mesh.add_triangle(0, 2, 3);
                    painter.add(egui::Shape::mesh(mesh));
                }
            }
            Some("table") => {
                let Some(rect) = self.bounds(item) else {
                    return;
                };
                let rows = num(item, "rows", 3.).clamp(1., 100.) as usize;
                let cols = num(item, "cols", 3.).clamp(1., 100.) as usize;
                let stroke = Stroke::new(
                    num(item, "borderWidth", 1.).clamp(0.1, 100.) * self.zoom,
                    color(item["borderColor"].as_str().unwrap_or(""), Color32::GRAY),
                );
                let cell = vec2(rect.width() / cols as f32, rect.height() / rows as f32);
                for row in 0..rows {
                    for col in 0..cols {
                        let bounds = Rect::from_min_size(
                            rect.min + vec2(cell.x * col as f32, cell.y * row as f32),
                            cell,
                        );
                        painter.rect_stroke(bounds, 0., stroke, egui::StrokeKind::Inside);
                        if let Some(text) = item["cells"]
                            .get(row)
                            .and_then(|r| r.get(col))
                            .and_then(Value::as_str)
                        {
                            painter
                                .with_clip_rect(bounds.intersect(painter.clip_rect()))
                                .text(
                                    bounds.min + vec2(3., 3.),
                                    Align2::LEFT_TOP,
                                    text,
                                    FontId::proportional(14. * self.zoom),
                                    tint,
                                );
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
pub fn hit_stroke(item: &Value, p: Pos2, radius: f32) -> bool {
    let Some(points) = item["pts"].as_array() else {
        return false;
    };
    let radius = radius + num(item, "size", 2.) * 0.5;
    let mut prev = None;
    for [x, y, _] in points.iter().filter_map(point) {
        let current = pos2(x, y);
        let start = prev.unwrap_or(current);
        if crate::edit_geometry::distance(p, start, current) <= radius {
            return true;
        }
        prev = Some(current);
    }
    false
}

/// True when the text is mostly Arabic, so it reads and aligns from the right.
pub fn is_rtl(text: &str) -> bool {
    let arabic = text
        .chars()
        .filter(|c| ('\u{0600}'..='\u{06FF}').contains(c))
        .count();
    let latin = text.chars().filter(char::is_ascii_alphabetic).count();
    arabic > latin
}

/// Wraps text inside `area`, right-aligning Arabic and optionally centring it.
pub fn paint_wrapped(
    painter: &Painter,
    area: Rect,
    text: &str,
    size: f32,
    tint: Color32,
    centered: bool,
) {
    if area.width() < 4. || area.height() < 4. {
        return;
    }
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat::simple(
            FontId::new(size, egui::FontFamily::Name("Arial".into())),
            tint,
        ),
    );
    job.wrap.max_width = area.width();
    job.halign = if centered {
        Align::Center
    } else if is_rtl(text) {
        Align::RIGHT
    } else {
        Align::LEFT
    };
    let galley = painter.layout_job(job);
    let x = match galley.job.halign {
        Align::Center => area.center().x,
        Align::RIGHT => area.right(),
        _ => area.left(),
    };
    let y = if centered {
        area.center().y - galley.size().y / 2.
    } else {
        area.top()
    };
    painter
        .with_clip_rect(area.intersect(painter.clip_rect()))
        .galley(pos2(x, y), galley, tint);
}

pub fn line(painter: &Painter, path: Vec<Pos2>, stroke: Stroke, style: &str) {
    if path.len() < 2 {
        return;
    }
    match style {
        "dashed" => {
            let width = stroke.width.max(1.);
            let body = width * 2. + 4.;
            round_dashes(
                painter,
                &path,
                stroke,
                body,
                body + width + width.mul_add(1., 6.),
            );
        }
        "dotted" => {
            let width = stroke.width.max(1.);
            round_dashes(painter, &path, stroke, 0., width + (width * 0.7).max(4.));
        }
        _ => {
            // epaint tessellates one path into a single antialiased stroke mesh. Splitting
            // it into segment and join shapes overdraws translucent outlines and scales
            // painter work with every sampled point in a curved freehand arrow.
            painter.add(egui::Shape::line(path, stroke));
        }
    }
}

/// Removes pen jitter without ever changing what came before: a sample is kept only
/// once it is `step` away from the last kept one (the final sample is always kept).
/// Pen samples jitter, and measuring dashes along every tiny zigzag piled them up
/// into spikes. A global simplifier would re-decide old points as the line grows, so
/// the dashes would shimmer while drawing; this one only affects the tail.
pub(crate) fn simplify(path: &[Pos2], step: f32) -> Vec<Pos2> {
    let Some(&first) = path.first() else {
        return Vec::new();
    };
    let mut kept = vec![first];
    for &point in &path[1..] {
        if kept.last().is_some_and(|last| last.distance(point) >= step) {
            kept.push(point);
        }
    }
    if let (Some(&last), Some(&end)) = (kept.last(), path.last())
        && last != end
    {
        kept.push(end);
    }
    kept
}

/// Dashes with round ends along a path. `body` is the straight part of a dash (0
/// makes a dot) and `cycle` the distance from the start of one dash to the next.
/// Each dash is drawn as segments with round joins, so sharp turns cannot spike.
pub(crate) fn round_dashes(
    painter: &Painter,
    path: &[Pos2],
    stroke: Stroke,
    body: f32,
    cycle: f32,
) {
    let path = simplify(path, (stroke.width * 0.5).clamp(2.5, 5.));
    if path.len() < 2 {
        return;
    }
    let radius = stroke.width / 2.;
    // Distance along the simplified path at every vertex, for fast lookups.
    let mut along = Vec::with_capacity(path.len());
    let mut total = 0.;
    along.push(0.);
    for pair in path.windows(2) {
        total += pair[0].distance(pair[1]);
        along.push(total);
    }
    let point_at = |distance: f32| -> Pos2 {
        let next = along
            .partition_point(|&d| d < distance)
            .clamp(1, path.len() - 1);
        let (a, b) = (along[next - 1], along[next]);
        let t = if b > a { (distance - a) / (b - a) } else { 0. };
        path[next - 1].lerp(path[next], t.clamp(0., 1.))
    };
    let mut start = 0.;
    while start <= total + 0.01 {
        let end = (start + body).min(total);
        let mut piece = vec![point_at(start)];
        let first = along.partition_point(|&d| d <= start);
        let last = along.partition_point(|&d| d < end);
        if first < last {
            piece.extend_from_slice(&path[first..last]);
        }
        piece.push(point_at(end));
        for pair in piece.windows(2) {
            painter.line_segment([pair[0], pair[1]], stroke);
        }
        for point in &piece {
            painter.circle_filled(*point, radius, stroke.color);
        }
        start += cycle.max(1.);
    }
}

#[cfg(test)]
mod dash_tests {
    use super::*;

    #[test]
    fn simplifying_drops_jitter_and_never_rewrites_earlier_points() {
        // A straight line sampled every 1 px with 0.6 px of wobble.
        let wobbly: Vec<Pos2> = (0..200)
            .map(|i| pos2(i as f32, if i % 2 == 0 { 0.6 } else { -0.6 }))
            .collect();
        let whole = simplify(&wobbly, 3.);
        assert!(whole.len() < 80, "jitter is thinned, got {}", whole.len());
        // Adding more samples must not move what was already kept.
        let early = simplify(&wobbly[..120], 3.);
        assert_eq!(early[..early.len() - 1], whole[..early.len() - 1]);
        assert_eq!(
            simplify(&wobbly, 3.).last(),
            wobbly.last(),
            "the end is kept"
        );
    }
}
