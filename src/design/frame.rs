//! Glass surfaces: the thing panels, bars and popovers are made of.

use super::{material::Material, paint, shape, tokens::Radii};
use eframe::egui::{self, Color32, InnerResponse, Margin, Rect, Shape, Ui, UiBuilder};

/// A pane of glass to put content on.
pub struct Glass {
    material: Material,
    radius: Option<f32>,
    exponent: Option<f32>,
    pad: Margin,
    interactive: bool,
    backdrop: Option<Color32>,
}

pub fn glass(material: Material) -> Glass {
    Glass {
        material,
        radius: None,
        exponent: None,
        pad: Margin::same(10),
        interactive: false,
        backdrop: None,
    }
}

impl Glass {
    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = Some(radius);
        self
    }
    /// A pill: the corner is half the height.
    pub fn capsule(mut self) -> Self {
        self.radius = None;
        self.exponent = Some(2.);
        self
    }
    /// Alias of `pad`, so a surface reads the same as an egui frame.
    pub fn inner_margin(self, pad: impl Into<Margin>) -> Self {
        self.pad(pad)
    }
    pub fn pad(mut self, pad: impl Into<Margin>) -> Self {
        self.pad = pad.into();
        self
    }
    /// Sinks slightly while pressed, the way iOS glass buttons do.
    pub fn interactive(mut self) -> Self {
        self.interactive = true;
        self
    }
    /// What this surface floats over, so a light bar never vanishes on a white page.
    pub fn over(mut self, backdrop: Color32) -> Self {
        self.backdrop = Some(backdrop);
        self
    }

    pub fn show<R>(self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
        let tokens = super::tok();
        let spec = match self.backdrop {
            Some(backdrop) => self.material.spec_over(&tokens, backdrop),
            None => self.material.spec(&tokens),
        };

        // Slots are reserved now and filled once the content has told us its size,
        // so the glass paints under the content even though it is measured after.
        let painter = ui.painter().clone();
        let slot_shadow = painter.add(Shape::Noop);
        let slot_body = painter.add(Shape::Noop);
        let slot_rim = painter.add(Shape::Noop);
        let slot_inner = painter.add(Shape::Noop);

        let outer = ui.available_rect_before_wrap();
        let inner_rect = outer - self.pad;
        let mut child = ui.new_child(UiBuilder::new().max_rect(inner_rect).layout(*ui.layout()));
        let value = add(&mut child);
        let rect = child.min_rect() + self.pad;
        ui.advance_cursor_after_rect(rect);

        let response = ui.interact(rect, ui.id().with("glass"), egui::Sense::hover());
        let press = if self.interactive {
            ui.ctx().animate_bool_with_time(
                response.id.with("press"),
                response.is_pointer_button_down_on(),
                tokens.motion.seconds(tokens.motion.fast),
            )
        } else {
            0.
        };
        let rect = rect.shrink(press * 1.5);

        let (radius, exponent) = match (self.radius, self.exponent) {
            (Some(radius), exponent) => (radius, exponent.unwrap_or(Radii::exponent(radius))),
            (None, Some(2.)) => Radii::capsule(rect.height()),
            (None, exponent) => (
                tokens.radius.md,
                exponent.unwrap_or(Radii::exponent(tokens.radius.md)),
            ),
        };

        painter.set(
            slot_shadow,
            paint::shadow_shape(rect, radius, &spec.elevation),
        );
        painter.set(
            slot_body,
            super::backdrop::body(ui, rect, radius, exponent, &spec, &tokens),
        );
        painter.set(
            slot_rim,
            paint::specular_shape(rect, radius, exponent, spec.rim),
        );
        painter.set(
            slot_inner,
            paint::inner_shadow_shape(rect, radius, exponent, spec.inner),
        );
        InnerResponse::new(value, response)
    }
}

/// For the places that must hand egui an ordinary `Frame` (menus, scroll areas, the
/// panel API). Square-cornered maths, but the same colours and the same two shadows.
pub fn glass_frame(material: Material) -> egui::Frame {
    let tokens = super::tok();
    let spec = material.spec(&tokens);
    let radius = tokens.radius.md.round().clamp(0., 255.) as u8;
    egui::Frame::NONE
        .fill(spec.flat_fill(&tokens))
        .corner_radius(radius)
        .stroke((
            1.,
            Color32::from_white_alpha((spec.rim.peak * 0.55 * 255.).round().clamp(0., 255.) as u8),
        ))
        .shadow(spec.elevation.ambient.to_egui())
        .inner_margin(10)
}

/// A plain opaque panel: the app's background surfaces, which are not glass.
pub fn panel(fill: Color32, x: i8, y: i8) -> egui::Frame {
    egui::Frame::NONE
        .fill(fill)
        .stroke((1., super::tok().bg.separator))
        .inner_margin(Margin::symmetric(x, y))
}

/// A squircle drawn straight onto a painter, for rows and tiles inside a surface.
pub fn tile(painter: &egui::Painter, rect: Rect, radius: f32, fill: Color32) {
    painter.add(shape::squircle_mesh(
        rect,
        radius,
        Radii::exponent(radius),
        fill,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glass_frame_is_opaque_enough_to_read_text_on() {
        let frame = glass_frame(Material::Regular);
        assert!(frame.fill.a() > 180);
        assert!(frame.shadow.blur > 0);
    }
}
