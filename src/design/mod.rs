//! The design system: one place that decides what the interface looks like.
//!
//! Some of what is here is not called yet: the GPU backdrop, the light palette and
//! the roles above Heading are the surface the next step builds on, and they are
//! written and tested now so that step is a wiring job rather than a rewrite.
#![allow(dead_code)]
//!
//! Everything the user sees is built from these tokens and materials, so a change of
//! accent, of density or of light and dark reaches the whole app at once.

pub mod backdrop;
pub mod frame;
pub mod material;
pub mod paint;
pub mod shape;
pub mod tokens;
pub mod type_scale;

pub use frame::{glass, glass_frame};
pub use material::Material;
pub use tokens::{TextRole, Tokens};

use std::{cell::RefCell, sync::Arc};

thread_local! {
    static FRAME: RefCell<Arc<Tokens>> = RefCell::new(Arc::new(Tokens::default()));
}

/// The tokens for this frame. Cheap: one `Arc` clone.
pub fn tok() -> Arc<Tokens> {
    FRAME.with(|frame| frame.borrow().clone())
}

/// Rebuilds the tokens when the settings or the system theme change, and tells egui
/// about the new style. Call once at the top of every frame.
pub fn set_frame_tokens(
    ctx: &eframe::egui::Context,
    settings: &serde_json::Map<String, serde_json::Value>,
) {
    let current = tok();
    let wanted = Tokens::from_settings(settings, ctx.theme(), current.generation);
    let changed = wanted.mode != current.mode
        || wanted.accent.base != current.accent.base
        || wanted.space.compact != current.space.compact
        || wanted.motion.reduced != current.motion.reduced
        || wanted.reduce_transparency != current.reduce_transparency;
    if !changed {
        return;
    }
    let generation = current.generation + 1;
    let tokens = Tokens::from_settings(settings, ctx.theme(), generation);
    install(ctx, &tokens);
    FRAME.with(|frame| *frame.borrow_mut() = Arc::new(tokens));
    backdrop::forget_all(ctx);
}

/// Installs the fonts, the style and the theme preference. Called once at start-up
/// and again whenever the look changes.
pub fn install(ctx: &eframe::egui::Context, tokens: &Tokens) {
    use eframe::egui;
    let mut style = (*ctx.style()).clone();
    let space = &tokens.space;
    style.spacing.item_spacing = egui::vec2(space.step(8.) as f32, space.step(8.) as f32);
    style.spacing.button_padding = egui::vec2(space.step(12.) as f32, space.step(6.) as f32);
    style.spacing.icon_width = 28.;
    style.spacing.interact_size.y = tokens.hit.min.min(44.);
    style.visuals = if tokens.mode.is_dark() {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    style.visuals.panel_fill = tokens.bg.canvas;
    style.visuals.window_fill = tokens.bg.raised;
    style.visuals.extreme_bg_color = tokens.bg.sunken;
    style.visuals.override_text_color = Some(tokens.ink.primary);
    style.visuals.selection.bg_fill = tokens.accent.wash(tokens.mode);
    style.visuals.selection.stroke = (1., tokens.accent.focus(tokens.mode)).into();
    style.visuals.window_stroke = (1., tokens.bg.separator).into();
    let radius = tokens.radius.sm.round().clamp(0., 255.) as u8;
    for widget in [
        &mut style.visuals.widgets.noninteractive,
        &mut style.visuals.widgets.inactive,
        &mut style.visuals.widgets.hovered,
        &mut style.visuals.widgets.active,
        &mut style.visuals.widgets.open,
    ] {
        widget.corner_radius = radius.into();
    }
    style.visuals.widgets.noninteractive.fg_stroke = (1., tokens.ink.secondary).into();
    style.visuals.widgets.inactive.fg_stroke = (1., tokens.ink.primary).into();
    style.visuals.widgets.hovered.fg_stroke = (1., tokens.ink.primary).into();
    style.visuals.widgets.active.fg_stroke = (1., tokens.ink.primary).into();
    style.visuals.widgets.inactive.bg_fill = tokens.state_fill(false, true, false);
    style.visuals.widgets.hovered.bg_fill = tokens.state_fill(true, false, false);
    style.visuals.widgets.active.bg_fill = tokens.state_fill(false, false, true);
    style.visuals.widgets.inactive.weak_bg_fill = style.visuals.widgets.inactive.bg_fill;
    style.visuals.widgets.hovered.weak_bg_fill = style.visuals.widgets.hovered.bg_fill;
    style.visuals.widgets.active.weak_bg_fill = style.visuals.widgets.active.bg_fill;
    style.visuals.widgets.hovered.expansion = 0.;
    style.visuals.widgets.active.expansion = 0.;
    style.text_styles = text_styles();
    ctx.set_style_of(
        if tokens.mode.is_dark() {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        },
        style,
    );
}

fn text_styles() -> std::collections::BTreeMap<eframe::egui::TextStyle, eframe::egui::FontId> {
    use eframe::egui::TextStyle;
    let mut styles = std::collections::BTreeMap::new();
    styles.insert(TextStyle::Heading, TextRole::Title2.font());
    styles.insert(TextStyle::Body, TextRole::Body.font());
    styles.insert(TextStyle::Button, TextRole::Callout.font());
    styles.insert(TextStyle::Small, TextRole::Caption1.font());
    styles.insert(TextStyle::Monospace, TextRole::Subhead.font());
    styles
}

/// Sets up the design system for the first time.
pub fn start(ctx: &eframe::egui::Context, settings: &serde_json::Map<String, serde_json::Value>) {
    type_scale::install_fonts(ctx);
    let tokens = Tokens::from_settings(settings, ctx.theme(), 1);
    install(ctx, &tokens);
    ctx.set_theme(Tokens::preference(settings));
    FRAME.with(|frame| *frame.borrow_mut() = Arc::new(tokens));
}
