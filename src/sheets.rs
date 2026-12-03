use eframe::egui::{Align, Color32, FontId, Painter, vec2};
use std::{collections::HashMap, sync::OnceLock};

type Sheets = HashMap<String, Vec<Vec<(String, String)>>>;

pub fn render(painter: &Painter, canvas: crate::canvas::Canvas, set: &str, page: usize) {
    static SHEETS: OnceLock<Sheets> = OnceLock::new();
    let sheets = SHEETS.get_or_init(|| {
        serde_json::from_str(include_str!("../assets/sheets.json")).unwrap_or_default()
    });
    let Some(pages) = sheets.get(set).or_else(|| sheets.get("signals")) else {
        return;
    };
    let Some(blocks) = pages.get(page % pages.len().max(1)) else {
        return;
    };
    let mut y = 44.;
    for (tag, text) in blocks {
        let (size, tint, gap) = match tag.as_str() {
            "h1" => (28., Color32::from_rgb(15, 23, 42), 12.),
            "h2" => (20., Color32::from_rgb(30, 58, 138), 12.),
            "span" => (12., Color32::from_rgb(71, 85, 105), 4.),
            "equation" => (17., Color32::from_rgb(30, 58, 138), 8.),
            _ => (15., Color32::from_rgb(30, 41, 59), 8.),
        };
        let width = canvas.rect.width() - 88. * canvas.zoom;
        let mut job = eframe::egui::text::LayoutJob::simple(
            if tag == "li" {
                format!("• {text}")
            } else {
                text.clone()
            },
            FontId::proportional(size * canvas.zoom),
            tint,
            width,
        );
        if tag == "equation" {
            job.halign = Align::Center;
        }
        let galley = painter.layout_job(job);
        let x = if tag == "equation" {
            canvas.rect.center().x
        } else {
            canvas.rect.left() + 44. * canvas.zoom
        };
        let pos = eframe::egui::pos2(x, canvas.rect.top()) + vec2(0., y * canvas.zoom);
        y += galley.size().y / canvas.zoom + gap;
        painter.galley(pos, galley, tint);
    }
}
