//! How thick the glass is: how far it blurs what is behind, how much tint it carries,
//! how its edge catches the light.

use super::{
    paint,
    tokens::{Elevation, Mode, Tokens, oklch},
};
use eframe::egui::{Color32, Vec2};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Material {
    /// Barely there: a hint of blur over the page.
    UltraThin,
    Thin,
    /// The default for floating bars and popovers.
    Regular,
    Thick,
    /// Window chrome: nearly opaque, still alive.
    Chrome,
    /// No translucency at all. What reduce-transparency and the painter-only
    /// fallback collapse to.
    Opaque,
}

#[derive(Clone, Copy, Debug)]
pub struct Rim {
    pub width: f32,
    pub peak: f32,
    pub floor: f32,
    pub dark: f32,
    pub light: Vec2,
}

#[derive(Clone, Copy, Debug)]
pub struct InnerShadow {
    pub depth: f32,
    pub alpha: f32,
    pub direction: Vec2,
}

#[derive(Clone, Copy, Debug)]
pub struct MaterialSpec {
    pub blur_sigma: f32,
    pub saturation: f32,
    /// Positive lifts the blacks (light mode), negative crushes the whites (dark).
    pub lift: f32,
    pub tint: Color32,
    /// Alpha of the tint over the blurred backdrop, 0..1.
    pub tint_mix: f32,
    /// How much of the backdrop's average colour bleeds into the tint.
    pub bleed: f32,
    pub refract: f32,
    pub lens: f32,
    pub chromatic: f32,
    pub rim: Rim,
    pub inner: InnerShadow,
    pub elevation: Elevation,
}

impl MaterialSpec {
    /// The colour to paint when there is no blurred backdrop to sample.
    ///
    /// Translucency only reads well once the backdrop is blurred: unblurred, the text
    /// behind competes with the text in front. So until the GPU path lands this stays
    /// close to opaque, and only hints at what is behind.
    pub fn flat_fill(&self, tokens: &Tokens) -> Color32 {
        let hue = tokens.accent.hue;
        let base = if tokens.mode.is_dark() {
            oklch(0.26, 0.016, hue)
        } else {
            oklch(0.99, 0.004, hue)
        };
        let alpha = if tokens.reduce_transparency {
            1.
        } else {
            // Thicker glass hides more of what is behind it.
            0.74 + 0.24 * self.tint_mix
        };
        Color32::from_rgba_unmultiplied(
            base.r(),
            base.g(),
            base.b(),
            (alpha * 255.).round().clamp(0., 255.) as u8,
        )
    }
}

impl Material {
    /// Blur radius, tint weight and saturation boost per material. The saturation
    /// boost is not decoration: without it a blur turns everything behind it grey.
    fn recipe(self) -> (f32, f32, f32, f32) {
        match self {
            Self::UltraThin => (12., 1.50, 0.32, 0.40),
            Self::Thin => (20., 1.60, 0.46, 0.54),
            Self::Regular => (30., 1.80, 0.60, 0.66),
            Self::Thick => (40., 1.50, 0.76, 0.80),
            Self::Chrome => (44., 1.30, 0.86, 0.90),
            Self::Opaque => (0., 1.00, 1.00, 1.00),
        }
    }

    pub fn is_glass(self) -> bool {
        self != Self::Opaque
    }

    pub fn spec(self, tokens: &Tokens) -> MaterialSpec {
        let (sigma, saturation, dark_tint, light_tint) = self.recipe();
        let mode = tokens.mode;
        let hue = tokens.accent.hue;
        let opaque = self == Self::Opaque || tokens.reduce_transparency;
        let tint = if mode.is_dark() {
            oklch(0.22, 0.014, hue)
        } else {
            oklch(0.99, 0.004, hue)
        };
        let level = match self {
            Self::UltraThin | Self::Thin => 2,
            Self::Regular => 3,
            _ => 4,
        };
        MaterialSpec {
            blur_sigma: if opaque { 0. } else { sigma },
            saturation: if opaque { 1. } else { saturation },
            lift: mode.pick(-0.06, 0.05),
            tint,
            tint_mix: if opaque {
                1.
            } else {
                mode.pick(dark_tint, light_tint)
            },
            bleed: if opaque { 0. } else { 0.12 },
            refract: if opaque { 0. } else { sigma * 0.22 },
            lens: if opaque {
                0.
            } else {
                (sigma * 0.38).clamp(8., 16.)
            },
            chromatic: if opaque { 0. } else { 0.012 },
            rim: Rim {
                // The painter cannot refract, so its rim is a touch wider and
                // brighter: that is what carries the edge instead.
                width: mode.pick(1.5, 1.2),
                peak: mode.pick(0.42, 0.55) + if opaque { -0.14 } else { 0.08 },
                floor: mode.pick(0.06, 0.08),
                dark: mode.pick(0.14, 0.10),
                light: paint::light(),
            },
            inner: InnerShadow {
                depth: if opaque { 0. } else { 8. },
                alpha: mode.pick(0.16, 0.10),
                direction: paint::light(),
            },
            elevation: tokens.elevation[level],
        }
    }

    /// Chrome has to stay visible over whatever it floats on. Light chrome over a
    /// white page would vanish, so the tint steps away from the backdrop.
    pub fn spec_over(self, tokens: &Tokens, backdrop: Color32) -> MaterialSpec {
        let mut spec = self.spec(tokens);
        let luma = |c: Color32| {
            (0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32) / 255.
        };
        if (luma(spec.tint) - luma(backdrop)).abs() < 0.08 {
            let hue = tokens.accent.hue;
            spec.tint = if tokens.mode == Mode::Dark {
                oklch(0.16, 0.014, hue)
            } else {
                oklch(0.93, 0.004, hue)
            };
            spec.rim.peak += 0.08;
        }
        spec
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thicker_glass_blurs_more_and_tints_more() {
        let tokens = Tokens::default();
        let thin = Material::Thin.spec(&tokens);
        let thick = Material::Thick.spec(&tokens);
        assert!(thick.blur_sigma > thin.blur_sigma);
        assert!(thick.tint_mix > thin.tint_mix);
    }

    #[test]
    fn opaque_material_and_reduced_transparency_carry_no_blur() {
        let tokens = Tokens::default();
        assert_eq!(Material::Opaque.spec(&tokens).blur_sigma, 0.);
        let reduced = Tokens::new(Mode::Dark, "#3b82f6", false, false, true, 0);
        assert_eq!(Material::Regular.spec(&reduced).blur_sigma, 0.);
        assert_eq!(Material::Regular.spec(&reduced).tint_mix, 1.);
    }

    #[test]
    fn chrome_steps_away_from_a_backdrop_it_would_disappear_into() {
        let light = Tokens::new(Mode::Light, "#3b82f6", false, false, false, 0);
        let plain = Material::Chrome.spec(&light);
        let over_white = Material::Chrome.spec_over(&light, Color32::WHITE);
        assert_ne!(plain.tint, over_white.tint);
        assert!(over_white.rim.peak > plain.rim.peak);
        // Over a dark page the light tint already separates, so nothing changes.
        let over_ink = Material::Chrome.spec_over(&light, Color32::from_rgb(20, 20, 20));
        assert_eq!(plain.tint, over_ink.tint);
    }
}
