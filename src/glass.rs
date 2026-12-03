use crate::{Document, Page, color};
use eframe::egui::{
    self, Align2, Color32, FontId, Frame, Margin, Pos2, Rect, Response, RichText, Sense, Stroke,
    StrokeKind, Ui, pos2, vec2,
};
use serde_json::Value;

pub fn panel(fill: Color32, x: i8, y: i8) -> Frame {
    crate::design::frame::panel(fill, x, y)
}

pub fn section(ui: &mut Ui, name: &str) {
    ui.label(
        RichText::new(name)
            .size(10.)
            .strong()
            .color(crate::design::tok().ink.secondary),
    );
}

fn text(
    painter: &egui::Painter,
    position: Pos2,
    label: &str,
    size: f32,
    tint: Color32,
    width: f32,
) {
    let mut job = egui::text::LayoutJob::simple(
        label.to_owned(),
        FontId::proportional(size),
        tint,
        width.max(1.),
    );
    job.wrap.max_rows = 1;
    painter.galley(position, painter.layout_job(job), tint);
}

pub fn nav(
    ui: &mut Ui,
    icon: &str,
    label: &str,
    selected: bool,
    count: Option<usize>,
    tint: Color32,
) -> Response {
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 33.), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), selected, label)
    });
    let p = ui.painter();
    if response.has_focus() {
        p.rect_stroke(
            r,
            11.,
            Stroke::new(2_f32, crate::design::tok().focus()),
            StrokeKind::Outside,
        );
    }
    if selected || response.hovered() {
        p.rect(
            r,
            11.,
            if selected {
                Color32::from_rgb(20, 43, 88)
            } else {
                crate::design::tok().bg.raised
            },
            Stroke::new(
                1_f32,
                if selected {
                    Color32::from_rgb(44, 85, 153)
                } else {
                    crate::design::tok().bg.separator
                },
            ),
            StrokeKind::Inside,
        );
    }
    p.text(
        r.left_center() + vec2(19., 0.),
        Align2::CENTER_CENTER,
        icon,
        FontId::proportional(14.),
        tint,
    );
    text(
        p,
        r.min + vec2(37., 8.),
        label,
        13.,
        if selected {
            Color32::from_rgb(114, 177, 255)
        } else {
            crate::design::tok().ink.secondary
        },
        r.width() - 62.,
    );
    if let Some(count) = count {
        let center = r.right_center() - vec2(19., 0.);
        p.circle_filled(center, 9., Color32::from_white_alpha(14));
        p.text(
            center,
            Align2::CENTER_CENTER,
            count,
            FontId::proportional(10.),
            crate::design::tok().ink.secondary,
        );
    }
    response
}

pub fn brand(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 61.), Sense::hover());
    let p = ui.painter();
    let logo = Rect::from_min_size(r.min + vec2(4., 11.), vec2(37., 37.));
    gradient(
        p,
        logo,
        13.,
        Color32::from_rgb(97, 62, 245),
        Color32::from_rgb(32, 101, 247),
    );
    p.text(
        logo.center(),
        Align2::CENTER_CENTER,
        "Q",
        FontId::proportional(20.),
        Color32::WHITE,
    );
    text(
        p,
        r.min + vec2(53., 12.),
        "QNotes",
        15.,
        crate::design::tok().ink.primary,
        160.,
    );
    text(
        p,
        r.min + vec2(53., 31.),
        "Notebook Library",
        11.,
        Color32::from_rgb(115, 163, 227),
        160.,
    );
}

fn gradient(p: &egui::Painter, r: Rect, radius: f32, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(r.center(), blend(top, bottom, 0.5));
    for (center, angle) in [
        (r.right_top() + vec2(-radius, radius), -90.0_f32),
        (r.right_bottom() - vec2(radius, radius), 0.),
        (r.left_bottom() + vec2(radius, -radius), 90.),
        (r.left_top() + vec2(radius, radius), 180.),
    ] {
        for i in 0..=8 {
            let a = (angle + i as f32 * 11.25).to_radians();
            let point = center + vec2(a.cos(), a.sin()) * radius;
            let t = ((point.y - r.top()) / r.height()).clamp(0., 1.);
            mesh.colored_vertex(point, blend(top, bottom, t));
        }
    }
    for i in 1..36 {
        mesh.add_triangle(0, i, i + 1);
    }
    mesh.add_triangle(0, 36, 1);
    p.add(egui::Shape::mesh(mesh));
}

fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let c = |a, b| (f32::from(a) * (1. - t) + f32::from(b) * t).round() as u8;
    Color32::from_rgb(c(a.r(), b.r()), c(a.g(), b.g()), c(a.b(), b.b()))
}

pub fn cover(ui: &mut Ui, doc: &Document, folder: &str, width: f32) -> Response {
    let height = width * 1.33;
    let (slot, response) = ui.allocate_exact_size(vec2(width, height + 68.), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &doc.title)
    });
    let r = Rect::from_min_size(slot.min, vec2(width, height));
    let p = ui.painter();
    if response.has_focus() {
        p.rect_stroke(
            slot,
            12.,
            Stroke::new(2_f32, crate::design::tok().focus()),
            StrokeKind::Inside,
        );
    }
    let colors = cover_colors(
        Some(doc),
        doc.extra.get("coverColor").and_then(Value::as_str),
    );
    paint_cover(
        p,
        r,
        &doc.title,
        doc.cover_style(),
        colors,
        response.hovered(),
    );
    if doc.flag("fav") {
        p.text(
            r.min + vec2(29., 19.),
            Align2::CENTER_CENTER,
            "★",
            FontId::proportional(19.),
            Color32::from_rgb(251, 191, 36),
        );
    }
    if doc.kind == "pdf" {
        let badge = Rect::from_min_size(r.right_top() + vec2(-45., 11.), vec2(34., 18.));
        p.rect_filled(badge, 9., Color32::from_rgb(226, 8, 68));
        p.text(
            badge.center(),
            Align2::CENTER_CENTER,
            "PDF",
            FontId::proportional(10.),
            Color32::WHITE,
        );
    }
    text(
        p,
        r.left_bottom() + vec2(4., 8.),
        &doc.title,
        13.,
        crate::design::tok().ink.primary,
        width - 8.,
    );
    text(
        p,
        r.left_bottom() + vec2(4., 28.),
        folder,
        11.,
        crate::design::tok().ink.secondary,
        width - 8.,
    );
    if let Some(tags) = doc.extra.get("tags").and_then(Value::as_array) {
        let label = tags
            .iter()
            .filter_map(Value::as_str)
            .map(|t| format!("#{t}"))
            .collect::<Vec<_>>()
            .join("   ");
        text(
            p,
            r.left_bottom() + vec2(4., 47.),
            &label,
            10.,
            crate::design::tok().ink.secondary,
            width - 8.,
        );
    }
    response.on_hover_text(&doc.title)
}

pub fn cover_colors(doc: Option<&Document>, chosen: Option<&str>) -> (Color32, Color32) {
    if let Some(hex) = chosen {
        let top = color(hex, crate::design::tok().bg.raised);
        return (top, blend(top, Color32::BLACK, 0.42));
    }
    let (top, bottom) = match doc
        .and_then(|doc| doc.extra.get("cover"))
        .and_then(Value::as_str)
    {
        _ if doc.is_some_and(|doc| doc.kind == "pdf") => ("#1e293b", "#1a2536"),
        Some("forest") => ("#065f46", "#022c22"),
        Some("sunset") => ("#881337", "#4c0519"),
        Some("lavender") => ("#5420a1", "#301258"),
        Some("graphite") => ("#1e293b", "#090d16"),
        Some("sand") => ("#78390f", "#451a03"),
        Some("rose") => ("#9b123a", "#4c0519"),
        Some("teal") => ("#0f766e", "#042f2e"),
        _ => ("#1e3a8a", "#0f172a"),
    };
    (
        color(top, crate::design::tok().bg.raised),
        color(bottom, crate::design::tok().bg.canvas),
    )
}

pub fn paint_cover(
    p: &egui::Painter,
    r: Rect,
    name: &str,
    style: crate::model::CoverStyle,
    (top, bottom): (Color32, Color32),
    hovered: bool,
) {
    use crate::model::CoverStyle;
    let scale = (r.width() / 150.).min(1.);
    let radius = 14. * scale;
    match style {
        CoverStyle::Classic => {
            gradient(p, r, radius, top, bottom);
            let spine = Rect::from_min_max(r.min, pos2(r.left() + 13. * scale, r.bottom()));
            p.rect_filled(spine, radius, Color32::from_black_alpha(45));
        }
        CoverStyle::Solid => {
            p.rect_filled(r, radius, top);
        }
        CoverStyle::Framed => {
            gradient(p, r, radius, top, bottom);
            p.rect_stroke(
                r.shrink(9. * scale),
                radius / 2.,
                Stroke::new(2. * scale, Color32::from_white_alpha(115)),
                StrokeKind::Inside,
            );
        }
    }
    p.rect_stroke(
        r,
        radius,
        Stroke::new(
            1_f32,
            if hovered {
                crate::design::tok().blue()
            } else {
                Color32::from_white_alpha(30)
            },
        ),
        StrokeKind::Inside,
    );
    let background = if style == CoverStyle::Solid {
        top
    } else {
        blend(top, bottom, 0.56)
    };
    let brightness = 0.299 * f32::from(background.r())
        + 0.587 * f32::from(background.g())
        + 0.114 * f32::from(background.b());
    let ink = if brightness > 150. {
        crate::design::tok().bg.canvas
    } else {
        Color32::WHITE
    };
    let title_rect = Rect::from_min_max(
        r.min + vec2(15., 34.) * scale,
        r.max - vec2(15., 16.) * scale,
    );
    let mut title = egui::text::LayoutJob::simple(
        name.into(),
        FontId::proportional((17. * scale).max(10.)),
        ink,
        title_rect.width().max(1.),
    );
    title.wrap.max_rows = 2;
    title.halign = egui::Align::Center;
    let title = p.layout_job(title);
    p.with_clip_rect(title_rect.intersect(p.clip_rect()))
        .galley(
            title_rect.center() - vec2(0., title.size().y / 2.),
            title,
            ink,
        );
}

pub fn thumbnail(
    ui: &mut Ui,
    page: &Page,
    number: usize,
    active: bool,
    bookmarked: bool,
    preview: impl FnOnce(&egui::Painter, Rect),
) -> Response {
    let width = ui.available_width();
    let (r, response) =
        ui.allocate_exact_size(vec2(width, (width * 1.32 + 22.).min(237.)), Sense::click());
    let p = ui.painter();
    p.rect(
        r,
        8.,
        if active {
            Color32::from_rgb(24, 39, 65)
        } else {
            crate::design::tok().bg.canvas
        },
        Stroke::new(
            if active { 2_f32 } else { 1_f32 },
            if active || response.hovered() {
                crate::design::tok().focus()
            } else {
                crate::design::tok().bg.separator
            },
        ),
        StrokeKind::Inside,
    );
    let paper = Rect::from_min_max(r.min + vec2(5., 5.), r.max - vec2(5., 24.));
    p.rect_filled(paper, 4., color(&page.color, Color32::WHITE));
    if ui.is_rect_visible(r) {
        preview(&p.with_clip_rect(paper.intersect(ui.clip_rect())), paper);
    }
    if bookmarked {
        p.rect_filled(
            Rect::from_min_size(paper.right_top() - vec2(20., 0.), vec2(12., 20.)),
            3.,
            Color32::from_rgb(226, 8, 68),
        );
    }
    p.text(
        r.left_bottom() + vec2(9., -12.),
        Align2::LEFT_CENTER,
        format!("Page {number}"),
        FontId::proportional(12.),
        if active {
            crate::design::tok().ink.primary
        } else {
            crate::design::tok().ink.secondary
        },
    );
    response
}

pub fn tool_surface() -> Frame {
    crate::design::glass_frame(crate::design::Material::Regular)
        .inner_margin(Margin::symmetric(9, 7))
}
