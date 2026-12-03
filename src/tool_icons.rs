use eframe::egui::{self, Color32, Painter, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

pub fn paint(p: &Painter, center: Pos2, group: &str, variant: &str, tint: Color32, upright: bool) {
    let angle = if group == "Pen" && !upright && variant != "pixel" {
        0.62_f32
    } else {
        0.
    };
    let (sin, cos) = angle.sin_cos();
    let at = |x: f32, y: f32| {
        let (x, y) = (x - 12., y - 12.);
        center + vec2(x * cos - y * sin, x * sin + y * cos)
    };
    let stroke = Stroke::new(2.2_f32, tint);
    let path = |points: &[(f32, f32)], closed| {
        let points = points.iter().map(|&(x, y)| at(x, y)).collect();
        p.add(if closed {
            egui::Shape::closed_line(points, stroke)
        } else {
            egui::Shape::line(points, stroke)
        });
    };
    let fill = |points: &[(f32, f32)], color| {
        p.add(egui::Shape::convex_polygon(
            points.iter().map(|&(x, y)| at(x, y)).collect(),
            color,
            Stroke::NONE,
        ));
    };
    let line = |a: (f32, f32), b: (f32, f32)| {
        p.line_segment([at(a.0, a.1), at(b.0, b.1)], stroke);
    };
    let circle = |x, y, radius| {
        p.circle_stroke(at(x, y), radius, stroke);
    };
    let dot = |x, y, radius| {
        p.circle_filled(at(x, y), radius, tint);
    };
    let dashed = |points: &[(f32, f32)]| {
        let points = points.iter().map(|&(x, y)| at(x, y)).collect::<Vec<_>>();
        p.extend(egui::Shape::dashed_line(&points, stroke, 3., 2.));
    };
    match (group, variant) {
        ("Pen", "fountain") => {
            path(
                &[(9., 3.), (15., 3.), (17., 9.), (12., 22.), (7., 9.)],
                true,
            );
            line((12., 21.), (12., 12.));
            dot(12., 10., 1.4);
        }
        ("Pen", "brush") => {
            path(&[(9., 3.), (15., 3.), (15., 10.), (9., 10.)], true);
            path(
                &[
                    (9., 10.),
                    (7., 15.),
                    (8., 18.),
                    (11., 22.),
                    (12., 19.),
                    (16., 16.),
                    (17., 13.),
                    (15., 10.),
                ],
                true,
            );
        }
        ("Pen", "pencil") => {
            path(
                &[(8., 3.), (16., 3.), (16., 14.), (12., 22.), (8., 14.)],
                true,
            );
            line((8., 14.), (16., 14.));
            line((11., 4.), (11., 14.));
            fill(&[(10.4, 18.8), (13.6, 18.8), (12., 22.)], tint);
        }
        ("Pen", "monoline") => {
            path(
                &[
                    (9., 3.),
                    (15., 3.),
                    (15., 14.),
                    (13., 16.),
                    (13., 20.),
                    (11., 20.),
                    (11., 16.),
                    (9., 14.),
                ],
                true,
            );
            line((8., 22.), (16., 22.));
        }
        ("Pen", "highlighter") => {
            path(
                &[
                    (7., 3.),
                    (17., 3.),
                    (17., 14.),
                    (15., 15.),
                    (15., 18.),
                    (9., 21.),
                    (9., 15.),
                    (7., 14.),
                ],
                true,
            );
            fill(
                &[(9., 15.), (15., 15.), (15., 18.), (9., 21.)],
                tint.gamma_multiply(0.6),
            );
        }
        ("Pen", "pixel") => {
            for (x, y, side) in [
                (8., 3., 8.),
                (8., 11., 6.),
                (9., 17., 3.),
                (12., 20., 3.),
                (15., 17., 3.),
            ] {
                p.rect_filled(Rect::from_min_size(at(x, y), vec2(side, side)), 0., tint);
            }
        }
        ("Pen", _) => {
            path(
                &[
                    (10., 3.),
                    (14., 3.),
                    (15., 5.),
                    (15., 14.),
                    (13., 18.),
                    (11., 18.),
                    (9., 14.),
                    (9., 5.),
                ],
                true,
            );
            line((9., 13.), (15., 13.));
            dot(12., 20., 1.6);
        }
        ("Shapes", "ellipse") => circle(12., 12., 8.),
        ("Shapes", "triangle") => path(&[(12., 3.), (21., 20.), (3., 20.)], true),
        ("Shapes", "diamond") => path(&[(12., 2.), (21., 12.), (12., 22.), (3., 12.)], true),
        ("Shapes", "star") => {
            let points = std::array::from_fn::<_, 10, _>(|i| {
                let angle = i as f32 * std::f32::consts::TAU / 10.;
                let radius = if i % 2 == 0 { 10. } else { 4.5 };
                (12. + radius * angle.sin(), 12. - radius * angle.cos())
            });
            path(&points, true);
        }
        ("Shapes", "speech") => path(
            &[
                (3., 5.),
                (21., 5.),
                (21., 17.),
                (10., 17.),
                (6., 21.),
                (6., 17.),
                (3., 17.),
            ],
            true,
        ),
        ("Shapes", "cloud") => path(
            &[
                (6., 19.),
                (3., 17.),
                (2., 13.),
                (4., 10.),
                (7., 9.),
                (8., 6.),
                (11., 4.),
                (15., 5.),
                (17., 8.),
                (20., 9.),
                (22., 12.),
                (22., 16.),
                (19., 19.),
            ],
            true,
        ),
        ("Shapes", "line") => line((4., 19.), (20., 5.)),
        ("Shapes", "arc") => path(
            &[
                (3., 17.),
                (6., 11.),
                (9., 8.),
                (12., 7.),
                (15., 8.),
                (18., 11.),
                (21., 17.),
            ],
            false,
        ),
        ("Shapes", "arrow") => {
            line((4., 19.), (20., 5.));
            path(&[(12., 5.), (20., 5.), (20., 13.)], false);
        }
        ("Shapes", "curved-arrow") => {
            path(
                &[(3., 18.), (4., 13.), (7., 10.), (12., 8.), (21., 8.)],
                false,
            );
            path(&[(16., 3.), (21., 8.), (16., 13.)], false);
        }
        ("Shapes", "elbow-arrow") => {
            path(&[(4., 19.), (4., 12.), (20., 12.), (20., 5.)], false);
            path(&[(15., 9.), (20., 4.), (25., 9.)], false);
        }
        ("Shapes", _) => path(&[(4., 5.), (20., 5.), (20., 19.), (4., 19.)], true),
        ("Select", "rectangle-selection") => {
            dashed(&[(4., 5.), (20., 5.), (20., 19.), (4., 19.), (4., 5.)])
        }
        ("Select", _) => dashed(&[
            (18., 18.),
            (9., 19.),
            (4., 16.),
            (3., 12.),
            (5., 8.),
            (10., 5.),
            (16., 5.),
            (21., 8.),
            (21., 12.),
            (18., 15.),
            (15., 17.),
            (18., 22.),
        ]),
        ("Eraser", _) => {
            path(
                &[(3., 15.), (13., 4.), (21., 11.), (13., 20.), (9., 20.)],
                true,
            );
            line((8., 10.), (16., 17.));
            if variant == "partial" {
                dashed(&[(14., 21.), (22., 21.)]);
            } else {
                line((14., 21.), (22., 21.));
            }
        }
        ("Laser", "trail") => {
            path(
                &[(3., 17.), (7., 18.), (10., 15.), (12., 10.), (16., 7.)],
                false,
            );
            dot(19., 7., 2.8);
        }
        ("Laser", _) => {
            circle(12., 12., 6.5);
            dot(12., 12., 3.);
        }
        ("Tape", _) => {
            path(&[(4., 8.), (20., 4.), (20., 14.), (4., 18.)], true);
            line((8., 11.), (16., 9.));
            line((8., 15.), (16., 13.));
        }
        ("SelectionAction", "copy" | "duplicate") => {
            path(
                &[(5., 16.), (3., 16.), (3., 3.), (16., 3.), (16., 6.)],
                false,
            );
            path(&[(8., 8.), (21., 8.), (21., 21.), (8., 21.)], true);
            if variant == "duplicate" {
                line((11., 14.5), (18., 14.5));
                line((14.5, 11.), (14.5, 18.));
            }
        }
        ("SelectionAction", "cut") => {
            circle(6., 6., 3.);
            circle(6., 18., 3.);
            line((9., 7.), (21., 18.));
            line((9., 17.), (21., 6.));
        }
        ("SelectionAction", "delete") => {
            path(&[(5., 8.), (6., 21.), (18., 21.), (19., 8.)], false);
            line((3., 6.), (21., 6.));
            line((9., 3.), (15., 3.));
            line((10., 11.), (10., 17.));
            line((14., 11.), (14., 17.));
        }
        ("Command", "library") => {
            path(&[(10., 5.), (3., 12.), (10., 19.)], false);
            line((3., 12.), (21., 12.));
        }
        ("Command", "download") => {
            line((12., 3.), (12., 15.));
            path(&[(7., 11.), (12., 16.), (17., 11.)], false);
            path(&[(4., 16.), (4., 21.), (20., 21.), (20., 16.)], false);
        }
        ("Command", "page") => {
            path(
                &[(5., 3.), (15., 3.), (20., 8.), (20., 21.), (5., 21.)],
                true,
            );
            path(&[(15., 3.), (15., 8.), (20., 8.)], false);
            line((9., 12.), (16., 12.));
            line((9., 16.), (16., 16.));
        }
        ("Command", "present" | "exit-presentation") => {
            path(&[(3., 4.), (21., 4.), (21., 16.), (3., 16.)], true);
            line((12., 16.), (12., 21.));
            line((8., 21.), (16., 21.));
            if variant == "present" {
                path(&[(10., 7.), (15., 10.), (10., 13.)], true);
            } else {
                line((9., 10.), (15., 10.));
            }
        }
        ("Command", "bookmark" | "bookmarked") => {
            let outline = [(6., 3.), (18., 3.), (18., 21.), (12., 16.), (6., 21.)];
            if variant == "bookmarked" {
                fill(
                    &[(6., 3.), (18., 3.), (18., 16.), (6., 16.)],
                    tint.gamma_multiply(0.32),
                );
            }
            path(&outline, true);
        }
        ("Command", "plus" | "minus") => {
            line((6., 12.), (18., 12.));
            if variant == "plus" {
                line((12., 6.), (12., 18.));
            }
        }
        ("Command", "up") => path(&[(6., 15.), (12., 9.), (18., 15.)], false),
        ("Command", "down") => path(&[(6., 9.), (12., 15.), (18., 9.)], false),
        ("Command", "insert-above" | "insert-below") => {
            let (page_y, plus_y) = if variant == "insert-above" {
                (14., 6.)
            } else {
                (5., 18.)
            };
            path(
                &[
                    (5., page_y),
                    (19., page_y),
                    (19., page_y + 5.),
                    (5., page_y + 5.),
                ],
                true,
            );
            line((8., plus_y), (16., plus_y));
            line((12., plus_y - 4.), (12., plus_y + 4.));
        }
        ("Command", "clipboard") => {
            path(
                &[
                    (8., 5.),
                    (5., 5.),
                    (5., 21.),
                    (19., 21.),
                    (19., 5.),
                    (16., 5.),
                ],
                false,
            );
            path(&[(8., 3.), (16., 3.), (16., 8.), (8., 8.)], true);
        }
        ("Command", "group" | "ungroup") => {
            path(&[(3., 3.), (13., 3.), (13., 13.), (3., 13.)], true);
            let second = &[(11., 11.), (21., 11.), (21., 21.), (11., 21.), (11., 11.)];
            if variant == "group" {
                path(second, false);
            } else {
                dashed(second);
            }
        }
        ("Command", "lock" | "unlock") => {
            path(&[(6., 11.), (18., 11.), (18., 21.), (6., 21.)], true);
            if variant == "lock" {
                path(
                    &[
                        (8., 11.),
                        (8., 6.),
                        (10., 4.),
                        (14., 4.),
                        (16., 6.),
                        (16., 11.),
                    ],
                    false,
                );
            } else {
                path(
                    &[
                        (8., 11.),
                        (8., 6.),
                        (10., 4.),
                        (14., 4.),
                        (16., 6.),
                        (16., 8.),
                    ],
                    false,
                );
            }
            line((12., 15.), (12., 17.));
        }
        ("Command", "done") => path(&[(5., 12.), (10., 17.), (19., 7.)], false),
        ("Command", "close") => {
            line((6., 6.), (18., 18.));
            line((18., 6.), (6., 18.));
        }
        ("Command", "search") => {
            circle(10.5, 10.5, 6.5);
            line((15.5, 15.5), (20.5, 20.5));
        }
        ("Command", "more") => {
            for x in [5., 12., 19.] {
                dot(x, 12., 1.55);
            }
        }
        ("Command", "transform") => {
            path(&[(5., 5.), (19., 5.), (19., 19.), (5., 19.)], true);
            for (x, y) in [(5., 5.), (19., 5.), (19., 19.), (5., 19.)] {
                dot(x, y, 2.);
            }
        }
        ("Command", "beautify") => {
            path(
                &[
                    (10., 4.),
                    (12., 10.),
                    (18., 12.),
                    (12., 14.),
                    (10., 20.),
                    (8., 14.),
                    (2., 12.),
                    (8., 10.),
                ],
                true,
            );
            dot(19., 5., 1.4);
            dot(20., 19., 1.1);
        }
        ("Command", "favorite") => {
            let points = std::array::from_fn::<_, 10, _>(|i| {
                let angle = i as f32 * std::f32::consts::TAU / 10.;
                let radius = if i % 2 == 0 { 9. } else { 4. };
                (12. + radius * angle.sin(), 12. - radius * angle.cos())
            });
            path(&points, true);
        }
        ("Command", "undo" | "redo") => {
            let x = |v| if variant == "undo" { v } else { 24. - v };
            path(
                &[
                    (x(4.), 9.),
                    (x(13.), 9.),
                    (x(17.), 10.),
                    (x(20.), 13.),
                    (x(20.), 16.),
                    (x(17.), 19.),
                    (x(12.), 19.),
                ],
                false,
            );
            path(&[(x(9.), 4.), (x(4.), 9.), (x(9.), 14.)], false);
        }
        ("Sticky", _) => {
            path(
                &[(4., 4.), (20., 4.), (20., 14.), (14., 20.), (4., 20.)],
                true,
            );
            path(&[(20., 14.), (14., 14.), (14., 20.)], false);
        }
        ("Command", "link") => {
            path(&[(10., 14.), (6., 18.), (3., 15.), (7., 11.)], false);
            path(&[(14., 10.), (18., 6.), (21., 9.), (17., 13.)], false);
            line((9., 15.), (15., 9.));
        }
        ("Pages", _) => {
            path(&[(3., 4.), (21., 4.), (21., 20.), (3., 20.)], true);
            line((9., 4.), (9., 20.));
            line((5., 9.), (7., 9.));
            line((5., 13.), (7., 13.));
        }
        ("Text", _) => {
            line((4., 5.), (20., 5.));
            line((12., 5.), (12., 20.));
            line((8., 20.), (16., 20.));
        }
        ("Image", _) => {
            path(&[(3., 4.), (21., 4.), (21., 20.), (3., 20.)], true);
            circle(8., 9., 1.5);
            path(
                &[(4., 18.), (10., 13.), (13., 16.), (17., 11.), (20., 14.)],
                false,
            );
            if variant == "paste" {
                line((9., 2.), (15., 2.));
            }
        }
        ("Hand", _) => path(
            &[
                (8., 21.),
                (4., 15.),
                (3., 13.),
                (4., 11.),
                (6., 11.),
                (8., 14.),
                (8., 7.),
                (9., 5.),
                (11., 5.),
                (12., 7.),
                (12., 11.),
                (13., 10.),
                (13., 5.),
                (14., 3.),
                (16., 3.),
                (17., 5.),
                (17., 11.),
                (18., 10.),
                (18., 7.),
                (19., 6.),
                (21., 7.),
                (22., 9.),
                (22., 14.),
                (20., 19.),
                (17., 21.),
            ],
            true,
        ),
        ("Visibility", _) => {
            path(
                &[
                    (2., 12.),
                    (7., 7.),
                    (12., 5.),
                    (17., 7.),
                    (22., 12.),
                    (17., 17.),
                    (12., 19.),
                    (7., 17.),
                ],
                true,
            );
            circle(12., 12., 3.);
            if variant == "hidden" {
                line((3., 21.), (21., 3.));
            }
        }
        ("Settings", _) => {
            let points = std::array::from_fn::<_, 24, _>(|i| {
                let angle = i as f32 * std::f32::consts::TAU / 24.;
                let radius = if i % 4 < 2 { 9. } else { 7. };
                (12. + radius * angle.sin(), 12. - radius * angle.cos())
            });
            path(&points, true);
            circle(12., 12., 3.);
        }
        ("Fullscreen", _) => {
            for (x, y) in [(1., 1.), (-1., 1.), (1., -1.), (-1., -1.)] {
                let (inner, outer) = if variant == "exit" {
                    (9., 4.)
                } else {
                    (4., 9.)
                };
                path(
                    &[
                        (12. + x * outer, 12. + y * inner),
                        (12. + x * outer, 12. + y * outer),
                        (12. + x * inner, 12. + y * outer),
                    ],
                    false,
                );
            }
        }
        _ => {}
    }
}

pub fn button(
    ui: &mut egui::Ui,
    group: &str,
    variant: &str,
    label: &str,
    tint: Color32,
    active: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(44., 44.), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), active, label)
    });
    let p = ui.painter();
    let shape = rect.shrink(4.);
    let enabled = ui.is_enabled();
    let foreground = if enabled {
        tint
    } else {
        tint.gamma_multiply(0.44)
    };
    let fill = if enabled && response.is_pointer_button_down_on() {
        Color32::from_white_alpha(37)
    } else if active && enabled {
        Color32::from_white_alpha(40)
    } else if enabled && response.hovered() {
        Color32::from_white_alpha(18)
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if enabled && response.has_focus() {
        Stroke::new(1.5_f32, Color32::from_rgb(110, 168, 255))
    } else {
        Stroke::NONE
    };
    p.rect(shape, 8., fill, stroke, StrokeKind::Inside);
    paint(p, rect.center(), group, variant, foreground, false);
    response.on_hover_text(label)
}
pub fn tool_choices(group: &str) -> &'static [(&'static str, &'static str)] {
    match group {
        "Pen" => &[
            ("ballpoint", "Ballpoint"),
            ("fountain", "Fountain"),
            ("brush", "Brush"),
            ("pencil", "Pencil"),
            ("monoline", "Monoline"),
            ("highlighter", "Highlighter"),
            ("pixel", "Pixel"),
        ],
        "Shapes" => &[
            ("rect", "Rectangle"),
            ("ellipse", "Circle / Oval"),
            ("triangle", "Triangle"),
            ("diamond", "Diamond"),
            ("line", "Line"),
            ("arrow", "Arrow"),
            ("curved-arrow", "Curved arrow"),
        ],
        "Laser" => &[("dot", "Dot"), ("trail", "Fading trail")],
        "Eraser" => &[("stroke", "Entire stroke"), ("partial", "Partial")],
        "Select" => &[("lasso", "Lasso"), ("rectangle-selection", "Rectangle")],
        "Image" => &[("file", "From file"), ("paste", "Paste image")],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::tool_choices;

    #[test]
    fn shape_creation_choices_include_curved_arrow() {
        let choices = tool_choices("Shapes");
        let kinds: Vec<_> = choices.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(
            kinds,
            [
                "rect",
                "ellipse",
                "triangle",
                "diamond",
                "line",
                "arrow",
                "curved-arrow",
            ]
        );
    }
}

pub fn tool_tint(group: &str) -> Color32 {
    match group {
        "Pen" => Color32::from_rgb(77, 162, 255),
        "Eraser" => Color32::from_rgb(255, 93, 129),
        "Laser" => Color32::from_rgb(255, 196, 53),
        "Shapes" => Color32::from_rgb(191, 119, 255),
        "Select" => Color32::from_rgb(18, 219, 170),
        _ => crate::design::tok().ink.secondary,
    }
}

pub fn tool_popup_geometry(
    safe: Rect,
    toolbar: Rect,
    desired_width: f32,
    vertical: bool,
) -> (f32, Pos2) {
    let width = desired_width.min(safe.width().max(1.));
    if vertical {
        let left_space = toolbar.left() - safe.left() - 8.;
        let right_space = safe.right() - toolbar.right() - 8.;
        let open_right = right_space >= width || right_space >= left_space;
        let side_space = if open_right { right_space } else { left_space };
        let width = width.min(side_space.max(1.));
        let x = if open_right {
            toolbar.right() + 8.
        } else {
            toolbar.left() - width - 8.
        };
        let y = toolbar
            .top()
            .clamp(safe.top(), (safe.bottom() - 216.).max(safe.top()));
        (width, pos2(x, y))
    } else {
        let x = (toolbar.center().x - width / 2.)
            .clamp(safe.left(), (safe.right() - width).max(safe.left()));
        (width, pos2(x, toolbar.bottom() + 8.))
    }
}

pub fn variant_tile(
    ui: &mut egui::Ui,
    group: &str,
    key: &str,
    label: &str,
    vertical: bool,
    active: bool,
    config: &serde_json::Value,
) -> egui::Response {
    let pen = group == "Pen";
    let size = if vertical {
        vec2(ui.available_width().min(212.), 44.)
    } else {
        vec2(76., if pen { 72. } else { 52. })
    };
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, active, label));
    let p = ui.painter();
    let tint = tool_tint(group);
    let fill = if active {
        tint.gamma_multiply(0.30)
    } else if response.hovered() {
        crate::design::tok().bg.separator
    } else {
        Color32::TRANSPARENT
    };
    p.rect_filled(rect, 8., fill);
    if response.has_focus() {
        p.rect_stroke(
            rect,
            8.,
            egui::Stroke::new(2_f32, crate::design::tok().focus()),
            egui::StrokeKind::Inside,
        );
    }
    let icon = if vertical {
        rect.left_center() + vec2(17., 0.)
    } else {
        rect.center_top() + vec2(0., 15.)
    };
    if group == "Shapes" {
        shape_preview(
            p,
            Rect::from_center_size(icon, vec2(26., 22.)),
            key,
            config,
            None,
        );
    } else {
        paint(p, icon, group, key, tint, true);
    }
    let label_pos = if vertical {
        rect.left_center() + vec2(35., 0.)
    } else {
        rect.center_bottom() - vec2(0., 10.)
    };
    p.text(
        label_pos,
        if vertical {
            egui::Align2::LEFT_CENTER
        } else {
            egui::Align2::CENTER_CENTER
        },
        label,
        egui::FontId::proportional(11.),
        crate::design::tok().ink.primary,
    );
    if pen {
        let sample = if vertical {
            Rect::from_min_size(rect.right_center() + vec2(-80., -12.), vec2(76., 24.))
        } else {
            Rect::from_min_size(rect.left_top() + vec2(6., 28.), vec2(64., 24.))
        };
        let ink_color = crate::canvas::color(config["color"].as_str().unwrap_or("#2563eb"), tint);
        let preview_color = if ink_color.r().max(ink_color.g()).max(ink_color.b()) < 105 {
            crate::design::tok().ink.secondary
        } else {
            ink_color
        };
        let sample_tint =
            preview_color.gamma_multiply(crate::canvas::num(config, "opacity", 1.).clamp(0., 1.));
        let points = [0.15, 0.3, 0.6, 1., 0.7, 0.35, 0.15]
            .into_iter()
            .enumerate()
            .map(|(i, pressure)| {
                let t = i as f32 / 6.;
                [
                    5. + t * (sample.width() - 10.),
                    12. + (t * std::f32::consts::TAU).sin() * 5.,
                    pressure,
                ]
            })
            .collect();
        let preview_painter = p.with_clip_rect(sample.intersect(ui.clip_rect()));
        crate::ink::paint(
            &preview_painter,
            sample.min,
            1.,
            points,
            key,
            sample_tint,
            crate::canvas::num(config, "size", if key == "highlighter" { 8. } else { 4. })
                .clamp(2., 12.),
            "solid",
        );
    }
    response
}

pub fn shape_preview(
    painter: &Painter,
    bounds: Rect,
    kind: &str,
    config: &serde_json::Value,
    fill: Option<&str>,
) {
    use serde_json::{Value, json};

    let mut settings = if config.is_object() {
        config.clone()
    } else {
        json!({})
    };
    settings["kind"] = json!(kind);
    if let Some(fill) = fill {
        settings["fillMode"] = json!(fill);
        if let Some(fields) = settings.as_object_mut() {
            fields.remove("fillAlpha");
        }
    }
    if let Some(style) = config.get("style") {
        settings["strokeStyle"] = style.clone();
    }
    let target = bounds.shrink(4.);
    let canvas = crate::Canvas {
        rect: target,
        zoom: 0.30,
    };
    let width = target.width() / canvas.zoom;
    let height = target.height() / canvas.zoom;
    settings["size"] = json!(
        settings
            .get("size")
            .and_then(Value::as_f64)
            .unwrap_or(4.)
            .clamp(2.5, 8.)
    );
    let start_y = if crate::edit_geometry::closed_kind(kind) {
        0.
    } else {
        height * 0.4
    };
    let end_y = if crate::edit_geometry::closed_kind(kind) {
        height
    } else {
        height * 0.6
    };
    let item = crate::shape_item(&settings, &[0., start_y, 0.], &[width, end_y, 0.], 0.);
    canvas.item(
        &painter.with_clip_rect(bounds.intersect(painter.clip_rect())),
        &item,
        None,
    );
}
