use crate::{
    canvas::{Canvas, color, num},
    native_text::NativeText,
    rich_text::{RichText, TextFormat},
};
use eframe::egui::{self, Color32, Pos2, Rect, TextureHandle, vec2};
use serde_json::Value;
use std::{cell::RefCell, collections::VecDeque, io};

const TILE: i32 = 2048;
const CACHE_PIXELS: usize = 16 * 1024 * 1024;
const CACHE_ENTRIES: usize = 256;
type TextTile<Key> = (Key, u32, [i32; 2], TextureHandle, [i32; 2]);

pub struct TextSession {
    pub document: String,
    pub page: String,
    pub before: crate::model::Page,
    pub original_index: Option<usize>,
    pub source: Value,
    native: NativeText,
    revision: u64,
    pub pending: bool,
    zoom: u32,
    anchor: Option<usize>,
    selection_anchor: Option<usize>,
    textures: Vec<TextTile<u64>>,
}

impl TextSession {
    pub fn new(
        document: String,
        before: crate::model::Page,
        original_index: Option<usize>,
        source: Value,
    ) -> io::Result<Self> {
        let mut native = NativeText::new(TILE, TILE)?;
        let rich = RichText::from_item(&source).native_line_endings();
        native.load(&rich)?;
        native.select(rich.len()..rich.len())?;
        native.show_selection(true);
        Ok(Self {
            document,
            page: before.id.clone(),
            before,
            original_index,
            source,
            native,
            revision: 0,
            pending: false,
            zoom: 0,
            anchor: None,
            selection_anchor: None,
            textures: Vec::new(),
        })
    }

    pub fn snapshot(&self) -> io::Result<Value> {
        self.native
            .snapshot(&self.source)
            .map(|rich| rich.to_item())
    }

    pub fn origin(&self, canvas: Canvas) -> Pos2 {
        origin(&self.source, canvas)
    }

    pub fn set_zoom(&mut self, scale: f32) -> io::Result<()> {
        let zoom = zoom_ratio(scale);
        if zoom != self.zoom {
            self.native.set_zoom(zoom, 1024)?;
            self.zoom = zoom;
        }
        Ok(())
    }

    fn update(&mut self, changed: bool) {
        self.revision = self.revision.wrapping_add(1);
        self.pending |= changed;
    }

    pub fn format(&self) -> TextFormat {
        self.native.selected_format()
    }

    pub fn apply_format(&mut self, color: Option<&str>, size: Option<f32>) -> io::Result<()> {
        let affects_text = !self.native.selection()?.is_empty();
        self.native.format_selection(color, size)?;
        self.update(affects_text);
        Ok(())
    }

    pub fn events(
        &mut self,
        ctx: &egui::Context,
        canvas: Canvas,
        clip: Rect,
        layer: egui::LayerId,
    ) -> io::Result<()> {
        use egui::{Event, Key, PointerButton};
        let origin = self.origin(canvas);
        let ppp = ctx.pixels_per_point();
        self.set_zoom(canvas.zoom * ppp)?;
        let scroll = offset(origin, clip, ppp);
        let native_scroll = self.native.scroll(scroll);
        let coordinates = |pos: Pos2| {
            let p = (pos - origin) * ppp;
            [
                p.x.round() as i32 - native_scroll[0],
                p.y.round() as i32 - native_scroll[1],
            ]
        };
        let [w, h] = self.native.measure()?;
        let hit = Rect::from_min_size(origin, vec2(w.max(24) as f32, h.max(26) as f32) / ppp)
            .intersect(clip);
        let (events, double_click) = ctx.input(|i| {
            (
                i.events.clone(),
                i.pointer.button_double_clicked(PointerButton::Primary),
            )
        });
        let double_release = double_click
            .then(|| {
                events.iter().rposition(|event| {
                    matches!(
                        event,
                        Event::PointerButton {
                            button: PointerButton::Primary,
                            pressed: false,
                            ..
                        }
                    )
                })
            })
            .flatten();
        for (event_index, event) in events.into_iter().enumerate() {
            match event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers,
                } if pressed
                    && hit.expand(3.).contains(pos)
                    && ctx.layer_id_at(pos) == Some(layer) =>
                {
                    if let Some(index) = self.native.hit(coordinates(pos)) {
                        let anchor = if modifiers.shift {
                            let selection = self.native.selection()?;
                            self.selection_anchor
                                .filter(|&anchor| {
                                    anchor == selection.start || anchor == selection.end
                                })
                                .unwrap_or(selection.start)
                        } else {
                            index
                        };
                        self.anchor = Some(anchor);
                        self.select_pointer(anchor, index)?;
                    }
                }
                Event::PointerMoved(pos) if self.anchor.is_some() => {
                    if let (Some(anchor), Some(index)) =
                        (self.anchor, self.native.hit(coordinates(pos)))
                    {
                        self.select_pointer(anchor, index)?;
                    }
                }
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers,
                } => {
                    if let (Some(anchor), Some(index)) =
                        (self.anchor.take(), self.native.hit(coordinates(pos)))
                    {
                        if double_release == Some(event_index)
                            && !modifiers.shift
                            && hit.contains(pos)
                        {
                            let word = self.native.word_at(index)?;
                            self.select_pointer(word.start, word.end)?;
                        } else {
                            self.select_pointer(anchor, index)?;
                        }
                    }
                }
                Event::PointerGone => self.anchor = None,
                Event::Text(text)
                | Event::Paste(text)
                | Event::Ime(egui::ImeEvent::Commit(text)) => {
                    if !text.is_empty() {
                        self.native
                            .insert_text(&text.replace("\r\n", "\n").replace('\r', "\n"))?;
                        self.selection_anchor = None;
                        self.update(true);
                    }
                }
                Event::Copy | Event::Cut => {
                    let selection = self.native.selection()?;
                    if !selection.is_empty() {
                        ctx.copy_text(
                            self.native
                                .text()
                                .chars()
                                .skip(selection.start)
                                .take(selection.len())
                                .collect(),
                        );
                        if event == Event::Cut {
                            self.native.insert_text("")?;
                            self.selection_anchor = None;
                            self.update(true);
                        }
                    }
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if modifiers.command {
                        match key {
                            Key::A => {
                                self.native.select(0..self.native.text().chars().count())?;
                                self.selection_anchor = Some(0);
                                self.update(false);
                                continue;
                            }
                            Key::Z | Key::Y => {
                                let changed = self.native.undo(modifiers.shift || key == Key::Y);
                                self.selection_anchor = None;
                                self.update(changed);
                                continue;
                            }
                            _ => {}
                        }
                    }
                    let virtual_key = match key {
                        Key::Backspace => 0x08,
                        Key::Enter if !modifiers.command => 0x0d,
                        Key::PageUp => 0x21,
                        Key::PageDown => 0x22,
                        Key::End => 0x23,
                        Key::Home => 0x24,
                        Key::ArrowLeft => 0x25,
                        Key::ArrowUp => 0x26,
                        Key::ArrowRight => 0x27,
                        Key::ArrowDown => 0x28,
                        Key::Delete => 0x2e,
                        _ => continue,
                    };
                    let editing = matches!(key, Key::Backspace | Key::Delete | Key::Enter);
                    let before = editing.then(|| self.native.text());
                    self.native.key(virtual_key);
                    if !modifiers.shift || editing {
                        self.selection_anchor = None;
                    }
                    self.update(before.is_some_and(|text| text != self.native.text()));
                }
                _ => {}
            }
        }
        self.native.show_selection(true);
        Ok(())
    }

    fn select_pointer(&mut self, anchor: usize, index: usize) -> io::Result<()> {
        self.native.select(anchor.min(index)..anchor.max(index))?;
        self.selection_anchor = Some(anchor);
        self.update(false);
        Ok(())
    }

    pub fn paint(&mut self, painter: &egui::Painter, canvas: Canvas) -> io::Result<()> {
        let ppp = painter.ctx().pixels_per_point();
        self.set_zoom(canvas.zoom * ppp)?;
        let origin = self.origin(canvas);
        let clip = painter.clip_rect();
        let extent = self.native.measure()?;
        let offsets = visible_tiles(origin, clip, ppp, extent);
        self.textures.retain(|(revision, zoom, tile, _, _)| {
            *revision == self.revision && *zoom == self.zoom && offsets.contains(tile)
        });
        for scroll in offsets {
            if !self
                .textures
                .iter()
                .any(|(_, _, tile, _, _)| *tile == scroll)
            {
                let (texture, size) = raster(&self.native, painter, scroll, extent)?;
                self.textures
                    .push((self.revision, self.zoom, scroll, texture, size));
            }
        }
        for (_, _, scroll, texture, size) in &self.textures {
            paint_tile(painter, origin, *scroll, *size, texture);
        }
        let native_scroll = self.native.scroll(offset(origin, clip, ppp));
        if let Ok(selection) = self.native.selection()
            && selection.is_empty()
            && let Some([x, y]) = self.native.position(selection.start)
        {
            let at =
                origin + vec2((x + native_scroll[0]) as f32, (y + native_scroll[1]) as f32) / ppp;
            let format = self.format();
            let cursor = Rect::from_min_size(at, vec2(1., format.size * canvas.zoom));
            painter.ctx().output_mut(|output| {
                output.ime = Some(egui::output::IMEOutput {
                    rect: painter.clip_rect(),
                    cursor_rect: cursor,
                });
            });
            painter.line_segment(
                [at, at + vec2(0., format.size * canvas.zoom)],
                egui::Stroke::new(1.3_f32, color(&format.color, Color32::BLACK)),
            );
        }
        Ok(())
    }
}

#[derive(Default)]
struct TextCache {
    native: Option<NativeText>,
    measures: VecDeque<(String, u32, [i32; 2])>,
    textures: VecDeque<TextTile<String>>,
    texture_pixels: usize,
    context: Option<egui::Context>,
}
thread_local! {
    static CACHE: RefCell<TextCache> = RefCell::new(TextCache::default());
}

fn origin(item: &Value, canvas: Canvas) -> Pos2 {
    canvas.screen(num(item, "x", 0.), num(item, "y", 0.))
}

fn content_key(item: &Value) -> String {
    serde_json::json!([
        item["text"],
        item["runs"],
        item["color"],
        item["size"],
        item["font"]
    ])
    .to_string()
}

fn zoom_ratio(scale: f32) -> u32 {
    (scale.clamp(0.025, 32.) * 1024.).round() as u32
}

fn offset(origin: Pos2, clip: Rect, ppp: f32) -> [i32; 2] {
    let delta = (clip.min - origin) * ppp;
    [delta.x, delta.y].map(|x| (x.max(0.) as i32 / TILE) * TILE)
}

fn visible_tiles(origin: Pos2, clip: Rect, ppp: f32, extent: [i32; 2]) -> Vec<[i32; 2]> {
    let [left, top] = offset(origin, clip, ppp);
    let end = (clip.max - origin) * ppp;
    let right = (end.x.ceil() as i32).min(extent[0].saturating_add(3));
    let bottom = (end.y.ceil() as i32).min(extent[1].saturating_add(3));
    let mut tiles = Vec::new();
    for y in (top..bottom).step_by(TILE as usize) {
        for x in (left..right).step_by(TILE as usize) {
            tiles.push([x, y]);
        }
    }
    tiles
}

fn pixels(size: [i32; 2]) -> usize {
    size[0] as usize * size[1] as usize
}

fn load<'a>(
    native: &'a mut Option<NativeText>,
    item: &Value,
    zoom: u32,
) -> io::Result<&'a NativeText> {
    if native.is_none() {
        *native = Some(NativeText::new(TILE, TILE)?);
    }
    let native = native
        .as_mut()
        .ok_or_else(|| io::Error::other("text renderer unavailable"))?;
    native.load(&RichText::from_item(item).native_line_endings())?;
    native.set_zoom(zoom, 1024)?;
    Ok(native)
}

impl TextCache {
    fn measure(&mut self, item: &Value, key: &str, zoom: u32) -> io::Result<[i32; 2]> {
        if let Some((_, _, size)) = self
            .measures
            .iter()
            .find(|(cached, z, _)| cached == key && *z == zoom)
        {
            return Ok(*size);
        }
        let size = load(&mut self.native, item, zoom)?.measure()?;
        if self.measures.len() >= CACHE_ENTRIES {
            self.measures.pop_front();
        }
        self.measures.push_back((key.to_owned(), zoom, size));
        Ok(size)
    }

    fn insert_texture(&mut self, tile: TextTile<String>) {
        self.texture_pixels += pixels(tile.4);
        self.textures.push_back(tile);
        while self.texture_pixels > CACHE_PIXELS || self.textures.len() > CACHE_ENTRIES {
            if let Some(oldest) = self.textures.pop_front() {
                self.texture_pixels -= pixels(oldest.4);
            }
        }
    }
}

pub fn bounds(item: &Value, canvas: Canvas) -> Option<Rect> {
    CACHE.with_borrow_mut(|cache| {
        let size = cache.measure(item, &content_key(item), 1024).ok()?;
        Some(Rect::from_min_size(
            origin(item, canvas),
            vec2(size[0].max(1) as f32, size[1].max(1) as f32) * canvas.zoom,
        ))
    })
}

pub fn paint(painter: &egui::Painter, item: &Value, canvas: Canvas) -> bool {
    CACHE.with_borrow_mut(|cache| {
        if cache.context.as_ref() != Some(painter.ctx()) {
            cache.context = Some(painter.ctx().clone());
            cache.textures.clear();
            cache.texture_pixels = 0;
        }
        let origin = origin(item, canvas);
        let ppp = painter.ctx().pixels_per_point();
        let zoom = zoom_ratio(canvas.zoom * ppp);
        let key = content_key(item);
        let Ok(extent) = cache.measure(item, &key, zoom) else {
            return false;
        };
        let offsets = visible_tiles(origin, painter.clip_rect(), ppp, extent);
        let mut loaded = false;
        for scroll in offsets {
            if let Some(at) = cache
                .textures
                .iter()
                .position(|(k, z, tile, _, _)| *k == key && *z == zoom && *tile == scroll)
                && let Some(tile) = cache.textures.remove(at)
            {
                paint_tile(painter, origin, scroll, tile.4, &tile.3);
                cache.textures.push_back(tile);
                continue;
            }
            if !loaded {
                if load(&mut cache.native, item, zoom).is_err() {
                    return false;
                }
                loaded = true;
            }
            let Some(native) = cache.native.as_ref() else {
                return false;
            };
            let Ok((texture, size)) = raster(native, painter, scroll, extent) else {
                return false;
            };
            paint_tile(painter, origin, scroll, size, &texture);
            cache.insert_texture((key.clone(), zoom, scroll, texture, size));
        }
        true
    })
}

fn raster(
    native: &NativeText,
    painter: &egui::Painter,
    scroll: [i32; 2],
    extent: [i32; 2],
) -> io::Result<(TextureHandle, [i32; 2])> {
    let size = [0, 1].map(|axis| (extent[axis].saturating_add(3) - scroll[axis]).min(TILE));
    let native_scroll = native.scroll(scroll);
    let crop = [0, 1].map(|axis| scroll[axis] - native_scroll[axis]);
    let bitmap = native.render_transparent_at(size[0] as u32, size[1] as u32, crop)?;
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [bitmap.width as usize, bitmap.height as usize],
        &bitmap.rgba,
    );
    Ok((
        painter
            .ctx()
            .load_texture("native-text", image, egui::TextureOptions::LINEAR),
        size,
    ))
}

fn paint_tile(
    painter: &egui::Painter,
    origin: Pos2,
    scroll: [i32; 2],
    size: [i32; 2],
    texture: &TextureHandle,
) {
    let ppp = painter.ctx().pixels_per_point();
    let start = origin + vec2(scroll[0] as f32, scroll[1] as f32) / ppp;
    let rect = Rect::from_min_size(start, vec2(size[0] as f32, size[1] as f32) / ppp);
    painter.image(
        texture.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)),
        Color32::WHITE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton};
    use serde_json::json;

    fn test_canvas(width: f32) -> Canvas {
        Canvas {
            rect: Rect::from_min_size(Pos2::ZERO, vec2(width, 800.)),
            zoom: 1.,
        }
    }

    #[test]
    fn backward_pointer_selection_retains_fixed_end_for_shift_click() -> crate::model::Result<()> {
        let _guard = crate::native_text::NATIVE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let canvas = test_canvas(600.);
        let page = crate::model::State::seed()?.docs.remove(0).pages.remove(0);
        let mut session = TextSession::new(
            "doc".into(),
            page,
            None,
            json!({"text":"hello world","x":12,"y":12,"size":28}),
        )?;
        session.set_zoom(1.)?;
        let pos = |n| {
            let [x, y] = session.native.position(n).unwrap();
            egui::pos2(x as f32 + 12., y as f32 + 20.)
        };
        let (low, high, beyond) = (pos(2), pos(7), pos(10));
        let button = |pos, pressed, modifiers| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        };
        let mut send = |events, time| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(canvas.rect),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        session
                            .events(ctx, canvas, canvas.rect, ui.layer_id())
                            .unwrap();
                    });
                },
            );
            session.native.selection().unwrap()
        };
        let none = Modifiers::NONE;
        assert_eq!(
            send(
                vec![
                    Event::PointerMoved(high),
                    button(high, true, none),
                    Event::PointerMoved(low),
                    button(low, false, none)
                ],
                1.
            ),
            2..7
        );
        assert_eq!(
            send(
                vec![
                    Event::PointerMoved(beyond),
                    button(beyond, true, Modifiers::SHIFT),
                    button(beyond, false, Modifiers::SHIFT)
                ],
                2.
            ),
            7..10
        );
        Ok(())
    }

    #[test]
    fn double_click_selects_a_logical_arabic_word_with_combining_marks() -> crate::model::Result<()>
    {
        let _guard = crate::native_text::NATIVE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let canvas = test_canvas(600.);
        let page = crate::model::State::seed()?.docs.remove(0).pages.remove(0);
        let mut session = TextSession::new(
            "doc".into(),
            page,
            None,
            json!({"text":"abc سَلَام 123","x":12,"y":12,"size":28}),
        )?;
        session.set_zoom(1.)?;
        let [x, y] = session.native.position(8).unwrap();
        let [next, _] = session.native.position(9).unwrap();
        let pos = egui::pos2((x + next) as f32 / 2. + 12., y as f32 + 20.);
        for time in [1., 1.15] {
            let events = vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ];
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(canvas.rect),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        session
                            .events(ctx, canvas, canvas.rect, ui.layer_id())
                            .unwrap();
                    });
                },
            );
        }
        assert_eq!(session.native.selection()?, 4..10);
        Ok(())
    }

    #[test]
    fn thirty_three_visible_text_items_upload_once_across_sixty_frames() {
        let _guard = crate::native_text::NATIVE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let canvas = test_canvas(700.);
        let items = (0..33)
            .map(|n| json!({"text":format!("عنصر {n}"),"size":18,"x":40,"y":n*21}))
            .collect::<Vec<_>>();
        for frame in 0..60 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(canvas.rect),
                    ..Default::default()
                },
                |ctx| {
                    let painter = ctx
                        .layer_painter(egui::LayerId::background())
                        .with_clip_rect(canvas.rect);
                    for item in &items {
                        assert!(paint(&painter, item, canvas));
                    }
                },
            );
            let uploads = output
                .textures_delta
                .set
                .iter()
                .filter(|(id, _)| *id != egui::TextureId::default())
                .count();
            assert_eq!(uploads, if frame == 0 { 33 } else { 0 }, "frame {frame}");
        }
    }

    #[test]
    fn wide_line_raster_contains_ink_beyond_first_tile() {
        let _guard = crate::native_text::NATIVE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let canvas = test_canvas(4300.);
        let item = json!({"text":"abc 123 سلام ".repeat(42),"size":26});
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(canvas.rect),
                ..Default::default()
            },
            |ctx| {
                let painter = ctx
                    .layer_painter(egui::LayerId::background())
                    .with_clip_rect(canvas.rect);
                assert!(paint(&painter, &item, canvas));
            },
        );
        let uploads = output
            .textures_delta
            .set
            .iter()
            .filter(|(id, _)| *id != egui::TextureId::default())
            .collect::<Vec<_>>();
        assert!(uploads.len() >= 2);
        for (_, delta) in uploads {
            let egui::ImageData::Color(image) = &delta.image;
            assert!(image.pixels.iter().any(|pixel| pixel.a() > 0));
        }
    }
}
