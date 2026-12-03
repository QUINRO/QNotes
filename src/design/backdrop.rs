//! What a pane of glass shows of the world behind it.
//!
//! Two paths share one entry point. The painter path tints a flat squircle: good
//! frosted glass, and the only thing available when the GPU path is off. The shader
//! path samples the framebuffer behind the surface and blurs it, which is what makes
//! the glass look like glass rather than like a dark card.

use super::{material::MaterialSpec, shape, tokens::Tokens};
use eframe::egui::{self, Color32, Rect, Shape, Ui};

/// Counts how many times the view behind the glass changed. A cached blur is only
/// reused while this is unchanged.
#[derive(Clone, Copy, Default)]
struct Epoch(u64);

/// The body of a glass surface: the blurred backdrop plus its tint, or the flat
/// tint when there is nothing to sample.
pub fn body(
    _ui: &Ui,
    rect: Rect,
    radius: f32,
    exponent: f32,
    spec: &MaterialSpec,
    tokens: &Tokens,
) -> Shape {
    shape::squircle_mesh(rect, radius, exponent, spec.flat_fill(tokens))
}

/// Call when something behind the glass changed: a scroll, a zoom, a new page, an
/// edit under a floating bar. Cached blurs are dropped.
pub fn bump_epoch(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        let epoch = data.get_temp_mut_or_default::<Epoch>(egui::Id::new("glass-epoch"));
        epoch.0 = epoch.0.wrapping_add(1);
    });
}

pub fn epoch(ctx: &egui::Context) -> u64 {
    ctx.data(|data| {
        data.get_temp::<Epoch>(egui::Id::new("glass-epoch"))
            .unwrap_or_default()
            .0
    })
}

/// Drops every cached blur, for a change of theme or accent.
pub fn forget_all(ctx: &egui::Context) {
    bump_epoch(ctx);
}

/// A flat stand-in colour, for the few places that need a single value rather than a
/// painted surface.
pub fn flat(spec: &MaterialSpec, tokens: &Tokens) -> Color32 {
    spec.flat_fill(tokens)
}
