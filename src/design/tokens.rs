//! Every colour, size, radius and duration the interface uses, in one place.
//!
//! Colours are built in OkLCh, not picked by hand, so one accent hue re-skins the
//! whole app and light and dark stay in step. Nothing outside this file writes a
//! literal colour.

use eframe::egui::{self, Color32};
use palette::{Oklch, Srgb, convert::FromColorUnclamped};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    Light,
    #[default]
    Dark,
}

impl Mode {
    pub fn is_dark(self) -> bool {
        self == Self::Dark
    }
    /// Picks the dark value or the light one.
    pub fn pick<T>(self, dark: T, light: T) -> T {
        if self.is_dark() { dark } else { light }
    }
}

/// OkLCh to sRGB. `h` in degrees. Out-of-gamut values are clipped per channel,
/// which is what every browser does and is good enough for interface colours.
pub fn oklch(l: f32, c: f32, h_deg: f32) -> Color32 {
    let rgb: Srgb<f32> = Srgb::from_color_unclamped(Oklch::new(l, c, h_deg));
    let [r, g, b] = [rgb.red, rgb.green, rgb.blue]
        .map(|v| (v.clamp(0., 1.) * 255.).round() as u8);
    Color32::from_rgb(r, g, b)
}

/// sRGB back to OkLCh, for reading a user-chosen accent.
pub fn oklch_of(color: Color32) -> (f32, f32, f32) {
    let [r, g, b] = [color.r(), color.g(), color.b()].map(|v| v as f32 / 255.);
    let c: Oklch<f32> = Oklch::from_color_unclamped(Srgb::new(r, g, b));
    (c.l, c.chroma, c.hue.into_positive_degrees())
}

pub fn hex(color: &str) -> Option<Color32> {
    let text = color.strip_prefix('#')?;
    let value = u32::from_str_radix(text, 16).ok()?;
    match text.len() {
        6 => Some(Color32::from_rgb(
            (value >> 16) as u8,
            (value >> 8) as u8,
            value as u8,
        )),
        3 => {
            let part = |shift: u32| {
                let v = ((value >> shift) & 0xf) as u8;
                v * 17
            };
            Some(Color32::from_rgb(part(8), part(4), part(0)))
        }
        _ => None,
    }
}

/// Ten steps of the accent, light to dark, so buttons, focus rings and tints all
/// come from the same hue.
#[derive(Clone, Copy, Debug)]
pub struct Accent {
    pub base: Color32,
    pub hue: f32,
    pub chroma: f32,
    pub steps: [Color32; 10],
}

impl Accent {
    pub fn from_hex(text: &str) -> Self {
        let base = hex(text).unwrap_or(Color32::from_rgb(59, 130, 246));
        let (_, chroma, hue) = oklch_of(base);
        let chroma = chroma.clamp(0.02, 0.33);
        const L: [f32; 10] = [0.97, 0.92, 0.84, 0.74, 0.64, 0.56, 0.48, 0.40, 0.32, 0.24];
        const C: [f32; 10] = [0.18, 0.35, 0.60, 0.85, 1.00, 1.00, 0.92, 0.78, 0.60, 0.45];
        let mut steps = [Color32::BLACK; 10];
        for (n, step) in steps.iter_mut().enumerate() {
            *step = oklch(L[n], chroma * C[n], hue);
        }
        Self {
            base,
            hue,
            chroma,
            steps,
        }
    }

    pub fn step(&self, index: usize) -> Color32 {
        self.steps[index.min(9)]
    }
    /// The fill of a pressed button or a selected row.
    pub fn fill(&self, mode: Mode) -> Color32 {
        self.step(mode.pick(4, 5))
    }
    /// Text and icons drawn on top of `fill`.
    pub fn on_fill(&self, mode: Mode) -> Color32 {
        mode.pick(oklch(0.16, 0.02, self.hue), Color32::WHITE)
    }
    /// The focus ring.
    pub fn focus(&self, mode: Mode) -> Color32 {
        self.step(mode.pick(3, 5))
    }
    /// A faint wash of the accent, for a selected background.
    pub fn wash(&self, mode: Mode) -> Color32 {
        mode.pick(
            oklch(0.30, self.chroma * 0.35, self.hue),
            oklch(0.93, self.chroma * 0.30, self.hue),
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Surfaces {
    pub canvas: Color32,
    pub sunken: Color32,
    pub raised: Color32,
    pub overlay: Color32,
    pub separator: Color32,
    pub hairline: Color32,
}

#[derive(Clone, Copy, Debug)]
pub struct Ink {
    pub primary: Color32,
    pub secondary: Color32,
    pub tertiary: Color32,
    pub quaternary: Color32,
    pub danger: Color32,
    pub warning: Color32,
    pub success: Color32,
}

#[derive(Clone, Copy, Debug)]
pub struct Radii {
    pub xs: f32,
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    pub xl: f32,
}

impl Radii {
    /// The superellipse exponent that matches Apple's continuous corners at this
    /// radius. Small corners need a lower exponent or they look swollen.
    pub fn exponent(radius: f32) -> f32 {
        if radius < 8. {
            3.2
        } else if radius < 12. {
            3.8
        } else {
            4.5
        }
    }
    /// A capsule: half the height, and a plain circular corner.
    pub fn capsule(height: f32) -> (f32, f32) {
        (height / 2., 2.)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Space {
    pub scale: [i8; 10],
    pub compact: bool,
}

impl Space {
    /// The step at or just below `points`, so every gap in the app is on the scale.
    pub fn step(&self, points: f32) -> i8 {
        let wanted = if self.compact { points * 0.75 } else { points };
        let mut best = self.scale[0];
        for value in self.scale {
            if value as f32 <= wanted + 0.01 {
                best = value;
            }
        }
        best
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ShadowSpec {
    pub dy: f32,
    pub blur: f32,
    pub spread: f32,
    pub alpha: f32,
}

impl ShadowSpec {
    pub fn to_egui(self) -> egui::Shadow {
        egui::Shadow {
            offset: [0, self.dy.round().clamp(-120., 120.) as i8],
            blur: self.blur.round().clamp(0., 255.) as u8,
            spread: self.spread.max(0.).round().clamp(0., 255.) as u8,
            color: Color32::from_black_alpha((self.alpha * 255.).round().clamp(0., 255.) as u8),
        }
    }
}

/// Two shadows, always: a tight one that glues the surface to the plane and a wide
/// one that places it in the room. One shadow alone reads as a sticker.
#[derive(Clone, Copy, Debug)]
pub struct Elevation {
    pub contact: ShadowSpec,
    pub ambient: ShadowSpec,
}

#[derive(Clone, Copy, Debug)]
pub struct HitTargets {
    pub min: f32,
    pub comfortable: f32,
    pub compact: f32,
    pub pen_slop: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Motion {
    pub instant: f32,
    pub fast: f32,
    pub normal: f32,
    pub slow: f32,
    pub sheet: f32,
    pub reduced: bool,
}

impl Motion {
    /// Seconds for an `animate_bool_with_time` call, honouring reduce-motion.
    pub fn seconds(&self, duration: f32) -> f32 {
        if self.reduced { 0. } else { duration / 1000. }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextRole {
    LargeTitle,
    Title1,
    Title2,
    Title3,
    Headline,
    Body,
    Callout,
    Subhead,
    Footnote,
    Caption1,
    Caption2,
}

impl TextRole {
    /// Size, line height and whether the role is set in the semibold family.
    pub fn metrics(self) -> (f32, f32, bool) {
        match self {
            Self::LargeTitle => (32., 38., true),
            Self::Title1 => (26., 32., true),
            Self::Title2 => (21., 26., true),
            Self::Title3 => (19., 24., true),
            Self::Headline => (16., 21., true),
            Self::Body => (15., 20., false),
            Self::Callout => (14., 19., false),
            Self::Subhead => (13., 18., false),
            Self::Footnote => (12., 16., false),
            Self::Caption1 => (11., 14., false),
            Self::Caption2 => (10., 13., true),
        }
    }
    pub fn font(self) -> egui::FontId {
        let (size, _, semibold) = self.metrics();
        egui::FontId::new(size, super::type_scale::family(semibold))
    }
}

#[derive(Clone, Debug)]
pub struct Tokens {
    pub mode: Mode,
    /// Bumped whenever anything here changes; the glass cache keys on it.
    pub generation: u64,
    pub accent: Accent,
    pub bg: Surfaces,
    pub ink: Ink,
    pub radius: Radii,
    pub space: Space,
    pub elevation: [Elevation; 5],
    pub motion: Motion,
    pub hit: HitTargets,
    pub reduce_transparency: bool,
}

impl Default for Tokens {
    fn default() -> Self {
        Self::new(Mode::Dark, "#3b82f6", false, false, false, 0)
    }
}

impl Tokens {
    pub fn new(
        mode: Mode,
        accent_hex: &str,
        compact: bool,
        reduce_motion: bool,
        reduce_transparency: bool,
        generation: u64,
    ) -> Self {
        let accent = Accent::from_hex(accent_hex);
        let h = accent.hue;
        let dark = mode.is_dark();
        let bg = if dark {
            Surfaces {
                canvas: oklch(0.17, 0.012, h),
                sunken: oklch(0.13, 0.010, h),
                raised: oklch(0.24, 0.016, h),
                overlay: oklch(0.28, 0.018, h),
                separator: Color32::from_white_alpha(26),
                hairline: Color32::from_white_alpha(26),
            }
        } else {
            Surfaces {
                canvas: oklch(0.96, 0.006, h),
                sunken: oklch(0.92, 0.008, h),
                raised: Color32::WHITE,
                overlay: oklch(0.99, 0.002, h),
                separator: Color32::from_black_alpha(28),
                hairline: Color32::from_black_alpha(23),
            }
        };
        let ink = Ink {
            primary: oklch(mode.pick(0.97, 0.20), 0.006, h),
            secondary: oklch(mode.pick(0.78, 0.42), 0.010, h),
            tertiary: oklch(mode.pick(0.62, 0.56), 0.010, h),
            quaternary: oklch(mode.pick(0.46, 0.72), 0.008, h),
            danger: oklch(mode.pick(0.68, 0.58), 0.20, 25.),
            warning: oklch(mode.pick(0.80, 0.70), 0.16, 80.),
            success: oklch(mode.pick(0.74, 0.62), 0.16, 150.),
        };
        // Light mode leans on the shadow for its edge, dark mode on the rim.
        let shadow = |dy: f32, blur: f32, spread: f32, dark_a: f32, light_a: f32| ShadowSpec {
            dy,
            blur,
            spread,
            alpha: mode.pick(dark_a, light_a),
        };
        let elevation = [
            Elevation {
                contact: shadow(0., 0., 0., 0., 0.),
                ambient: shadow(0., 0., 0., 0., 0.),
            },
            Elevation {
                contact: shadow(1., 2., 0., 0.10, 0.16),
                ambient: shadow(2., 6., 0., 0.08, 0.10),
            },
            Elevation {
                contact: shadow(1., 2., 0., 0.12, 0.18),
                ambient: shadow(6., 18., 0., 0.18, 0.12),
            },
            Elevation {
                contact: shadow(1., 3., 0., 0.14, 0.20),
                ambient: shadow(12., 32., 0., 0.26, 0.16),
            },
            Elevation {
                contact: shadow(2., 4., 0., 0.16, 0.22),
                ambient: shadow(24., 64., 0., 0.34, 0.20),
            },
        ];
        Self {
            mode,
            generation,
            accent,
            bg,
            ink,
            radius: Radii {
                xs: 6.,
                sm: 10.,
                md: 14.,
                lg: 20.,
                xl: 28.,
            },
            space: Space {
                scale: [2, 4, 6, 8, 12, 16, 20, 24, 32, 40],
                compact,
            },
            elevation,
            motion: Motion {
                instant: 90.,
                fast: 160.,
                normal: 240.,
                slow: 380.,
                sheet: 460.,
                reduced: reduce_motion,
            },
            hit: HitTargets {
                min: 44.,
                comfortable: 48.,
                compact: 36.,
                pen_slop: 6.,
            },
            reduce_transparency,
        }
    }

    /// Reads the saved settings. `system` is what the OS asks for, used by "system".
    pub fn from_settings(
        settings: &serde_json::Map<String, serde_json::Value>,
        system: egui::Theme,
        generation: u64,
    ) -> Self {
        let text = |key: &str| settings.get(key).and_then(serde_json::Value::as_str);
        let flag = |key: &str| {
            settings
                .get(key)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
        };
        let mode = match text("theme") {
            Some("light") => Mode::Light,
            Some("system") if system == egui::Theme::Light => Mode::Light,
            _ => Mode::Dark,
        };
        Self::new(
            mode,
            text("accent").unwrap_or("#3b82f6"),
            text("density") == Some("compact"),
            flag("reduceMotion"),
            flag("reduceTransparency"),
            generation,
        )
    }

    /// What the app should ask egui for, given the saved preference.
    pub fn preference(
        settings: &serde_json::Map<String, serde_json::Value>,
    ) -> egui::ThemePreference {
        match settings.get("theme").and_then(serde_json::Value::as_str) {
            Some("light") => egui::ThemePreference::Light,
            Some("system") => egui::ThemePreference::System,
            _ => egui::ThemePreference::Dark,
        }
    }

    /// The accent, ready to use: the app has one and it follows the mode.
    pub fn blue(&self) -> Color32 {
        self.accent.fill(self.mode)
    }
    /// The focus ring and the colour of anything chosen.
    pub fn focus(&self) -> Color32 {
        self.accent.focus(self.mode)
    }

    /// The fill behind a control in its hover, active or pressed state. White washes
    /// vanish on a light surface, so the colour follows the mode.
    pub fn state_fill(&self, hovered: bool, active: bool, pressed: bool) -> Color32 {
        let alpha = match (pressed, active, hovered) {
            (true, _, _) => self.mode.pick(0.16_f32, 0.12),
            (_, true, _) => self.mode.pick(0.14, 0.09),
            (_, _, true) => self.mode.pick(0.07, 0.06),
            _ => return Color32::TRANSPARENT,
        };
        let value = (alpha * 255.).round() as u8;
        self.mode.pick(
            Color32::from_white_alpha(value),
            Color32::from_black_alpha(value),
        )
    }
}

#[cfg(test)]
#[test]
fn library_color_conversion_round_trips_srgb() {
    for rgb in [[59, 130, 246], [255, 0, 0], [0, 255, 0], [12, 34, 56], [255, 255, 255]] {
        let (l, c, h) = oklch_of(Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
        let got = oklch(l, c, h);
        for (a, b) in [got.r(), got.g(), got.b()].into_iter().zip(rgb) {
            assert!(a.abs_diff(b) <= 1);
        }
    }
}
