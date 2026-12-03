//! The type ramp and the Windows fonts behind it.

use eframe::egui::{self, FontFamily};
use std::{path::PathBuf, sync::Arc};

pub const SEMIBOLD: &str = "QNotes Semibold";

/// The family a role is set in. Semibold is the Apple-like interface weight.
pub fn family(semibold: bool) -> FontFamily {
    if semibold {
        FontFamily::Name(SEMIBOLD.into())
    } else {
        FontFamily::Proportional
    }
}

/// Loads the Windows interface fonts. Regular and semibold are both wanted: the whole
/// type ramp leans on the semibold for titles and headings.
pub fn install_fonts(ctx: &egui::Context) {
    let Some(windows) = std::env::var_os("WINDIR") else {
        return;
    };
    let folder = PathBuf::from(windows).join("Fonts");
    let mut fonts = egui::FontDefinitions::default();
    for (name, file) in [
        ("Segoe UI", "segoeui.ttf"),
        ("Segoe UI Symbol", "seguisym.ttf"),
        ("Arial", "arial.ttf"),
        ("Segoe UI Semibold", "seguisb.ttf"),
        ("Segoe UI Bold", "segoeuib.ttf"),
    ] {
        if let Ok(bytes) = std::fs::read(folder.join(file)) {
            fonts
                .font_data
                .insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
        }
    }
    if let Some(proportional) = fonts.families.get_mut(&FontFamily::Proportional) {
        if fonts.font_data.contains_key("Segoe UI Symbol") {
            proportional.push("Segoe UI Symbol".into());
        }
        if fonts.font_data.contains_key("Segoe UI") {
            proportional.insert(0, "Segoe UI".into());
        }
    }
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    // A family per weight: egui cannot pick a weight inside one family.
    for (family_name, font) in [
        ("Arial", "Arial"),
        ("Segoe UI Bold", "Segoe UI Bold"),
        (SEMIBOLD, "Segoe UI Semibold"),
    ] {
        let mut family = fallback.clone();
        if fonts.font_data.contains_key(font) {
            family.insert(0, font.into());
        } else if font == "Segoe UI Semibold" && fonts.font_data.contains_key("Segoe UI Bold") {
            family.insert(0, "Segoe UI Bold".into());
        }
        fonts
            .families
            .insert(FontFamily::Name(family_name.into()), family);
    }
    ctx.set_fonts(fonts);
}
