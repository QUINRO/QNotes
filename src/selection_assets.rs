use crate::{
    canvas::{Canvas, num},
    edit_geometry,
    model::{Page, id},
    texture_for, translate,
};
use eframe::{
    egui::{self, Color32, ColorImage, Pos2, Rect, Vec2, vec2},
    egui_glow,
    glow::{self, HasContext},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, mpsc::Receiver},
};

const MAX_EDGE: f32 = 4096.;

pub fn bounds(items: &[Value]) -> Option<Rect> {
    let canvas = Canvas {
        rect: Rect::ZERO,
        zoom: 1.,
    };
    items
        .iter()
        .filter_map(|item| {
            let rect = match item["type"].as_str()? {
                "shape" => {
                    let (points, _) = edit_geometry::geometry(item, canvas);
                    Rect::from_points(&points).expand(num(item, "size", 2.).clamp(0.1, 400.))
                }
                "stroke" => canvas
                    .bounds(item)?
                    .expand(num(item, "size", 2.).clamp(0.1, 400.) / 2.),
                _ => Rect::from_points(&edit_geometry::item_corners(canvas.bounds(item)?, item)),
            };
            (rect.is_finite() && rect.is_positive()).then_some(rect)
        })
        .reduce(Rect::union)
}

pub fn can_save(items: &[Value]) -> bool {
    !items.is_empty()
        && items.iter().all(|item| {
            matches!(
                item["type"].as_str(),
                Some("stroke" | "shape" | "text" | "note" | "image")
            )
        })
}

pub fn reusable_items(mut items: Vec<Value>) -> Option<Vec<Value>> {
    if !can_save(&items) {
        return None;
    }
    let origin = bounds(&items)?.min;
    for item in &mut items {
        translate(item, -origin.x, -origin.y);
    }
    Some(items)
}

pub fn instantiate(items: &[Value], origin: Vec2) -> Vec<Value> {
    let mut groups = HashMap::new();
    items
        .iter()
        .cloned()
        .map(|mut item| {
            item["id"] = json!(id("i"));
            if let Some(group) = item["groupId"].as_str() {
                item["groupId"] = json!(groups.entry(group.to_owned()).or_insert_with(|| id("g")));
            }
            translate(&mut item, origin.x, origin.y);
            item
        })
        .collect()
}

pub struct Background {
    pub page: Page,
    pub sample: Option<(String, usize)>,
    pub pdf: Option<Receiver<Result<ColorImage, String>>>,
}

pub struct Capture {
    pub destination: PathBuf,
    library_path: PathBuf,
    pub background: Option<Background>,
    pub items: Vec<Value>,
    pub page_size: [f32; 2],
}

fn capture_geometry(items: &[Value]) -> Option<(Canvas, [u32; 2])> {
    let bounds = bounds(items)?.expand(2.);
    let scale = 2_f32.min(MAX_EDGE / bounds.width().max(bounds.height()));
    let [width, height] = [bounds.width(), bounds.height()]
        .map(|length| (length * scale).ceil().clamp(1., MAX_EDGE) as u32);
    Some((
        Canvas {
            rect: Rect::from_min_size(Pos2::ZERO - bounds.min.to_vec2() * scale, Vec2::ZERO),
            zoom: scale,
        },
        [width, height],
    ))
}

impl Capture {
    /// Draws the same page and item shapes as the editor into a separate egui context.
    pub fn render(
        &self,
        gl: &Arc<glow::Context>,
        pdf_image: Option<ColorImage>,
    ) -> crate::model::Result<()> {
        let (mut canvas, size) = capture_geometry(&self.items)
            .ok_or_else(|| io::Error::other("The selection has no visible bounds"))?;
        canvas.rect.max =
            canvas.rect.min + vec2(self.page_size[0], self.page_size[1]) * canvas.zoom;
        let viewport = Rect::from_min_size(Pos2::ZERO, vec2(size[0] as f32, size[1] as f32));
        let ctx = egui::Context::default();
        crate::design::type_scale::install_fonts(&ctx);
        let mut textures = HashMap::new();
        let pdf = pdf_image
            .map(|pixels| ctx.load_texture("capture PDF", pixels, egui::TextureOptions::LINEAR));
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(viewport),
                ..Default::default()
            },
            |ctx| {
                let painter = ctx
                    .layer_painter(egui::LayerId::background())
                    .with_clip_rect(viewport);
                if let Some(background) = &self.background {
                    canvas.paper(&painter, &background.page);
                    if let Some(texture) = &pdf {
                        painter.image(
                            texture.id(),
                            canvas.rect,
                            Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)),
                            Color32::WHITE,
                        );
                    } else if let Some((sample, page)) = &background.sample {
                        crate::sheets::render(&painter, canvas, sample, *page);
                    }
                }
                for item in &self.items {
                    let texture = texture_for(ctx, &self.library_path, &mut textures, item);
                    canvas.item(&painter, item, texture);
                }
            },
        );
        let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
        let rgba = render_offscreen(
            gl,
            size,
            output.pixels_per_point,
            &meshes,
            &output.textures_delta,
        )?;
        save_png(&self.destination, size, &rgba)
    }
}

fn render_offscreen(
    gl: &Arc<glow::Context>,
    size: [u32; 2],
    ppp: f32,
    meshes: &[egui::ClippedPrimitive],
    textures: &egui::TexturesDelta,
) -> crate::model::Result<Vec<u8>> {
    let mut painter = egui_glow::Painter::new(gl.clone(), "", None, false)?;
    // SAFETY: App::update runs with eframe's current OpenGL context. All framebuffer
    // resources belong to this context and the previously bound target is restored.
    let result = unsafe {
        (|| {
            let framebuffer = gl.create_framebuffer().map_err(io::Error::other)?;
            let buffer = match gl.create_renderbuffer() {
                Ok(buffer) => buffer,
                Err(err) => {
                    gl.delete_framebuffer(framebuffer);
                    return Err(io::Error::other(err));
                }
            };
            let previous_framebuffer = gl.get_parameter_framebuffer(glow::FRAMEBUFFER_BINDING);
            let previous_buffer = gl.get_parameter_renderbuffer(glow::RENDERBUFFER_BINDING);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.bind_renderbuffer(glow::RENDERBUFFER, Some(buffer));
            gl.renderbuffer_storage(
                glow::RENDERBUFFER,
                glow::RGBA8,
                size[0] as i32,
                size[1] as i32,
            );
            gl.framebuffer_renderbuffer(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::RENDERBUFFER,
                Some(buffer),
            );
            let result =
                if gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE {
                    painter.clear(size, [0.; 4]);
                    painter.paint_and_update_textures(size, ppp, meshes, textures);
                    let pixels = painter.read_screen_rgba(size);
                    Ok(pixels
                        .pixels
                        .into_iter()
                        .flat_map(|color| color.to_srgba_unmultiplied())
                        .collect())
                } else {
                    Err(io::Error::other(
                        "Could not allocate the PNG rendering target",
                    ))
                };
            gl.bind_renderbuffer(glow::RENDERBUFFER, previous_buffer);
            gl.bind_framebuffer(glow::FRAMEBUFFER, previous_framebuffer);
            gl.delete_renderbuffer(buffer);
            gl.delete_framebuffer(framebuffer);
            result
        })()
    };
    painter.destroy();
    Ok(result?)
}

fn save_png(path: &Path, [width, height]: [u32; 2], pixels: &[u8]) -> crate::model::Result<()> {
    use image::ImageEncoder;
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut output = tempfile::NamedTempFile::new_in(parent)?;
    image::codecs::png::PngEncoder::new(&mut output).write_image(
        pixels,
        width,
        height,
        image::ExtendedColorType::Rgba8,
    )?;
    output.persist(path)?;
    Ok(())
}

impl crate::Studio {
    fn selection_items(&self, index: usize) -> Vec<Value> {
        self.state.docs[index].pages[self.page]
            .items
            .iter()
            .enumerate()
            .filter(|(position, _)| self.selected.contains(position))
            .map(|(_, item)| item.clone())
            .collect()
    }

    pub(super) fn insert_saved_element(&mut self, index: usize, element: usize) {
        if self.active != Some(index) {
            return;
        }
        let Some(saved) = self.state.saved_elements.get(element) else {
            return;
        };
        let Some(bounds) = bounds(&saved.items) else {
            return;
        };
        let [width, height] = self.state.docs[index].page_dimensions(self.page);
        let center = self
            .touch_view
            .filter(|view| view.page == (index, self.page))
            .map(|view| (view.viewport.center() - view.rect.min) / view.zoom)
            .unwrap_or(vec2(width / 2., height / 2.));
        let destination = (center - bounds.size() / 2.).clamp(
            Vec2::ZERO,
            (vec2(width, height) - bounds.size()).max(Vec2::ZERO),
        );
        let copies = instantiate(&saved.items, destination - bounds.min.to_vec2());
        let start = self.state.docs[index].pages[self.page].items.len();
        self.selected = (start..start + copies.len()).collect();
        self.edit(index, |items| items.extend(copies));
    }

    fn save_selection_capture(&mut self, ctx: &egui::Context, index: usize, paper: bool) {
        let items = self.selection_items(index);
        if bounds(&items).is_none() || self.pending_capture.is_some() {
            return;
        }
        let Some(destination) = rfd::FileDialog::new()
            .add_filter("PNG image", &["png"])
            .set_file_name("QNotes selection.png")
            .save_file()
        else {
            return;
        };
        let doc = &self.state.docs[index];
        let page = &doc.pages[self.page];
        let background = if paper {
            let pdf = match crate::pdf::capture_background(ctx, &self.path, doc, page) {
                Ok(pdf) => pdf,
                Err(err) => {
                    self.message = format!("Could not capture the PDF background. {err}");
                    return;
                }
            };
            let sample = (doc.kind == "pdf" && !doc.extra.contains_key("pdfAsset")).then(|| {
                (
                    doc.extra["pdfSet"].as_str().unwrap_or("signals").to_owned(),
                    self.page,
                )
            });
            Some(Background {
                page: Page {
                    id: page.id.clone(),
                    template: page.template.clone(),
                    color: page.color.clone(),
                    items: Vec::new(),
                    extra: page.extra.clone(),
                },
                sample,
                pdf,
            })
        } else {
            None
        };
        self.pending_capture = Some(Capture {
            destination,
            library_path: self.path.clone(),
            background,
            items,
            page_size: doc.page_dimensions(self.page),
        });
        self.message = "Saving selection PNG…".into();
        ctx.request_repaint();
    }

    pub(super) fn poll_selection_capture(&mut self, frame: &eframe::Frame) {
        let Some(capture) = self.pending_capture.take() else {
            return;
        };
        let pdf = match capture.background.as_ref().and_then(|bg| bg.pdf.as_ref()) {
            Some(pending) => match crate::pdf::poll(pending) {
                Some(Ok(image)) => Some(image),
                Some(Err(err)) => {
                    self.message = format!("Could not capture the PDF background. {err}");
                    return;
                }
                None => {
                    self.pending_capture = Some(capture);
                    return;
                }
            },
            None => None,
        };
        let result = frame
            .gl()
            .ok_or_else(|| io::Error::other("OpenGL unavailable").into())
            .and_then(|gl| capture.render(gl, pdf));
        self.message = match result {
            Ok(()) => format!("Saved PNG to {}", capture.destination.display()),
            Err(err) => format!("Could not save selection PNG. {err}"),
        };
    }

    pub(super) fn selection_asset_menu(&mut self, ui: &mut egui::Ui, index: usize) {
        crate::glass::section(ui, "Capture and reuse");
        for (label, paper) in [
            ("PNG with transparency", false),
            ("PNG with page background", true),
        ] {
            if Self::menu_action(
                ui,
                "Image",
                "",
                label,
                self.pending_capture
                    .as_ref()
                    .map(|_| "A PNG capture is in progress"),
                false,
            ) {
                self.save_selection_capture(ui.ctx(), index, paper);
                ui.close();
            }
        }
        let eligible = can_save(&self.selection_items(index));
        if eligible
            && Self::menu_action(ui, "Command", "clipboard", "Save as element", None, false)
            && let Some(items) = reusable_items(self.selection_items(index))
        {
            self.draft = format!("Element {}", self.state.saved_elements.len() + 1);
            self.dialog = Some(crate::Dialog::SaveElement(items));
            ui.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_fits_large_rotated_shapes_with_padding_at_a_bounded_resolution() {
        let shape = json!({"type":"shape", "kind":"rect", "x1":100., "y1":200.,
            "x2":12000., "y2":4000., "rotation":35., "size":24.});
        let items = [shape];
        let bounds = bounds(&items).unwrap();
        let (canvas, dimensions) = capture_geometry(&items).unwrap();
        assert_eq!(dimensions.into_iter().max(), Some(MAX_EDGE as u32));
        assert!(
            canvas
                .screen(bounds.left(), bounds.top())
                .to_vec2()
                .min_elem()
                > 0.
        );
        let end = canvas.screen(bounds.right(), bounds.bottom());
        assert!(end.x < dimensions[0] as f32 && end.y < dimensions[1] as f32);
    }

    #[test]
    fn selection_png_preserves_alpha_and_pixel_order() -> crate::model::Result<()> {
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("selection.png");
        let rgba = [0, 0, 0, 0, 240, 33, 10, 110, 4, 5, 6, 255, 7, 8, 9, 255];
        save_png(&file, [2, 2], &rgba)?;
        assert_eq!(image::open(file)?.into_rgba8().as_raw(), &rgba);
        Ok(())
    }

    #[test]
    fn saved_elements_survive_reload_and_keep_layer_order_and_independent_groups()
    -> crate::model::Result<()> {
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("state.json");
        let mut state = crate::model::State::seed()?;
        let source = vec![
            json!({"id":"line", "groupId":"source", "type":"stroke", "pts":[[10.,20.,0.5],[14.,24.,0.7]]}),
            json!({"id":"box", "groupId":"source", "type":"shape", "kind":"rect", "x1":20.,"y1":25.,"x2":60.,"y2":75.}),
        ];
        state.saved_elements.push(crate::model::SavedElement {
            id: "test".into(),
            name: "Reusable diagram".into(),
            items: reusable_items(source).unwrap(),
        });
        crate::model::save_json(&file, &state)?;
        let reopened = crate::model::State::load(&file)?;
        assert_eq!(reopened.saved_elements, state.saved_elements);
        let saved = &reopened.saved_elements[0].items;
        let first = instantiate(saved, vec2(100., 200.));
        let second = instantiate(saved, vec2(120., 220.));
        for copy in [&first, &second] {
            assert_eq!(copy[0]["type"], "stroke");
            assert_eq!(copy[1]["type"], "shape");
            assert_eq!(copy[0]["groupId"], copy[1]["groupId"]);
            assert_ne!(copy[0]["groupId"], "source");
            assert_ne!(copy[0]["id"], "line");
        }
        assert_ne!(first[0]["groupId"], second[0]["groupId"]);
        assert_ne!(first[0]["id"], second[0]["id"]);
        assert_eq!(bounds(&first).unwrap().min, egui::pos2(100., 200.));
        Ok(())
    }
}
