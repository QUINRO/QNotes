#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod canvas;
mod connector;
mod design;
mod edit_geometry;
mod glass;
mod handwriting_layout;
mod images;
mod ink;
mod item_delta;
mod laser;
mod model;
#[cfg(windows)]
mod native_text;
mod page_pull;
mod page_view;
mod pdf;
mod pen;
mod qnt;
mod recognition;
mod rich_text;
mod selection_assets;
mod sheets;
#[cfg(windows)]
mod text_editor;
mod tool_icons;
mod word_split;

use canvas::{Canvas, TEMPLATES, color, interpolate, num, point, pressure};
use eframe::egui::{self, Color32, Rect, TextureHandle, vec2};
use model::{Document, Page, State, id, now};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf};
use tool_icons::{tool_choices, tool_popup_geometry, tool_tint, variant_tile};

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    if first.as_deref() == Some(std::ffi::OsStr::new("--qnotes-render-pdf")) {
        if let Err(err) = pdf::worker_main(args) {
            eprintln!("{err}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let path = first
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map(|root| PathBuf::from(root).join("QNotesNative").join("state.json"))
        })
        .unwrap_or_else(|| PathBuf::from("qnotes-state.json"));
    let pen = pen::Input::default();
    #[cfg(windows)]
    let hook = pen.clone();
    eframe::run_native(
        "QNotes · Surface Pen Studio",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([1440., 900.])
                .with_min_inner_size([800., 600.]),
            #[cfg(windows)]
            event_loop_builder: Some(Box::new(move |builder| hook.hook(builder))),
            ..Default::default()
        },
        Box::new(move |cc| {
            pen.set_context(cc.egui_ctx.clone());
            let mut studio = Studio::new(&cc.egui_ctx, path)?;
            studio.pen = pen;
            Ok(Box::new(studio))
        }),
    )
}

#[derive(Default)]
struct History {
    undo: Vec<Revision>,
    redo: Vec<Revision>,
}

enum Revision {
    Page {
        index: usize,
        page: Page,
    },
    /// Only the items of one page that an edit changed.
    Items {
        index: usize,
        delta: item_delta::ItemsDelta,
    },
    Layout {
        pages: Vec<Page>,
        bookmarks: Value,
        focus: usize,
    },
}

/// Recognized handwriting for one page: page id, ink signature, text.
type SearchPage = (String, u64, String);

/// A straight-edge guide laid over the page, in page coordinates.
#[derive(Clone, Copy)]
struct Ruler {
    center: [f32; 2],
    angle: f32,
}

const RULER_HALF: f32 = 34.;

fn ruler_axes(ruler: &Ruler) -> (egui::Vec2, egui::Vec2) {
    let (sin, cos) = ruler.angle.to_radians().sin_cos();
    (vec2(cos, sin), vec2(-sin, cos))
}

fn ruler_contains(ruler: &Ruler, canvas: Canvas, pos: egui::Pos2) -> bool {
    let (along, across) = ruler_axes(ruler);
    let v = pos - canvas.screen(ruler.center[0], ruler.center[1]);
    v.dot(across).abs() <= RULER_HALF && v.dot(along).abs() <= 4000.
}

/// The last closed pen loop, which a long press can turn into a selection.
struct LassoCandidate {
    doc: usize,
    page: usize,
    id: String,
    path: Vec<[f32; 3]>,
    at: std::time::Instant,
}

/// A smooth dashed outline for a lasso selection, valid while the selection is unchanged.
struct SelectionOutline {
    doc: usize,
    page: usize,
    selected: Vec<usize>,
    points: Vec<[f32; 2]>,
}

#[derive(Clone, Copy)]
enum PageAction {
    Above,
    Below,
    Duplicate,
    Delete,
    Earlier,
    Later,
    Clear,
    End,
}

enum Dialog {
    OutlineEntry(usize),
    EditField {
        slot: usize,
        field: &'static str,
    },
    Notebook,
    RenameNotebook(usize),
    EditCover(usize),
    SaveElement(Vec<Value>),
    SavedElements(usize),
    Folder,
    Page,
    Text {
        position: [f32; 2],
        existing: Option<usize>,
    },
    Settings,
    Recognition(RecognitionJob),
    HandwritingLayout(HandwritingLayoutJob),
    ToolbarCustomize,
}

struct RecognitionJob {
    page_id: String,
    ink_ids: Vec<String>,
    origin: [f32; 2],
    pending: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    error: Option<String>,
}

struct HandwritingLayoutJob {
    notebook: usize,
    page_id: String,
    paper: Color32,
    slots: Vec<usize>,
    /// Selected items that are not editable handwriting and stay untouched.
    skipped: usize,
    original: Vec<Value>,
    preview: Vec<Value>,
    analysis: Result<handwriting_layout::Layout, &'static str>,
    options: handwriting_layout::Options,
    words: Option<std::sync::mpsc::Receiver<Result<Vec<Vec<usize>>, String>>>,
    /// When the job began, so a stuck recognizer cannot hold Beautify forever.
    started: std::time::Instant,
}

impl HandwritingLayoutJob {
    /// Takes the recognizer's word groups once they arrive. They are trusted only
    /// when they separate words the gaps could not.
    fn poll_words(&mut self) {
        if self.words.is_some() && self.started.elapsed() > std::time::Duration::from_secs(8) {
            // The recognizer is taking too long: carry on with the geometry alone.
            self.words = None;
            return;
        }
        let Some(result) = self.words.as_ref().and_then(pdf::poll) else {
            return;
        };
        self.words = None;
        if let (Ok(groups), Ok(current)) = (result, &self.analysis)
            && let Ok(split) =
                handwriting_layout::Layout::analyze_with_words(&self.original, Some(&groups))
            && split.word_count() > current.word_count()
        {
            self.preview = split.preview(&self.original, self.options);
            self.analysis = Ok(split);
        }
    }

    fn available(&self) -> bool {
        self.preview != self.original
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TransformContact {
    Pen,
    Finger(egui::TouchId),
    Mouse,
}

#[derive(Clone, Copy)]
enum TransformHandle {
    Scale(usize),
    /// Middle of an edge: 0 top, 1 right, 2 bottom, 3 left.
    Edge(usize),
    Rotate,
}

#[derive(Clone, Copy)]
enum SelectionChange {
    Move(egui::Vec2),
    Scale { factors: egui::Vec2, angle: f32 },
    Rotate(f32),
}

impl SelectionChange {
    fn changed(self, zoom: f32) -> bool {
        match self {
            Self::Move(shift) => shift.length() * zoom > 3.,
            Self::Scale { factors, .. } => {
                (factors.x - 1.).abs().max((factors.y - 1.).abs()) > 0.005
            }
            Self::Rotate(delta) => delta.abs() > 0.5,
        }
    }

    fn apply(self, item: &mut Value, canvas: Canvas, origin: [f32; 2], group: bool) {
        if item["locked"] == true {
            return;
        }
        match self {
            Self::Move(shift) => translate(item, shift.x, shift.y),
            Self::Scale { factors, angle } => {
                resize_item_axes(item, canvas, origin, factors, angle)
            }
            Self::Rotate(delta) => {
                if group
                    && item["type"] != "stroke"
                    && let Some(bounds) = canvas.bounds(item)
                {
                    let pivot = canvas.screen(origin[0], origin[1]);
                    let center = bounds.center();
                    let shift =
                        (edit_geometry::rotate(center, pivot, delta) - center) / canvas.zoom;
                    translate(item, shift.x, shift.y);
                }
                rotate_item(item, origin, num(item, "rotation", 0.), delta);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Resize {
    doc: usize,
    page: usize,
    origin: [f32; 2],
    handle: [f32; 2],
    starting_angle: f32,
    scale_angle: f32,
    scale_mask: egui::Vec2,
    snap: Option<f32>,
    contact: TransformContact,
    grab_offset: egui::Vec2,
    change: SelectionChange,
}

#[derive(Clone, Copy)]
struct TouchView {
    page: (usize, usize),
    rect: Rect,
    viewport: Rect,
    offset: egui::Vec2,
    zoom: f32,
}

struct FingerDrag {
    id: egui::TouchId,
    start: egui::Pos2,
    last: egui::Pos2,
    moving: bool,
    waiting_blank: bool,
}

const BLANK_TAP_DISTANCE: f32 = 5.;
/// Height of one row of top capsules; the tools capsule takes a second row when the first is full.
const TOP_ROW: f32 = 60.;
/// Width the full tools capsule needs; narrower rows wrap or drop the optional tools.
const TOOLS_FULL_WIDTH: f32 = 540.;
/// Seconds without scrolling or pointing at it before the bottom bar fades out.
const NAV_IDLE_SECONDS: f64 = 3.;

#[derive(Default)]
struct SelectionActions {
    selected: Vec<usize>,
    editable: Vec<usize>,
    locked: bool,
    grouped: bool,
    ink: Vec<usize>,
    front: bool,
    back: bool,
}

impl SelectionActions {
    fn allows(&self, action: &str) -> bool {
        match action {
            "front" => self.front,
            "back" => self.back,
            "group" => self.editable.len() >= 2,
            "ungroup" => self.grouped,
            "unlock" => self.locked,
            action if action.starts_with("align-") => self.editable.len() >= 2,
            action if action.starts_with("distribute-") => self.editable.len() >= 3,
            action if action.starts_with("flip-") => !self.editable.is_empty(),
            "lock" | "delete" | "cut" => !self.editable.is_empty(),
            "copy" | "duplicate" => !self.selected.is_empty(),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct PenFavorite {
    tool: String,
    color: String,
    size: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stroke_style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opacity: Option<f64>,
}

impl PenFavorite {
    fn is_valid(&self) -> bool {
        tool_choices("Pen")
            .iter()
            .any(|&(tool, _)| tool == self.tool)
            && self.color.len() == 7
            && self.color.starts_with('#')
            && self.color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
            && self.size.is_finite()
            && (0.5..=64.).contains(&self.size)
            && self
                .stroke_style
                .as_deref()
                .is_none_or(|style| matches!(style, "solid" | "dashed" | "dotted"))
            && self
                .opacity
                .is_none_or(|value| value.is_finite() && (0.0..=1.0).contains(&value))
    }
}

struct Studio {
    state: State,
    path: PathBuf,
    read_only: bool,
    backup_pending: bool,
    save_generation: u64,
    save_queued: Option<u64>,
    last_restore_point: std::time::Instant,
    dirty: bool,
    confirm_close: bool,
    close_after_save: bool,
    message: String,
    active: Option<usize>,
    open_tabs: Vec<usize>,
    reveal_tab: bool,
    tab_zoom: HashMap<usize, f32>,
    page: usize,
    folder: Option<String>,
    filter: String,
    query: String,
    list: bool,
    tool: String,
    zoom: f32,
    history: HashMap<String, History>,
    textures: HashMap<String, (std::time::Instant, Option<TextureHandle>)>,
    /// When unused picture textures were last released.
    textures_swept: f64,
    saver: model::Saver,
    // Dropped after the saver has finished publishing its snapshots.
    library_lock: Option<std::fs::File>,
    points: Vec<[f32; 3]>,
    pen: pen::Input,
    pdf: pdf::Pdf,
    pdf_import_origin: Option<usize>,
    pdf_ready: Option<String>,
    pen_tool: Option<String>,
    pen_hold_motion: edit_geometry::HoldMotion,
    held_pen_shape: Option<edit_geometry::HeldShape>,
    pen_blank_start: Vec<pen::Sample>,
    mouse_blank_start: Option<egui::Pos2>,
    dismiss_pen_contact: bool,
    dismiss_mouse_contact: bool,
    dismiss_touch_contact: Option<egui::TouchId>,
    selection_popup_id: Option<egui::Id>,
    /// The selection whose resize and rotate frame is shown; shown on request only.
    transform_for: Option<Vec<usize>>,
    /// Tilt of the frame of a rotated multi-selection, in degrees, for that selection.
    frame_angle: Option<(Vec<usize>, f32)>,
    /// One-click Beautify waiting for the recognizer's word groups.
    beautify: Option<HandwritingLayoutJob>,
    laser: laser::LaserSession,
    laser_time: f64,
    selected: Vec<usize>,
    resize: Option<Resize>,
    clipboard: Vec<Value>,
    #[cfg(test)]
    clipboard_image_sample: Option<arboard::ImageData<'static>>,
    /// The text the last copy inside QNotes put on the system clipboard.
    clipboard_text: String,
    pending_capture: Option<selection_assets::Capture>,
    dialog: Option<Dialog>,
    #[cfg(windows)]
    text_session: Option<text_editor::TextSession>,
    draft: String,
    notebook_default_title: Option<String>,
    cover_draft: (model::CoverStyle, Option<String>),
    template_group: usize,
    template: String,
    paper: String,
    presentation: bool,
    writing: bool,
    overlays: Vec<Rect>,
    tool_popup: Option<&'static str>,
    rail_details: bool,
    eraser_return: Option<String>,
    tools_wrapped: bool,
    snap_shapes: bool,
    ruler: Option<Ruler>,
    ruler_drag: Option<(u8, egui::Pos2)>,
    ruler_snap: Option<f32>,
    page_panel_tab: u8,
    search_open: bool,
    search_query: String,
    search_ink: std::collections::HashMap<String, (u64, String)>,
    search_job: Option<std::sync::mpsc::Receiver<Result<Vec<SearchPage>, String>>>,
    /// When the open search panel last looked for changed handwriting.
    search_checked: f64,
    link_badges: Vec<(Rect, String)>,
    pending_link: Option<String>,
    link_contact: bool,
    lasso_candidate: Option<LassoCandidate>,
    circle_press: Option<(std::time::Instant, egui::Pos2)>,
    gesture_return: Option<String>,
    selection_outline: Option<SelectionOutline>,
    top_bar: Rect,
    nav_last_active: f64,
    nav_seen_view: Option<(usize, egui::Vec2)>,
    nav_rect: Rect,
    rail_color_edit: Option<(usize, Rect)>,
    rail_color_popup: Rect,
    /// The open Stroke Settings panel: the quick size slot and its button.
    rail_stroke_edit: Option<(usize, Rect)>,
    rail_stroke_popup: Rect,
    /// A thickness drag changed settings in memory; save once the pen is released.
    rail_stroke_dirty: bool,
    header_right: f32,
    pending_zoom: Option<(f32, bool)>,
    rail_details_rects: Vec<Rect>,
    armed_tool_group: Option<&'static str>,
    last_pen: String,
    last_selection: String,
    touch_view: Option<TouchView>,
    finger: Option<FingerDrag>,
    pen_pan_last: Option<egui::Pos2>,
    page_pull: page_pull::PagePull,
    scroll_bottom: f32,
    scroll_to_page: bool,
    study: bool,
    deck: usize,
    flipped: bool,
}

impl Studio {
    fn new(ctx: &egui::Context, path: PathBuf) -> model::Result<Self> {
        let (path, ownership) = match model::library_path(&path) {
            Ok(path) => {
                let ownership = model::lock_library(&path);
                (path, ownership)
            }
            Err(err) => (path, Err(err)),
        };
        let backup_path = path.with_extension("json.bak");
        let (mut state, mut read_only, mut backup_pending, mut message) = match State::load(&path) {
            Ok(state) => {
                if state.dropped == 0 || ownership.is_err() {
                    (state, false, true, String::new())
                } else {
                    match model::preserve_damaged(&path) {
                        Ok(kept) => {
                            let message = format!(
                                "{} damaged item(s) could not be read and were skipped. The original file is kept at {}.",
                                state.dropped,
                                kept.display()
                            );
                            (state, false, true, message)
                        }
                        Err(err) => {
                            let message = format!(
                                "Could not preserve the damaged original {}: {err}. Saving is disabled.",
                                path.display()
                            );
                            (state, true, false, message)
                        }
                    }
                }
            }
            Err(err)
                if err
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                (State::seed()?, false, false, String::new())
            }
            Err(err) => {
                let mut message = format!(
                    "Could not load {}. Saving is disabled for this session. {err}",
                    path.display()
                );
                let state = match State::load(&backup_path) {
                    Ok(backup) => {
                        message
                            .push_str(&format!(" Opened recovery copy {}.", backup_path.display()));
                        backup
                    }
                    Err(_) => State::seed()?,
                };
                (state, true, false, message)
            }
        };
        let library_lock = match ownership {
            Ok(lock) => Some(lock),
            Err(err) => {
                if !message.is_empty() {
                    message.push(' ');
                }
                message.push_str(&format!(
                    "Could not open {} for writing. {err}",
                    path.display()
                ));
                read_only = true;
                backup_pending = false;
                None
            }
        };
        let migrated: usize = if read_only {
            0
        } else {
            state
                .docs
                .iter_mut()
                .map(|doc| images::externalize_document(doc, &path))
                .sum::<usize>()
                + images::externalize_elements(&mut state, &path)
        };
        if let Some(config) = state.tools.get_mut("laser")
            && config["mode"] == "line"
        {
            config["mode"] = json!("dot");
        }
        design::start(ctx, &state.settings);
        if !state.tools.contains_key("sticky") {
            state.tools.insert(
                "sticky".into(),
                json!({"color":"#fde68a","size":16,"opacity":1}),
            );
        }
        let list = state.settings["defaultView"] == "list";
        let last_pen = state
            .settings
            .get("lastPen")
            .and_then(Value::as_str)
            .filter(|tool| {
                matches!(
                    *tool,
                    "ballpoint"
                        | "fountain"
                        | "brush"
                        | "pencil"
                        | "monoline"
                        | "highlighter"
                        | "pixel"
                )
            })
            .unwrap_or("ballpoint")
            .to_owned();
        let last_selection = if state.settings.get("lastSelection").and_then(Value::as_str)
            == Some("rectangle-selection")
        {
            "rectangle-selection"
        } else {
            "lasso"
        };
        let mut studio = Self {
            state,
            path,
            read_only,
            backup_pending,
            save_generation: 0,
            save_queued: None,
            last_restore_point: std::time::Instant::now(),
            dirty: false,
            confirm_close: false,
            close_after_save: false,
            message,
            active: None,
            open_tabs: Vec::new(),
            reveal_tab: true,
            tab_zoom: HashMap::new(),
            page: 0,
            folder: None,
            filter: "All Documents".into(),
            query: String::new(),
            list,
            tool: last_pen.clone(),
            zoom: 1.21,
            history: HashMap::new(),
            textures: HashMap::new(),
            textures_swept: 0.,
            saver: model::Saver::new(ctx),
            library_lock,
            points: vec![],
            pen: pen::Input::default(),
            pdf: pdf::Pdf::default(),
            pdf_import_origin: None,
            pdf_ready: None,
            pen_tool: None,
            pen_hold_motion: edit_geometry::HoldMotion::default(),
            held_pen_shape: None,
            pen_blank_start: Vec::new(),
            mouse_blank_start: None,
            dismiss_pen_contact: false,
            dismiss_mouse_contact: false,
            dismiss_touch_contact: None,
            selection_popup_id: None,
            transform_for: None,
            frame_angle: None,
            beautify: None,
            laser: laser::LaserSession::default(),
            laser_time: 0.,
            selected: vec![],
            resize: None,
            clipboard: vec![],
            #[cfg(test)]
            clipboard_image_sample: None,
            clipboard_text: String::new(),
            pending_capture: None,
            dialog: None,
            #[cfg(windows)]
            text_session: None,
            draft: String::new(),
            notebook_default_title: None,
            cover_draft: Default::default(),
            template_group: 0,
            template: "ruled".into(),
            paper: "#ffffff".into(),
            presentation: false,
            writing: false,
            overlays: Vec::new(),
            tool_popup: None,
            rail_details: false,
            eraser_return: None,
            tools_wrapped: false,
            snap_shapes: true,
            ruler: None,
            ruler_drag: None,
            ruler_snap: None,
            page_panel_tab: 0,
            search_open: false,
            search_query: String::new(),
            search_ink: std::collections::HashMap::new(),
            search_job: None,
            search_checked: 0.,
            link_badges: Vec::new(),
            pending_link: None,
            link_contact: false,
            lasso_candidate: None,
            circle_press: None,
            gesture_return: None,
            selection_outline: None,
            top_bar: Rect::NOTHING,
            nav_last_active: 0.,
            nav_seen_view: None,
            nav_rect: Rect::NOTHING,
            rail_color_edit: None,
            rail_color_popup: Rect::NOTHING,
            rail_stroke_edit: None,
            rail_stroke_popup: Rect::NOTHING,
            rail_stroke_dirty: false,
            header_right: 0.,
            pending_zoom: None,
            rail_details_rects: Vec::new(),
            armed_tool_group: None,
            last_pen,
            last_selection: last_selection.into(),
            touch_view: None,
            finger: None,
            pen_pan_last: None,
            page_pull: page_pull::PagePull::default(),
            scroll_bottom: 0.,
            scroll_to_page: true,
            study: false,
            deck: 0,
            flipped: false,
        };
        if migrated > 0 {
            // Old pictures moved out of the notebook file: write the smaller notebook now.
            studio.save(true);
        }
        Ok(studio)
    }

    fn save(&mut self, force: bool) {
        self.queue_save(force);
        #[cfg(test)]
        while self.save_queued == Some(self.save_generation) {
            match self.saver.receive() {
                Ok(completion) => self.complete_save(completion),
                Err(err) => {
                    self.message =
                        format!("Save still unconfirmed for {}. {err}", self.path.display());
                    break;
                }
            }
        }
    }

    fn queue_save(&mut self, force: bool) {
        self.save_generation += 1;
        self.dirty = true;
        if self.read_only || (!force && self.state.settings["autosave"] == false) {
            return;
        }
        if self.backup_pending {
            let backup = State::load(&self.path).and_then(|previous| {
                model::save_json(&self.path.with_extension("json.bak"), &previous)
            });
            if let Err(err) = backup {
                self.message = format!(
                    "Save paused because the previous session could not be backed up. {err}"
                );
                return;
            }
            self.backup_pending = false;
        }
        // Rolling restore point: every ten minutes of editing keeps the file as it was.
        if self.last_restore_point.elapsed() >= std::time::Duration::from_secs(600) {
            self.last_restore_point = std::time::Instant::now();
            if self.path.is_file()
                && let Err(err) = std::fs::copy(&self.path, self.path.with_extension("json.recent"))
            {
                self.message = format!("Could not update the recent restore point. {err}");
            }
        }
        let result: model::Result<()> = serde_json::to_vec(&self.state)
            .map_err(Into::into)
            .and_then(|bytes| {
                self.saver
                    .write(&self.path, bytes, self.save_generation)
                    .map_err(Into::into)
            });
        if let Err(err) = result {
            self.message = format!("Save failed for {}. {err}", self.path.display());
        } else {
            self.save_queued = Some(self.save_generation);
        }
    }

    fn settle_saves(&mut self) {
        loop {
            match self.saver.poll() {
                Ok(completion) => self.complete_save(completion),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if self.save_queued.take().is_some() {
                        self.message = format!(
                            "Save failed for {}. The save thread stopped.",
                            self.path.display()
                        );
                    }
                    break;
                }
            }
        }
    }

    fn complete_save(&mut self, completion: model::SaveCompletion) {
        if self.save_queued != Some(completion.generation) {
            return;
        }
        self.save_queued = None;
        if let Err(err) = completion.result {
            self.message = format!("Save failed for {}. {err}", self.path.display());
        } else if completion.generation == self.save_generation {
            self.dirty = false;
            if self.message.starts_with("Save failed") || self.message.starts_with("Save paused") {
                self.message.clear();
            }
        }
    }

    /// Frees the graphics memory of pictures that no page refers to any more.
    fn sweep_textures(&mut self, now: f64) {
        if now - self.textures_swept < 10. {
            return;
        }
        self.textures_swept = now;
        let used: std::collections::HashSet<&str> = self
            .state
            .docs
            .iter()
            .flat_map(|doc| &doc.pages)
            .flat_map(|page| &page.items)
            .filter(|item| item["type"] == "image")
            .filter_map(image_texture_key)
            .collect();
        self.textures.retain(|key, _| used.contains(key.as_str()));
    }

    fn intercept_close_request(&mut self, ctx: &egui::Context) {
        if (self.dirty || self.editing_text()) && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.confirm_close {
                self.close_after_save =
                    !self.editing_text() && self.save_queued == Some(self.save_generation);
            }
            self.confirm_close = true;
        }
    }

    fn finish_saved_close(&mut self, ctx: &egui::Context) -> bool {
        if !self.close_after_save || self.save_queued.is_some() {
            return false;
        }
        self.close_after_save = false;
        if self.dirty || self.editing_text() {
            return false;
        }
        self.confirm_close = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        true
    }

    fn save_and_close(&mut self) {
        self.finish_text(false);
        if self.editing_text() {
            return;
        }
        self.queue_save(true);
        self.close_after_save = self.save_queued == Some(self.save_generation);
    }

    fn discard_close(&mut self, ctx: &egui::Context) {
        if self.save_queued.is_some() {
            return;
        }
        #[cfg(windows)]
        {
            self.text_session = None;
        }
        self.dirty = false;
        self.confirm_close = false;
        self.close_after_save = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn save_recovery_copy(&mut self, parent: &std::path::Path) -> model::Result<()> {
        self.settle_saves();
        if self.save_queued.is_some() {
            return Err(std::io::Error::other("Wait until the current save finishes.").into());
        }
        let directory = tempfile::Builder::new()
            .prefix("QNotes-Recovered-")
            .tempdir_in(parent)?;
        let path = model::library_path(&directory.path().join("state.json"))?;
        let lock = model::lock_library(&path)?;
        let missing = pdf::copy_recovery_assets(&self.path, &path, &self.state)?;
        model::save_json(&path, &self.state)?;
        let _directory = directory.keep();
        self.path = path;
        self.library_lock = Some(lock);
        self.textures.clear();
        self.read_only = false;
        self.backup_pending = true;
        self.dirty = false;
        self.message = if missing.is_empty() {
            format!("Recovery copy saved to {}", self.path.display())
        } else {
            format!(
                "Recovery copy saved to {}, but {} picture file(s) were missing and could not be copied.",
                self.path.display(),
                missing.len()
            )
        };
        Ok(())
    }

    fn editing_text(&self) -> bool {
        #[cfg(windows)]
        {
            self.text_session.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    #[cfg(windows)]
    fn text_location(&self, session: &text_editor::TextSession) -> Option<(usize, usize)> {
        let document = self
            .state
            .docs
            .iter()
            .position(|doc| doc.id == session.document)?;
        let page = self.state.docs[document]
            .pages
            .iter()
            .position(|page| page.id == session.page)?;
        Some((document, page))
    }

    #[cfg(windows)]
    fn flush_text(&mut self, session: &mut text_editor::TextSession) -> std::io::Result<()> {
        if !session.pending {
            return Ok(());
        }
        let item = session.snapshot()?;
        let Some((doc, page)) = self.text_location(session) else {
            return Err(std::io::Error::other(
                "The text page is no longer available",
            ));
        };
        let document = &mut self.state.docs[doc];
        let items = &mut document.pages[page].items;
        let item_id = session.source["id"].as_str();
        let current = item_id
            .and_then(|id| items.iter().position(|item| item["id"] == id))
            .or(session.original_index.filter(|_| item_id.is_none()));
        let empty = item["text"].as_str().is_none_or(str::is_empty);
        let changed = match current {
            Some(current) if session.original_index.is_none() && empty => {
                items.remove(current);
                true
            }
            Some(current) if items[current] != item => {
                items[current] = item;
                true
            }
            None if session.original_index.is_none() && !empty => {
                items.push(item);
                true
            }
            _ => false,
        };
        session.pending = false;
        if changed {
            document.extra.insert("modified".into(), json!(now()));
            self.save(false);
        }
        Ok(())
    }

    fn finish_text(&mut self, _cancel: bool) {
        #[cfg(windows)]
        if let Some(mut session) = self.text_session.take() {
            if !_cancel && let Err(err) = self.flush_text(&mut session) {
                self.message = format!("Text could not be saved. {err}");
                self.text_session = Some(session);
                return;
            }
            if let Some((doc, page)) = self.text_location(&session) {
                let current = &mut self.state.docs[doc].pages[page];
                if current.items != session.before.items {
                    if _cancel {
                        if let Some(original) = session.original_index {
                            if let Some(item) = current.items.get_mut(original) {
                                *item = session.source;
                            }
                        } else {
                            current
                                .items
                                .retain(|item| item["id"] != session.source["id"]);
                        }
                        self.save(false);
                    } else {
                        self.record(
                            doc,
                            Revision::Page {
                                index: page,
                                page: session.before,
                            },
                        );
                    }
                }
            }
        }
    }

    #[cfg(windows)]
    fn text_format_strip(&mut self, ctx: &egui::Context, viewport: Rect, navigator: Rect) {
        use egui::{Key, Modifiers};
        let Some(mut session) = self.text_session.take() else {
            return;
        };
        let format = session.format();
        let mut text_color = color(&format.color, Color32::BLACK);
        let mut size = None;
        let mut picked = None;
        let mut done = false;
        let mut cancel = false;
        let safe = viewport.shrink(12.);
        let fallback = egui::pos2(safe.center().x, navigator.top() - 8.);
        let position = self
            .touch_view
            .filter(|view| Some(view.page) == self.text_location(&session))
            .map(|view| {
                session.origin(Canvas {
                    rect: view.rect,
                    zoom: view.zoom,
                })
            })
            .filter(|origin| safe.contains(*origin))
            .and_then(|origin| {
                let half_width = 148_f32.min(safe.width() / 2.);
                let x = (origin.x + 45.).clamp(safe.left() + half_width, safe.right() - half_width);
                let position = egui::pos2(x, origin.y - 10.);
                let area =
                    Rect::from_center_size(position - vec2(0., 28.), vec2(2. * half_width, 56.));
                (safe.contains_rect(area)
                    && !self.overlays.iter().any(|rect| rect.intersects(area)))
                .then_some(position)
            })
            .unwrap_or(fallback);
        let response = egui::Area::new(egui::Id::new("text-format-strip"))
            .fixed_pos(position)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                design::glass(design::Material::Regular)
                    .pad(egui::Margin::same(4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.;
                            let (rect, swatch) =
                                ui.allocate_exact_size(vec2(44., 44.), egui::Sense::click());
                            swatch.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::WidgetType::Button,
                                    true,
                                    "Text color",
                                )
                            });
                            let swatch = swatch.on_hover_text("Text color");
                            ui.painter().rect(
                                Rect::from_center_size(rect.center(), vec2(24., 24.)),
                                6.,
                                text_color,
                                egui::Stroke::new(
                                    1_f32,
                                    if swatch.hovered() || swatch.has_focus() {
                                        design::tok().ink.primary
                                    } else {
                                        design::tok().ink.secondary
                                    },
                                ),
                                egui::StrokeKind::Inside,
                            );
                            let picker = egui::Popup::menu(&swatch)
                                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                                .frame(glass::tool_surface().corner_radius(12).inner_margin(10))
                                .show(|ui| {
                                    if egui::color_picker::color_picker_color32(
                                        ui,
                                        &mut text_color,
                                        egui::color_picker::Alpha::Opaque,
                                    ) {
                                        picked = Some(format!(
                                            "#{:02x}{:02x}{:02x}",
                                            text_color.r(),
                                            text_color.g(),
                                            text_color.b()
                                        ));
                                    }
                                });
                            if let Some(picker) = picker {
                                self.overlays.push(picker.response.rect);
                            }
                            if tool_icons::button(
                                ui,
                                "Command",
                                "minus",
                                "Decrease font size",
                                design::tok().ink.secondary,
                                false,
                            )
                            .clicked()
                            {
                                size = Some((format.size - 2.).max(4.));
                            }
                            ui.label(
                                egui::RichText::new(format!("{:.0} px", format.size))
                                    .monospace()
                                    .size(13.)
                                    .color(design::tok().ink.primary),
                            );
                            if tool_icons::button(
                                ui,
                                "Command",
                                "plus",
                                "Increase font size",
                                design::tok().ink.secondary,
                                false,
                            )
                            .clicked()
                            {
                                size = Some((format.size + 2.).min(400.));
                            }
                            toolbar_divider(ui, false);
                            done = tool_icons::button(
                                ui,
                                "Command",
                                "done",
                                "Apply text changes",
                                Color32::from_rgb(110, 168, 255),
                                true,
                            )
                            .clicked();
                            cancel = tool_icons::button(
                                ui,
                                "Command",
                                "close",
                                "Cancel text changes",
                                design::tok().ink.secondary,
                                false,
                            )
                            .clicked();
                        });
                    });
            });
        self.overlays.push(response.response.rect);
        if (picked.is_some() || size.is_some())
            && let Err(err) = session.apply_format(picked.as_deref(), size)
        {
            self.message = format!("Text formatting failed. {err}");
        }
        if let Err(err) = self.flush_text(&mut session) {
            self.message = format!("Text could not be saved. {err}");
        }
        self.text_session = Some(session);
        if cancel || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.finish_text(true);
        } else if done || ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
            self.finish_text(false);
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S)) {
            self.save(true);
        }
    }

    fn open(&mut self, index: usize) {
        self.laser.clear();
        self.finish_text(false);
        if let Some(active) = self.active {
            self.tab_zoom.insert(active, self.zoom);
        }
        if !self.open_tabs.contains(&index) {
            self.open_tabs.push(index);
        }
        self.zoom = self.tab_zoom.get(&index).copied().unwrap_or(1.21);
        self.active = Some(index);
        self.reveal_tab = true;
        self.scroll_to_page = true;
        self.finger = None;
        self.page_pull.cancel();
        self.scroll_bottom = 0.;
        self.resize = None;
        self.page = self.state.docs[index]
            .extra
            .get("lastPage")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        self.page = self.page.min(self.state.docs[index].pages.len() - 1);
        self.state.docs[index]
            .extra
            .insert("lastOpened".into(), json!(now()));
        self.study = false;
        self.selected.clear();
        self.points.clear();
        self.pen_tool = None;
        self.held_pen_shape = None;
        self.save(false);
    }

    fn change_page(&mut self, index: usize, page: usize) {
        self.scroll_to_page = true;
        self.finger = None;
        self.page_pull.cancel();
        self.focus_page(index, page);
        self.save(false);
    }

    fn focus_page(&mut self, index: usize, page: usize) {
        self.laser.clear();
        self.resize = None;
        if page != self.page {
            self.finish_text(false);
        }
        self.page = page.min(self.state.docs[index].pages.len() - 1);
        self.state.docs[index]
            .extra
            .insert("lastPage".into(), json!(self.page));
        self.selected.clear();
        self.points.clear();
        self.pen_tool = None;
        self.held_pen_shape = None;
    }

    fn record(&mut self, index: usize, revision: Revision) {
        let doc = &mut self.state.docs[index];
        let history = self.history.entry(doc.id.clone()).or_default();
        history.undo.push(revision);
        if history.undo.len() > 50 {
            history.undo.remove(0);
        }
        history.redo.clear();
        doc.extra.insert("modified".into(), json!(now()));
        self.save(false);
    }

    fn edit(&mut self, index: usize, change: impl FnOnce(&mut Vec<Value>)) {
        self.cancel_selection_transform();
        self.finish_text(false);
        let page = &mut self.state.docs[index].pages[self.page];
        let previous = page.items.clone();
        change(&mut page.items);
        connector::reroute(&mut page.items);
        if page.items != previous {
            let delta = item_delta::ItemsDelta::between(&page.items, &previous);
            drop(previous);
            self.record(
                index,
                Revision::Items {
                    index: self.page,
                    delta,
                },
            );
        }
    }

    fn undo(&mut self, index: usize, redo: bool) {
        let previous_page = self.page;
        self.cancel_selection_transform();
        self.finish_text(false);
        let doc = &mut self.state.docs[index];
        let Some(history) = self.history.get_mut(&doc.id) else {
            return;
        };
        let (from, to) = if redo {
            (&mut history.redo, &mut history.undo)
        } else {
            (&mut history.undo, &mut history.redo)
        };
        let Some(revision) = from.pop() else {
            return;
        };
        match revision {
            Revision::Page { index, page } => {
                let Some(current) = doc.pages.get_mut(index) else {
                    from.push(Revision::Page { index, page });
                    self.message = "The history step refers to a missing page.".into();
                    return;
                };
                to.push(Revision::Page {
                    index,
                    page: std::mem::replace(current, page),
                });
                self.page = index;
            }
            Revision::Items { index, delta } => {
                let Some(current) = doc.pages.get_mut(index) else {
                    from.push(Revision::Items { index, delta });
                    self.message = "The history step refers to a missing page.".into();
                    return;
                };
                let Some(target) = delta.apply(current.items.clone()) else {
                    from.push(Revision::Items { index, delta });
                    self.message =
                        "This history step could not be applied safely. The page was left as it is."
                            .into();
                    return;
                };
                to.push(Revision::Items {
                    index,
                    delta: item_delta::ItemsDelta::between(&target, &current.items),
                });
                current.items = target;
                self.page = index;
            }
            Revision::Layout {
                pages,
                bookmarks,
                focus,
            } => {
                let previous = doc
                    .extra
                    .insert("bookmarks".into(), bookmarks)
                    .unwrap_or_else(|| json!([]));
                to.push(Revision::Layout {
                    pages: std::mem::replace(&mut doc.pages, pages),
                    bookmarks: previous,
                    focus: self.page,
                });
                self.page = focus.min(doc.pages.len() - 1);
            }
        }
        self.selected.clear();
        self.points.clear();
        self.pen_tool = None;
        self.held_pen_shape = None;
        self.scroll_to_page |= self.page != previous_page;
        doc.extra.insert("modified".into(), json!(now()));
        doc.extra.insert("lastPage".into(), json!(self.page));
        self.save(false);
    }

    fn manage_page(&mut self, index: usize, n: usize, action: PageAction) {
        self.finish_text(false);
        let doc = &mut self.state.docs[index];
        let bookmark_value = doc
            .extra
            .get("bookmarks")
            .cloned()
            .unwrap_or_else(|| json!([]));
        let revision = Revision::Layout {
            pages: doc.pages.clone(),
            bookmarks: bookmark_value.clone(),
            focus: self.page,
        };
        let mut marks = bookmark_value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .filter_map(|n| doc.pages.get(n as usize))
            .map(|page| page.id.clone())
            .collect::<Vec<_>>();
        let active = doc.pages[self.page].id.clone();
        let mut target = None;
        match action {
            PageAction::Above | PageAction::Below | PageAction::Duplicate => {
                let source = &doc.pages[n];
                let page = if matches!(action, PageAction::Duplicate) {
                    let mut page = source.clone();
                    renew_page_identity(&mut page, &mut HashMap::new());
                    page
                } else {
                    let mut page = Page::new(source.template.clone(), source.color.clone());
                    for key in ["pdfSize", "customTemplateConfig"] {
                        if let Some(value) = source.extra.get(key) {
                            page.extra.insert(key.into(), value.clone());
                        }
                    }
                    page
                };
                let insert = n + usize::from(!matches!(action, PageAction::Above));
                doc.pages.insert(insert, page);
                target = Some(insert);
            }
            PageAction::Delete if doc.pages.len() > 1 => {
                let removed = doc.pages.remove(n);
                marks.retain(|mark| mark != &removed.id);
            }
            PageAction::Clear => {
                doc.pages[n].items.retain(|item| item["locked"] == true);
                target = Some(n);
            }
            PageAction::End => {
                let source = &doc.pages[n];
                let mut page = Page::new(source.template.clone(), source.color.clone());
                if let Some(value) = source.extra.get("customTemplateConfig") {
                    page.extra
                        .insert("customTemplateConfig".into(), value.clone());
                }
                doc.pages.push(page);
                target = Some(doc.pages.len() - 1);
            }
            PageAction::Earlier if n > 0 => doc.pages.swap(n, n - 1),
            PageAction::Later if n + 1 < doc.pages.len() => doc.pages.swap(n, n + 1),
            _ => return,
        }
        self.page = target
            .or_else(|| doc.pages.iter().position(|page| page.id == active))
            .unwrap_or(n.min(doc.pages.len() - 1));
        doc.extra.insert("lastPage".into(), json!(self.page));
        doc.extra.insert(
            "bookmarks".into(),
            json!(
                doc.pages
                    .iter()
                    .enumerate()
                    .filter_map(|(n, page)| marks.contains(&page.id).then_some(n))
                    .collect::<Vec<_>>()
            ),
        );
        self.selected.clear();
        self.points.clear();
        self.pen_tool = None;
        self.held_pen_shape = None;
        self.scroll_to_page = true;
        self.record(index, revision);
    }

    fn import_notebook(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("QNotes notebook", &["qnt"])
            .add_filter("Legacy notebook JSON", &["json"])
            .pick_file()
        else {
            return;
        };
        let result = if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("qnt"))
        {
            qnt::load(&path, &self.path)
        } else {
            pdf::load_portable_notebook(&path, &self.path)
        };
        match result {
            Ok(mut doc) => {
                if self.state.docs.iter().any(|existing| existing.id == doc.id) {
                    let missing = renew_notebook_identity(&mut doc);
                    if missing > 0 {
                        self.message = format!("{missing} outline links point to missing pages.");
                    }
                }
                self.state.docs.push(doc);
                self.open(self.state.docs.len() - 1);
            }
            Err(err) => self.message = format!("Could not import {}. {err}", path.display()),
        }
    }

    fn export_notebook(&mut self, index: usize) {
        self.finish_text(false);
        let doc = &self.state.docs[index];
        let name: String = doc
            .title
            .chars()
            .map(|c| {
                if "<>:\"/\\|?*".contains(c) || c.is_control() {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let Some(path) = rfd::FileDialog::new()
            .set_file_name(format!("{name}.qnt"))
            .add_filter("QNotes notebook", &["qnt"])
            .add_filter("Legacy notebook JSON", &["json"])
            .save_file()
        else {
            return;
        };
        let result = if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
        {
            pdf::save_portable_notebook(&path, &self.path, doc)
        } else {
            qnt::save(&path, &self.path, doc)
        };
        if let Err(err) = result {
            self.message = format!("Export failed. {err}");
        }
    }

    fn import_pdf(&mut self, ctx: &egui::Context) {
        if self.pdf.busy() || self.read_only {
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter("PDF", &["pdf"])
            .pick_file()
        else {
            return;
        };
        self.pdf
            .start_import(ctx.clone(), path, &self.path, self.folder.clone());
        self.pdf_import_origin = self.active;
        self.pdf_ready = None;
        self.message = "Importing PDF…".into();
    }

    fn toggle_bookmark(&mut self, index: usize) {
        let page = json!(self.page);
        let doc = &mut self.state.docs[index];
        let mut marks = doc
            .extra
            .remove("bookmarks")
            .and_then(|marks| marks.as_array().cloned())
            .unwrap_or_default();
        if let Some(index) = marks.iter().position(|mark| *mark == page) {
            marks.remove(index);
        } else {
            marks.push(page);
        }
        doc.extra.insert("bookmarks".into(), json!(marks));
        self.save(false);
    }

    fn import_image(&mut self, index: usize) {
        self.finish_text(false);
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif"])
            .pick_file()
        else {
            return;
        };
        let loaded = (|| -> model::Result<_> {
            let bytes = images::read_bounded(&path, images::MAX_IMAGE_BYTES)?;
            image::guess_format(&bytes)?;
            let Some((width, height)) = checked_image_size(&bytes) else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "the picture is empty or larger than 8192 px or 50 megapixels",
                )
                .into());
            };
            let ratio = (600. / width as f32).min(600. / height as f32).min(1.);
            Ok(images::new_item(
                &self.path,
                &bytes,
                width as f32 * ratio,
                height as f32 * ratio,
            )?)
        })();
        match loaded {
            Ok(item) => self.edit(index, |items| items.push(item)),
            Err(err) => self.message = format!("Image import failed. {err}"),
        }
    }

    fn library(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("library-sidebar")
            .exact_width((ctx.content_rect().width() * 0.24).clamp(156., 224.))
            .frame(glass::panel(design::tok().bg.sunken, 13, 0))
            .show(ctx, |ui| {
                glass::brand(ui);
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("library-navigation")
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.;
                        ui.add_space(6.);
                        for (name, label, icon) in [
                            ("All Documents", "All Documents", "▣"),
                            ("Recents", "Recent", "◷"),
                            ("Favorites", "Favorites", "☆"),
                            ("Shared", "Shared", "♧"),
                            ("Trash", "Trash", "□"),
                        ] {
                            let count = self
                                .state
                                .docs
                                .iter()
                                .filter(|d| match name {
                                    "Favorites" => d.flag("fav") && !d.flag("trashed"),
                                    "Shared" => d.flag("shared") && !d.flag("trashed"),
                                    "All Documents" => !d.flag("trashed"),
                                    _ => false,
                                })
                                .count();
                            if glass::nav(
                                ui,
                                icon,
                                label,
                                self.filter == name
                                    && self.folder.is_none()
                                    && self.query.is_empty(),
                                (count > 0).then_some(count),
                                design::tok().ink.secondary,
                            )
                            .clicked()
                            {
                                self.filter = name.into();
                                self.folder = None;
                                self.query.clear();
                            }
                        }
                        ui.add_space(13.);
                        ui.separator();
                        glass::section(ui, "Study");
                        if glass::nav(
                            ui,
                            "▱",
                            "Flashcard Decks",
                            false,
                            None,
                            Color32::from_rgb(196, 139, 250),
                        )
                        .clicked()
                        {
                            self.study = true;
                        }
                        ui.add_space(13.);
                        ui.separator();
                        ui.horizontal(|ui| {
                            glass::section(ui, "Folders");
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let add = ui.small_button("+").on_hover_text("New folder");
                                    if add.clicked() {
                                        Self::remember_dialog_focus(ctx, &add);
                                        self.draft.clear();
                                        self.dialog = Some(Dialog::Folder);
                                    }
                                },
                            );
                        });
                        for folder in &self.state.folders {
                            let Some(key) = folder["id"].as_str() else {
                                continue;
                            };
                            let count = self
                                .state
                                .docs
                                .iter()
                                .filter(|doc| {
                                    !doc.flag("trashed")
                                        && doc.extra.get("folder").and_then(Value::as_str)
                                            == Some(key)
                                })
                                .count();
                            let tint = color(
                                folder["color"].as_str().unwrap_or("#3b82f6"),
                                design::tok().blue(),
                            );
                            if glass::nav(
                                ui,
                                "●",
                                folder["name"].as_str().unwrap_or("Folder"),
                                self.folder.as_deref() == Some(key),
                                Some(count),
                                tint,
                            )
                            .clicked()
                            {
                                self.folder = Some(key.into());
                                self.filter = "All Documents".into();
                                self.query.clear();
                            }
                        }
                        ui.add_space(14.);
                        ui.separator();
                        glass::section(ui, "Tags");
                        let mut tags = std::collections::BTreeMap::new();
                        for doc in self.state.docs.iter().filter(|doc| !doc.flag("trashed")) {
                            if let Some(values) = doc.extra.get("tags").and_then(Value::as_array) {
                                for tag in values.iter().filter_map(Value::as_str) {
                                    *tags.entry(tag).or_insert(0usize) += 1;
                                }
                            }
                        }
                        ui.horizontal_wrapped(|ui| {
                            for (tag, count) in tags {
                                if ui.small_button(format!("#{tag}  {count}")).clicked() {
                                    self.query = tag.into();
                                    self.folder = None;
                                    self.filter = "All Documents".into();
                                }
                            }
                        });
                    });
            });
        let query = self.query.to_lowercase();
        let mut visible: Vec<_> =
            self.state
                .docs
                .iter()
                .enumerate()
                .filter(|(_, doc)| {
                    let filter_match = match self.filter.as_str() {
                        "Trash" => doc.flag("trashed"),
                        "Favorites" => !doc.flag("trashed") && doc.flag("fav"),
                        "Shared" => !doc.flag("trashed") && doc.flag("shared"),
                        "Recents" => !doc.flag("trashed") && doc.extra.contains_key("lastOpened"),
                        _ => !doc.flag("trashed"),
                    };
                    filter_match
                        && self.folder.as_deref().is_none_or(|id| {
                            doc.extra.get("folder").and_then(Value::as_str) == Some(id)
                        })
                        && (doc.title.to_lowercase().contains(&query)
                            || doc.extra.get("tags").is_some_and(|tags| {
                                tags.to_string().to_lowercase().contains(&query)
                            }))
                })
                .map(|(index, _)| index)
                .collect();
        if self.filter == "Recents" {
            visible.sort_by_key(|&index| {
                std::cmp::Reverse(self.state.docs[index].extra["lastOpened"].as_u64())
            });
        } else {
            visible.sort_by_key(|&index| {
                std::cmp::Reverse(
                    self.state.docs[index]
                        .extra
                        .get("modified")
                        .and_then(Value::as_u64),
                )
            });
        }

        egui::TopBottomPanel::top("library-toolbar")
            .frame(glass::panel(design::tok().bg.raised, 16, 12))
            .show(ctx, |ui| {
                let title = self
                    .folder
                    .as_deref()
                    .and_then(|id| self.state.folders.iter().find(|f| f["id"] == id))
                    .and_then(|f| f["name"].as_str())
                    .unwrap_or(if self.filter == "Recents" {
                        "Recent"
                    } else {
                        &self.filter
                    });
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 76.).max(1.);
                    ui.add_sized(
                        [width, 27.],
                        egui::Label::new(egui::RichText::new(title).strong().size(20.)).truncate(),
                    )
                    .on_hover_text(title);
                    ui.label(
                        egui::RichText::new(format!("{} items", visible.len()))
                            .size(11.)
                            .color(design::tok().ink.secondary),
                    );
                });
                ui.add_space(4.);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.;
                    let width = (ui.available_width() - 322.).max(100.);
                    ui.add_sized(
                        [width, 36.],
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text("Search notebooks and tags…"),
                    );
                    if Self::library_icon(ui, "Grid", !self.list).clicked() {
                        self.list = false;
                        self.state
                            .settings
                            .insert("defaultView".into(), json!("grid"));
                        self.save(false);
                    }
                    if Self::library_icon(ui, "List", self.list).clicked() {
                        self.list = true;
                        self.state
                            .settings
                            .insert("defaultView".into(), json!("list"));
                        self.save(false);
                    }
                    let import = Self::library_icon(ui, "Import", false);
                    egui::Popup::menu(&import).show(|ui| self.library_import_menu(ui, ctx));
                    if ui
                        .add(egui::Button::new("Quick note").min_size(vec2(96., 44.)))
                        .on_hover_text("A blank notebook, ready to write")
                        .clicked()
                    {
                        self.create_quick_note();
                    }
                    let create = Self::primary_action(ui, "New notebook", true);
                    if create.clicked() {
                        self.open_create_notebook(ctx, &create);
                    }
                    let settings = tool_icons::button(
                        ui,
                        "Settings",
                        "",
                        "Settings",
                        design::tok().ink.secondary,
                        false,
                    );
                    if settings.clicked() {
                        Self::remember_dialog_focus(ctx, &settings);
                        self.dialog = Some(Dialog::Settings);
                    }
                });
            });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(design::tok().bg.canvas)
                    .inner_margin(24),
            )
            .show(ctx, |ui| {
                let mut action = None;
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if visible.is_empty() {
                        self.library_empty(ui, ctx);
                        return;
                    }
                    ui.spacing_mut().item_spacing = if self.list {
                        vec2(0., 8.)
                    } else {
                        vec2(16., 20.)
                    };
                    let width = ui.available_width();
                    let cols = ((width + 16.) / 154.).floor().clamp(1., 6.);
                    let cover_width = ((width - (cols - 1.) * 16. - 1.) / cols).max(1.);
                    ui.horizontal_wrapped(|ui| {
                        for index in visible {
                            let doc = &self.state.docs[index];
                            let folder = doc
                                .extra
                                .get("folder")
                                .and_then(Value::as_str)
                                .and_then(|id| self.state.folders.iter().find(|f| f["id"] == id))
                                .and_then(|f| f["name"].as_str())
                                .unwrap_or("");
                            let response = if self.list {
                                Self::library_list_row(ui, doc, folder)
                            } else {
                                glass::cover(ui, doc, folder, cover_width)
                            };
                            if response.clicked() {
                                action = Some((index, "open"));
                            }
                            response.context_menu(|ui| {
                                if ui
                                    .button(if doc.flag("fav") {
                                        "Remove favorite"
                                    } else {
                                        "Favorite"
                                    })
                                    .clicked()
                                {
                                    action = Some((index, "fav"));
                                    ui.close();
                                }
                                if ui
                                    .button(if doc.flag("trashed") {
                                        "Restore"
                                    } else {
                                        "Move to Trash"
                                    })
                                    .clicked()
                                {
                                    action = Some((index, "trashed"));
                                    ui.close();
                                }
                                if ui.button("Rename notebook").clicked() {
                                    action = Some((index, "rename"));
                                    ui.close();
                                }
                                if doc.kind == "notebook" && ui.button("Edit cover").clicked() {
                                    action = Some((index, "cover"));
                                    ui.close();
                                }
                                if ui.button("Duplicate notebook").clicked() {
                                    action = Some((index, "duplicate"));
                                    ui.close();
                                }
                                if ui.button("Export JSON").clicked() {
                                    action = Some((index, "export"));
                                    ui.close();
                                }
                            });
                        }
                    });
                });
                if let Some((index, action)) = action {
                    match action {
                        "open" => self.open(index),
                        "export" => self.export_notebook(index),
                        "rename" => {
                            self.draft = self.state.docs[index].title.clone();
                            self.dialog = Some(Dialog::RenameNotebook(index));
                        }
                        "cover" => {
                            let doc = &self.state.docs[index];
                            self.cover_draft = (
                                doc.cover_style(),
                                doc.extra
                                    .get("coverColor")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                            );
                            self.dialog = Some(Dialog::EditCover(index));
                        }
                        "duplicate" => self.duplicate_notebook(index),
                        key => {
                            let doc = &mut self.state.docs[index];
                            doc.extra.insert(key.into(), json!(!doc.flag(key)));
                            self.save(false);
                        }
                    }
                }
            });
    }

    fn primary_action(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
        ui.add_enabled(
            enabled,
            egui::Button::new(egui::RichText::new(label).strong().color(Color32::WHITE))
                .fill(Color32::from_rgb(39, 91, 213))
                .corner_radius(8.)
                .min_size(vec2(112., 44.)),
        )
    }

    fn remember_dialog_focus(ctx: &egui::Context, trigger: &egui::Response) {
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("studio-modal-return"), trigger.id));
    }

    fn open_create_notebook(&mut self, ctx: &egui::Context, trigger: &egui::Response) {
        Self::remember_dialog_focus(ctx, trigger);
        self.draft = self.available_notebook_title();
        self.notebook_default_title = Some(self.draft.clone());
        self.cover_draft = (model::CoverStyle::Classic, Some("#1e3a8a".into()));
        self.template = "ruled".into();
        self.template_group = 0;
        self.paper = "#ffffff".into();
        self.dialog = Some(Dialog::Notebook);
    }

    fn notebook_title_for_creation(&self) -> String {
        if self.notebook_default_title.as_deref() == Some(self.draft.as_str()) {
            self.available_notebook_title()
        } else {
            self.draft.trim().into()
        }
    }

    fn create_notebook(&mut self) {
        let mut document = Document::new(
            self.notebook_title_for_creation(),
            self.folder.as_deref(),
            self.template.clone(),
            self.paper.clone(),
        );
        document.set_cover(self.cover_draft.0, self.cover_draft.1.as_deref());
        self.state.docs.push(document);
        self.open(self.state.docs.len() - 1);
    }

    /// One click: a blank notebook tagged "quick", opened ready to write.
    fn create_quick_note(&mut self) {
        let title = (1..)
            .map(|n| {
                if n == 1 {
                    "Quick note".to_owned()
                } else {
                    format!("Quick note {n}")
                }
            })
            .find(|title| {
                self.state
                    .docs
                    .iter()
                    .all(|doc| doc.flag("trashed") || !doc.title.eq_ignore_ascii_case(title))
            })
            .unwrap_or_else(|| "Quick note".into());
        let mut document = Document::new(
            title,
            self.folder.as_deref(),
            "blank".into(),
            self.paper.clone(),
        );
        document.extra.insert("tags".into(), json!(["quick"]));
        self.state.docs.push(document);
        self.save(false);
        self.open(self.state.docs.len() - 1);
    }

    fn available_notebook_title(&self) -> String {
        (0..=self.state.docs.len())
            .map(|n| {
                if n == 0 {
                    "New Notebook".into()
                } else {
                    format!("New Notebook {n}")
                }
            })
            .find(|title: &String| {
                self.state
                    .docs
                    .iter()
                    .all(|doc| doc.flag("trashed") || !doc.title.trim().eq_ignore_ascii_case(title))
            })
            .expect("there are more title candidates than existing documents")
    }

    fn library_import_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if ui.button("Notebook JSON").clicked() {
            ui.close();
            self.import_notebook();
        }
        let busy = self.pdf.busy();
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(if busy {
                    "Importing PDF…"
                } else {
                    "PDF document"
                }),
            )
            .clicked()
        {
            ui.close();
            self.import_pdf(ctx);
        }
    }

    fn library_icon(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
        let (rect, response) = ui.allocate_exact_size(vec2(44., 44.), egui::Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), active, label)
        });
        let p = ui.painter();
        let highlight = Color32::from_rgb(110, 168, 255);
        let tint = if active {
            highlight
        } else {
            design::tok().ink.secondary
        };
        if response.hovered() || active || response.has_focus() {
            let border = if response.has_focus() || active {
                egui::Stroke::new(1_f32, highlight)
            } else {
                egui::Stroke::NONE
            };
            p.rect(
                rect.shrink(4.),
                8.,
                design::tok().bg.sunken,
                border,
                egui::StrokeKind::Inside,
            );
        }
        let c = rect.center();
        let stroke = egui::Stroke::new(1.6_f32, tint);
        let line = |x1, y1, x2, y2| {
            p.line_segment([c + vec2(x1, y1), c + vec2(x2, y2)], stroke);
        };
        match label {
            "Grid" => {
                for x in [-8., 2.] {
                    for y in [-8., 2.] {
                        p.rect_stroke(
                            Rect::from_min_size(c + vec2(x, y), vec2(6., 6.)),
                            1.,
                            stroke,
                            egui::StrokeKind::Inside,
                        );
                    }
                }
            }
            "List" => {
                for y in [-6., 0., 6.] {
                    p.circle_filled(c + vec2(-7., y), 1.2, tint);
                    line(-3., y, 8., y);
                }
            }
            "Import" => {
                line(-8., 3., -8., 8.);
                line(-8., 8., 8., 8.);
                line(8., 8., 8., 3.);
                line(0., -8., 0., 3.);
                line(-4., -1., 0., 3.);
                line(4., -1., 0., 3.);
            }
            _ => {}
        }
        response.on_hover_text(label)
    }

    fn library_empty(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let (title, detail) = if !self.query.is_empty() {
            ("No matching notebooks", "Try a different name or tag.")
        } else {
            match self.filter.as_str() {
                "Trash" => ("Trash is empty", "Notebooks moved to Trash appear here."),
                "Favorites" => (
                    "No favorites yet",
                    "Favorite a notebook from its context menu.",
                ),
                "Shared" => ("No shared notebooks", "Shared notebooks appear here."),
                "Recents" => ("No recent notebooks", "Open a notebook to see it here."),
                _ => (
                    "No notebooks here",
                    "Create a notebook or import an existing file.",
                ),
            }
        };
        Self::empty_surface(ui, title, detail, |ui| {
            if !self.query.is_empty() {
                if ui.button("Clear search").clicked() {
                    self.query.clear();
                }
            } else if self.filter == "All Documents" {
                let create = Self::primary_action(ui, "New notebook", true);
                if create.clicked() {
                    self.open_create_notebook(ctx, &create);
                }
                ui.menu_button("Import", |ui| self.library_import_menu(ui, ctx));
            } else if ui.button("All documents").clicked() {
                self.filter = "All Documents".into();
                self.folder = None;
            }
        });
    }

    fn empty_surface(
        ui: &mut egui::Ui,
        title: &str,
        detail: &str,
        actions: impl FnOnce(&mut egui::Ui),
    ) {
        egui::Frame::new()
            .fill(design::tok().bg.sunken)
            .corner_radius(14.)
            .inner_margin(20.)
            .stroke(egui::Stroke::new(1_f32, design::tok().bg.separator))
            .show(ui, |ui| {
                ui.label(egui::RichText::new(title).strong().size(17.));
                ui.label(egui::RichText::new(detail).color(design::tok().ink.secondary));
                ui.horizontal_wrapped(actions);
            });
    }

    fn library_list_row(ui: &mut egui::Ui, doc: &Document, folder: &str) -> egui::Response {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 52.), egui::Sense::click());
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &doc.title));
        let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let fill = if response.hovered() {
            design::tok().bg.raised
        } else {
            design::tok().bg.sunken
        };
        let border = if response.has_focus() {
            Color32::from_rgb(110, 168, 255)
        } else {
            design::tok().bg.separator
        };
        p.rect(
            rect,
            8.,
            fill,
            egui::Stroke::new(1_f32, border),
            egui::StrokeKind::Inside,
        );
        let pages = doc.pages.len();
        let details = if folder.is_empty() {
            format!("{pages} pages")
        } else {
            format!("{pages} pages  ·  {folder}")
        };
        for (label, y, size, tint) in [
            (doc.title.as_str(), 7., 14., design::tok().ink.primary),
            (details.as_str(), 28., 11., design::tok().ink.secondary),
        ] {
            let mut text = egui::text::LayoutJob::simple(
                label.into(),
                egui::FontId::proportional(size),
                tint,
                (rect.width() - 24.).max(1.),
            );
            text.wrap.max_rows = 1;
            p.galley(rect.min + vec2(12., y), p.layout_job(text), tint);
        }
        response.on_hover_text(&doc.title)
    }

    fn duplicate_notebook(&mut self, index: usize) {
        self.finish_text(false);
        let mut copy = self.state.docs[index].clone();
        let missing = renew_notebook_identity(&mut copy);
        if missing > 0 {
            self.message = format!("{missing} outline links point to missing pages.");
        }
        copy.title.push_str(" copy");
        let now = now();
        for key in ["created", "modified"] {
            copy.extra.insert(key.into(), json!(now));
        }
        copy.extra.insert("trashed".into(), json!(false));
        copy.extra.remove("lastOpened");
        self.state.docs.push(copy);
        self.save(false);
    }

    fn notebook_tabs(&mut self, ui: &mut egui::Ui, index: usize) {
        if self.open_tabs.len() <= 1 {
            let title = &self.state.docs[index].title;
            ui.add(
                egui::Label::new(
                    egui::RichText::new(title)
                        .size(16.)
                        .strong()
                        .color(design::tok().ink.primary),
                )
                .truncate(),
            )
            .on_hover_text(title);
            return;
        }

        let mut tabs = Vec::with_capacity(self.open_tabs.len());
        for &tab in &self.open_tabs {
            let title = &self.state.docs[tab].title;
            let mut chars = title.chars();
            let mut label: String = chars.by_ref().take(25).collect();
            if chars.next().is_some() {
                label.push('…');
            }
            tabs.push((tab, label));
        }
        let mut destination = None;
        let mut close = None;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            {
                let tabs_button = tool_icons::button(
                    ui,
                    "Pages",
                    "",
                    "Switch or close notebooks",
                    design::tok().ink.secondary,
                    false,
                );
                egui::Popup::menu(&tabs_button)
                    .frame(glass::tool_surface().corner_radius(12).inner_margin(8))
                    .show(|ui| {
                        ui.set_width((ui.ctx().content_rect().width() - 32.).clamp(120., 300.));
                        egui::ScrollArea::vertical()
                            .max_height(320.)
                            .show(ui, |ui| {
                                for &(tab, _) in &tabs {
                                    ui.horizontal(|ui| {
                                        if tool_icons::button(
                                            ui,
                                            "Command",
                                            "close",
                                            "Close notebook tab",
                                            design::tok().ink.secondary,
                                            false,
                                        )
                                        .clicked()
                                        {
                                            close = Some(tab);
                                            ui.close();
                                        }
                                        let title = &self.state.docs[tab].title;
                                        if ui
                                            .add(
                                                egui::Button::new(title)
                                                    .stroke(if tab == index {
                                                        egui::Stroke::new(
                                                            1_f32,
                                                            design::tok().focus(),
                                                        )
                                                    } else {
                                                        egui::Stroke::NONE
                                                    })
                                                    .wrap(),
                                            )
                                            .clicked()
                                        {
                                            destination = Some(tab);
                                            ui.close();
                                        }
                                    });
                                }
                            });
                    });
            }
            let reveal = std::mem::take(&mut self.reveal_tab);
            egui::ScrollArea::horizontal()
                .id_salt("notebook-tabs")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (tab, label) in tabs {
                            let response = ui
                                .add(
                                    egui::Button::new(egui::RichText::new(label).size(13.).color(
                                        if tab == index {
                                            design::tok().ink.primary
                                        } else {
                                            design::tok().ink.secondary
                                        },
                                    ))
                                    .frame_when_inactive(false)
                                    .corner_radius(8)
                                    .min_size(vec2(0., 36.)),
                                )
                                .on_hover_ui(|ui| {
                                    let doc = &self.state.docs[tab];
                                    let shown = if tab == index { self.page } else { 0 };
                                    notebook_preview(
                                        ui,
                                        doc,
                                        shown.min(doc.pages.len().saturating_sub(1)),
                                    );
                                });
                            response.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::WidgetType::Button,
                                    ui.is_enabled(),
                                    tab == index,
                                    &self.state.docs[tab].title,
                                )
                            });
                            if tab == index {
                                let left = response.rect.left_bottom() + vec2(8., -2.);
                                let right = response.rect.right_bottom() + vec2(-8., -2.);
                                ui.painter().line_segment(
                                    [left, right],
                                    egui::Stroke::new(2_f32, design::tok().focus()),
                                );
                            }
                            if tab == index && reveal {
                                response.scroll_to_me(Some(egui::Align::Center));
                            }
                            if response.clicked() {
                                destination = Some(tab);
                            }
                        }
                    });
                });
        });
        if let Some(tab) = close
            && let Some(position) = self.open_tabs.iter().position(|&open| open == tab)
        {
            self.open_tabs.remove(position);
            self.tab_zoom.remove(&tab);
            if tab == index {
                destination = self
                    .open_tabs
                    .get(position.min(self.open_tabs.len() - 1))
                    .copied();
            }
        }
        if let Some(tab) = destination.filter(|&tab| tab != index) {
            self.open(tab);
        }
    }

    fn page_thumbnails_visible(&self) -> bool {
        self.state
            .settings
            .get("pageThumbnails")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    fn toggle_page_thumbnails(&mut self) {
        let visible = self.page_thumbnails_visible();
        self.state
            .settings
            .insert("pageThumbnails".into(), json!(!visible));
        self.save(false);
    }

    fn editor(&mut self, ctx: &egui::Context, index: usize) {
        self.snap_shapes =
            self.state.tools["shapes"]["snap"] != false && !ctx.input(|input| input.modifiers.alt);
        self.laser_time = ctx.input(|input| input.time);
        self.link_badges.clear();
        if let Some(link) = self.pending_link.take() {
            self.follow_link(ctx, index, &link);
        }
        if self.selected.is_empty()
            && self.pen_tool.is_none()
            && let Some(tool) = self.gesture_return.take()
        {
            self.tool = tool;
        }
        if !self.writing {
            let mut header_right = 0.;
            let bar = egui::Area::new(egui::Id::new("editor-controls"))
                .order(egui::Order::Foreground)
                .fixed_pos(ctx.content_rect().left_top())
                .show(ctx, |ui| {
                    egui::Frame::NONE
                        .inner_margin(egui::Margin {
                            left: 10,
                            right: 10,
                            top: 8,
                            bottom: 4,
                        })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let pill = design::glass(design::Material::Chrome)
                                    .pad(egui::Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.;
                                            let command =
                                                |ui: &mut egui::Ui, name, label, active| {
                                                    tool_icons::button(
                                                        ui,
                                                        "Command",
                                                        name,
                                                        label,
                                                        design::tok().ink.secondary,
                                                        active,
                                                    )
                                                    .clicked()
                                                };
                                            if command(ui, "library", "Back to library", false) {
                                                self.tab_zoom.insert(index, self.zoom);
                                                self.finish_text(false);
                                                self.active = None;
                                                self.presentation = false;
                                            }
                                            let thumbnails = self.page_thumbnails_visible();
                                            if tool_icons::button(
                                                ui,
                                                "Pages",
                                                "",
                                                if thumbnails {
                                                    "Hide page thumbnails"
                                                } else {
                                                    "Show page thumbnails"
                                                },
                                                design::tok().ink.secondary,
                                                thumbnails,
                                            )
                                            .clicked()
                                            {
                                                self.toggle_page_thumbnails();
                                            }
                                            if tool_icons::button(
                                                ui,
                                                "Command",
                                                "search",
                                                "Search this notebook",
                                                design::tok().ink.secondary,
                                                self.search_open,
                                            )
                                            .clicked()
                                            {
                                                self.search_open = !self.search_open;
                                                if self.search_open {
                                                    self.start_search_index(ui.ctx(), index);
                                                }
                                            }
                                            let width = (ui.ctx().content_rect().width() * 0.2)
                                                .clamp(90., 280.);
                                            ui.allocate_ui(vec2(width, 44.), |ui| {
                                                ui.set_max_width(width);
                                                self.notebook_tabs(ui, index);
                                            });
                                            if self.active != Some(index) {
                                                return;
                                            }
                                            let bookmarked = self.state.docs[index]
                                                .extra
                                                .get("bookmarks")
                                                .and_then(Value::as_array)
                                                .is_some_and(|marks| {
                                                    marks.iter().any(|mark| {
                                                        mark.as_u64() == Some(self.page as u64)
                                                    })
                                                });
                                            let (icon, label) = if bookmarked {
                                                ("bookmarked", "Remove page bookmark")
                                            } else {
                                                ("bookmark", "Bookmark page")
                                            };
                                            if command(ui, icon, label, bookmarked) {
                                                self.toggle_bookmark(index);
                                            }
                                            if command(ui, "download", "Export notebook", false) {
                                                self.export_notebook(index);
                                            }
                                            if tool_icons::button(
                                                ui,
                                                "Settings",
                                                "",
                                                "Settings",
                                                design::tok().ink.secondary,
                                                false,
                                            )
                                            .clicked()
                                            {
                                                self.tool_popup = None;
                                                self.dialog = Some(Dialog::Settings);
                                            }
                                            if self.presentation
                                                && command(
                                                    ui,
                                                    "exit-presentation",
                                                    "Exit presentation",
                                                    true,
                                                )
                                            {
                                                self.presentation = false;
                                            }
                                            let more = tool_icons::button(
                                                ui,
                                                "Command",
                                                "more",
                                                "More notebook actions",
                                                design::tok().ink.secondary,
                                                false,
                                            );
                                            let has_elements =
                                                !self.state.saved_elements.is_empty();
                                            let current_page = self.page;
                                            let page_count = self.state.docs[index].pages.len();
                                            let mut page_action = None;
                                            let mut action = None;
                                            if let Some(menu) = egui::Popup::menu(&more)
                                                .frame(glass::tool_surface().inner_margin(8))
                                                .show(|ui| {
                                                    ui.set_width(230.);
                                                    ui.spacing_mut().item_spacing.y = 2.;
                                                    for (key, group, icon, label) in [
                                                        (
                                                            "page",
                                                            "Command",
                                                            "page",
                                                            "Page template and color",
                                                        ),
                                                        (
                                                            "present",
                                                            "Command",
                                                            "present",
                                                            "Present notebook",
                                                        ),
                                                        (
                                                            "element",
                                                            "Command",
                                                            "clipboard",
                                                            "Insert saved element",
                                                        ),
                                                    ] {
                                                        if key == "element" && !has_elements {
                                                            continue;
                                                        }
                                                        if Self::menu_action(
                                                            ui, group, icon, label, None, false,
                                                        ) {
                                                            action = Some(key);
                                                            ui.close();
                                                        }
                                                    }
                                                    ui.separator();
                                                    ui.label(
                                                        egui::RichText::new(format!(
                                                            "Page {}",
                                                            current_page + 1
                                                        ))
                                                        .strong(),
                                                    );
                                                    page_action = Self::page_actions(
                                                        ui,
                                                        current_page,
                                                        page_count,
                                                    );
                                                })
                                            {
                                                self.overlays.push(menu.response.rect);
                                            }
                                            if let Some(page_action) = page_action {
                                                self.manage_page(index, current_page, page_action);
                                            }
                                            match action {
                                                Some("page") => {
                                                    let page =
                                                        &self.state.docs[index].pages[self.page];
                                                    self.template.clone_from(&page.template);
                                                    self.template_group =
                                                        template_group(&page.template);
                                                    self.paper.clone_from(&page.color);
                                                    self.dialog = Some(Dialog::Page);
                                                }
                                                Some("present") => {
                                                    self.finish_text(false);
                                                    self.presentation = true;
                                                }
                                                Some("element") => {
                                                    self.dialog =
                                                        Some(Dialog::SavedElements(index));
                                                }
                                                _ => {}
                                            }
                                        });
                                    });
                                header_right = pill.response.rect.right();
                            });
                        });
                });
            self.top_bar = bar.response.rect;
            self.header_right = header_right;
        } else {
            let position = ctx.content_rect().left_top() + vec2(12., 12.);
            let capsule = egui::Area::new(egui::Id::new("fullscreen-command-capsule"))
                .order(egui::Order::Foreground)
                .pivot(egui::Align2::LEFT_TOP)
                .fixed_pos(position)
                .show(ctx, |ui| {
                    design::glass(design::Material::Chrome)
                        .pad(egui::Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.;
                                if tool_icons::button(
                                    ui,
                                    "Command",
                                    "library",
                                    "Back to library",
                                    design::tok().ink.secondary,
                                    false,
                                )
                                .clicked()
                                {
                                    self.tab_zoom.insert(index, self.zoom);
                                    self.finish_text(false);
                                    self.writing = false;
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                                    self.active = None;
                                    self.presentation = false;
                                }
                                toolbar_divider(ui, false);
                                if tool_icons::button(
                                    ui,
                                    "Fullscreen",
                                    "exit",
                                    "Exit fullscreen writing",
                                    design::tok().ink.secondary,
                                    true,
                                )
                                .clicked()
                                {
                                    self.writing = false;
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                                }
                            });
                        })
                        .response
                        .rect
                });
            self.top_bar = capsule.response.rect;
            self.header_right = capsule.response.rect.right();
        }
        let wrapped = self.toolbar_wraps(ctx.content_rect());
        if wrapped != self.tools_wrapped {
            self.tools_wrapped = wrapped;
            ctx.request_repaint();
        }
        if self.active != Some(index) {
            return;
        }
        if !self.presentation && !self.writing && self.page_thumbnails_visible() {
            egui::SidePanel::left("pages")
                .exact_width(236.)
                .frame(glass::panel(design::tok().bg.sunken, 12, 10))
                .show(ctx, |ui| {
                    let controls_bottom =
                        self.top_bar.bottom() + if self.tools_wrapped { TOP_ROW } else { 0. };
                    ui.add_space((controls_bottom + 8. - ui.min_rect().top()).max(0.));
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Pages")
                                .strong()
                                .size(13.)
                                .color(design::tok().ink.primary),
                        );
                        ui.label(
                            egui::RichText::new(self.state.docs[index].pages.len().to_string())
                                .size(11.)
                                .color(design::tok().ink.secondary),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 0.;
                            if tool_icons::button(
                                ui,
                                "Pages",
                                "",
                                "Hide page thumbnails",
                                design::tok().ink.secondary,
                                false,
                            )
                            .clicked()
                            {
                                self.toggle_page_thumbnails();
                            }
                            if tool_icons::button(
                                ui,
                                "Command",
                                "plus",
                                "Add page",
                                design::tok().ink.secondary,
                                false,
                            )
                            .clicked()
                            {
                                self.add_page(index);
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        for (tab, label) in [(0, "Pages"), (1, "Outline"), (2, "Bookmarks")] {
                            if ui
                                .selectable_label(self.page_panel_tab == tab, label)
                                .clicked()
                            {
                                self.page_panel_tab = tab;
                            }
                        }
                    });
                    ui.separator();
                    if self.page_panel_tab != 0 {
                        self.page_panel_lists(ui, index);
                    } else {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            let col_w = ((ui.available_width() - 8.) / 2.).floor();
                            let col_h = col_w * 1.32 + 22.;
                            ui.spacing_mut().item_spacing = vec2(8., 8.);
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::TOP).with_main_wrap(true),
                                |ui| {
                                    for n in 0..self.state.docs[index].pages.len() {
                                        let doc = &self.state.docs[index];
                                        let mark = doc
                                            .extra
                                            .get("bookmarks")
                                            .and_then(Value::as_array)
                                            .is_some_and(|a| {
                                                a.iter().any(|m| m.as_u64() == Some(n as u64))
                                            });
                                        let page = &doc.pages[n];
                                        let response = ui
                                            .allocate_ui(vec2(col_w, col_h), |ui| {
                                                glass::thumbnail(
                                                    ui,
                                                    page,
                                                    n + 1,
                                                    self.page == n,
                                                    mark,
                                                    |painter, rect| {
                                                        let [w, h] = doc.page_dimensions(n);
                                                        let zoom = (rect.width() / w)
                                                            .min(rect.height() / h);
                                                        let canvas = Canvas {
                                                            rect: Rect::from_center_size(
                                                                rect.center(),
                                                                vec2(w, h) * zoom,
                                                            ),
                                                            zoom,
                                                        };
                                                        canvas.paper(painter, page);
                                                        if doc.extra.contains_key("pdfAsset") {
                                                            let status = match self.pdf.thumbnail(
                                                                ctx,
                                                                &self.path,
                                                                doc,
                                                                page,
                                                                canvas.rect.width()
                                                                    * ctx.pixels_per_point(),
                                                            ) {
                                                                Ok(Some(texture)) => {
                                                                    painter.image(
                                                                        texture,
                                                                        canvas.rect,
                                                                        Rect::from_min_max(
                                                                            egui::Pos2::ZERO,
                                                                            egui::pos2(1., 1.),
                                                                        ),
                                                                        Color32::WHITE,
                                                                    );
                                                                    None
                                                                }
                                                                Ok(None)
                                                                    if page.extra.contains_key(
                                                                        "pdfPage",
                                                                    ) =>
                                                                {
                                                                    Some((
                                                                        "Loading PDF…",
                                                                        Color32::DARK_GRAY,
                                                                    ))
                                                                }
                                                                Err(_) => Some((
                                                                    "PDF unavailable",
                                                                    Color32::DARK_RED,
                                                                )),
                                                                Ok(None) => None,
                                                            };
                                                            if let Some((label, tint)) = status {
                                                                painter.text(
                                                                    canvas.rect.center(),
                                                                    egui::Align2::CENTER_CENTER,
                                                                    label,
                                                                    egui::FontId::proportional(12.),
                                                                    tint,
                                                                );
                                                            }
                                                        } else if doc.kind == "pdf" {
                                                            let set = doc
                                                                .extra
                                                                .get("pdfSet")
                                                                .and_then(Value::as_str)
                                                                .unwrap_or("signals");
                                                            sheets::render(painter, canvas, set, n);
                                                        }
                                                        for item in &page.items {
                                                            let texture = texture_for(
                                                                ctx,
                                                                &self.path,
                                                                &mut self.textures,
                                                                item,
                                                            );
                                                            canvas.item(painter, item, texture);
                                                        }
                                                    },
                                                )
                                            })
                                            .inner;
                                        let count = doc.pages.len();
                                        // A visible ⋯ per page: right-click is not available to pen or touch.
                                        // `interact` adds a hit area without moving the grid cursor.
                                        let more_rect = Rect::from_min_size(
                                            response.rect.right_bottom() - vec2(34., 24.),
                                            vec2(30., 22.),
                                        );
                                        let more = ui
                                            .interact(
                                                more_rect,
                                                ui.id().with(("page-more", n)),
                                                egui::Sense::click(),
                                            )
                                            .on_hover_text("Page actions");
                                        more.widget_info(|| {
                                            egui::WidgetInfo::labeled(
                                                egui::WidgetType::Button,
                                                true,
                                                "Page actions",
                                            )
                                        });
                                        ui.painter().text(
                                            more_rect.center(),
                                            egui::Align2::CENTER_CENTER,
                                            "⋯",
                                            egui::FontId::proportional(14.),
                                            if more.hovered() {
                                                design::tok().ink.primary
                                            } else {
                                                design::tok().ink.secondary
                                            },
                                        );
                                        let mut operation = None;
                                        for menu in [
                                            egui::Popup::context_menu(&response)
                                                .frame(
                                                    glass::tool_surface()
                                                        .corner_radius(12)
                                                        .inner_margin(8),
                                                )
                                                .show(|ui| Self::page_actions(ui, n, count)),
                                            egui::Popup::menu(&more)
                                                .frame(
                                                    glass::tool_surface()
                                                        .corner_radius(12)
                                                        .inner_margin(8),
                                                )
                                                .show(|ui| Self::page_actions(ui, n, count)),
                                        ]
                                        .into_iter()
                                        .flatten()
                                        {
                                            self.overlays.push(menu.response.rect);
                                            operation = operation.or(menu.inner);
                                        }
                                        if let Some(action) = operation {
                                            self.manage_page(index, n, action);
                                            break;
                                        }
                                        if response.clicked() {
                                            self.change_page(index, n);
                                        }
                                    }
                                    let (tile, add) = ui.allocate_exact_size(
                                        vec2(col_w, col_h),
                                        egui::Sense::click(),
                                    );
                                    add.widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::WidgetType::Button,
                                            true,
                                            "Add page",
                                        )
                                    });
                                    ui.painter().rect(
                                        tile.shrink(4.),
                                        10.,
                                        if add.hovered() {
                                            design::tok().bg.raised
                                        } else {
                                            Color32::TRANSPARENT
                                        },
                                        egui::Stroke::new(1_f32, design::tok().bg.separator),
                                        egui::StrokeKind::Inside,
                                    );
                                    ui.painter().text(
                                        tile.center(),
                                        egui::Align2::CENTER_CENTER,
                                        "+  Add page",
                                        egui::FontId::proportional(13.),
                                        design::tok().ink.primary,
                                    );
                                    if add.clicked() {
                                        self.add_page(index);
                                    }
                                },
                            );
                        });
                    }
                });
        }
        if !self.presentation {
            self.tool_options_rail(ctx);
        }
        if self.search_open && !self.presentation {
            self.search_panel(ctx, index);
        }
        let viewport = ctx.available_rect();
        if self.dialog.is_none() && !self.confirm_close && !self.editing_text() {
            self.route_editor_dismissal(ctx, index, viewport);
        }
        let zoom_request = self.pending_zoom.take();
        let navigator = self.page_navigator(ctx, index, viewport);
        if !self.presentation {
            let history = self.history_capsule(ctx, index, viewport);
            self.overlays.push(history);
        }
        self.floating_tools(ctx, index, viewport);
        #[cfg(windows)]
        if self.dialog.is_none() && !self.confirm_close {
            self.text_format_strip(ctx, viewport, navigator);
        }
        if self.tool == "laser" && !self.presentation {
            let page_id = &self.state.docs[index].pages[self.page].id;
            self.laser
                .retain(page_id, self.laser_mode(), self.laser_time);
        } else {
            self.laser.clear();
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(design::tok().bg.canvas))
            .show(ctx, |ui| {
                paint_workspace_dots(ui.painter(), ui.max_rect());
                let sizes = (0..self.state.docs[index].pages.len())
                    .map(|n| self.state.docs[index].page_dimensions(n))
                    .collect::<Vec<_>>();
                let gesture = ui.input(|input| input.multi_touch());
                let old_view = self.touch_view.filter(|view| view.page.0 == index);
                let mut scroll = egui::ScrollArea::both().id_salt(("document-scroll", index));
                // Keep the page below the floating editor controls while letting the
                // workspace background continue behind them.
                let top = if self.tools_wrapped {
                    TOP_ROW * 2. + 12.
                } else {
                    TOP_ROW + 12.
                };
                let reading = |size| reading_area(size, top, None);
                let viewport_size = ui.available_size();
                let mut stack = page_view::PageStack::new(
                    &sizes,
                    self.zoom,
                    viewport_size.x,
                    reading(viewport_size),
                    top,
                );
                let mut zoom_anchor = None;
                let touch_input = ui.input(|input| {
                    input.any_touches()
                        || input
                            .events
                            .iter()
                            .any(|event| matches!(event, egui::Event::Touch { .. }))
                });
                if gesture.is_some() {
                    self.page_pull.cancel();
                    if let Some(view) = old_view {
                        let canvas = Canvas {
                            rect: view.rect,
                            zoom: view.zoom,
                        };
                        if let Some(drag) = self.finger.take().filter(|drag| drag.moving) {
                            let shift = self.snap_selection_move(
                                index,
                                canvas,
                                (drag.last - drag.start) / view.zoom,
                            );
                            if SelectionChange::Move(shift).changed(view.zoom) {
                                self.move_selection(index, shift.x, shift.y);
                            }
                        }
                        if self.resize.is_some_and(|resize| {
                            matches!(resize.contact, TransformContact::Finger(_))
                        }) && let Some(resize) = self.resize.take()
                        {
                            self.commit_selection_change(index, canvas, resize);
                        }
                    } else {
                        self.finger = None;
                    }
                }
                let mut append_page = false;
                let pen_delta = if !self.presentation
                    && self.dialog.is_none()
                    && !self.confirm_close
                    && !self.editing_text()
                {
                    self.pen_pan_delta()
                } else {
                    self.pen_pan_last = None;
                    egui::Vec2::ZERO
                };
                if let Some((requested, fit)) = zoom_request {
                    let zoom = requested.clamp(page_view::MIN_ZOOM, page_view::MAX_ZOOM);
                    let area = reading(viewport_size);
                    let previous = old_view.map(|view| {
                        page_view::PageStack::new(
                            &sizes,
                            view.zoom,
                            view.viewport.width(),
                            reading(view.viewport.size()),
                            top,
                        )
                    });
                    self.zoom = zoom;
                    stack = page_view::PageStack::new(&sizes, zoom, viewport_size.x, area, top);
                    if fit {
                        let [_, height] = sizes[self.page];
                        let offset =
                            stack.anchor(self.page, vec2(0., height / 2.), area.center(), zoom);
                        scroll = scroll.scroll_offset(vec2(stack.center(), offset.y));
                        zoom_anchor = Some(self.page);
                    } else if let (Some(view), Some(previous)) = (old_view, previous) {
                        let center = reading(view.viewport.size()).center();
                        let page = previous.nearest(view.offset, center.y);
                        let local = (center - previous.rect(page, view.offset).min) / view.zoom;
                        scroll =
                            scroll.scroll_offset(stack.anchor(page, local, area.center(), zoom));
                        zoom_anchor = Some(page);
                    } else {
                        scroll = scroll.horizontal_scroll_offset(stack.center());
                    }
                } else if let Some(view) = old_view
                    && self.pen_tool.is_none()
                    && self.dialog.is_none()
                    && !self.confirm_close
                {
                    if pen_delta != egui::Vec2::ZERO {
                        scroll =
                            scroll.scroll_offset((view.offset - pen_delta).max(egui::Vec2::ZERO));
                    } else if let Some(touch) = gesture.filter(|touch| {
                        view.viewport.contains(touch.center_pos)
                            && !self
                                .overlays
                                .iter()
                                .any(|rect| rect.contains(touch.start_pos))
                    }) {
                        let zoom = (view.zoom * touch.zoom_delta)
                            .clamp(page_view::MIN_ZOOM, page_view::MAX_ZOOM);
                        let before = touch.center_pos
                            - touch.translation_delta
                            - view.viewport.min.to_vec2();
                        let previous = page_view::PageStack::new(
                            &sizes,
                            view.zoom,
                            view.viewport.width(),
                            reading(view.viewport.size()),
                            top,
                        );
                        let page = previous.nearest(view.offset, before.y);
                        let local = (before - previous.rect(page, view.offset).min) / view.zoom;
                        stack = page_view::PageStack::new(
                            &sizes,
                            zoom,
                            viewport_size.x,
                            reading(viewport_size),
                            top,
                        );
                        scroll = scroll.scroll_offset(stack.anchor(
                            page,
                            local,
                            touch.center_pos - view.viewport.min.to_vec2(),
                            zoom,
                        ));
                        self.zoom = zoom;
                        zoom_anchor = Some(page);
                    } else if gesture.is_none() {
                        let pan_id = self
                            .finger
                            .as_ref()
                            .filter(|drag| !drag.moving)
                            .map(|drag| drag.id);
                        let touch_delta = self.finger_input(ui, index, view);
                        if !self.presentation && !self.editing_text() && self.resize.is_none() {
                            let pan_active = self.finger.as_ref().is_some_and(|drag| !drag.moving);
                            if pan_active || pan_id.is_some() {
                                self.page_pull
                                    .drag(-touch_delta.y, self.scroll_bottom - view.offset.y);
                            }
                            if let Some(id) = pan_id {
                                let phase = ui.input(|input| {
                                    input.events.iter().find_map(|event| match event {
                                        egui::Event::Touch {
                                            id: touched, phase, ..
                                        } if *touched == id
                                            && matches!(
                                                phase,
                                                egui::TouchPhase::End | egui::TouchPhase::Cancel
                                            ) =>
                                        {
                                            Some(*phase)
                                        }
                                        _ => None,
                                    })
                                });
                                match phase {
                                    Some(egui::TouchPhase::End) => {
                                        let at_end = view.offset.y - touch_delta.y
                                            >= self.scroll_bottom - 1.;
                                        append_page = self.page_pull.release() && at_end;
                                    }
                                    Some(egui::TouchPhase::Cancel) => self.page_pull.cancel(),
                                    _ => {}
                                }
                            }
                        } else {
                            self.page_pull.cancel();
                        }
                        if touch_delta != egui::Vec2::ZERO {
                            scroll = scroll
                                .scroll_offset((view.offset - touch_delta).max(egui::Vec2::ZERO));
                        }
                    }
                }
                let jump = std::mem::take(&mut self.scroll_to_page);
                if jump {
                    let scroll_id =
                        ui.make_persistent_id(egui::Id::new(("document-scroll", index)));
                    let x = egui::scroll_area::State::load(ctx, scroll_id)
                        .map_or(stack.center(), |state| state.offset.x);
                    scroll = scroll.scroll_offset(vec2(
                        stack.clamp_x(self.page, x),
                        (stack.top(self.page) - top).max(0.),
                    ));
                }
                let mut active_rect = None;
                let mut rendered_offset = egui::Vec2::ZERO;
                let view = scroll
                    .auto_shrink([false; 2])
                    .scroll_source(egui::scroll_area::ScrollSource {
                        drag: self.tool == "hand"
                            && !touch_input
                            && self.resize.is_none()
                            && !ui
                                .input(|input| input.pointer.press_origin())
                                .is_some_and(|pos| {
                                    old_view.is_some_and(|view| {
                                        self.object_at(
                                            index,
                                            Canvas {
                                                rect: view.rect,
                                                zoom: view.zoom,
                                            },
                                            pos,
                                            6.,
                                        )
                                        .is_some()
                                            || self
                                                .transform_handles(
                                                    index,
                                                    Canvas {
                                                        rect: view.rect,
                                                        zoom: view.zoom,
                                                    },
                                                )
                                                .is_some_and(|corners| {
                                                    transform_handle(
                                                        corners,
                                                        pos,
                                                        self.selection_allows_rotation(index),
                                                        false,
                                                    )
                                                    .is_some()
                                                })
                                    })
                                }),
                        ..egui::scroll_area::ScrollSource::ALL
                    })
                    .show_viewport(ui, |ui, scroll_view| {
                        rendered_offset = scroll_view.min.to_vec2();
                        let size = scroll_view.size();
                        if size != viewport_size {
                            stack = page_view::PageStack::new(
                                &sizes,
                                self.zoom,
                                size.x,
                                reading(size),
                                top,
                            );
                        }
                        let (content, _) = ui.allocate_exact_size(stack.size, egui::Sense::hover());
                        let viewport = ui.clip_rect();
                        let origin = content.min.to_vec2() + rendered_offset;
                        let rects = (0..sizes.len())
                            .map(|page| stack.rect(page, rendered_offset).translate(origin))
                            .collect::<Vec<_>>();
                        let navigation_locked = !self.points.is_empty()
                            || self.pen_tool.is_some()
                            || !self.pen_blank_start.is_empty()
                            || self.mouse_blank_start.is_some()
                            || self.resize.is_some()
                            || self.confirm_close
                            || self.finger.as_ref().is_some_and(|drag| drag.moving)
                            || self.dialog.is_some();
                        if !jump && !navigation_locked {
                            let origin = self.pen.first_contact().or_else(|| {
                                ui.input(|i| {
                                    i.pointer.press_origin().or_else(|| {
                                        i.events.iter().find_map(|event| match event {
                                            egui::Event::PointerButton {
                                                button: egui::PointerButton::Primary,
                                                pressed: true,
                                                pos,
                                                ..
                                            } => Some(*pos),
                                            _ => None,
                                        })
                                    })
                                })
                                .filter(|pos| {
                                    !touch_input
                                        && ui.ctx().layer_id_at(*pos) == Some(ui.layer_id())
                                })
                            });
                            let focus = zoom_anchor.or_else(|| {
                                origin
                                    .filter(|pos| viewport.contains(*pos))
                                    .and_then(|pos| rects.iter().position(|r| r.contains(pos)))
                                    .or_else(|| {
                                        let y = viewport.top() + viewport.height() * 0.33;
                                        rects
                                            .iter()
                                            .enumerate()
                                            .min_by(|(_, a), (_, b)| {
                                                distance_to_page(**a, y)
                                                    .total_cmp(&distance_to_page(**b, y))
                                            })
                                            .map(|(n, _)| n)
                                    })
                            });
                            if let Some(n) = focus
                                && n != self.page
                            {
                                self.focus_page(index, n);
                            }
                        }
                        active_rect = Some(rects[self.page]);
                        for (page_index, rect) in rects.into_iter().enumerate() {
                            if !ui.is_rect_visible(rect) && page_index != self.page {
                                continue;
                            }
                            let response = ui.interact(
                                rect,
                                ui.id().with(("paper", page_index)),
                                if self.tool == "hand" {
                                    egui::Sense::hover()
                                } else {
                                    egui::Sense::click_and_drag()
                                },
                            );
                            let canvas = Canvas {
                                rect,
                                zoom: self.zoom,
                            };
                            let painter =
                                ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                            let interactive = page_index == self.page
                                && !self.editing_text()
                                && !self.presentation
                                && self.dialog.is_none()
                                && !self.confirm_close
                                && (gesture.is_none()
                                    || self.pen_tool.is_some()
                                    || self.resize.is_some());
                            let native_pen = self.pen_tool.is_some() || self.pen.has_samples();
                            let captured =
                                interactive && self.transform_input(ui, index, canvas, touch_input);
                            let move_delta = if page_index == self.page {
                                self.selection_preview(index, canvas)
                            } else {
                                egui::Vec2::ZERO
                            };
                            let boxless = self.transform_active()
                                || (page_index == self.page
                                    && self.selection_outline.as_ref().is_some_and(|outline| {
                                        outline.doc == index
                                            && outline.page == self.page
                                            && outline.selected == self.selected
                                    }));
                            let handle_eligible =
                                interactive && self.transform_handles(index, canvas).is_some();
                            let transform = self
                                .resize
                                .filter(|resize| resize.doc == index && resize.page == page_index);
                            let page = &self.state.docs[index].pages[page_index];
                            canvas.paper(&painter, page);
                            let doc = &self.state.docs[index];
                            if doc.extra.contains_key("pdfAsset") {
                                match self.pdf.texture(
                                    ctx,
                                    &self.path,
                                    doc,
                                    page,
                                    rect.width() * ctx.pixels_per_point(),
                                ) {
                                    Ok(Some(texture)) => {
                                        painter.image(
                                            texture,
                                            rect,
                                            Rect::from_min_max(
                                                egui::Pos2::ZERO,
                                                egui::pos2(1., 1.),
                                            ),
                                            Color32::WHITE,
                                        );
                                    }
                                    Ok(None) if page.extra.contains_key("pdfPage") => {
                                        painter.text(
                                            rect.center_top() + vec2(0., 40.),
                                            egui::Align2::CENTER_CENTER,
                                            "Rendering PDF…",
                                            egui::FontId::proportional(16.),
                                            Color32::DARK_GRAY,
                                        );
                                    }
                                    Err(err) => {
                                        painter.text(
                                            rect.center_top() + vec2(0., 40.),
                                            egui::Align2::CENTER_CENTER,
                                            format!("PDF unavailable. {err}"),
                                            egui::FontId::proportional(16.),
                                            Color32::DARK_RED,
                                        );
                                    }
                                    Ok(None) => {}
                                }
                            } else if doc.kind == "pdf" {
                                let set = doc
                                    .extra
                                    .get("pdfSet")
                                    .and_then(Value::as_str)
                                    .unwrap_or("signals");
                                sheets::render(&painter, canvas, set, page_index);
                            }
                            let erasing = page_index == self.page
                                && !self.points.is_empty()
                                && self.pen_tool.as_deref().unwrap_or(&self.tool) == "eraser";
                            let mut erased = Vec::new();
                            let items = if erasing {
                                erased.clone_from(&page.items);
                                let config = &self.state.tools["eraser"];
                                let highlighter_only = config["highlighterOnly"] == true;
                                edit_geometry::erase_where(
                                    &mut erased,
                                    &self.points,
                                    num(config, "size", 2.) / 2.,
                                    config["mode"] == "partial",
                                    |item| !highlighter_only || item["tool"] == "highlighter",
                                );
                                &erased
                            } else {
                                &page.items
                            };
                            #[cfg(windows)]
                            let editing_item = if !self.presentation
                                && !self.confirm_close
                                && self.dialog.is_none()
                                && let Some(session) = self.text_session.as_mut()
                                && session.document == doc.id
                                && session.page == page.id
                            {
                                let result = session
                                    .events(ctx, canvas, painter.clip_rect(), ui.layer_id())
                                    .and_then(|()| session.paint(&painter, canvas));
                                match result {
                                    Ok(()) => {
                                        Some((session.source["id"].clone(), session.original_index))
                                    }
                                    Err(err) => {
                                        self.message = format!("Text editor unavailable. {err}");
                                        None
                                    }
                                }
                            } else {
                                None
                            };
                            let mut selected_bounds: Option<Rect> = None;
                            let mut selected_corners = None;
                            for (n, item) in items.iter().enumerate() {
                                #[cfg(windows)]
                                if let Some((id, original)) = &editing_item
                                    && ((id.is_string() && item["id"] == *id)
                                        || (!id.is_string() && *original == Some(n)))
                                {
                                    continue;
                                }

                                let selected = !erasing
                                    && page_index == self.page
                                    && self.selected.contains(&n);
                                let preview = transform
                                    .filter(|_| selected && item["locked"] != true)
                                    .map(|resize| {
                                        let mut preview = item.clone();
                                        resize.change.apply(
                                            &mut preview,
                                            canvas,
                                            resize.origin,
                                            self.selected.len() > 1,
                                        );
                                        preview
                                    });
                                let item = preview.as_ref().unwrap_or(item);
                                let texture =
                                    texture_for(ctx, &self.path, &mut self.textures, item);
                                let item_canvas =
                                    if selected && item["locked"] != true && transform.is_none() {
                                        Canvas {
                                            rect: canvas.rect.translate(move_delta),
                                            ..canvas
                                        }
                                    } else {
                                        canvas
                                    };
                                item_canvas.item(&painter, item, texture);
                                if page_index == self.page
                                    && let Some(link) =
                                        item["link"].as_str().filter(|link| !link.is_empty())
                                    && let Some(bounds) = item_canvas.bounds(item)
                                {
                                    let badge = Rect::from_center_size(
                                        bounds.right_top() + vec2(6., -6.),
                                        vec2(22., 22.),
                                    );
                                    painter.circle_filled(
                                        badge.center(),
                                        11.,
                                        design::tok().blue(),
                                    );
                                    painter.text(
                                        badge.center(),
                                        egui::Align2::CENTER_CENTER,
                                        "↗",
                                        egui::FontId::proportional(13.),
                                        Color32::WHITE,
                                    );
                                    if ui
                                        .interact(
                                            badge,
                                            ui.id().with(("link-badge", item["id"].as_str())),
                                            egui::Sense::click(),
                                        )
                                        .on_hover_text(format!("Open {link}"))
                                        .clicked()
                                    {
                                        self.pending_link = Some(link.to_owned());
                                    }
                                    self.link_badges.push((badge, link.to_owned()));
                                }
                                if selected && let Some(bounds) = item_canvas.bounds(item) {
                                    let corners = edit_geometry::item_corners(bounds, item);
                                    let rect = Rect::from_points(&corners);
                                    selected_bounds = Some(
                                        selected_bounds.map_or(rect, |other| other.union(rect)),
                                    );
                                    if self.selected.len() == 1 {
                                        selected_corners = Some(corners);
                                        if !boxless {
                                            painter.add(egui::Shape::closed_line(
                                                edit_geometry::item_corners(
                                                    bounds.expand(3.),
                                                    item,
                                                )
                                                .to_vec(),
                                                egui::Stroke::new(1_f32, Color32::LIGHT_BLUE),
                                            ));
                                        }
                                    }
                                }
                            }

                            if self.selected.len() > 1
                                && let Some(bounds) = selected_bounds
                            {
                                let bounds = bounds.expand(4.);
                                let mut frame = if page_index == self.page {
                                    self.multi_frame(index, canvas)
                                } else {
                                    None
                                }
                                .unwrap_or([
                                    bounds.left_top(),
                                    bounds.right_top(),
                                    bounds.right_bottom(),
                                    bounds.left_bottom(),
                                ]);
                                // While rotating, the frame turns with the content.
                                if let Some(Resize {
                                    change: SelectionChange::Rotate(delta),
                                    doc,
                                    page,
                                    ..
                                }) = self.resize
                                    && doc == index
                                    && page == page_index
                                {
                                    let center = frame[0].lerp(frame[2], 0.5);
                                    frame = frame.map(|p| edit_geometry::rotate(p, center, delta));
                                }
                                selected_corners = Some(frame);
                                if !boxless {
                                    painter.rect_stroke(
                                        bounds,
                                        4.,
                                        egui::Stroke::new(1.5_f32, design::tok().blue()),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                            }
                            if page_index == self.page
                                && !self.transform_active()
                                && let Some(outline) =
                                    self.selection_outline.as_ref().filter(|outline| {
                                        outline.doc == index
                                            && outline.page == self.page
                                            && outline.selected == self.selected
                                    })
                            {
                                let path: Vec<egui::Pos2> = outline
                                    .points
                                    .iter()
                                    .map(|p| canvas.screen(p[0], p[1]) + move_delta)
                                    .collect();
                                canvas::round_dashes(
                                    &painter,
                                    &path,
                                    egui::Stroke::new(1.8_f32, design::tok().focus()),
                                    7.,
                                    12.,
                                );
                            }
                            if handle_eligible && let Some(corners) = selected_corners {
                                self.paint_transform_handles(
                                    ui,
                                    &painter,
                                    corners,
                                    self.selection_allows_rotation(index),
                                );
                            }
                            if page_index == self.page {
                                self.paint_ruler(&painter, canvas);
                            }
                            let ruler_busy = page_index == self.page
                                && interactive
                                && self.ruler_input(ui, canvas);
                            if interactive && !captured && !ruler_busy {
                                if self.selected.is_empty()
                                    && let Some(menu) = response.context_menu(|ui| {
                                        let position = egui::Popup::position_of_id(
                                            ui.ctx(),
                                            egui::Popup::default_response_id(&response),
                                        )
                                        .map(|point| canvas.document(point));
                                        self.selection_paste_menu(ui, index, position);
                                    })
                                {
                                    self.overlays.push(menu.response.rect);
                                }
                                if !touch_input
                                    || self.pen_tool.is_some()
                                    || self.pen.first_contact().is_some()
                                {
                                    self.pointer(
                                        ui, index, canvas, &response, &painter, native_pen,
                                    );
                                }
                            }
                            if page_index == self.page && self.tool == "laser" && !self.presentation
                            {
                                let mode = self.laser_mode();
                                for (path, alpha) in self.laser.paths(self.laser_time) {
                                    paint_laser(&painter, canvas, path, mode, alpha);
                                }
                                if let Some(delay) = self.laser.repaint_delay(self.laser_time) {
                                    ctx.request_repaint_after(delay);
                                }
                            }
                        }
                        if !self.presentation
                            && self.dialog.is_none()
                            && gesture.is_none()
                            && !self.editing_text()
                        {
                            self.pen.set_area(Some(viewport));
                        }
                    });
                let mut scroll_state = view.state;
                let x = stack.clamp_x(self.page, scroll_state.offset.x);
                if x != scroll_state.offset.x {
                    scroll_state.offset.x = x;
                    scroll_state.store(ctx, view.id);
                    ctx.request_repaint();
                }
                self.touch_view = active_rect.map(|rect| TouchView {
                    page: (index, self.page),
                    rect,
                    viewport: view.inner_rect,
                    offset: rendered_offset,
                    zoom: self.zoom,
                });
                self.scroll_bottom = (view.content_size.y - view.inner_rect.height()).max(0.);
                if append_page {
                    self.add_page(index);
                }
            });
        if self.page_pull.visible() {
            egui::Area::new(egui::Id::new("pull-to-add-page"))
                .pivot(egui::Align2::CENTER_BOTTOM)
                .fixed_pos(navigator.center_top() - vec2(0., 8.))
                .order(egui::Order::Foreground)
                .interactable(false)
                .show(ctx, |ui| {
                    design::glass(design::Material::Thin).show(ui, |ui| {
                        ui.label(if self.page_pull.ready() {
                            "Release to add a page"
                        } else {
                            "Keep pulling to add a page"
                        });
                    });
                });
        }
        self.selection_toolbar(ctx, index, navigator.top() - 8.);
        if self.dialog.is_none()
            && !self.confirm_close
            && !self.editing_text()
            && !ctx.wants_keyboard_input()
        {
            self.shortcuts(ctx, index);
        }
    }

    /// Undo and redo stay on screen at the top left of the page, always.
    fn history_capsule(&mut self, ctx: &egui::Context, index: usize, viewport: Rect) -> Rect {
        let (can_undo, can_redo) = self
            .history
            .get(&self.state.docs[index].id)
            .map_or((false, false), |history| {
                (!history.undo.is_empty(), !history.redo.is_empty())
            });
        let controls_bottom = self.top_bar.bottom() + if self.tools_wrapped { TOP_ROW } else { 0. };
        let capsule = egui::Area::new(egui::Id::new("history-capsule"))
            .pivot(egui::Align2::LEFT_TOP)
            .fixed_pos(egui::pos2(
                viewport.left() + 12.,
                (viewport.top() + 10.).max(controls_bottom + 8.),
            ))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                design::glass(design::Material::Chrome)
                    .pad(egui::Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.;
                            for (icon, label, redo, enabled) in [
                                ("undo", "Undo", false, can_undo),
                                ("redo", "Redo", true, can_redo),
                            ] {
                                let clicked = ui
                                    .add_enabled_ui(enabled, |ui| {
                                        tool_icons::button(
                                            ui,
                                            "Command",
                                            icon,
                                            label,
                                            if enabled {
                                                design::tok().ink.primary
                                            } else {
                                                design::tok().ink.secondary
                                            },
                                            false,
                                        )
                                    })
                                    .inner
                                    .clicked();
                                if clicked {
                                    self.undo(index, redo);
                                }
                            }
                        });
                    });
            });
        capsule.response.rect
    }

    fn page_navigator(&mut self, ctx: &egui::Context, index: usize, viewport: Rect) -> Rect {
        let now = ctx.input(|input| input.time);
        let seen = self.touch_view.map(|view| (view.page.1, view.offset));
        let scrolled = seen != self.nav_seen_view;
        self.nav_seen_view = seen;
        let near = ctx
            .input(|input| input.pointer.hover_pos())
            .is_some_and(|pos| {
                self.nav_rect.is_positive() && self.nav_rect.expand(48.).contains(pos)
            });
        let menu_open = egui::Popup::is_any_open(ctx) && near;
        if scrolled || near || menu_open || self.nav_last_active <= 0. {
            self.nav_last_active = now;
        }
        let idle = now - self.nav_last_active;
        let visible = self.presentation || idle < NAV_IDLE_SECONDS;
        let alpha =
            ctx.animate_bool_with_time(egui::Id::new("page-navigator-visible"), visible, 0.25);
        if visible && !self.presentation {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                (NAV_IDLE_SECONDS - idle).max(0.) + 0.05,
            ));
        }
        if alpha <= 0.02 {
            // Hidden: the pen can write where the bar was.
            return Rect::from_center_size(viewport.center_bottom(), egui::Vec2::ZERO);
        }
        let navigator = egui::Area::new(egui::Id::new("page-navigator"))
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(viewport.center_bottom() - vec2(0., 12.))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.set_opacity(alpha);
                design::glass(design::Material::Thin).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.;
                        let count = self.state.docs[index].pages.len();
                        let arrow = |ui: &mut egui::Ui, enabled, direction, label| {
                            ui.add_enabled_ui(enabled, |ui| {
                                tool_icons::button(
                                    ui,
                                    "Command",
                                    direction,
                                    label,
                                    design::tok().ink.secondary,
                                    false,
                                )
                            })
                            .inner
                            .clicked()
                        };
                        if arrow(ui, self.page > 0, "up", "Previous page") {
                            self.change_page(index, self.page - 1);
                        }
                        let suffix = if self.presentation { "" } else { " ▾" };
                        let indicator =
                            egui::RichText::new(format!("{} / {count}{suffix}", self.page + 1))
                                .monospace()
                                .size(12.)
                                .color(design::tok().ink.primary);
                        if self.presentation {
                            ui.label(indicator);
                        } else {
                            let pages = ui
                                .add(egui::Button::new(indicator).min_size(vec2(62., 44.)))
                                .on_hover_text("Page actions");
                            if let Some(menu) = egui::Popup::menu(&pages)
                                .frame(glass::tool_surface().corner_radius(12).inner_margin(8))
                                .show(|ui| Self::page_actions(ui, self.page, count))
                            {
                                self.overlays.push(menu.response.rect);
                                if let Some(action) = menu.inner {
                                    self.manage_page(index, self.page, action);
                                }
                            }
                        }
                        if arrow(ui, self.page + 1 < count, "down", "Next page") {
                            self.change_page(index, self.page + 1);
                        }
                        if !self.presentation {
                            toolbar_divider(ui, false);
                            let add = tool_icons::button(
                                ui,
                                "Command",
                                "plus",
                                "Add page",
                                design::tok().ink.secondary,
                                false,
                            );
                            let mut choice = None;
                            if let Some(menu) = egui::Popup::menu(&add)
                                .frame(glass::tool_surface().inner_margin(8))
                                .show(|ui| {
                                    ui.set_width(240.);
                                    ui.label(egui::RichText::new("Add page").strong());
                                    ui.horizontal(|ui| {
                                        for (label, action) in [
                                            ("Before", PageAction::Above),
                                            ("After", PageAction::Below),
                                            ("At end", PageAction::End),
                                        ] {
                                            if ui
                                                .add(
                                                    egui::Button::new(label)
                                                        .min_size(vec2(70., 36.)),
                                                )
                                                .clicked()
                                            {
                                                choice = Some((action, false));
                                                ui.close();
                                            }
                                        }
                                    });
                                    ui.label(
                                        egui::RichText::new(
                                            "New pages copy this page's template and color.",
                                        )
                                        .size(11.)
                                        .color(design::tok().ink.secondary),
                                    );
                                    ui.separator();
                                    if Self::menu_action(
                                        ui,
                                        "Command",
                                        "page",
                                        "After, with another template…",
                                        None,
                                        false,
                                    ) {
                                        choice = Some((PageAction::Below, true));
                                        ui.close();
                                    }
                                })
                            {
                                self.overlays.push(menu.response.rect);
                            }
                            if let Some((action, choose)) = choice {
                                self.manage_page(index, self.page, action);
                                if choose {
                                    let page = &self.state.docs[index].pages[self.page];
                                    self.template.clone_from(&page.template);
                                    self.template_group = template_group(&page.template);
                                    self.paper.clone_from(&page.color);
                                    self.dialog = Some(Dialog::Page);
                                }
                            }
                        }
                    });
                });
            });
        let rect = navigator.response.rect;
        self.nav_rect = rect;
        if navigator.response.contains_pointer() {
            self.nav_last_active = now;
        }
        if alpha > 0.5 {
            self.overlays.push(rect);
        }
        rect
    }

    /// The tools of the top bar in the user's order, split into the ones shown on
    /// the bar and the ones kept in the ⋯ menu. At least one tool stays on the bar.
    fn toolbar_layout(&self) -> (Vec<&'static str>, Vec<&'static str>) {
        let saved = self.state.settings.get("toolbar");
        let names = |key: &str| -> Vec<String> {
            saved
                .and_then(|layout| layout[key].as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|name| name.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut order: Vec<&'static str> = names("order")
            .iter()
            .filter_map(|name| TOOLBAR_TOOLS.iter().copied().find(|tool| tool == name))
            .collect();
        order.dedup();
        for tool in TOOLBAR_TOOLS {
            if !order.contains(&tool) {
                order.push(tool);
            }
        }
        let hidden: Vec<String> = if saved.is_some() {
            names("hidden")
        } else {
            vec!["Image".into(), "Tape".into()]
        };
        let (mut shown, mut kept): (Vec<_>, Vec<_>) = order
            .into_iter()
            .partition(|tool| !hidden.iter().any(|name| name == tool));
        if shown.is_empty() {
            shown.push(kept.remove(0));
        }
        (shown, kept)
    }

    fn save_toolbar_layout(&mut self, order: &[&str], hidden: &[&str]) {
        self.state
            .settings
            .insert("toolbar".into(), json!({"order": order, "hidden": hidden}));
        self.save(false);
    }

    /// The body of the Customize toolbar dialog: order, show or hide, reset.
    fn toolbar_customize_body(&mut self, ui: &mut egui::Ui) {
        let (shown, kept) = self.toolbar_layout();
        let mut order: Vec<&'static str> = Vec::new();
        order.extend(&shown);
        // Rebuild the full order the way it is saved, hidden tools in their own slots.
        let mut full: Vec<&'static str> = self
            .state
            .settings
            .get("toolbar")
            .and_then(|layout| layout["order"].as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|n| {
                        TOOLBAR_TOOLS
                            .iter()
                            .copied()
                            .find(|t| Some(*t) == n.as_str())
                    })
                    .collect()
            })
            .unwrap_or_default();
        for tool in TOOLBAR_TOOLS {
            if !full.contains(&tool) {
                full.push(tool);
            }
        }
        let mut hidden: Vec<&'static str> = kept.clone();
        let mut changed = false;
        ui.label(
            egui::RichText::new(
                "Choose which tools sit on the top bar and in what order. Hidden tools stay in the ⋯ menu.",
            )
            .size(12.)
            .color(design::tok().ink.secondary),
        );
        let last = full.len().saturating_sub(1);
        for position in 0..full.len() {
            let tool = full[position];
            ui.horizontal(|ui| {
                ui.set_min_height(44.);
                let mut shows = !hidden.contains(&tool);
                let only = shows && shown.len() == 1;
                if ui
                    .add_enabled(!only, egui::Checkbox::new(&mut shows, ""))
                    .on_disabled_hover_text("At least one tool must stay on the bar")
                    .changed()
                {
                    if shows {
                        hidden.retain(|name| *name != tool);
                    } else {
                        hidden.push(tool);
                    }
                    changed = true;
                }
                ui.allocate_ui_with_layout(
                    vec2(170., 44.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(toolbar_tool_name(tool));
                    },
                );
                if tool_icons::button(
                    ui,
                    "Command",
                    "up",
                    "Move earlier",
                    design::tok().ink.secondary,
                    false,
                )
                .clicked()
                    && position > 0
                {
                    full.swap(position, position - 1);
                    changed = true;
                }
                if tool_icons::button(
                    ui,
                    "Command",
                    "down",
                    "Move later",
                    design::tok().ink.secondary,
                    false,
                )
                .clicked()
                    && position < last
                {
                    full.swap(position, position + 1);
                    changed = true;
                }
            });
        }
        ui.separator();
        if ui.button("Reset to the default toolbar").clicked() {
            self.state.settings.remove("toolbar");
            self.save(false);
            return;
        }
        if changed {
            self.save_toolbar_layout(&full, &hidden);
        }
    }

    fn floating_tools(&mut self, ctx: &egui::Context, index: usize, viewport: Rect) {
        if self.presentation {
            self.tool_popup = None;
            return;
        }
        let id = egui::Id::new("fixed-drawing-toolbar");
        let screen = ctx.content_rect();
        let docked = self.top_bar.is_positive();
        // The tools share the top row with the notebook capsule, centred when there is room.
        // When the notebook capsule leaves too little room, the tools take their own row
        // below it instead of covering its buttons.
        let wrapped = self.toolbar_wraps(screen);
        if wrapped != self.tools_wrapped {
            self.tools_wrapped = wrapped;
            ctx.request_repaint();
        }
        let row_y = if !docked {
            screen.top() + 30.
        } else if wrapped {
            self.top_bar.top() + TOP_ROW + TOP_ROW / 2. - 2.
        } else {
            self.top_bar.center().y + 2.
        };
        let left_limit = if docked && !wrapped {
            self.header_right + 12.
        } else {
            screen.left() + 8.
        };
        let previous = egui::AreaState::load(ctx, id).map_or(520., |state| state.rect().width());
        let compact = screen.right() - 8. - left_limit < TOOLS_FULL_WIDTH;
        let left = (screen.center().x - previous / 2.).max(left_limit);
        let (shown, kept) = self.toolbar_layout();
        let (bar, spill) = shown.split_at(if compact {
            5.min(shown.len())
        } else {
            shown.len()
        });
        let overflow: Vec<&'static str> = spill.iter().chain(&kept).copied().collect();
        let mut menu = None;
        let mut zoom = None;
        let panel = egui::Area::new(id)
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::LEFT_CENTER)
            .fixed_pos(egui::pos2(left, row_y))
            .show(ctx, |ui| {
                design::glass(design::Material::Chrome)
                    .pad(egui::Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.;
                            for (n, &group) in bar.iter().enumerate() {
                                if n == 5 {
                                    toolbar_divider(ui, false);
                                }
                                self.group_button(ui, group);
                            }
                            toolbar_divider(ui, false);
                            let fullscreen = if self.writing { "exit" } else { "" };
                            if tool_icons::button(
                                ui,
                                "Fullscreen",
                                fullscreen,
                                "Toggle fullscreen writing",
                                design::tok().ink.secondary,
                                self.writing,
                            )
                            .clicked()
                            {
                                self.tool_popup = None;
                                self.writing = !self.writing;
                                ui.ctx()
                                    .send_viewport_cmd(egui::ViewportCommand::Fullscreen(
                                        self.writing,
                                    ));
                            }
                            let more = tool_icons::button(
                                ui,
                                "Command",
                                "more",
                                "More tools and zoom",
                                design::tok().ink.secondary,
                                false,
                            );
                            menu = egui::Popup::menu(&more)
                                .frame(glass::tool_surface().inner_margin(8))
                                .show(|ui| {
                                    ui.set_width(236.);
                                    for &group in &overflow {
                                        ui.horizontal(|ui| {
                                            self.group_button(ui, group);
                                            ui.label(toolbar_tool_name(group));
                                        });
                                    }
                                    if Self::menu_action(
                                        ui,
                                        "Command",
                                        "",
                                        "Customize toolbar…",
                                        None,
                                        false,
                                    ) {
                                        self.dialog = Some(Dialog::ToolbarCustomize);
                                        ui.close();
                                    }
                                    let ruler_label = if self.ruler.is_some() {
                                        "Hide ruler"
                                    } else {
                                        "Show ruler"
                                    };
                                    if Self::menu_action(
                                        ui,
                                        "Command",
                                        "",
                                        ruler_label,
                                        None,
                                        false,
                                    ) {
                                        self.ruler = if self.ruler.is_some() {
                                            None
                                        } else {
                                            Some(self.ruler_start(index))
                                        };
                                        ui.close();
                                    }
                                    ui.separator();
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "Zoom {:.0}%",
                                                self.zoom * 100.
                                            ))
                                            .strong(),
                                        );
                                        if ui.button(" − ").on_hover_text("Zoom out").clicked() {
                                            zoom = Some((zoom_step(self.zoom, false), false));
                                        }
                                        if ui.button(" + ").on_hover_text("Zoom in").clicked() {
                                            zoom = Some((zoom_step(self.zoom, true), false));
                                        }
                                    });
                                    let [w, h] = self.state.docs[index].page_dimensions(self.page);
                                    let reading = reading_area(viewport.size(), 12., None);
                                    let fit_width = (reading.width() - 24.) / w;
                                    let fit_height = reading.height() / h;
                                    ui.horizontal_wrapped(|ui| {
                                        for (label, value, fit) in [
                                            ("Fit page", fit_width.min(fit_height), true),
                                            ("Fit width", fit_width, true),
                                            ("100%", 1., false),
                                            ("200%", 2., false),
                                            ("400%", 4., false),
                                            ("800%", 8., false),
                                        ] {
                                            if ui.button(label).clicked() {
                                                zoom = Some((value, fit));
                                                ui.close();
                                            }
                                        }
                                    });
                                })
                                .map(|popup| popup.response.rect);
                        });
                    });
            });
        let toolbar = panel.response.rect;
        self.overlays.push(toolbar);
        if let Some(rect) = menu {
            self.overlays.push(rect);
        }
        if zoom.is_some() {
            self.pending_zoom = zoom;
        }
        if let Some(group) = self.tool_popup {
            self.show_tool_popup(ctx, index, viewport, toolbar, false, group);
        }
    }

    fn toolbar_wraps(&self, screen: Rect) -> bool {
        self.top_bar.is_positive()
            && screen.right() - 8. - (self.header_right + 12.) < TOOLS_FULL_WIDTH
    }

    /// The tool the rail edits: the active one, or the last pen when the active tool
    /// (selection, hand, laser, image) has no ink options.
    fn rail_target(&self) -> String {
        if matches!(
            tool_group(&self.tool),
            "Image" | "Select" | "Laser" | "Hand" | "Tape"
        ) {
            self.last_pen.clone()
        } else {
            self.tool.clone()
        }
    }

    /// The three quick sizes for a tool, each with its own line style.
    fn rail_slots(&self, tool: &str) -> [(f32, String); 3] {
        let saved = self
            .state
            .tools
            .get(tool)
            .map(|config| &config["railSlots"]);
        let defaults = rail_sizes(tool);
        std::array::from_fn(|i| {
            let slot = saved.map(|slots| &slots[i]);
            let size = slot
                .and_then(|slot| slot["size"].as_f64())
                .map_or(defaults[i], |size| (size as f32).clamp(0.4, 64.));
            let style = slot
                .and_then(|slot| slot["style"].as_str())
                .filter(|style| matches!(*style, "solid" | "dashed" | "dotted"))
                .unwrap_or("solid")
                .to_owned();
            (size, style)
        })
    }

    fn tool_options_rail(&mut self, ctx: &egui::Context) {
        if !tool_settings_sidebar_visible(&self.tool) {
            self.rail_details = false;
            self.rail_details_rects.clear();
            return;
        }
        let target = self.rail_target();
        let group = tool_group(&target);
        let styled = matches!(
            target.as_str(),
            "ballpoint" | "fountain" | "brush" | "pencil" | "monoline" | "shapes"
        );
        let side = self
            .state
            .settings
            .get("toolbarSide")
            .and_then(Value::as_str)
            .unwrap_or("left")
            .to_owned();
        let right = side == "right";
        let bottom = side == "bottom";
        let mut moved_to: Option<&'static str> = None;
        let palette = self.palette_colors();
        let slots = self.rail_slots(&target);
        let config = self.state.tools.get(&target).unwrap_or(&Value::Null);
        let current_size = num(config, "size", 2.);
        let current_style = config["strokeStyle"].as_str().unwrap_or("solid").to_owned();
        let current_color = config["color"].as_str().unwrap_or("#2563eb").to_owned();
        let sizes = slots.clone().map(|slot| slot.0);
        let remembered = config["railSlot"]
            .as_u64()
            .map(|slot| slot as usize)
            .filter(|&i| {
                i < 3
                    && (current_size / slots[i].0.max(0.01) - 1.).abs() < 0.02
                    && (!styled || slots[i].1 == current_style)
            });
        let nearest = remembered.or_else(|| {
            rail_nearest_size(sizes, current_size)
                .filter(|&i| !styled || slots[i].1 == current_style)
        });
        let favorites = self.saved_pen_favorites();
        let current_favorite = self.current_pen_favorite();
        let current_kind = self.state.tools["shapes"]["kind"]
            .as_str()
            .unwrap_or("rect")
            .to_owned();
        let mut pick_favorite = None;
        let mut pick_kind = None;
        let mut pick_eraser_mode = None;
        let mut edit_color = None;
        let mut pick_slot = None;
        let mut edit_stroke: Option<(usize, Rect)> = None;
        let mut pick_color = None;
        let mut add_color = None;
        let mut toggle = false;
        let mut details_button = None;
        let mut add_popup = None;
        let mut pill_rect = Rect::NOTHING;
        let body = |ui: &mut egui::Ui| {
            let length_id = egui::Id::new(if bottom {
                "tool-rail-width"
            } else {
                "tool-rail-height"
            });
            let previous = ui
                .data(|data| data.get_temp::<f32>(length_id))
                .unwrap_or(0.);
            let screen = ui.ctx().content_rect();
            let available = if bottom {
                (screen.width() - 16.).max(80.)
            } else {
                (screen.height() - 16.).max(80.)
            };
            let outer = if bottom {
                egui::Layout::left_to_right(egui::Align::Center)
            } else {
                egui::Layout::top_down(egui::Align::Min)
            };
            ui.with_layout(outer, |ui| {
                let pill = design::glass(design::Material::Chrome)
                    .pad(egui::Margin::symmetric(4, 8))
                    .show(ui, |ui| {
                        let line = if bottom {
                            egui::Layout::left_to_right(egui::Align::Center)
                        } else {
                            egui::Layout::top_down(egui::Align::Center)
                        };
                        if bottom {
                            ui.set_height(44.);
                        } else {
                            ui.set_width(44.);
                        }
                        ui.spacing_mut().scroll = compact_scrollbars();
                        ui.with_layout(line, |ui| {
                            // Drag the grip to move the rail to the left, right or bottom edge.
                            let grip = ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new(if bottom { "⋮" } else { "⋯" })
                                            .size(14.)
                                            .color(design::tok().ink.secondary),
                                    )
                                    .sense(egui::Sense::drag()),
                                )
                                .on_hover_text("Drag to move the rail to another edge");
                            if grip.dragged() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                            }
                            if grip.drag_stopped()
                                && let Some(pos) = ui.ctx().pointer_latest_pos()
                            {
                                let screen = ui.ctx().content_rect();
                                moved_to =
                                    Some(if pos.y > screen.bottom() - screen.height() * 0.22 {
                                        "bottom"
                                    } else if pos.x > screen.center().x {
                                        "right"
                                    } else {
                                        "left"
                                    });
                            }
                            egui::ScrollArea::new([bottom, !bottom])
                                .max_height((available - 76.).max(80.))
                                .max_width((available - 76.).max(80.))
                                .show(ui, |ui| {
                                    ui.with_layout(line, |ui| {
                                        ui.spacing_mut().item_spacing =
                                            if bottom { vec2(6., 0.) } else { vec2(0., 6.) };
                                        if group == "Pen" {
                                            let label = tool_choices("Pen")
                                                .iter()
                                                .find_map(|&(tool, name)| {
                                                    (tool == target).then_some(name)
                                                })
                                                .unwrap_or("Pen");
                                            // Like Goodnotes: tapping the active pen opens its settings.
                                            if tool_icons::button(
                                                ui,
                                                "Pen",
                                                &target,
                                                &format!("{label} · pen settings"),
                                                design::tok().ink.primary,
                                                self.tool == target,
                                            )
                                            .clicked()
                                            {
                                                toggle = true;
                                            }
                                            for favorite in favorites.iter().take(4) {
                                                let name = tool_choices("Pen")
                                                    .iter()
                                                    .find_map(|&(tool, name)| {
                                                        (tool == favorite.tool).then_some(name)
                                                    })
                                                    .unwrap_or("Pen");
                                                if tool_icons::button(
                                                    ui,
                                                    "Pen",
                                                    &favorite.tool,
                                                    &format!(
                                                        "Favorite · {name} {:.1}",
                                                        favorite.size
                                                    ),
                                                    color(&favorite.color, design::tok().blue()),
                                                    current_favorite.as_ref() == Some(favorite),
                                                )
                                                .clicked()
                                                {
                                                    pick_favorite = Some(favorite.clone());
                                                }
                                            }
                                            toolbar_divider(ui, !bottom);
                                        } else if group == "Shapes" {
                                            for &(key, name) in tool_choices("Shapes") {
                                                let active = current_kind == key;
                                                if tool_icons::button(
                                                    ui,
                                                    "Shapes",
                                                    key,
                                                    name,
                                                    if active {
                                                        design::tok().ink.primary
                                                    } else {
                                                        design::tok().ink.secondary
                                                    },
                                                    active,
                                                )
                                                .clicked()
                                                {
                                                    pick_kind = Some(key);
                                                }
                                            }
                                            toolbar_divider(ui, !bottom);
                                        } else if group == "Eraser" {
                                            for &(mode, label) in tool_choices("Eraser") {
                                                let active = config["mode"] == mode;
                                                if tool_icons::button(
                                                    ui,
                                                    "Eraser",
                                                    mode,
                                                    label,
                                                    if active {
                                                        design::tok().ink.primary
                                                    } else {
                                                        design::tok().ink.secondary
                                                    },
                                                    active,
                                                )
                                                .clicked()
                                                {
                                                    pick_eraser_mode = Some(mode);
                                                }
                                            }
                                            toolbar_divider(ui, !bottom);
                                        }
                                        for (level, (size, style)) in slots.iter().enumerate() {
                                            let style =
                                                if styled { style.as_str() } else { "solid" };
                                            let button = rail_size_button(
                                                ui,
                                                *size,
                                                style,
                                                nearest == Some(level),
                                            );
                                            if button.clicked() {
                                                if nearest == Some(level) {
                                                    edit_stroke = Some((level, button.rect));
                                                } else {
                                                    pick_slot = Some(level);
                                                }
                                            }
                                        }
                                        if group != "Eraser" {
                                            toolbar_divider(ui, !bottom);
                                            for (slot, hex) in palette.iter().enumerate() {
                                                let active =
                                                    current_color.eq_ignore_ascii_case(hex);
                                                let response = rail_color_button(ui, hex, active);
                                                if response.clicked() {
                                                    if active {
                                                        edit_color = Some((slot, response.rect));
                                                    } else {
                                                        pick_color = Some(hex.clone());
                                                    }
                                                }
                                            }
                                            let add = tool_icons::button(
                                                ui,
                                                "Command",
                                                "plus",
                                                "Add a color",
                                                design::tok().ink.secondary,
                                                false,
                                            );
                                            let draft_id = add.id.with("rail-palette-draft");
                                            if add.clicked() {
                                                ui.data_mut(|data| {
                                                    data.insert_temp(
                                                        draft_id,
                                                        color(&current_color, design::tok().blue()),
                                                    );
                                                });
                                            }
                                            add_popup = egui::Popup::menu(&add)
                                                .close_behavior(
                                                    egui::PopupCloseBehavior::CloseOnClickOutside,
                                                )
                                                .show(|ui| {
                                                    let mut tint = ui
                                                        .data(|data| {
                                                            data.get_temp::<Color32>(draft_id)
                                                        })
                                                        .unwrap_or(design::tok().blue());
                                                    egui::color_picker::color_picker_color32(
                                                        ui,
                                                        &mut tint,
                                                        egui::color_picker::Alpha::Opaque,
                                                    );
                                                    ui.data_mut(|data| {
                                                        data.insert_temp(draft_id, tint)
                                                    });
                                                    if ui.button("Add color").clicked() {
                                                        add_color = Some(palette_hex(tint));
                                                        ui.close();
                                                    }
                                                })
                                                .map(|popup| popup.response.rect);
                                        }
                                    });
                                });
                        });
                        ui.with_layout(line, |ui| {
                            toolbar_divider(ui, !bottom);
                            let more = tool_icons::button(
                                ui,
                                "Command",
                                "more",
                                "Favorites, quick sizes and more options",
                                design::tok().ink.secondary,
                                self.rail_details,
                            );
                            toggle |= more.clicked();
                            details_button = Some(more.rect);
                        });
                    });
                pill_rect = pill.response.rect;
                let length = if bottom {
                    pill_rect.width()
                } else {
                    pill_rect.height()
                };
                if (length - previous).abs() > 0.5 {
                    ui.data_mut(|data| data.insert_temp(length_id, length));
                    ui.ctx().request_repaint();
                }
            });
        };
        let frame = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 8));
        let screen = ctx.content_rect();
        let (pivot, position) = if bottom {
            (
                egui::Align2::CENTER_BOTTOM,
                egui::pos2(screen.center().x, screen.bottom() - 8.),
            )
        } else if right {
            (
                egui::Align2::RIGHT_CENTER,
                egui::pos2(screen.right() - 8., screen.center().y),
            )
        } else {
            (
                egui::Align2::LEFT_CENTER,
                egui::pos2(screen.left() + 8., screen.center().y),
            )
        };
        egui::Area::new(egui::Id::new("tool-options-rail"))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(position)
            .show(ctx, |ui| frame.show(ui, body));
        if let Some(edge) = moved_to.filter(|edge| *edge != side) {
            self.state
                .settings
                .insert("toolbarSide".into(), json!(edge));
            self.rail_details = false;
            self.save(false);
        }
        let rail = pill_rect;
        self.overlays.push(rail);
        if let Some(rect) = add_popup {
            self.overlays.push(rect);
        }
        let mut select_target = false;
        self.rail_color_editor(ctx, &target, edit_color, rail);
        self.rail_stroke_editor(ctx, &target, styled, edit_stroke, rail);
        if let Some(favorite) = pick_favorite {
            self.recall_pen_favorite(&favorite);
        }
        if let Some(kind) = pick_kind
            && let Some(Value::Object(config)) = self.state.tools.get_mut("shapes")
        {
            config.insert("kind".into(), json!(kind));
            self.tool = "shapes".into();
            self.save(false);
        }
        if let Some(mode) = pick_eraser_mode {
            self.state.tools["eraser"]["mode"] = json!(mode);
            self.tool = "eraser".into();
            self.save(false);
        }
        if let Some(hex) = add_color {
            let mut colors = palette;
            if !colors.iter().any(|known| known.eq_ignore_ascii_case(&hex)) {
                colors.push(hex.clone());
                self.save_palette(&colors);
            }
            pick_color = Some(hex);
        }
        if (pick_slot.is_some() || pick_color.is_some())
            && let Some(Value::Object(config)) = self.state.tools.get_mut(&target)
        {
            if let Some(level) = pick_slot {
                let (size, style) = &slots[level];
                config.insert("size".into(), json!(size));
                config.insert("railSlot".into(), json!(level));
                if styled {
                    config.insert("strokeStyle".into(), json!(style));
                }
            }
            if let Some(hex) = pick_color {
                config.insert("color".into(), json!(hex));
            }
            select_target = true;
            self.save(false);
        }
        if toggle {
            self.rail_details = !self.rail_details;
            select_target |= self.rail_details;
        }
        if select_target && self.tool != target {
            self.finish_text(false);
            self.tool.clone_from(&target);
            self.points.clear();
        }
        let pressed = ctx.input(|input| {
            input
                .pointer
                .press_origin()
                .filter(|_| input.pointer.any_pressed())
        });
        let outside = pressed.is_some_and(|pos| {
            !details_button.is_some_and(|rect| rect.contains(pos))
                && !self
                    .rail_details_rects
                    .iter()
                    .any(|rect| rect.contains(pos))
        });
        if self.rail_details
            && ((!toggle && outside)
                || ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)))
        {
            self.rail_details = false;
        }
        if !self.rail_details {
            self.rail_details_rects.clear();
            return;
        }
        let first = self.overlays.len();
        let height = (ctx.content_rect().bottom() - rail.top() - 72.).max(160.);
        let (pivot, position) = if bottom {
            (
                egui::Align2::CENTER_BOTTOM,
                rail.center_top() - vec2(0., 10.),
            )
        } else if right {
            (egui::Align2::RIGHT_TOP, rail.left_top() + vec2(-10., 0.))
        } else {
            (egui::Align2::LEFT_TOP, rail.right_top() + vec2(10., 0.))
        };
        let details = egui::Area::new(egui::Id::new("tool-rail-details"))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(position)
            .constrain(true)
            .show(ctx, |ui| {
                design::glass(design::Material::Regular)
                    .pad(10)
                    .show(ui, |ui| {
                        ui.set_width(250.);
                        ui.spacing_mut().scroll = visible_scrollbars();
                        ui.spacing_mut().slider_width = 110.;
                        // A visible track: the default one vanishes on the dark panel.
                        ui.visuals_mut().widgets.inactive.bg_fill = Color32::from_rgb(70, 84, 110);
                        ui.visuals_mut().widgets.hovered.bg_fill = Color32::from_rgb(88, 104, 134);
                        egui::ScrollArea::vertical()
                            .id_salt("tool-rail-details-scroll")
                            .max_height(height)
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                            )
                            .show(ui, |ui| {
                                if group == "Pen" {
                                    self.pen_settings_header(ui, &target);
                                    ui.separator();
                                    self.pen_favorites(ui);
                                    ui.separator();
                                }
                                if target == "text" {
                                    self.text_settings(ui);
                                    ui.separator();
                                }
                                if let Some(rect) = self.tool_properties(ui, true) {
                                    self.overlays.push(rect);
                                }
                                if group == "Eraser" {
                                    ui.separator();
                                    self.eraser_settings(ui);
                                } else {
                                    ui.separator();
                                    self.tool_palette(ui);
                                }
                                ui.separator();
                                ui.horizontal(|ui| {
                                    ui.label("Rail");
                                    for (edge, label) in
                                        [("left", "Left"), ("right", "Right"), ("bottom", "Bottom")]
                                    {
                                        if ui.selectable_label(side == edge, label).clicked()
                                            && side != edge
                                        {
                                            self.state
                                                .settings
                                                .insert("toolbarSide".into(), json!(edge));
                                            self.save(false);
                                        }
                                    }
                                });
                            });
                    });
            });
        self.overlays.push(details.response.rect);
        self.rail_details_rects = self.overlays[first..].to_vec();
    }

    fn select_pen(&mut self, tool: &str) {
        if self.tool != tool {
            self.finish_text(false);
            self.points.clear();
        }
        self.last_pen = tool.into();
        self.tool = tool.into();
        self.state.settings.insert("lastPen".into(), json!(tool));
        self.save(false);
    }

    /// Goodnotes-style pen panel: a live stroke preview, the pen types, stabilization
    /// and Draw and Hold, all next to the pen instead of in Settings.
    fn pen_settings_header(&mut self, ui: &mut egui::Ui, pen: &str) {
        let name = tool_choices("Pen")
            .iter()
            .find_map(|&(tool, name)| (tool == pen).then_some(name))
            .unwrap_or("Pen");
        ui.label(egui::RichText::new(name).strong().size(14.));
        let config = self.state.tools.get(pen).cloned().unwrap_or(Value::Null);
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 64.), egui::Sense::hover());
        ui.painter().rect_filled(rect, 10., design::tok().bg.canvas);
        let points: Vec<Value> = (0..=40)
            .map(|i| {
                let t = i as f32 / 40.;
                let x = 18. + t * (rect.width() - 36.);
                let y = rect.height() / 2. - (t * std::f32::consts::TAU).sin() * 14.;
                json!([x, y, 0.35 + 0.5 * (t * std::f32::consts::PI).sin()])
            })
            .collect();
        let sample = json!({"type":"stroke","tool":pen,"pts":points,
            "color":config["color"].as_str().unwrap_or("#2563eb"),
            "size":num(&config, "size", 2.),
            "opacity":num(&config, "opacity", 1.),
            "style":config["strokeStyle"].as_str().unwrap_or("solid")});
        Canvas { rect, zoom: 1. }.item(&ui.painter().with_clip_rect(rect), &sample, None);
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(2., 2.);
            for &(tool, label) in tool_choices("Pen") {
                let active = tool == pen;
                if tool_icons::button(
                    ui,
                    "Pen",
                    tool,
                    label,
                    if active {
                        design::tok().ink.primary
                    } else {
                        design::tok().ink.secondary
                    },
                    active,
                )
                .clicked()
                {
                    chosen = Some(tool);
                }
            }
        });
        if let Some(tool) = chosen {
            self.select_pen(tool);
        }
        let mut smoothing = self.state.settings["smoothing"].as_f64().unwrap_or(40.);
        if ui
            .add(
                egui::Slider::new(&mut smoothing, 0.0..=100.)
                    .text("Stabilization")
                    .fixed_decimals(0)
                    .suffix("%"),
            )
            .changed()
        {
            self.state
                .settings
                .insert("smoothing".into(), json!(smoothing));
            self.save(false);
        }
        let mut hold = self.state.settings["drawAndHold"] != false;
        if ui.checkbox(&mut hold, "Draw and hold for shapes").changed() {
            self.state
                .settings
                .insert("drawAndHold".into(), json!(hold));
            self.save(false);
        }
        ui.label(egui::RichText::new("Pen gestures").strong());
        for (key, label, default, hint) in [
            (
                "circleLasso",
                "Circle to lasso",
                true,
                "Draw a loop around ink, lift, then press and hold on the loop to select.",
            ),
            (
                "scribbleErase",
                "Scribble to erase",
                false,
                "Zigzag over pen writing to erase it.",
            ),
        ] {
            let mut on = self
                .state
                .settings
                .get(key)
                .and_then(Value::as_bool)
                .unwrap_or(default);
            if ui.checkbox(&mut on, label).on_hover_text(hint).changed() {
                self.state.settings.insert(key.into(), json!(on));
                self.save(false);
            }
        }
    }

    /// Tapping the selected colour in the rail replaces that palette slot, as in Goodnotes.
    fn rail_color_editor(
        &mut self,
        ctx: &egui::Context,
        tool: &str,
        clicked: Option<(usize, Rect)>,
        rail: Rect,
    ) {
        if let Some((slot, anchor)) = clicked {
            self.rail_color_edit = if self.rail_color_edit.map(|(open, _)| open) == Some(slot) {
                None
            } else {
                Some((slot, anchor))
            };
        }
        let Some((slot, anchor)) = self.rail_color_edit else {
            return;
        };
        let pressed = ctx.input(|input| {
            input
                .pointer
                .press_origin()
                .filter(|_| input.pointer.any_pressed())
        });
        if clicked.is_none()
            && (pressed
                .is_some_and(|pos| !self.rail_color_popup.contains(pos) && !rail.contains(pos))
                || ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)))
        {
            self.rail_color_edit = None;
            return;
        }
        let side = self
            .state
            .settings
            .get("toolbarSide")
            .and_then(Value::as_str)
            .unwrap_or("left");
        let (pivot, position) = if side == "bottom" {
            (
                egui::Align2::CENTER_BOTTOM,
                egui::pos2(anchor.center().x, rail.top() - 10.),
            )
        } else if side == "right" {
            (
                egui::Align2::RIGHT_CENTER,
                egui::pos2(rail.left() - 10., anchor.center().y),
            )
        } else {
            (
                egui::Align2::LEFT_CENTER,
                egui::pos2(rail.right() + 10., anchor.center().y),
            )
        };
        let mut palette = self.palette_colors();
        let Some(current) = palette.get(slot).cloned() else {
            self.rail_color_edit = None;
            return;
        };
        let mut picked = None;
        let popup = egui::Area::new(egui::Id::new("rail-color-editor"))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(position)
            .constrain(true)
            .show(ctx, |ui| {
                design::glass(design::Material::Regular)
                    .pad(10)
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new("Pen color").strong());
                        egui::Grid::new("rail-color-grid")
                            .spacing(vec2(4., 4.))
                            .show(ui, |ui| {
                                for (i, hex) in RAIL_PRESET_COLORS.iter().enumerate() {
                                    if rail_color_button(ui, hex, current.eq_ignore_ascii_case(hex))
                                        .clicked()
                                    {
                                        picked = Some((*hex).to_owned());
                                    }
                                    if i % 6 == 5 {
                                        ui.end_row();
                                    }
                                }
                            });
                        ui.horizontal(|ui| {
                            ui.label("Custom");
                            let mut tint = color(&current, design::tok().blue());
                            if ui.color_edit_button_srgba(&mut tint).changed() {
                                picked = Some(palette_hex(tint));
                            }
                        });
                    });
            });
        self.rail_color_popup = popup.response.rect;
        self.overlays.push(popup.response.rect);
        if let Some(hex) = picked {
            palette[slot].clone_from(&hex);
            self.save_palette(&palette);
            if let Some(Value::Object(config)) = self.state.tools.get_mut(tool) {
                config.insert("color".into(), json!(hex));
            }
            if self.tool != tool {
                self.tool = tool.into();
            }
            self.save(false);
        }
    }

    /// The Stroke Settings panel: line style cards and a tapered thickness slider,
    /// opened by pressing the quick size that is already selected.
    fn rail_stroke_editor(
        &mut self,
        ctx: &egui::Context,
        tool: &str,
        styled: bool,
        clicked: Option<(usize, Rect)>,
        rail: Rect,
    ) {
        if self.rail_stroke_dirty && !ctx.input(|input| input.pointer.any_down()) {
            self.rail_stroke_dirty = false;
            self.save(false);
        }
        if let Some((slot, anchor)) = clicked {
            self.rail_stroke_edit = if self.rail_stroke_edit.map(|(open, _)| open) == Some(slot) {
                None
            } else {
                Some((slot, anchor))
            };
        }
        let Some((slot, anchor)) = self.rail_stroke_edit else {
            return;
        };
        let pressed = ctx.input(|input| {
            input
                .pointer
                .press_origin()
                .filter(|_| input.pointer.any_pressed())
        });
        if clicked.is_none()
            && (pressed
                .is_some_and(|pos| !self.rail_stroke_popup.contains(pos) && !rail.contains(pos))
                || ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)))
        {
            self.rail_stroke_edit = None;
            return;
        }
        let side = self
            .state
            .settings
            .get("toolbarSide")
            .and_then(Value::as_str)
            .unwrap_or("left");
        let (pivot, position) = if side == "bottom" {
            (
                egui::Align2::CENTER_BOTTOM,
                egui::pos2(anchor.center().x, rail.top() - 10.),
            )
        } else if side == "right" {
            (
                egui::Align2::RIGHT_CENTER,
                egui::pos2(rail.left() - 10., anchor.center().y),
            )
        } else {
            (
                egui::Align2::LEFT_CENTER,
                egui::pos2(rail.right() + 10., anchor.center().y),
            )
        };
        let defaults = rail_sizes(tool);
        let mut slots = self.rail_slots(tool);
        let max = (defaults[2] * 1.8).clamp(8., 64.);
        let mut changed = false;
        let popup = egui::Area::new(egui::Id::new("rail-stroke-editor"))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(position)
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgb(30, 30, 30))
                    .corner_radius(14)
                    .inner_margin(egui::Margin::same(16))
                    .shadow(egui::Shadow {
                        offset: [0, 8],
                        blur: 22,
                        spread: 0,
                        color: Color32::from_black_alpha(110),
                    })
                    .show(ui, |ui| {
                        ui.set_width(330.);
                        let (size, style) = &mut slots[slot];
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Stroke Settings").strong().size(17.));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if tool_icons::button(
                                        ui,
                                        "Command",
                                        "undo",
                                        "Reset this size",
                                        design::tok().ink.primary,
                                        false,
                                    )
                                    .clicked()
                                    {
                                        *size = defaults[slot];
                                        *style = "solid".into();
                                        changed = true;
                                    }
                                    ui.label(
                                        egui::RichText::new(format!("{:.2} mm", *size * PX_TO_MM))
                                            .size(13.)
                                            .color(design::tok().ink.secondary),
                                    );
                                },
                            );
                        });
                        ui.add_space(6.);
                        if styled {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.;
                                for (key, label) in [
                                    ("solid", "Solid"),
                                    ("dashed", "Dashed"),
                                    ("dotted", "Dotted"),
                                ] {
                                    let (rect, response) = ui.allocate_exact_size(
                                        vec2((330. - 16.) / 3., 74.),
                                        egui::Sense::click(),
                                    );
                                    let chosen = style == key;
                                    if chosen {
                                        ui.painter().rect_filled(
                                            rect,
                                            14.,
                                            Color32::from_rgb(52, 52, 52),
                                        );
                                    } else if response.hovered() {
                                        ui.painter().rect_filled(
                                            rect,
                                            14.,
                                            Color32::from_rgb(40, 40, 40),
                                        );
                                    }
                                    paint_stroke_preview(
                                        ui.painter(),
                                        rect.center_top() + vec2(0., 24.),
                                        40.,
                                        1.5 + 12. * (1. - (-*size / 14.).exp()),
                                        key,
                                        design::tok().ink.primary,
                                    );
                                    ui.painter().text(
                                        rect.center_bottom() - vec2(0., 16.),
                                        egui::Align2::CENTER_CENTER,
                                        label,
                                        egui::FontId::proportional(14.),
                                        design::tok().ink.primary,
                                    );
                                    if response.clicked() {
                                        *style = key.to_owned();
                                        changed = true;
                                    }
                                }
                            });
                            ui.add_space(8.);
                        }
                        ui.label(
                            egui::RichText::new("Pen Thickness")
                                .size(13.)
                                .color(design::tok().ink.secondary),
                        );
                        changed |= tapered_slider(ui, size, 0.4, max);
                    });
            });
        self.rail_stroke_popup = popup.response.rect;
        self.overlays.push(popup.response.rect);
        if changed {
            let (size, style) = slots[slot].clone();
            if let Some(Value::Object(config)) = self.state.tools.get_mut(tool) {
                config.insert(
                    "railSlots".into(),
                    json!(
                        slots
                            .iter()
                            .map(|(size, style)| json!({"size": size, "style": style}))
                            .collect::<Vec<_>>()
                    ),
                );
                config.insert("railSlot".into(), json!(slot));
                config.insert("size".into(), json!(size));
                if styled {
                    config.insert("strokeStyle".into(), json!(style));
                }
            }
            if self.tool != tool {
                self.tool = tool.into();
            }
            // Dragging changes the pen on every frame; writing the whole file each time
            // froze the app, so the save waits for the pen to be released.
            if ctx.input(|input| input.pointer.any_down()) {
                self.rail_stroke_dirty = true;
            } else {
                self.save(false);
            }
        }
    }

    fn eraser_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Eraser settings").strong());
        let mut changed = false;
        if let Some(Value::Object(config)) = self.state.tools.get_mut("eraser") {
            for (key, label) in [
                ("highlighterOnly", "Erase highlighter only"),
                ("autoReturn", "Return to the previous tool after erasing"),
            ] {
                let mut on = config.get(key) == Some(&json!(true));
                if ui.checkbox(&mut on, label).changed() {
                    config.insert(key.into(), json!(on));
                    changed = true;
                }
            }
        }
        if changed {
            self.save(false);
        }
        if let Some(index) = self.active
            && ui
                .add(egui::Button::new(
                    egui::RichText::new("Clear page").color(Color32::from_rgb(255, 124, 140)),
                ))
                .on_hover_text("Removes everything that is not locked. Undo brings it back.")
                .clicked()
        {
            self.manage_page(index, self.page, PageAction::Clear);
            self.message = "Page cleared. Undo restores it.".into();
        }
    }

    fn tool_variant(&self, group: &str) -> &str {
        match group {
            "Pen" => &self.last_pen,
            "Select" => &self.last_selection,
            "Shapes" => self.state.tools["shapes"]["kind"]
                .as_str()
                .unwrap_or("rect"),
            "Eraser" => self.state.tools["eraser"]["mode"]
                .as_str()
                .unwrap_or("stroke"),
            "Laser" if self.state.tools["laser"]["mode"] == "trail" => "trail",
            "Laser" => "dot",
            _ => "",
        }
    }

    fn group_button(&mut self, ui: &mut egui::Ui, group: &'static str) {
        let active = tool_group(&self.tool) == group;
        let variant = self.tool_variant(group);
        let label = tool_choices(group)
            .iter()
            .find_map(|(key, name)| (*key == variant).then_some(*name));
        let label = label.map_or_else(|| group.to_owned(), |name| format!("{group} · {name}"));
        let tint = if active {
            design::tok().ink.primary
        } else {
            design::tok().ink.secondary
        };
        let button = tool_icons::button(ui, group, variant, &label, tint, active);
        if !button.clicked() {
            return;
        }
        let open_image_actions = group == "Image"
            && ((active && self.armed_tool_group == Some(group))
                || ui.input(|input| {
                    input.events.iter().any(|event| {
                        matches!(event, egui::Event::Touch { phase: egui::TouchPhase::End, pos, .. }
                            if button.rect.contains(*pos))
                    })
                }));
        self.tool_popup = (open_image_actions && self.tool_popup != Some(group)).then_some(group);
        if active && open_image_actions {
            return;
        }
        self.armed_tool_group = Some(group);
        let tool = match group {
            "Pen" => self.last_pen.clone(),
            "Select" => self.last_selection.clone(),
            "Shapes" => "shapes".into(),
            "Eraser" => "eraser".into(),
            "Laser" => "laser".into(),
            "Tape" => "tape".into(),
            "Sticky" => "sticky".into(),
            "Text" => "text".into(),
            "Image" => "image".into(),
            _ => "hand".into(),
        };
        if self.tool != tool {
            self.finish_text(false);
            self.laser.clear();
        }
        if tool == "eraser" && self.tool != "eraser" {
            self.eraser_return = Some(self.tool.clone());
        }
        self.tool = tool;
        self.points.clear();
    }

    fn show_tool_popup(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        viewport: Rect,
        toolbar: Rect,
        vertical: bool,
        group: &'static str,
    ) {
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.tool_popup = None;
            return;
        }
        let choices = tool_choices(group);
        let options_width = if vertical {
            234.
        } else {
            (choices.len() as f32 * 80. + 16.).max(268.)
        };
        let safe = viewport.shrink(8.);
        let (width, position) = tool_popup_geometry(safe, toolbar, options_width, vertical);
        let id = egui::Id::new(("tool-popup", group));
        let previous = egui::AreaState::load(ctx, id).map(|state| state.rect());
        let child_id = id.with("tool-settings-child");
        let settings_child = ctx.data(|data| data.get_temp::<Rect>(child_id));
        let pressed = ctx.input(|input| {
            input
                .pointer
                .press_origin()
                .filter(|_| input.pointer.any_pressed())
        });
        if pressed.is_some_and(|pos| {
            !toolbar.contains(pos)
                && !previous.is_some_and(|rect| rect.contains(pos))
                && !settings_child.is_some_and(|rect| rect.contains(pos))
        }) {
            ctx.data_mut(|data| data.remove::<Rect>(child_id));
            self.tool_popup = None;
            return;
        }
        let available_height = (safe.bottom() - position.y).max(1.);
        let popup = egui::Area::new(id)
            .fixed_pos(position)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                design::glass(design::Material::Regular)
                    .pad(8)
                    .show(ui, |ui| {
                        let width = (width - 18.).max(1.);
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = vec2(4., 4.);
                        ui.spacing_mut().scroll = compact_scrollbars();
                        let mut picked = None;
                        let has_settings =
                            !matches!(group, "Image" | "Select" | "Laser" | "Hand" | "Tape");
                        let variant = self.tool_variant(group);
                        let mut tiles = |ui: &mut egui::Ui| {
                            for &(key, label) in choices {
                                let config = if group == "Shapes" {
                                    &self.state.tools["shapes"]
                                } else {
                                    self.state.tools.get(key).unwrap_or(&Value::Null)
                                };
                                if variant_tile(
                                    ui,
                                    group,
                                    key,
                                    label,
                                    vertical,
                                    variant == key,
                                    config,
                                )
                                .clicked()
                                {
                                    picked = Some(key);
                                }
                            }
                        };
                        if !choices.is_empty() {
                            if vertical {
                                let settings_height = if has_settings { 120. } else { 0. };
                                egui::ScrollArea::vertical()
                                    .id_salt("variants")
                                    .max_height((available_height - 18. - settings_height).max(44.))
                                    .show(ui, &mut tiles);
                            } else {
                                egui::ScrollArea::horizontal()
                                    .id_salt("variants")
                                    .max_width(width)
                                    .show(ui, |ui| ui.horizontal(&mut tiles));
                            }
                        }
                        if has_settings {
                            if !choices.is_empty() {
                                ui.separator();
                            }
                            if let Some(rect) = self.tool_properties(ui, false) {
                                self.overlays.push(rect);
                                ctx.data_mut(|data| data.insert_temp(child_id, rect));
                            } else {
                                ctx.data_mut(|data| data.remove::<Rect>(child_id));
                            }
                        }
                        picked
                    })
                    .inner
            });
        self.overlays.push(popup.response.rect);
        if let Some(picked) = popup.inner {
            match group {
                "Pen" => {
                    self.last_pen = picked.into();
                    self.tool = picked.into();
                    self.state.settings.insert("lastPen".into(), json!(picked));
                    self.save(false);
                }
                "Select" => {
                    self.last_selection = picked.into();
                    self.tool = picked.into();
                    self.state
                        .settings
                        .insert("lastSelection".into(), json!(picked));
                    self.save(false);
                }
                "Shapes" | "Eraser" | "Laser" => {
                    let field = if group == "Shapes" { "kind" } else { "mode" };
                    if let Some(Value::Object(config)) = self.state.tools.get_mut(&self.tool) {
                        if group == "Laser"
                            && config.get(field).and_then(Value::as_str) != Some(picked)
                        {
                            self.laser.clear();
                            self.points.clear();
                        }
                        config.insert(field.into(), json!(picked));
                        self.save(false);
                    }
                }
                "Image" => {
                    if picked == "file" {
                        self.import_image(index);
                    } else {
                        self.paste_image(index, None);
                    }
                    self.tool_popup = None;
                }
                _ => {}
            }
        }
    }

    /// `in_rail` hides Size and Line style: the quick sizes above already set both.
    fn tool_properties(&mut self, ui: &mut egui::Ui, in_rail: bool) -> Option<Rect> {
        let Some(Value::Object(config)) = self.state.tools.get_mut(&self.tool) else {
            return None;
        };
        let hex = config
            .get("color")
            .and_then(Value::as_str)
            .unwrap_or("#2563eb");
        let original_tint = color(hex, Color32::BLACK);
        let mut tint = original_tint;
        let mut changed = false;
        let mut color_popup = None;
        ui.horizontal_wrapped(|ui| {
            if in_rail {
                return;
            }
            ui.label("Ink color");
            let popup_id = ui.auto_id_with("popup");
            let response = ui
                .color_edit_button_srgba(&mut tint)
                .on_hover_text("Custom color");
            changed |= response.changed();
            if egui::Popup::is_id_open(ui.ctx(), popup_id) {
                color_popup = egui::AreaState::load(ui.ctx(), popup_id).map(|state| state.rect());
            }
        });
        let mut size = config.get("size").and_then(Value::as_f64).unwrap_or(2.);
        if !in_rail
            && ui
                .add(egui::Slider::new(&mut size, 0.5..=64.).text("Size"))
                .changed()
        {
            config.insert("size".into(), json!(size));
            changed = true;
        }
        if matches!(tool_group(&self.tool), "Pen" | "Text") {
            let mut opacity = config.get("opacity").and_then(Value::as_f64).unwrap_or(1.);
            if ui
                .add(egui::Slider::new(&mut opacity, 0.0..=1.).text("Opacity"))
                .changed()
            {
                config.insert("opacity".into(), json!(opacity));
                changed = true;
            }
        }
        if !in_rail
            && matches!(
                self.tool.as_str(),
                "ballpoint" | "fountain" | "brush" | "pencil" | "monoline" | "shapes"
            )
        {
            let style = config
                .get("strokeStyle")
                .and_then(Value::as_str)
                .unwrap_or("solid");
            let mut picked = None;
            ui.horizontal_wrapped(|ui| {
                ui.label("Line style");
                for name in ["solid", "dashed", "dotted"] {
                    if ui.selectable_label(style == name, name).clicked() {
                        picked = Some(name);
                    }
                }
            });
            if let Some(picked) = picked {
                config.insert("strokeStyle".into(), json!(picked));
                changed = true;
            }
        }
        if original_tint != tint {
            config.insert(
                "color".into(),
                json!(format!("#{:02x}{:02x}{:02x}", tint.r(), tint.g(), tint.b())),
            );
            changed = true;
        }
        if self.tool == "shapes" {
            let mut appearance = Value::Object(std::mem::take(config));
            let (updated, popup) = Self::shape_appearance(ui, &mut appearance, false);
            changed |= updated;
            color_popup = popup.or(color_popup);
            *config = appearance
                .as_object_mut()
                .map(std::mem::take)
                .unwrap_or_default();
        }
        if changed {
            self.save(false);
        }
        color_popup
    }

    fn text_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Text").strong());
        let current = self.state.tools["text"]["font"]
            .as_str()
            .unwrap_or("hand")
            .to_owned();
        let mut selected = current.clone();
        egui::ComboBox::from_id_salt("text-font-family")
            .selected_text(match current.as_str() {
                "mono" => "Monospace",
                "sans" => "Sans serif",
                _ => "Handwriting",
            })
            .show_ui(ui, |ui| {
                for (font, label) in [
                    ("hand", "Handwriting"),
                    ("sans", "Sans serif"),
                    ("mono", "Monospace"),
                ] {
                    ui.selectable_value(&mut selected, font.to_owned(), label);
                }
            });
        if selected != current {
            self.state.tools["text"]["font"] = json!(selected);
            self.save(false);
        }
    }

    fn shape_appearance(
        ui: &mut egui::Ui,
        shape: &mut Value,
        editing: bool,
    ) -> (bool, Option<Rect>) {
        let mut changed = false;
        let mut popup = None;
        let kind = shape["kind"].as_str().unwrap_or("rect").to_owned();
        if !editing {
            let mut snap = shape["snap"] != false;
            if ui
                .checkbox(&mut snap, "Snap to alignment (Alt to bypass)")
                .changed()
            {
                shape["snap"] = json!(snap);
                changed = true;
            }
        }
        if editing {
            let mut tint = color(
                shape["color"].as_str().unwrap_or("#2563eb"),
                design::tok().blue(),
            );
            ui.horizontal(|ui| {
                ui.label("Outline color");
                let popup_id = ui.auto_id_with("popup");
                if ui.color_edit_button_srgba(&mut tint).changed() {
                    shape["color"] =
                        json!(format!("#{:02x}{:02x}{:02x}", tint.r(), tint.g(), tint.b()));
                    changed = true;
                }
                if egui::Popup::is_id_open(ui.ctx(), popup_id) {
                    popup = egui::AreaState::load(ui.ctx(), popup_id).map(|state| state.rect());
                }
            });
            let mut size = num(shape, "size", 2.);
            if ui
                .add(egui::Slider::new(&mut size, 0.5..=64.).text("Outline width"))
                .changed()
            {
                shape["size"] = json!(size);
                changed = true;
            }
            ui.horizontal_wrapped(|ui| {
                for style in ["solid", "dashed", "dotted"] {
                    if ui
                        .selectable_label(
                            shape["style"].as_str().unwrap_or("solid") == style,
                            style,
                        )
                        .clicked()
                    {
                        shape["style"] = json!(style);
                        changed = true;
                    }
                }
            });
        }
        if edit_geometry::closed_kind(&kind) {
            let current = edit_geometry::fill_mode(shape);
            ui.horizontal_wrapped(|ui| {
                for (mode, key, label) in [
                    (edit_geometry::FillMode::Outline, "outline", "Outline"),
                    (edit_geometry::FillMode::Full, "full", "Fill"),
                    (edit_geometry::FillMode::Half, "half", "Half fill"),
                ] {
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(54., 46.), egui::Sense::click());
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::Button,
                            true,
                            current == mode,
                            label,
                        )
                    });
                    let preview =
                        Rect::from_center_size(rect.center_top() + vec2(0., 14.), vec2(28., 20.));
                    tool_icons::shape_preview(ui.painter(), preview, &kind, shape, Some(key));
                    if current == mode || response.has_focus() {
                        ui.painter().rect_stroke(
                            rect,
                            6.,
                            egui::Stroke::new(1_f32, design::tok().focus()),
                            egui::StrokeKind::Inside,
                        );
                    }
                    ui.painter().text(
                        rect.center_bottom() - vec2(0., 10.),
                        egui::Align2::CENTER_CENTER,
                        label,
                        egui::FontId::proportional(11.),
                        design::tok().ink.primary,
                    );
                    if response.clicked() {
                        shape["fillMode"] = json!(key);
                        if let Some(fields) = shape.as_object_mut() {
                            fields.remove("fillAlpha");
                        }
                        changed = true;
                    }
                }
            });
            if edit_geometry::fill_mode(shape) != edit_geometry::FillMode::Outline {
                let mut tint = color(
                    shape["fillColor"]
                        .as_str()
                        .or(shape["color"].as_str())
                        .unwrap_or("#2563eb"),
                    design::tok().blue(),
                );
                ui.horizontal(|ui| {
                    ui.label("Fill color");
                    let popup_id = ui.auto_id_with("popup");
                    if ui.color_edit_button_srgba(&mut tint).changed() {
                        shape["fillColor"] =
                            json!(format!("#{:02x}{:02x}{:02x}", tint.r(), tint.g(), tint.b()));
                        changed = true;
                    }
                    if egui::Popup::is_id_open(ui.ctx(), popup_id) {
                        popup = egui::AreaState::load(ui.ctx(), popup_id).map(|state| state.rect());
                    }
                });
                let mut alpha = edit_geometry::fill_alpha(shape);
                if ui
                    .add(egui::Slider::new(&mut alpha, 0.0..=1.).text("Fill opacity"))
                    .changed()
                {
                    shape["fillAlpha"] = json!(alpha);
                    changed = true;
                }
            }
        } else if matches!(kind.as_str(), "curved-arrow" | "arc") {
            let original = num(shape, "curve", 0.52);
            let mut curve = original.abs();
            if ui
                .add(egui::Slider::new(&mut curve, 0.10..=1.25).text("Curvature"))
                .changed()
            {
                shape["curve"] = json!(curve.copysign(original));
                changed = true;
            }
            if ui.button("Flip curve").clicked() {
                shape["curve"] = json!(-num(shape, "curve", 0.52));
                changed = true;
            }
        }
        if edit_geometry::is_arrow_kind(&kind) {
            ui.separator();
            if editing {
                let current_kind = if kind == "line" {
                    "arrow"
                } else {
                    kind.as_str()
                };
                ui.label("Line type");
                ui.horizontal_wrapped(|ui| {
                    for (value, label) in [
                        ("arrow", "Straight"),
                        ("curved-arrow", "Curved"),
                        ("elbow-arrow", "Elbow"),
                    ] {
                        if ui.selectable_label(current_kind == value, label).clicked()
                            && current_kind != value
                        {
                            if kind == "line" && shape["headEnd"].is_null() {
                                shape["headEnd"] = json!("none");
                            }
                            shape["kind"] = json!(value);
                            changed = true;
                        }
                    }
                });
            }
            let end_default = if kind == "line" { "none" } else { "triangle" };
            for (label, key, size_key, default, direction_key, direction_default) in [
                (
                    "End head",
                    "headEnd",
                    "headEndSize",
                    end_default,
                    "headEndDirection",
                    "forward",
                ),
                (
                    "Start head",
                    "headStart",
                    "headStartSize",
                    "none",
                    "headStartDirection",
                    "reverse",
                ),
            ] {
                let current = shape[key].as_str().unwrap_or(default).to_owned();
                ui.label(label);
                ui.horizontal_wrapped(|ui| {
                    for (value, name) in [
                        ("none", "None"),
                        ("triangle", "Triangle"),
                        ("open", "Open"),
                        ("dot", "Dot"),
                    ] {
                        if ui.selectable_label(current == value, name).clicked() {
                            shape[key] = json!(value);
                            changed = true;
                        }
                    }
                });
                if current != "none" {
                    let mut scale = num(shape, size_key, 1.);
                    if ui
                        .add(egui::Slider::new(&mut scale, 0.4..=3.).text("Head size"))
                        .changed()
                    {
                        shape[size_key] = json!(scale);
                        changed = true;
                    }
                    let direction = shape[direction_key]
                        .as_str()
                        .unwrap_or(direction_default)
                        .to_owned();
                    ui.label(format!("{label} direction"));
                    ui.horizontal_wrapped(|ui| {
                        for (value, name) in [("forward", "With line"), ("reverse", "Against line")]
                        {
                            if ui.selectable_label(direction == value, name).clicked() {
                                shape[direction_key] = json!(value);
                                changed = true;
                            }
                        }
                    });
                }
            }
        }
        (changed, popup)
    }

    fn saved_pen_favorites(&self) -> Vec<PenFavorite> {
        self.state
            .settings
            .get("penFavorites")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|value| serde_json::from_value::<PenFavorite>(value.clone()).ok())
            .filter(PenFavorite::is_valid)
            .collect()
    }

    fn current_pen_favorite(&self) -> Option<PenFavorite> {
        let config = self.state.tools.get(&self.tool)?;
        let stroke_style = matches!(
            self.tool.as_str(),
            "ballpoint" | "fountain" | "brush" | "pencil" | "monoline"
        )
        .then(|| config["strokeStyle"].as_str().unwrap_or("solid").to_owned());
        let favorite = PenFavorite {
            tool: self.tool.clone(),
            color: config["color"].as_str().unwrap_or("#2563eb").to_owned(),
            size: config["size"].as_f64().unwrap_or(2.),
            stroke_style,
            opacity: Some(config["opacity"].as_f64().unwrap_or(1.)),
        };
        favorite.is_valid().then_some(favorite)
    }

    fn save_pen_favorites(&mut self, favorites: &[PenFavorite]) {
        self.state
            .settings
            .insert("penFavorites".into(), json!(favorites));
        self.save(false);
    }

    fn store_pen_favorite(&mut self) {
        let Some(favorite) = self.current_pen_favorite() else {
            return;
        };
        let mut favorites = self.saved_pen_favorites();
        if !favorites.contains(&favorite) && favorites.len() < 16 {
            favorites.push(favorite);
            self.save_pen_favorites(&favorites);
        }
    }

    fn recall_pen_favorite(&mut self, favorite: &PenFavorite) {
        if !favorite.is_valid() {
            return;
        }
        let Some(Value::Object(config)) = self.state.tools.get_mut(&favorite.tool) else {
            return;
        };
        config.insert("color".into(), json!(favorite.color));
        config.insert("size".into(), json!(favorite.size));
        if let Some(style) = &favorite.stroke_style {
            config.insert("strokeStyle".into(), json!(style));
        }
        if let Some(opacity) = favorite.opacity {
            config.insert("opacity".into(), json!(opacity));
        }
        if self.tool != favorite.tool {
            self.finish_text(false);
            self.laser.clear();
            self.points.clear();
        }
        self.last_pen.clone_from(&favorite.tool);
        self.tool.clone_from(&favorite.tool);
        self.armed_tool_group = Some("Pen");
        self.state
            .settings
            .insert("lastPen".into(), json!(self.last_pen));
        self.save(false);
    }

    fn pen_favorites(&mut self, ui: &mut egui::Ui) {
        let mut favorites = self.saved_pen_favorites();
        let current = self.current_pen_favorite();
        let mut recall = None;
        let mut operation = None;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Favorites").strong());
            if ui
                .add_enabled(
                    favorites.len() < 16 && current.is_some(),
                    egui::Button::new("Save pen"),
                )
                .on_hover_text("Save the current pen settings")
                .clicked()
            {
                self.store_pen_favorite();
            }
        });
        let count = favorites.len();
        egui::ScrollArea::vertical()
            .id_salt("pen-favorite-cards")
            .max_height(146.)
            .show(ui, |ui| {
                for (slot, favorite) in favorites.iter().enumerate() {
                    ui.push_id(("pen-favorite", slot), |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.;
                            let width = (ui.available_width() - 40.).max(72.);
                            let (rect, response) =
                                ui.allocate_exact_size(vec2(width, 44.), egui::Sense::click());
                            let label = tool_choices("Pen")
                                .iter()
                                .find_map(|&(tool, label)| (tool == favorite.tool).then_some(label))
                                .unwrap_or("Pen");
                            let description =
                                format!("{label}, {} pt, {}", favorite.size, favorite.color);
                            let active = current.as_ref().is_some_and(|pen| pen == favorite);
                            response.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::WidgetType::Button,
                                    true,
                                    active,
                                    &description,
                                )
                            });
                            let p = ui.painter();
                            p.rect(
                                rect,
                                8.,
                                if response.hovered() || active {
                                    design::tok().bg.raised
                                } else {
                                    design::tok().bg.canvas
                                },
                                egui::Stroke::new(
                                    1_f32,
                                    if active || response.has_focus() {
                                        design::tok().blue()
                                    } else {
                                        design::tok().bg.separator
                                    },
                                ),
                                egui::StrokeKind::Inside,
                            );
                            let tint = color(&favorite.color, design::tok().ink.secondary);
                            tool_icons::paint(
                                p,
                                rect.left_center() + vec2(17., 0.),
                                "Pen",
                                &favorite.tool,
                                tool_tint("Pen"),
                                true,
                            );
                            p.text(
                                rect.left_top() + vec2(34., 6.),
                                egui::Align2::LEFT_TOP,
                                label,
                                egui::FontId::proportional(11.),
                                design::tok().ink.primary,
                            );
                            let sample = Rect::from_min_max(
                                rect.min + vec2(34., 23.),
                                rect.max - vec2(6., 4.),
                            );
                            let sample_painter = p.with_clip_rect(sample.intersect(ui.clip_rect()));
                            sample_painter.rect_filled(
                                sample,
                                3.,
                                Color32::from_rgb(235, 239, 247),
                            );
                            let length = sample.width();
                            let points = vec![
                                [4., 10., 0.15],
                                [length * 0.28, 12., 0.45],
                                [length * 0.55, 7., 0.9],
                                [length - 4., 9., 0.3],
                            ];
                            ink::paint(
                                &sample_painter,
                                sample.min,
                                1.,
                                points,
                                &favorite.tool,
                                tint.gamma_multiply(favorite.opacity.unwrap_or(1.) as f32),
                                (favorite.size as f32).clamp(1., 12.),
                                favorite.stroke_style.as_deref().unwrap_or("solid"),
                            );
                            if response.on_hover_text(description).clicked() {
                                recall = Some(favorite.clone());
                            }

                            let menu = ui.menu_button("⋯", |ui| {
                                for (action, enabled) in [
                                    ("Update from current pen", current.is_some()),
                                    ("Move earlier", slot > 0),
                                    ("Move later", slot + 1 < count),
                                    ("Delete favorite", true),
                                ] {
                                    if ui.add_enabled(enabled, egui::Button::new(action)).clicked()
                                    {
                                        operation = Some((slot, action));
                                        ui.close();
                                    }
                                }
                                ui.min_rect().expand(8.)
                            });
                            if let Some(rect) = menu.inner {
                                self.overlays.push(rect);
                            }
                            menu.response.on_hover_text("Manage pen favorite");
                        });
                    });
                }
            });
        if let Some(favorite) = recall {
            self.recall_pen_favorite(&favorite);
        }
        if let Some((slot, action)) = operation {
            match action {
                "Update from current pen" => {
                    if let Some(current) = current {
                        favorites[slot] = current;
                    }
                }
                "Move earlier" => favorites.swap(slot, slot - 1),
                "Move later" => favorites.swap(slot, slot + 1),
                _ => {
                    favorites.remove(slot);
                }
            }
            self.save_pen_favorites(&favorites);
        }
    }

    fn palette_key(&self) -> &'static str {
        match self.rail_target().as_str() {
            "highlighter" => "highlighterPalette",
            "sticky" => "stickyPalette",
            _ => "inkPalette",
        }
    }

    fn palette_colors(&self) -> Vec<String> {
        let key = self.palette_key();
        let defaults: &[&str] = match key {
            "highlighterPalette" => &["#facc15", "#86efac", "#67e8f9", "#f9a8d4", "#fdba74"],
            "stickyPalette" => &[
                "#fecaca", "#fed7aa", "#fde68a", "#bbf7d0", "#a5f3fc", "#bfdbfe", "#ddd6fe",
                "#fbcfe8", "#e7e5e4",
            ],
            _ => &["#0f172a", "#3b82f6", "#ef4444", "#10b981"],
        };
        self.state
            .settings
            .get(key)
            .and_then(Value::as_array)
            .map(|colors| {
                colors
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|hex| {
                        hex.len() == 7
                            && hex.starts_with('#')
                            && hex.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
                    })
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_else(|| defaults.iter().map(|hex| (*hex).to_owned()).collect())
    }

    fn save_palette(&mut self, colors: &[String]) {
        let key = self.palette_key();
        self.state.settings.insert(key.into(), json!(colors));
        self.save(false);
    }

    fn tool_palette(&mut self, ui: &mut egui::Ui) {
        let mut colors = self.palette_colors();
        let selected = self
            .state
            .tools
            .get(&self.tool)
            .and_then(|config| config["color"].as_str())
            .unwrap_or("#2563eb")
            .to_owned();
        let mut pick = None;
        let mut changed = false;
        ui.label(egui::RichText::new("Colors").strong());
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(3., 3.);
            for hex in &colors {
                let active = selected.eq_ignore_ascii_case(hex);
                let label = format!("Choose {hex}");
                let (rect, response) = ui.allocate_exact_size(vec2(35., 36.), egui::Sense::click());
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::WidgetType::Button, true, active, &label)
                });
                ui.painter().circle(
                    rect.center(),
                    if active { 12. } else { 10. },
                    color(hex, design::tok().blue()),
                    egui::Stroke::new(
                        if active || response.has_focus() {
                            2_f32
                        } else {
                            1_f32
                        },
                        design::tok().ink.primary,
                    ),
                );
                if response.on_hover_text(label).clicked() {
                    pick = Some(hex.clone());
                }
            }
            let add = ui
                .add_enabled(
                    colors.len() < 24,
                    egui::Button::new("+").min_size(vec2(35., 36.)),
                )
                .on_hover_text("Add a palette color");
            let draft_id = add.id.with("palette-draft");
            if add.clicked() {
                ui.data_mut(|data| {
                    data.insert_temp(draft_id, color(&selected, design::tok().blue()))
                });
            }
            if let Some(popup) = egui::Popup::menu(&add)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    let mut tint = ui
                        .data(|data| data.get_temp::<Color32>(draft_id))
                        .unwrap_or(design::tok().blue());
                    egui::color_picker::color_picker_color32(
                        ui,
                        &mut tint,
                        egui::color_picker::Alpha::Opaque,
                    );
                    ui.data_mut(|data| data.insert_temp(draft_id, tint));
                    if ui.button("Add color").clicked() {
                        colors.push(palette_hex(tint));
                        changed = true;
                        ui.close();
                    }
                })
            {
                self.overlays.push(popup.response.rect);
            }
        });
        let mut operation = None;
        if !colors.is_empty() {
            ui.collapsing("Manage colors", |ui| {
                let count = colors.len();
                for (index, hex) in colors.iter_mut().enumerate() {
                    ui.push_id(("palette-color", index), |ui| {
                        ui.horizontal(|ui| {
                            let mut tint = color(hex, design::tok().blue());
                            let popup_id = ui.auto_id_with("popup");
                            if ui
                                .color_edit_button_srgba(&mut tint)
                                .on_hover_text("Edit palette color")
                                .changed()
                            {
                                *hex = palette_hex(tint);
                                changed = true;
                            }
                            if egui::Popup::is_id_open(ui.ctx(), popup_id)
                                && let Some(state) = egui::AreaState::load(ui.ctx(), popup_id)
                            {
                                self.overlays.push(state.rect());
                            }
                            for (icon, label, enabled) in [
                                ("↑", "Move color earlier", index > 0),
                                ("↓", "Move color later", index + 1 < count),
                                ("×", "Delete color", true),
                            ] {
                                if ui
                                    .add_enabled(enabled, egui::Button::new(icon))
                                    .on_hover_text(label)
                                    .clicked()
                                {
                                    operation = Some((index, icon));
                                }
                            }
                        });
                    });
                }
            });
        }
        if let Some((index, action)) = operation {
            match action {
                "↑" => colors.swap(index, index - 1),
                "↓" => colors.swap(index, index + 1),
                _ => {
                    colors.remove(index);
                }
            }
            changed = true;
        }
        if changed {
            self.save_palette(&colors);
        }
        if let Some(hex) = pick
            && let Some(Value::Object(config)) = self.state.tools.get_mut(&self.tool)
        {
            config.insert("color".into(), json!(hex));
            self.save(false);
        }
    }

    fn add_page(&mut self, index: usize) {
        let last = self.state.docs[index].pages.len() - 1;
        self.manage_page(index, last, PageAction::Below);
    }

    fn selection_bounds(&self, index: usize, canvas: Canvas) -> Option<Rect> {
        self.selected
            .iter()
            .filter_map(|&n| self.state.docs[index].pages[self.page].items.get(n))
            .filter_map(|item| {
                canvas
                    .bounds(item)
                    .map(|bounds| Rect::from_points(&edit_geometry::item_corners(bounds, item)))
            })
            .reduce(Rect::union)
    }

    fn move_selection(&mut self, index: usize, dx: f32, dy: f32) {
        if let Some(outline) = self.selection_outline.as_mut() {
            for point in &mut outline.points {
                point[0] += dx;
                point[1] += dy;
            }
        }
        let selected = self.selected.clone();
        self.edit(index, |items| {
            for n in selected {
                if let Some(item) = items.get_mut(n)
                    && item["locked"] != true
                {
                    translate(item, dx, dy);
                }
            }
        });
    }

    fn selection_preview(&self, index: usize, canvas: Canvas) -> egui::Vec2 {
        if let Some(finger) = self.finger.as_ref().filter(|drag| drag.moving) {
            return self.snap_selection_move(
                index,
                canvas,
                (finger.last - finger.start) / canvas.zoom,
            ) * canvas.zoom;
        }
        let tool = self.pen_tool.as_deref().unwrap_or(&self.tool);
        if tool_group(tool) == "Select"
            && let (Some(first), Some(last)) = (self.points.first(), self.points.last())
            && self.selection_bounds(index, canvas).is_some_and(|bounds| {
                bounds
                    .expand(4.)
                    .contains(canvas.screen(first[0], first[1]))
            })
        {
            return vec2(last[0] - first[0], last[1] - first[1]) * canvas.zoom;
        }
        egui::Vec2::ZERO
    }

    fn pen_pan_delta(&mut self) -> egui::Vec2 {
        if self.tool != "hand" || self.pen_tool.is_some() || self.resize.is_some() {
            self.pen_pan_last = None;
            return egui::Vec2::ZERO;
        }
        let mut delta = egui::Vec2::ZERO;
        for sample in self.pen.drain() {
            match sample.phase {
                pen::Phase::Down => self.pen_pan_last = Some(sample.position),
                pen::Phase::Move | pen::Phase::Up => {
                    if let Some(last) = self.pen_pan_last {
                        delta += sample.position - last;
                        self.pen_pan_last =
                            (sample.phase == pen::Phase::Move).then_some(sample.position);
                    }
                }
                pen::Phase::Cancel => self.pen_pan_last = None,
            }
        }
        delta
    }

    fn blank_editor_point(&self, index: usize, position: egui::Pos2) -> bool {
        let Some(view) = self
            .touch_view
            .filter(|view| view.page == (index, self.page))
        else {
            return true;
        };
        let canvas = Canvas {
            rect: view.rect,
            zoom: view.zoom,
        };
        if self
            .selection_bounds(index, canvas)
            .is_some_and(|bounds| bounds.expand(4.).contains(position))
            || self
                .transform_handles(index, canvas)
                .is_some_and(|corners| {
                    transform_handle(
                        corners,
                        position,
                        self.selection_allows_rotation(index),
                        false,
                    )
                    .is_some()
                })
        {
            return false;
        }
        !self.state.docs[index].pages[self.page]
            .items
            .iter()
            .any(|item| edit_geometry::occupies(item, canvas, position, 10.))
    }

    fn route_editor_dismissal(&mut self, ctx: &egui::Context, index: usize, viewport: Rect) {
        use egui::{Event, Key, Modifiers, PointerButton, TouchPhase};
        let selection_menu = self
            .selection_popup_id
            .is_some_and(|id| egui::Popup::is_id_open(ctx, id));
        let mut menu_open =
            self.tool_popup.is_some() || self.rail_details || egui::Popup::is_any_open(ctx);
        if menu_open && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            self.tool_popup = None;
            egui::Popup::close_all(ctx);
            menu_open = false;
        }
        let mut close_menu = false;
        let mut clear_selection = false;
        let on_workspace = |studio: &Self, pos| viewport.contains(pos) && !studio.pen.excludes(pos);
        let samples = self.pen.drain();
        let has_native = self.pen_tool.is_some() || !samples.is_empty();
        let mut routed = Vec::new();
        for sample in samples {
            if sample.phase == pen::Phase::Down {
                self.dismiss_pen_contact = false;
                self.pen_blank_start.clear();
                if menu_open && on_workspace(self, sample.position) {
                    self.dismiss_pen_contact = true;
                    close_menu = true;
                    clear_selection |=
                        selection_menu && self.blank_editor_point(index, sample.position);
                } else if !self.selected.is_empty()
                    && on_workspace(self, sample.position)
                    && self.blank_editor_point(index, sample.position)
                {
                    self.pen_blank_start.push(sample);
                    continue;
                }
            }
            if self.dismiss_pen_contact {
                if matches!(sample.phase, pen::Phase::Up | pen::Phase::Cancel) {
                    self.dismiss_pen_contact = false;
                }
                continue;
            }
            if let Some(first) = self.pen_blank_start.first() {
                if sample.phase == pen::Phase::Cancel {
                    self.pen_blank_start.clear();
                    continue;
                }
                if first.position.distance(sample.position) < BLANK_TAP_DISTANCE {
                    if sample.phase == pen::Phase::Up {
                        clear_selection = true;
                        self.pen_blank_start.clear();
                    } else {
                        self.pen_blank_start.push(sample);
                    }
                    continue;
                }
                routed.append(&mut self.pen_blank_start);
            }
            routed.push(sample);
        }
        self.pen.filter_samples(|_| routed);

        let events = ctx.input_mut(|input| std::mem::take(&mut input.events));
        let touch_frame = ctx.input(|input| input.any_touches())
            || events
                .iter()
                .any(|event| matches!(event, Event::Touch { .. }));
        let mut suppress_synthetic = has_native || self.dismiss_pen_contact;
        let mut filtered = Vec::new();
        for event in events {
            match event {
                Event::Touch { id, phase, pos, .. } => {
                    if phase == TouchPhase::Start && menu_open && on_workspace(self, pos) {
                        self.dismiss_touch_contact = Some(id);
                        close_menu = true;
                        clear_selection |= selection_menu && self.blank_editor_point(index, pos);
                    }
                    if self.dismiss_touch_contact == Some(id) {
                        suppress_synthetic = true;
                        if matches!(phase, TouchPhase::End | TouchPhase::Cancel) {
                            self.dismiss_touch_contact = None;
                        }
                        continue;
                    }
                }
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    ..
                } if !touch_frame && !has_native => {
                    self.dismiss_mouse_contact = menu_open && on_workspace(self, pos);
                    if self.dismiss_mouse_contact {
                        close_menu = true;
                        clear_selection |= selection_menu && self.blank_editor_point(index, pos);
                        continue;
                    }
                    self.mouse_blank_start = (!self.selected.is_empty()
                        && on_workspace(self, pos)
                        && self.blank_editor_point(index, pos))
                    .then_some(pos);
                    if self.mouse_blank_start.is_some() {
                        continue;
                    }
                }
                Event::PointerMoved(pos)
                | Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    ..
                } if !touch_frame && !has_native => {
                    let released = matches!(event, Event::PointerButton { .. });
                    if self.dismiss_mouse_contact {
                        if released {
                            self.dismiss_mouse_contact = false;
                        }
                        continue;
                    }
                    if let Some(start) = self.mouse_blank_start {
                        if start.distance(pos) < BLANK_TAP_DISTANCE {
                            if released {
                                clear_selection = true;
                                self.mouse_blank_start = None;
                            }
                            continue;
                        }
                        self.mouse_blank_start = None;
                        filtered.push(Event::PointerButton {
                            pos: start,
                            button: PointerButton::Primary,
                            pressed: true,
                            modifiers: Modifiers::NONE,
                        });
                    }
                }
                Event::PointerGone => {
                    self.dismiss_mouse_contact = false;
                    self.mouse_blank_start = None;
                }
                _ => {}
            }
            filtered.push(event);
        }
        if suppress_synthetic {
            filtered.retain(|event| {
                !matches!(
                    event,
                    Event::PointerButton {
                        button: PointerButton::Primary,
                        ..
                    }
                )
            });
        }
        ctx.input_mut(|input| input.events = filtered);
        if close_menu {
            self.tool_popup = None;
            self.rail_details = false;
            egui::Popup::close_all(ctx);
        }
        if clear_selection {
            self.selected.clear();
        }
    }

    fn object_at(&self, index: usize, canvas: Canvas, pos: egui::Pos2, slop: f32) -> Option<usize> {
        self.state.docs[index].pages[self.page]
            .items
            .iter()
            .enumerate()
            .rev()
            .find(|(_, item)| {
                item["locked"] != true
                    && matches!(item["type"].as_str(), Some("shape" | "image" | "text"))
                    && edit_geometry::occupies(item, canvas, pos, slop)
            })
            .map(|(slot, _)| slot)
    }

    fn snap_selection_move(&self, index: usize, canvas: Canvas, shift: egui::Vec2) -> egui::Vec2 {
        if !self.snap_shapes || shift.length() * canvas.zoom < 3. {
            return shift;
        }
        let Some(bounds) = self.selection_bounds(index, canvas) else {
            return shift;
        };
        let moved = bounds.translate(shift * canvas.zoom);
        let mut correction = [0_f32; 2];
        let mut nearest = [6_f32; 2];
        for (slot, item) in self.state.docs[index].pages[self.page]
            .items
            .iter()
            .enumerate()
        {
            if self.selected.contains(&slot) || item["type"] != "shape" {
                continue;
            }
            let Some(target) = canvas.bounds(item) else {
                continue;
            };
            let target = Rect::from_points(&edit_geometry::item_corners(target, item));
            for axis in 0..2 {
                for from in [moved.min[axis], moved.center()[axis], moved.max[axis]] {
                    for to in [target.min[axis], target.center()[axis], target.max[axis]] {
                        let delta = to - from;
                        if delta.abs() < nearest[axis] {
                            nearest[axis] = delta.abs();
                            correction[axis] = delta;
                        }
                    }
                }
            }
        }
        shift + vec2(correction[0], correction[1]) / canvas.zoom
    }

    fn finger_input(&mut self, ui: &egui::Ui, index: usize, view: TouchView) -> egui::Vec2 {
        let events = ui.input(|i| i.events.clone());
        let mut delta = egui::Vec2::ZERO;
        for event in events {
            let egui::Event::Touch { id, phase, pos, .. } = event else {
                continue;
            };
            match phase {
                egui::TouchPhase::Start
                    if self.finger.is_none()
                        && self.ruler_drag.is_none()
                        && !self.ruler.as_ref().is_some_and(|ruler| {
                            ruler_contains(
                                ruler,
                                Canvas {
                                    rect: view.rect,
                                    zoom: view.zoom,
                                },
                                pos,
                            )
                        })
                        && view.viewport.contains(pos)
                        && !self.overlays.iter().any(|rect| rect.contains(pos))
                        && ui.ctx().layer_id_at(pos) == Some(ui.layer_id()) =>
                {
                    let canvas = Canvas {
                        rect: view.rect,
                        zoom: view.zoom,
                    };
                    let move_core = self.selection_move_core(index, canvas, pos);
                    let handle_hit = !move_core
                        && self
                            .transform_handles(index, canvas)
                            .is_some_and(|corners| {
                                transform_handle(
                                    corners,
                                    pos,
                                    self.selection_allows_rotation(index),
                                    true,
                                )
                                .is_some()
                            });
                    if self.resize.is_some() || handle_hit {
                        continue;
                    }
                    self.page_pull.cancel();
                    let hit = self.object_at(index, canvas, pos, 14.);
                    let moving = if let Some(slot) = hit {
                        if !self.selected.contains(&slot) {
                            self.selected = vec![slot];
                        }
                        self.transform_for = Some(self.selected.clone());
                        self.selection_outline = None;
                        self.selection_can_move(index, canvas, pos)
                    } else {
                        self.selection_can_move(index, canvas, pos)
                    };
                    let waiting_blank =
                        !moving && !self.selected.is_empty() && self.blank_editor_point(index, pos);
                    self.finger = Some(FingerDrag {
                        id,
                        start: pos,
                        last: pos,
                        moving,
                        waiting_blank,
                    });
                }
                egui::TouchPhase::Move => {
                    if let Some(drag) = self.finger.as_mut().filter(|drag| drag.id == id) {
                        if !drag.moving {
                            if drag.waiting_blank {
                                if pos.distance(drag.start) >= BLANK_TAP_DISTANCE {
                                    delta += pos - drag.start;
                                    drag.waiting_blank = false;
                                }
                            } else {
                                delta += pos - drag.last;
                            }
                        }
                        drag.last = pos;
                    }
                }
                egui::TouchPhase::End | egui::TouchPhase::Cancel
                    if self.finger.as_ref().is_some_and(|drag| drag.id == id) =>
                {
                    if let Some(drag) = self.finger.take()
                        && phase == egui::TouchPhase::End
                    {
                        if drag.moving {
                            let shift = self.snap_selection_move(
                                index,
                                Canvas {
                                    rect: view.rect,
                                    zoom: view.zoom,
                                },
                                (pos - drag.start) / view.zoom,
                            );
                            if SelectionChange::Move(shift).changed(view.zoom) {
                                self.move_selection(index, shift.x, shift.y);
                            }
                        } else if drag.waiting_blank {
                            if pos.distance(drag.start) < BLANK_TAP_DISTANCE {
                                self.selected.clear();
                            } else {
                                delta += pos - drag.start;
                            }
                        } else {
                            delta += pos - drag.last;
                        }
                    }
                }
                _ => {}
            }
        }
        delta
    }

    fn selection_allows_rotation(&self, index: usize) -> bool {
        self.selected.iter().all(|&i| {
            self.state.docs[index].pages[self.page]
                .items
                .get(i)
                .is_some_and(|item| item["type"] != "text")
        })
    }

    /// Tight frame around several items, turned by the tilt the group was rotated to.
    fn multi_frame(&self, index: usize, canvas: Canvas) -> Option<[egui::Pos2; 4]> {
        let page = &self.state.docs[index].pages[self.page];
        let mut points: Vec<egui::Pos2> = Vec::new();
        for item in self.selected.iter().filter_map(|&n| page.items.get(n)) {
            if item["type"] == "stroke" {
                points.extend(
                    item["pts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(point)
                        .map(|[x, y, _]| canvas.screen(x, y)),
                );
            } else if let Some(bounds) = canvas.bounds(item) {
                points.extend(edit_geometry::item_corners(bounds, item));
            }
        }
        if points.is_empty() {
            return None;
        }
        let angle = self
            .frame_angle
            .as_ref()
            .filter(|(selected, _)| *selected == self.selected)
            .map_or(0., |(_, angle)| *angle);
        let pivot = Rect::from_points(&points).center();
        let turned: Vec<egui::Pos2> = points
            .iter()
            .map(|&p| edit_geometry::rotate(p, pivot, -angle))
            .collect();
        let frame = Rect::from_points(&turned).expand(4.);
        Some(
            [
                frame.left_top(),
                frame.right_top(),
                frame.right_bottom(),
                frame.left_bottom(),
            ]
            .map(|p| edit_geometry::rotate(p, pivot, angle)),
        )
    }

    fn transform_active(&self) -> bool {
        self.transform_for.as_deref() == Some(self.selected.as_slice())
    }

    /// Corners of the transform frame, only while the frame was asked for.
    fn transform_handles(&self, index: usize, canvas: Canvas) -> Option<[egui::Pos2; 4]> {
        self.transform_active()
            .then(|| self.transform_corners(index, canvas))
            .flatten()
    }

    fn transform_corners(&self, index: usize, canvas: Canvas) -> Option<[egui::Pos2; 4]> {
        let page = &self.state.docs[index].pages[self.page];
        let supported = |n: usize| {
            page.items.get(n).is_some_and(|item| {
                item["locked"] != true
                    && matches!(
                        item["type"].as_str(),
                        Some("shape" | "image" | "stroke" | "text")
                    )
            })
        };
        let corners = match self.selected.as_slice() {
            [] => return None,
            [n] if supported(*n) => {
                let item = &page.items[*n];
                let bounds = canvas.bounds(item)?;
                edit_geometry::item_corners(bounds, item)
            }
            selected if selected.len() > 1 && selected.iter().copied().all(supported) => {
                self.multi_frame(index, canvas)?
            }
            _ => return None,
        };
        (Rect::from_points(&corners).size().min_elem() >= 6.).then_some(corners)
    }

    fn cancel_selection_transform(&mut self) -> bool {
        let transform = self.resize.take().is_some();
        let finger = self.finger.as_ref().is_some_and(|drag| drag.moving);
        if finger {
            self.finger = None;
        }
        transform || finger
    }

    fn selection_can_move(&self, index: usize, canvas: Canvas, pos: egui::Pos2) -> bool {
        let page = &self.state.docs[index].pages[self.page];
        self.selected
            .iter()
            .any(|&i| page.items.get(i).is_some_and(|item| item["locked"] != true))
            && self
                .selection_bounds(index, canvas)
                .is_some_and(|bounds| bounds.expand(4.).contains(pos))
    }

    fn selection_move_core(&self, index: usize, canvas: Canvas, pos: egui::Pos2) -> bool {
        self.selection_can_move(index, canvas, pos)
            && self.selection_bounds(index, canvas).is_some_and(|bounds| {
                let inset = (bounds.size().min_elem() * 0.18).min(18.);
                bounds.shrink(inset).contains(pos)
            })
    }

    fn start_selection_transform(
        &mut self,
        index: usize,
        canvas: Canvas,
        pos: egui::Pos2,
        contact: TransformContact,
    ) -> bool {
        let mut resize = Resize {
            doc: index,
            page: self.page,
            origin: canvas.document(pos),
            handle: canvas.document(pos),
            starting_angle: 0.,
            scale_angle: 0.,
            scale_mask: vec2(1., 1.),
            snap: None,
            contact,
            grab_offset: egui::Vec2::ZERO,
            change: SelectionChange::Move(egui::Vec2::ZERO),
        };
        let finger = matches!(contact, TransformContact::Finger(_));
        let corners = self.transform_handles(index, canvas);
        let move_core =
            contact != TransformContact::Pen && self.selection_move_core(index, canvas, pos);
        if move_core {
            resize.change = SelectionChange::Move(egui::Vec2::ZERO);
        } else if let Some((corners, handle)) = corners.and_then(|corners| {
            transform_handle(corners, pos, self.selection_allows_rotation(index), finger)
                .map(|handle| (corners, handle))
        }) {
            if let TransformHandle::Scale(corner) = handle {
                resize.origin = canvas.document(corners[(corner + 2) % 4]);
                resize.handle = canvas.document(corners[corner]);
                resize.grab_offset = (pos - corners[corner]) / canvas.zoom;
                resize.change = SelectionChange::Scale {
                    factors: vec2(1., 1.),
                    angle: 0.,
                };
            } else if let TransformHandle::Edge(edge) = handle {
                let mid = |i: usize| corners[i % 4].lerp(corners[(i + 1) % 4], 0.5);
                resize.origin = canvas.document(mid(edge + 2));
                resize.handle = canvas.document(mid(edge));
                resize.grab_offset = (pos - mid(edge)) / canvas.zoom;
                resize.scale_angle = (corners[1] - corners[0]).angle().to_degrees();
                resize.scale_mask = if edge % 2 == 0 {
                    vec2(0., 1.)
                } else {
                    vec2(1., 0.)
                };
                resize.change = SelectionChange::Scale {
                    factors: vec2(1., 1.),
                    angle: resize.scale_angle,
                };
            } else {
                resize.origin = canvas.document(corners[0].lerp(corners[2], 0.5));
                if let [n] = self.selected.as_slice() {
                    resize.starting_angle = num(
                        &self.state.docs[index].pages[self.page].items[*n],
                        "rotation",
                        0.,
                    );
                }
                resize.change = SelectionChange::Rotate(0.);
            }
        } else if !self.selection_can_move(index, canvas, pos)
            || (contact == TransformContact::Mouse && !self.transform_active())
        {
            return false;
        }
        self.points.clear();
        self.resize = Some(resize);
        self.selection_outline = None;
        true
    }

    fn advance_selection_transform(
        &mut self,
        index: usize,
        canvas: Canvas,
        phase: pen::Phase,
        pos: egui::Pos2,
    ) {
        let Some(mut resize) = self.resize.take() else {
            return;
        };
        if phase == pen::Phase::Cancel || resize.doc != index || resize.page != self.page {
            return;
        }
        let end = canvas.document(pos - resize.grab_offset * canvas.zoom);
        resize.change = match resize.change {
            SelectionChange::Move(_) => SelectionChange::Move(self.snap_selection_move(
                index,
                canvas,
                vec2(end[0] - resize.origin[0], end[1] - resize.origin[1]),
            )),
            SelectionChange::Scale { .. } => {
                let factor = resize_factor(resize.origin, resize.handle, end);
                SelectionChange::Scale {
                    factors: vec2(1., 1.) + resize.scale_mask * (factor - 1.),
                    angle: resize.scale_angle,
                }
            }
            SelectionChange::Rotate(_) => {
                let angle = resize.starting_angle;
                let raw = angle + rotation_delta(resize.origin, resize.handle, end);
                SelectionChange::Rotate(snap_rotation(raw, &mut resize.snap) - angle)
            }
        };
        if phase == pen::Phase::Up {
            self.commit_selection_change(index, canvas, resize);
        } else {
            self.resize = Some(resize);
        }
    }

    fn commit_selection_change(&mut self, index: usize, canvas: Canvas, resize: Resize) {
        if resize.doc != index || resize.page != self.page || !resize.change.changed(canvas.zoom) {
            return;
        }
        let selected = self.selected.clone();
        if let SelectionChange::Rotate(delta) = resize.change
            && selected.len() > 1
        {
            let before = self
                .frame_angle
                .as_ref()
                .filter(|(held, _)| *held == selected)
                .map_or(0., |(_, angle)| *angle);
            self.frame_angle = Some((selected.clone(), before + delta));
        }
        self.edit(index, |items| {
            for &n in &selected {
                if let Some(item) = items.get_mut(n) {
                    resize
                        .change
                        .apply(item, canvas, resize.origin, selected.len() > 1);
                }
            }
        });
    }

    fn transform_input(
        &mut self,
        ui: &egui::Ui,
        index: usize,
        canvas: Canvas,
        touch_input: bool,
    ) -> bool {
        let accepts = |studio: &Self, pos| {
            canvas.rect.intersect(ui.clip_rect()).contains(pos)
                && !studio.overlays.iter().any(|rect| rect.contains(pos))
                && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
        };
        if self
            .resize
            .is_none_or(|resize| resize.contact == TransformContact::Pen)
            && (self.pen_tool.is_some() || self.pen.has_samples() || self.resize.is_some())
        {
            let samples = self.pen.drain();
            self.native_pen_input(index, canvas, samples, accepts);
            return self.resize.is_some();
        }
        if self.resize.is_some() && self.pen.has_samples() {
            self.pen.drain();
        }
        let multi_touch = ui.input(|input| input.multi_touch().is_some());
        let events = ui.input(|i| i.events.clone());
        let mut captured = self.resize.is_some();
        for event in events {
            let (contact, phase, pos) = match event {
                egui::Event::Touch { id, phase, pos, .. } => {
                    let phase = match phase {
                        egui::TouchPhase::Start => pen::Phase::Down,
                        egui::TouchPhase::Move => pen::Phase::Move,
                        egui::TouchPhase::End => pen::Phase::Up,
                        egui::TouchPhase::Cancel => pen::Phase::Cancel,
                    };
                    (TransformContact::Finger(id), phase, pos)
                }
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    ..
                } if !touch_input => (
                    TransformContact::Mouse,
                    if pressed {
                        pen::Phase::Down
                    } else {
                        pen::Phase::Up
                    },
                    pos,
                ),
                egui::Event::PointerMoved(pos) if !touch_input => {
                    (TransformContact::Mouse, pen::Phase::Move, pos)
                }
                egui::Event::PointerGone if !touch_input => (
                    TransformContact::Mouse,
                    pen::Phase::Cancel,
                    egui::Pos2::ZERO,
                ),
                _ => continue,
            };
            if (multi_touch && matches!(contact, TransformContact::Finger(_)))
                || matches!(contact, TransformContact::Finger(id)
                    if self.finger.as_ref().is_some_and(|drag| drag.id == id))
            {
                continue;
            }
            if phase == pen::Phase::Down && self.resize.is_none() && accepts(self, pos) {
                if contact == TransformContact::Mouse {
                    let handle_hit = self
                        .transform_handles(index, canvas)
                        .is_some_and(|corners| {
                            transform_handle(
                                corners,
                                pos,
                                self.selection_allows_rotation(index),
                                false,
                            )
                            .is_some()
                        });
                    if !handle_hit && let Some(slot) = self.object_at(index, canvas, pos, 6.) {
                        if !self.selected.contains(&slot) {
                            self.selected = vec![slot];
                        }
                        self.transform_for = Some(self.selected.clone());
                        self.selection_outline = None;
                    }
                }
                captured |= self.start_selection_transform(index, canvas, pos, contact);
            } else if self.resize.is_some_and(|resize| resize.contact == contact) {
                self.advance_selection_transform(index, canvas, phase, pos);
            }
        }
        captured
    }

    fn paint_transform_handles(
        &self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        corners: [egui::Pos2; 4],
        allow_rotation: bool,
    ) {
        let hover = ui.input(|input| input.pointer.hover_pos());
        let frame = egui::Stroke::new(1.6_f32, design::tok().focus());
        painter.add(egui::Shape::closed_line(corners.to_vec(), frame));
        // Side handles: blue pills lying along each edge.
        for i in 0..4 {
            let (a, b) = (corners[i], corners[(i + 1) % 4]);
            let mid = a.lerp(b, 0.5);
            let along = (b - a).normalized();
            painter.line_segment(
                [mid - along * 11., mid + along * 11.],
                egui::Stroke::new(7_f32, design::tok().focus()),
            );
        }
        for position in corners {
            painter.rect(
                Rect::from_center_size(position, vec2(13., 13.)),
                2.,
                Color32::WHITE,
                egui::Stroke::new(1.4_f32, design::tok().focus()),
                egui::StrokeKind::Inside,
            );
        }
        if allow_rotation {
            let rotation = rotation_handle(corners);
            painter.circle(
                rotation,
                13.,
                Color32::WHITE,
                egui::Stroke::new(1.6_f32, design::tok().focus()),
            );
            // Circular arrows: two arcs with arrow heads.
            for turn in [0_f32, std::f32::consts::PI] {
                let arc: Vec<egui::Pos2> = (0..=10)
                    .map(|k| {
                        let angle = turn + 0.5 + k as f32 * 0.22;
                        rotation + vec2(angle.cos(), angle.sin()) * 6.
                    })
                    .collect();
                let (tip, back) = (arc[10], arc[8]);
                let head = (tip - back).normalized();
                let side = vec2(-head.y, head.x);
                painter.add(egui::Shape::line(
                    arc,
                    egui::Stroke::new(1.6_f32, design::tok().focus()),
                ));
                painter.add(egui::Shape::line(
                    vec![
                        tip - head * 3. + side * 2.6,
                        tip + head * 1.5,
                        tip - head * 3. - side * 2.6,
                    ],
                    egui::Stroke::new(1.6_f32, design::tok().focus()),
                ));
            }
        }
        if let Some(handle) =
            hover.and_then(|pos| transform_handle(corners, pos, allow_rotation, false))
        {
            ui.ctx().set_cursor_icon(
                if matches!(handle, TransformHandle::Scale(_) | TransformHandle::Edge(_)) {
                    egui::CursorIcon::ResizeNwSe
                } else {
                    egui::CursorIcon::Grab
                },
            );
        }
    }

    fn laser_mode(&self) -> laser::Mode {
        laser::Mode::from_setting(self.state.tools["laser"]["mode"].as_str())
    }

    fn begin_laser(&mut self, index: usize) {
        let page = &self.state.docs[index].pages[self.page].id;
        self.laser.begin(page, self.laser_mode(), self.laser_time);
    }

    fn native_pen_input(
        &mut self,
        index: usize,
        canvas: Canvas,
        samples: impl IntoIterator<Item = pen::Sample>,
        accepts: impl Fn(&Self, egui::Pos2) -> bool,
    ) {
        let sensitivity = self.state.settings["pressureSens"].as_f64().unwrap_or(50.) as f32;
        let curve = self.state.settings["pressureCurve"]
            .as_str()
            .unwrap_or("linear")
            .to_owned();
        let smoothing = self.state.settings["smoothing"]
            .as_f64()
            .unwrap_or(40.)
            .clamp(0., 100.) as f32
            / 100.;
        let tilt_enabled = self.state.settings["tilt"] != false;
        for sample in samples {
            if self.resize.is_some() {
                self.advance_selection_transform(index, canvas, sample.phase, sample.position);
                continue;
            }
            if self.link_contact {
                if matches!(sample.phase, pen::Phase::Up | pen::Phase::Cancel) {
                    self.link_contact = false;
                }
                continue;
            }
            if sample.phase == pen::Phase::Down
                && let Some((_, link)) = self
                    .link_badges
                    .iter()
                    .find(|(badge, _)| badge.contains(sample.position))
            {
                self.pending_link = Some(link.clone());
                self.link_contact = true;
                continue;
            }
            if sample.phase == pen::Phase::Down {
                if !accepts(self, sample.position) {
                    continue;
                }
                if self.start_selection_transform(
                    index,
                    canvas,
                    sample.position,
                    TransformContact::Pen,
                ) {
                    continue;
                }
            }
            match sample.phase {
                pen::Phase::Cancel => {
                    if self.pen_tool.as_deref() == Some("laser") {
                        self.laser
                            .end(std::mem::take(&mut self.points), self.laser_time);
                    }
                    self.points.clear();
                    self.pen_tool = None;
                    self.pen_hold_motion = edit_geometry::HoldMotion::default();
                    self.held_pen_shape = None;
                    continue;
                }
                pen::Phase::Down => {
                    self.points.clear();
                    self.held_pen_shape = None;
                    self.circle_press = self
                        .lasso_candidate
                        .as_ref()
                        .filter(|loop_| {
                            loop_.doc == index
                                && loop_.page == self.page
                                && loop_.at.elapsed() < std::time::Duration::from_secs(6)
                                && loop_.path.windows(2).any(|s| {
                                    let a = canvas.screen(s[0][0], s[0][1]);
                                    let b = canvas.screen(s[1][0], s[1][1]);
                                    let t = ((sample.position - a).dot(b - a)
                                        / (b - a).length_sq().max(0.01))
                                    .clamp(0., 1.);
                                    sample.position.distance(a + (b - a) * t) <= 14.
                                })
                        })
                        .map(|_| (std::time::Instant::now(), sample.position));
                    self.pen_tool = Some(sample.tool(&self.tool).to_owned());
                    if self.pen_tool.as_deref() == Some("laser") {
                        self.begin_laser(index);
                    }
                    self.pen_hold_motion = edit_geometry::HoldMotion::default();
                }
                _ => {}
            }
            let Some(tool) = self.pen_tool.as_deref() else {
                continue;
            };
            let [x, y] = canvas.document(sample.position);
            let now = std::time::Instant::now();
            if let Some(held) = self.held_pen_shape.as_mut() {
                held.drag(egui::pos2(x, y));
                if sample.phase == pen::Phase::Up {
                    let mut shape = self.held_pen_item().expect("active held pen shape");
                    if self.pen_tool.as_deref() == Some("laser") {
                        let points = edit_geometry::held_shape_path(&shape);
                        self.laser.end(points, self.laser_time);
                    } else {
                        shape["id"] = json!(id("sh"));
                        self.edit(index, |items| items.push(shape));
                    }
                    self.held_pen_shape = None;
                    self.pen_tool = None;
                    self.pen_hold_motion = edit_geometry::HoldMotion::default();
                    self.points.clear();
                }
                continue;
            }
            if sample.phase == pen::Phase::Move && sample.tool(&self.tool) != tool {
                let previous = self.pen_tool.take().unwrap_or_default();
                let points = std::mem::take(&mut self.points);
                self.commit_pointer(index, canvas, &previous, points);
                self.pen_tool = Some(sample.tool(&self.tool).to_owned());
                if self.pen_tool.as_deref() == Some("laser") {
                    self.begin_laser(index);
                }
                self.pen_hold_motion = edit_geometry::HoldMotion::default();
            }
            let mut p = pressure(sample.pressure, sensitivity, &curve);
            if tilt_enabled && self.pen_tool.as_deref() == Some("pencil") {
                let tilt = (sample.tilt[0] as f32)
                    .hypot(sample.tilt[1] as f32)
                    .min(90.)
                    / 90.;
                p = (p + tilt * 0.22).min(1.);
            }
            if self
                .circle_press
                .is_some_and(|(_, start)| start.distance(sample.position) > 6.)
                || sample.phase == pen::Phase::Up
            {
                self.circle_press = None;
            }
            if sample.phase != pen::Phase::Up {
                self.pen_hold_motion
                    .observe(now, sample.time_ms, sample.position);
                let stable = if matches!(
                    self.pen_tool.as_deref().unwrap_or_default(),
                    "lasso"
                        | "rectangle-selection"
                        | "eraser"
                        | "shapes"
                        | "text"
                        | "table"
                        | "laser"
                        | "tape"
                ) {
                    0.
                } else {
                    smoothing
                };
                self.add_sample([x, y, p], stable);
            } else if let Some(tool) = self.pen_tool.take() {
                if let Some(last) = self.points.last() {
                    self.add_sample([x, y, last[2]], 0.);
                }
                let points = std::mem::take(&mut self.points);
                self.commit_pointer(index, canvas, &tool, points);
                self.pen_hold_motion = edit_geometry::HoldMotion::default();
            }
        }
    }

    fn pointer(
        &mut self,
        ui: &egui::Ui,
        index: usize,
        canvas: Canvas,
        response: &egui::Response,
        painter: &egui::Painter,
        native: bool,
    ) {
        if self.tool != "hand" {
            self.pen
                .set_area(Some(canvas.rect.intersect(ui.clip_rect())));
        }
        if !native
            && matches!(
                self.tool.as_str(),
                "eraser"
                    | "lasso"
                    | "rectangle-selection"
                    | "shapes"
                    | "text"
                    | "table"
                    | "laser"
                    | "tape"
                    | "image"
            )
        {
            let blocked = ui.input(|i| {
                i.any_touches()
                    || i.events
                        .iter()
                        .any(|e| matches!(e, egui::Event::Touch { .. }))
            });
            let owns_gesture = response.clicked_by(egui::PointerButton::Primary)
                || response.drag_started_by(egui::PointerButton::Primary)
                || response.drag_stopped_by(egui::PointerButton::Primary)
                || response.is_pointer_button_down_on();
            if !blocked {
                let events = ui.input(|i| i.events.clone());
                for event in events {
                    match event {
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            ..
                        } if painter.clip_rect().contains(pos)
                            && !self.overlays.iter().any(|rect| rect.contains(pos))
                            && (owns_gesture
                                || ui.ctx().layer_id_at(pos) == Some(response.layer_id)) =>
                        {
                            let [x, y] = canvas.document(pos);
                            self.points.clear();
                            self.points.push([x, y, 0.5]);
                            if self.tool == "laser" {
                                self.begin_laser(index);
                            }
                        }
                        egui::Event::PointerMoved(pos) if !self.points.is_empty() => {
                            let [x, y] = canvas.document(pos);
                            self.add_sample([x, y, 0.5], 0.);
                        }
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            ..
                        } if !self.points.is_empty() => {
                            let [x, y] = canvas.document(pos);
                            self.add_sample([x, y, 0.5], 0.);
                            let points = std::mem::take(&mut self.points);
                            let tool = self.tool.clone();
                            self.commit_pointer(index, canvas, &tool, points);
                            ui.ctx().request_repaint();
                        }
                        _ => {}
                    }
                }
            }
            if blocked || !ui.input(|i| i.pointer.primary_down()) {
                if self.tool == "laser" && !self.points.is_empty() {
                    self.laser
                        .end(std::mem::take(&mut self.points), self.laser_time);
                }
                self.points.clear();
            }
        }
        if let Some((start, _)) = self.circle_press {
            let wait = std::time::Duration::from_millis(450);
            if start.elapsed() >= wait {
                self.circle_press = None;
                if self.circle_to_lasso(index, canvas) {
                    return;
                }
            } else {
                ui.ctx().request_repaint_after(wait - start.elapsed());
            }
        }
        if self.held_pen_shape.is_none() {
            self.held_pen_shape = self.recognize_pen_hold(canvas);
        }
        if let Some(shape) = self.held_pen_item() {
            if self.pen_tool.as_deref() == Some("laser") {
                let points = edit_geometry::held_shape_path(&shape);
                paint_laser(painter, canvas, &points, laser::Mode::Trail, 1.);
            } else {
                canvas.item(painter, &shape, None);
            }
            return;
        }
        let tool = self.pen_tool.as_deref().unwrap_or(&self.tool);
        if let Some(remaining) = self.pen_hold_motion.remaining(std::time::Instant::now())
            && self.pen_tool.is_some()
            && !remaining.is_zero()
        {
            ui.ctx().request_repaint_after(remaining);
        }
        let config = self.state.tools.get(tool).unwrap_or(&Value::Null);
        let size = num(config, "size", 2.);
        if let (Some(first), Some(last)) = (self.points.first(), self.points.last()) {
            let a = canvas.screen(first[0], first[1]);
            let b = canvas.screen(last[0], last[1]);
            match tool {
                "rectangle-selection" => {
                    painter.rect_stroke(
                        Rect::from_two_pos(a, b),
                        0.,
                        egui::Stroke::new(1_f32, Color32::LIGHT_BLUE),
                        egui::StrokeKind::Inside,
                    );
                }
                "lasso" => {
                    // Same dashed blue line the finished selection keeps.
                    let path: Vec<egui::Pos2> = self
                        .points
                        .iter()
                        .map(|p| canvas.screen(p[0], p[1]))
                        .collect();
                    canvas::round_dashes(
                        painter,
                        &path,
                        egui::Stroke::new(1.8_f32, design::tok().focus()),
                        7.,
                        12.,
                    );
                }
                "laser" => paint_laser(painter, canvas, &self.points, self.laser_mode(), 1.),
                "eraser" => {
                    painter.circle_stroke(
                        b,
                        size * canvas.zoom / 2.,
                        egui::Stroke::new(1_f32, Color32::GRAY),
                    );
                }
                "shapes"
                    if matches!(
                        config["kind"].as_str(),
                        Some("curved-arrow" | "freehand-arrow")
                    ) =>
                {
                    canvas.item(
                        painter,
                        &freehand_arrow_item(
                            config,
                            &self.points,
                            2.5 / canvas.zoom.max(0.25),
                            false,
                        ),
                        None,
                    )
                }
                "shapes" => canvas.item(
                    painter,
                    &shape_item(
                        config,
                        first,
                        last,
                        if self.snap_shapes {
                            8. / canvas.zoom
                        } else {
                            0.
                        },
                    ),
                    None,
                ),
                "tape" => {
                    let band = Rect::from_two_pos(a, b);
                    let band = Rect::from_center_size(
                        band.center(),
                        vec2(
                            band.width().max(26. * canvas.zoom),
                            band.height().max(26. * canvas.zoom),
                        ),
                    );
                    painter.rect_filled(
                        band,
                        4.,
                        Color32::from_rgba_unmultiplied(244, 114, 182, 170),
                    );
                }
                "text" | "table" | "hand" | "image" => {}
                _ => {
                    canvas.ink(
                        painter,
                        self.points.iter().copied(),
                        tool,
                        color(
                            config["color"].as_str().unwrap_or("#2563eb"),
                            Color32::BLACK,
                        )
                        .gamma_multiply(num(config, "opacity", 1.).clamp(0., 1.)),
                        size,
                        config["strokeStyle"].as_str().unwrap_or("solid"),
                    );
                }
            }
        }
    }

    fn recognize_pen_hold(&self, canvas: Canvas) -> Option<edit_geometry::HeldShape> {
        let tool = self.pen_tool.as_deref()?;
        if self.state.settings["drawAndHold"] == false
            || !(matches!(
                tool,
                "ballpoint" | "fountain" | "brush" | "pencil" | "monoline"
            ) || (tool == "laser" && self.laser_mode() == laser::Mode::Trail))
            || !self
                .pen_hold_motion
                .remaining(std::time::Instant::now())
                .is_some_and(|remaining| remaining.is_zero())
        {
            return None;
        }
        let shape = edit_geometry::recognize_shape_at_zoom(&self.points, canvas.zoom)?;
        let [x, y] = canvas.document(self.pen_hold_motion.last_position?);
        Some(edit_geometry::HeldShape::from_recognition(
            shape,
            egui::pos2(x, y),
        ))
    }

    /// Circle to Lasso: a long press on a freshly drawn loop turns it into a selection.
    fn circle_to_lasso(&mut self, index: usize, canvas: Canvas) -> bool {
        let Some(loop_) = self.lasso_candidate.take() else {
            return false;
        };
        let items = &self.state.docs[index].pages[self.page].items;
        let Some(stroke) = items
            .iter()
            .position(|item| item["id"] == loop_.id.as_str())
        else {
            return false;
        };
        let inside: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|&(n, item)| {
                n != stroke && edit_geometry::select(item, canvas, &loop_.path, false)
            })
            .map(|(n, _)| if n > stroke { n - 1 } else { n })
            .collect();
        if inside.is_empty() {
            return false;
        }
        self.edit(index, |items| {
            items.remove(stroke);
        });
        self.points.clear();
        self.pen_tool = None;
        self.held_pen_shape = None;
        self.pen_hold_motion = edit_geometry::HoldMotion::default();
        self.dismiss_pen_contact = true;
        self.selected = inside;
        self.selection_outline = Some(SelectionOutline {
            doc: index,
            page: self.page,
            selected: self.selected.clone(),
            points: edit_geometry::smooth_outline(&loop_.path),
        });
        if self.tool != "lasso" {
            self.gesture_return = Some(std::mem::replace(&mut self.tool, "lasso".into()));
        }
        true
    }

    /// A new ruler starts in the middle of what is on screen, clamped to the page,
    /// so it is never created out of sight.
    fn ruler_start(&self, index: usize) -> Ruler {
        let [w, h] = self.state.docs[index].page_dimensions(self.page);
        let center = self
            .touch_view
            .filter(|view| view.page == (index, self.page))
            .map(|view| {
                let canvas = Canvas {
                    rect: view.rect,
                    zoom: view.zoom,
                };
                let visible = view.viewport.intersect(view.rect);
                let at = if visible.is_positive() {
                    visible.center()
                } else {
                    view.viewport.center()
                };
                let [x, y] = canvas.document(at);
                [x.clamp(0., w), y.clamp(0., h)]
            })
            .unwrap_or([w / 2., h / 2.]);
        Ruler { center, angle: 0. }
    }

    fn paint_ruler(&self, painter: &egui::Painter, canvas: Canvas) {
        let Some(ruler) = self.ruler.as_ref() else {
            return;
        };
        let (along, across) = ruler_axes(ruler);
        let center = canvas.screen(ruler.center[0], ruler.center[1]);
        let reach = 3000.;
        // Light ink on dark paper, dark ink on light paper, so it reads on both.
        let paper = self
            .active
            .and_then(|index| self.state.docs.get(index))
            .and_then(|doc| doc.pages.get(self.page))
            .map_or(Color32::WHITE, |page| color(&page.color, Color32::WHITE));
        let light_paper = 0.299 * f32::from(paper.r())
            + 0.587 * f32::from(paper.g())
            + 0.114 * f32::from(paper.b())
            > 136.;
        let (body, edge, tick) = if light_paper {
            (
                Color32::from_rgba_unmultiplied(37, 99, 235, 40),
                Color32::from_rgba_unmultiplied(30, 64, 175, 170),
                Color32::from_rgb(30, 41, 59),
            )
        } else {
            (
                Color32::from_rgba_unmultiplied(230, 236, 245, 54),
                Color32::from_white_alpha(120),
                Color32::from_white_alpha(190),
            )
        };
        let corners = [
            center - along * reach - across * RULER_HALF,
            center + along * reach - across * RULER_HALF,
            center + along * reach + across * RULER_HALF,
            center - along * reach + across * RULER_HALF,
        ];
        painter.add(egui::Shape::convex_polygon(
            corners.to_vec(),
            body,
            egui::Stroke::new(1_f32, edge),
        ));
        // Millimetre ticks (A4 is 794 units for 210 mm) with centimetre numbers.
        let mm = 794. / 210. * canvas.zoom;
        let fine = mm >= 4.;
        let count = (reach / mm) as i32;
        for k in -count..=count {
            let cm = k % 10 == 0;
            if !cm && !fine {
                continue;
            }
            let length = if cm {
                14.
            } else if k % 5 == 0 {
                9.
            } else {
                5.
            };
            let base = center + along * (k as f32 * mm);
            for side in [-1., 1.] {
                let edge = base + across * (side * RULER_HALF);
                painter.line_segment(
                    [edge, edge - across * (side * length)],
                    egui::Stroke::new(1_f32, tick),
                );
            }
            if cm && k != 0 {
                painter.text(
                    base - across * (RULER_HALF - 22.),
                    egui::Align2::CENTER_CENTER,
                    (k.abs() / 10).to_string(),
                    egui::FontId::proportional(11.),
                    tick,
                );
            }
        }
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            format!("{:.0}°", ruler.angle.rem_euclid(360.)),
            egui::FontId::proportional(13.),
            tick,
        );
        for side in [-1., 1.] {
            let knob = center + along * (side * 150.);
            painter.circle(knob, 10., body, egui::Stroke::new(1.5_f32, tick));
            painter.circle_filled(knob, 3., tick);
        }
    }

    /// Fingers and the mouse move the ruler; the end knobs rotate it in 15° steps.
    fn ruler_input(&mut self, ui: &egui::Ui, canvas: Canvas) -> bool {
        let Some(ruler) = self.ruler else {
            self.ruler_drag = None;
            return false;
        };
        let (pressed, down, position) = ui.input(|input| {
            (
                input.pointer.primary_pressed(),
                input.pointer.primary_down(),
                input.pointer.interact_pos(),
            )
        });
        let (along, _) = ruler_axes(&ruler);
        let center = canvas.screen(ruler.center[0], ruler.center[1]);
        if pressed
            && self.ruler_drag.is_none()
            && self.pen_tool.is_none()
            && !self.pen.has_samples()
            && let Some(pos) = position
            && ruler_contains(&ruler, canvas, pos)
        {
            let mode = if pos.distance(center + along * 150.) <= 22. {
                1
            } else if pos.distance(center - along * 150.) <= 22. {
                2
            } else {
                0
            };
            self.ruler_drag = Some((mode, pos));
        }
        let Some((mode, last)) = self.ruler_drag else {
            return false;
        };
        if !down {
            self.ruler_drag = None;
            return true;
        }
        if let Some(pos) = position
            && let Some(ruler) = self.ruler.as_mut()
        {
            if mode == 0 {
                let delta = (pos - last) / canvas.zoom;
                ruler.center[0] += delta.x;
                ruler.center[1] += delta.y;
            } else {
                let v = pos - center;
                let mut angle = v.y.atan2(v.x).to_degrees() + if mode == 2 { 180. } else { 0. };
                angle = (angle + 180.).rem_euclid(360.) - 180.;
                let snapped = (angle / 15.).round() * 15.;
                if (angle - snapped).abs() <= 3. {
                    angle = snapped;
                }
                ruler.angle = angle;
            }
            self.ruler_drag = Some((mode, pos));
            ui.ctx().request_repaint();
        }
        true
    }

    fn page_panel_lists(&mut self, ui: &mut egui::Ui, index: usize) {
        let doc = &self.state.docs[index];
        let page_of = |id: &str| doc.pages.iter().position(|page| page.id == id);
        let mut go = None;
        let mut remove = None;
        let mut add = false;
        egui::ScrollArea::vertical().show(ui, |ui| {
            if self.page_panel_tab == 1 {
                if ui.button("+  Add this page to the outline").clicked() {
                    add = true;
                }
                ui.add_space(4.);
                let outline = doc.extra.get("outline").and_then(Value::as_array);
                let mut any = false;
                for (n, entry) in outline.into_iter().flatten().enumerate() {
                    let Some(page) = entry["page"].as_str().and_then(page_of) else {
                        continue;
                    };
                    any = true;
                    ui.horizontal(|ui| {
                        let title = entry["title"].as_str().unwrap_or("Untitled");
                        if ui
                            .add(
                                egui::Button::new(format!("{title}  ·  p. {}", page + 1))
                                    .wrap()
                                    .min_size(vec2(ui.available_width() - 30., 34.)),
                            )
                            .clicked()
                        {
                            go = Some(page);
                        }
                        if ui
                            .small_button("×")
                            .on_hover_text("Remove from outline")
                            .clicked()
                        {
                            remove = Some(n);
                        }
                    });
                }
                if !any {
                    ui.label(
                        egui::RichText::new(
                            "Add headings to jump between the main parts of this notebook.",
                        )
                        .size(12.)
                        .color(design::tok().ink.secondary),
                    );
                }
            } else {
                let marks: Vec<usize> = doc
                    .extra
                    .get("bookmarks")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_u64)
                    .map(|n| n as usize)
                    .filter(|&n| n < doc.pages.len())
                    .collect();
                for page in &marks {
                    if ui
                        .add(
                            egui::Button::new(format!("Page {}", page + 1))
                                .min_size(vec2(ui.available_width(), 34.)),
                        )
                        .clicked()
                    {
                        go = Some(*page);
                    }
                }
                if marks.is_empty() {
                    ui.label(
                        egui::RichText::new("Bookmark pages with the bookmark button at the top.")
                            .size(12.)
                            .color(design::tok().ink.secondary),
                    );
                }
            }
        });
        if add {
            self.draft = format!("Page {}", self.page + 1);
            self.dialog = Some(Dialog::OutlineEntry(self.page));
        }
        if let Some(n) = remove
            && let Some(outline) = self.state.docs[index]
                .extra
                .get_mut("outline")
                .and_then(Value::as_array_mut)
            && n < outline.len()
        {
            outline.remove(n);
            self.save(false);
        }
        if let Some(page) = go {
            self.change_page(index, page);
            self.scroll_to_page = true;
        }
    }

    /// Searchable text of a page: typed text, notes, shape labels and links.
    fn page_text(page: &Page) -> String {
        let mut text = String::new();
        for item in &page.items {
            for key in ["text", "label", "link"] {
                if let Some(value) = item[key].as_str() {
                    text.push_str(value);
                    text.push('\n');
                }
            }
        }
        text
    }

    /// Reads handwriting on pages that changed since the last search, in the background.
    fn start_search_index(&mut self, ctx: &egui::Context, index: usize) {
        if self.search_job.is_some() {
            return;
        }
        let mut pending = Vec::new();
        for page in &self.state.docs[index].pages {
            let strokes: Vec<Vec<[f32; 3]>> = page
                .items
                .iter()
                .filter(|item| item["type"] == "stroke" && item["tool"] != "highlighter")
                .map(|item| {
                    item["pts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(point)
                        .collect()
                })
                .collect();
            if strokes.is_empty() {
                // The last stroke was erased: its old words must not stay searchable.
                self.search_ink.remove(&page.id);
                continue;
            }
            let signature = ink_signature(&strokes);
            if self.search_ink.get(&page.id).map(|entry| entry.0) == Some(signature) {
                continue;
            }
            pending.push((page.id.clone(), signature, strokes));
        }
        if pending.is_empty() {
            return;
        }
        let arabic = self.state.settings["hw"]["language"]
            .as_str()
            .is_some_and(|language| language.contains("Arabic") || language.contains("العربية"));
        let language = if arabic { "Arabic" } else { "English" };
        self.search_job = Some(pdf::worker(ctx.clone(), move || {
            Ok(pending
                .into_iter()
                .map(|(id, signature, strokes)| {
                    let text = recognition::recognize(strokes, language).unwrap_or_default();
                    (id, signature, text)
                })
                .collect())
        }));
    }

    fn search_panel(&mut self, ctx: &egui::Context, index: usize) {
        // Writing that changes while the panel is open is indexed again.
        let now = ctx.input(|input| input.time);
        if now - self.search_checked > 1.5 {
            self.search_checked = now;
            self.start_search_index(ctx, index);
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(1600));
        if let Some(result) = self.search_job.as_ref().and_then(pdf::poll) {
            self.search_job = None;
            if let Ok(pages) = result {
                for (id, signature, text) in pages {
                    self.search_ink.insert(id, (signature, text));
                }
            }
        }
        let mut close = false;
        let mut go = None;
        egui::SidePanel::right("search-panel")
            .exact_width((ctx.content_rect().width() * 0.4).clamp(220., 300.))
            .resizable(false)
            .frame(glass::panel(design::tok().bg.sunken, 12, 10))
            .show(ctx, |ui| {
                let controls_bottom = self.top_bar.bottom() + if self.tools_wrapped { TOP_ROW } else { 0. };
                ui.add_space((controls_bottom + 8. - ui.min_rect().top()).max(0.));
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Search").strong().size(14.));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").on_hover_text("Close search").clicked() {
                            close = true;
                        }
                    });
                });
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.search_query)
                        .desired_width(f32::INFINITY)
                        .hint_text("Find words in this notebook"),
                );
                let focus_once = ui.id().with("search-focused");
                if !ui.data_mut(|data| *data.get_temp_mut_or_default::<bool>(focus_once)) {
                    field.request_focus();
                    ui.data_mut(|data| data.insert_temp(focus_once, true));
                }
                if self.search_job.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            egui::RichText::new("Reading handwriting…")
                                .size(12.)
                                .color(design::tok().ink.secondary),
                        );
                    });
                }
                ui.separator();
                let query = self.search_query.trim().to_lowercase();
                if query.is_empty() {
                    ui.label(
                        egui::RichText::new(
                            "Searches typed text, sticky notes, shape labels and handwriting. Handwriting is read on this device, without the internet.",
                        )
                        .size(12.)
                        .color(design::tok().ink.secondary),
                    );
                    return;
                }
                let mut found = 0;
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for (n, page) in self.state.docs[index].pages.iter().enumerate() {
                        let mut text = Self::page_text(page);
                        if let Some((_, ink)) = self.search_ink.get(&page.id) {
                            text.push_str(ink);
                        }
                        let lower = text.to_lowercase();
                        let hits: Vec<usize> = lower.match_indices(&query).map(|(at, _)| at).collect();
                        if hits.is_empty() {
                            continue;
                        }
                        for (k, &at) in hits.iter().take(5).enumerate() {
                            found += 1;
                        let start = lower[..at]
                            .char_indices()
                            .rev()
                            .nth(24)
                            .map_or(0, |(i, _)| i);
                        let snippet: String = lower[start..]
                            .chars()
                            .take(70)
                            .collect::<String>()
                            .replace('\n', " ");
                        if ui
                            .add(
                                egui::Button::new(format!(
                                    "Page {} · match {}/{}\n…{snippet}…",
                                    n + 1,
                                    k + 1,
                                    hits.len()
                                ))
                                    .wrap()
                                    .min_size(vec2(ui.available_width(), 44.)),
                            )
                            .clicked()
                        {
                            go = Some(n);
                        }
                        }
                    }
                    if found == 0 {
                        ui.label(
                            egui::RichText::new("No matches yet.")
                                .size(12.)
                                .color(design::tok().ink.secondary),
                        );
                    }
                });
            });
        if close {
            self.search_open = false;
        }
        if let Some(page) = go {
            self.change_page(index, page);
            self.scroll_to_page = true;
        }
    }

    fn edit_item_field(&mut self, index: usize, slot: usize, field: &'static str) {
        self.draft = self.state.docs[index].pages[self.page]
            .items
            .get(slot)
            .and_then(|item| item[field].as_str())
            .unwrap_or("")
            .to_owned();
        self.dialog = Some(Dialog::EditField { slot, field });
    }

    /// A link is a page number ("3" or "page:3") or a web address.
    fn follow_link(&mut self, ctx: &egui::Context, index: usize, link: &str) {
        let target = link.trim();
        let number = target
            .strip_prefix("page:")
            .unwrap_or(target)
            .trim()
            .parse::<usize>()
            .ok();
        let count = self.state.docs[index].pages.len();
        match number {
            Some(n) if (1..=count).contains(&n) => {
                self.change_page(index, n - 1);
                self.scroll_to_page = true;
            }
            Some(_) => self.message = format!("This notebook has {count} pages."),
            None if target.starts_with("https://") || target.starts_with("http://") => {
                ctx.open_url(egui::OpenUrl::new_tab(target));
            }
            None => self.message = "Links can be a page number or a web address.".into(),
        }
    }

    /// Notes, shape labels, text backgrounds and links for a single selected item.
    fn selection_content_menu(&mut self, ui: &mut egui::Ui, index: usize) -> bool {
        let [slot] = self.selected[..] else {
            return false;
        };
        let Some(item) = self.state.docs[index].pages[self.page]
            .items
            .get(slot)
            .cloned()
        else {
            return false;
        };
        if item["locked"] == true {
            return false;
        }
        glass::section(ui, "Content");
        let kind = item["type"].as_str().unwrap_or("");
        let edit = match kind {
            "shape" => Some(("label", "Text in shape")),
            "note" => Some(("text", "Edit note")),
            _ => None,
        };
        if let Some((field, label)) = edit
            && Self::menu_action(ui, "Text", "", label, None, false)
        {
            self.edit_item_field(index, slot, field);
            ui.close();
        }
        if kind == "text" {
            ui.label(
                egui::RichText::new("Background")
                    .size(12.)
                    .color(design::tok().ink.secondary),
            );
            let mut picked = None;
            ui.horizontal_wrapped(|ui| {
                if ui.button("None").clicked() {
                    picked = Some(None);
                }
                for hex in [
                    "#fef08a", "#bbf7d0", "#bfdbfe", "#fbcfe8", "#fed7aa", "#e5e7eb", "#1f2937",
                ] {
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(26., 26.), egui::Sense::click());
                    ui.painter().rect(
                        rect.shrink(2.),
                        6.,
                        color(hex, Color32::WHITE),
                        egui::Stroke::new(1_f32, design::tok().bg.separator),
                        egui::StrokeKind::Inside,
                    );
                    if response.on_hover_text(hex).clicked() {
                        picked = Some(Some(hex));
                    }
                }
            });
            if let Some(choice) = picked {
                self.edit(index, |items| {
                    if let Some(item) = items.get_mut(slot) {
                        match choice {
                            Some(hex) => item["bg"] = json!(hex),
                            None => {
                                if let Some(fields) = item.as_object_mut() {
                                    fields.remove("bg");
                                }
                            }
                        }
                    }
                });
            }
        }
        let label = if item["link"].is_string() {
            "Edit link"
        } else {
            "Add link"
        };
        if Self::menu_action(ui, "Command", "link", label, None, false) {
            self.edit_item_field(index, slot, "link");
            ui.close();
        }
        true
    }

    fn held_pen_item(&self) -> Option<Value> {
        let held = self.held_pen_shape.as_ref()?;
        let [x1, y1, x2, y2] = held.coords;
        let config = &self.state.tools[self.pen_tool.as_deref()?];
        Some(
            json!({"type":"shape","kind":held.kind,"x1":x1,"y1":y1,"x2":x2,"y2":y2,
            "rotation":held.rotation,"curve":held.curve,"flipY":held.flip_y,
            "color":config["color"],"size":config["size"],"fill":false,"style":config["strokeStyle"].as_str().unwrap_or("solid")}),
        )
    }

    fn add_sample(&mut self, mut sample: [f32; 3], smoothing: f32) {
        let tool = self.pen_tool.as_deref().unwrap_or(&self.tool);
        let guided = matches!(
            tool,
            "ballpoint" | "fountain" | "brush" | "pencil" | "monoline" | "highlighter"
        );
        if let Some(ruler) = self.ruler.filter(|_| guided) {
            let (along, across) = ruler_axes(&ruler);
            let center = egui::pos2(ruler.center[0], ruler.center[1]);
            let v = egui::pos2(sample[0], sample[1]) - center;
            let zoom = self.zoom.max(0.05);
            if self.points.is_empty() {
                let half = RULER_HALF / zoom;
                self.ruler_snap = [-half, half]
                    .into_iter()
                    .find(|edge| (v.dot(across) - edge).abs() <= 22. / zoom);
            }
            if let Some(edge) = self.ruler_snap {
                let snapped = center + along * v.dot(along) + across * edge;
                sample[0] = snapped.x;
                sample[1] = snapped.y;
            }
        } else if self.points.is_empty() {
            self.ruler_snap = None;
        }
        if self.pen_tool.as_deref().unwrap_or(&self.tool) == "laser" {
            if self.points.len() >= laser::MAX_PATH_POINTS {
                let mut i = 0;
                self.points.retain(|_| {
                    i += 1;
                    i % 2 == 1
                });
            }
            if self.points.last() != Some(&sample) {
                self.points.push(sample);
            }
            return;
        }
        if let Some(&previous) = self.points.last() {
            if (previous[0] - sample[0]).hypot(previous[1] - sample[1]) < 0.025 {
                return;
            }
            let damping = smoothing * 0.45;
            for axis in 0..2 {
                sample[axis] += (previous[axis] - sample[axis]) * damping;
            }
            interpolate(previous, sample, &mut self.points);
        } else {
            self.points.push(sample);
        }
    }

    fn commit_pointer(&mut self, index: usize, canvas: Canvas, tool: &str, points: Vec<[f32; 3]>) {
        if tool == "laser" {
            self.laser.end(points, self.laser_time);
            return;
        }
        if tool == "text" {
            self.finish_text(false);
            if self.editing_text() {
                return;
            }
        }

        let config = self
            .state
            .tools
            .get(if tool == "rectangle-selection" {
                "lasso"
            } else {
                tool
            })
            .unwrap_or(&Value::Null);
        let size = num(config, "size", 2.);
        let hex = config["color"].as_str().unwrap_or("#2563eb");
        let opacity = num(config, "opacity", 1.).clamp(0., 1.);
        let (Some(&[x, y, _]), Some(&[x2, y2, _])) = (points.first(), points.last()) else {
            return;
        };
        match tool {
            "eraser" => {
                self.selected.clear();
                let partial = config["mode"] == "partial";
                let highlighter_only = config["highlighterOnly"] == true;
                let auto_return = config["autoReturn"] == true;
                self.edit(index, |items| {
                    edit_geometry::erase_where(items, &points, size / 2., partial, |item| {
                        !highlighter_only || item["tool"] == "highlighter"
                    })
                });
                if auto_return
                    && self.tool == "eraser"
                    && let Some(previous) = self.eraser_return.take()
                {
                    self.tool = previous;
                }
            }
            "lasso" | "rectangle-selection" => {
                let is_drag = (x2 - x).hypot(y2 - y) > 3. / canvas.zoom;
                if is_drag
                    && self
                        .selection_bounds(index, canvas)
                        .is_some_and(|bounds| bounds.expand(4.).contains(canvas.screen(x, y)))
                {
                    self.move_selection(index, x2 - x, y2 - y);
                    return;
                }
                self.selected = self.state.docs[index].pages[self.page]
                    .items
                    .iter()
                    .enumerate()
                    .filter_map(|(n, item)| {
                        edit_geometry::select(item, canvas, &points, tool == "rectangle-selection")
                            .then_some(n)
                    })
                    .collect();
                let items = &self.state.docs[index].pages[self.page].items;
                if !is_drag && let Some(top) = self.selected.last().copied() {
                    self.selected = vec![top];
                }
                let groups = self
                    .selected
                    .iter()
                    .filter_map(|&n| items[n]["groupId"].as_str())
                    .collect::<Vec<_>>();
                self.selected
                    .extend(items.iter().enumerate().filter_map(|(n, item)| {
                        item["groupId"]
                            .as_str()
                            .is_some_and(|group| groups.contains(&group))
                            .then_some(n)
                    }));
                self.selected.sort_unstable();
                self.selected.dedup();
                self.selection_outline = (tool == "lasso" && is_drag && !self.selected.is_empty())
                    .then(|| SelectionOutline {
                        doc: index,
                        page: self.page,
                        selected: self.selected.clone(),
                        points: edit_geometry::smooth_outline(&points),
                    });
            }
            "hand" => {}
            "sticky" => {
                let tap = [[x, y, 0.]];
                let items = &self.state.docs[index].pages[self.page].items;
                if let Some(slot) = items.iter().rposition(|item| {
                    item["type"] == "note"
                        && item["locked"] != true
                        && edit_geometry::select(item, canvas, &tap, true)
                }) {
                    self.edit_item_field(index, slot, "text");
                    return;
                }
                let drag = (x2 - x).hypot(y2 - y) * canvas.zoom > 12.;
                let (left, top, w, h) = if drag {
                    (
                        x.min(x2),
                        y.min(y2),
                        (x2 - x).abs().max(110.),
                        (y2 - y).abs().max(110.),
                    )
                } else {
                    (x - 90., y - 90., 180., 180.)
                };
                let note = json!({"id":id("n"),"type":"note","x":left,"y":top,"w":w,"h":h,
                    "color":hex,"size":size.clamp(10., 40.),"text":""});
                self.edit(index, |items| items.push(note));
                let slot = self.state.docs[index].pages[self.page].items.len() - 1;
                self.selected = vec![slot];
                self.edit_item_field(index, slot, "text");
            }
            "image" => self.import_image(index),
            "text" => {
                self.draft.clear();
                let tap = [[x, y, 0.]];
                let hit = self.state.docs[index].pages[self.page]
                    .items
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, item)| {
                        item["type"] == "text"
                            && item["locked"] != true
                            && edit_geometry::select(item, canvas, &tap, true)
                    });
                #[cfg(windows)]
                {
                    let doc = &self.state.docs[index];
                    let page = &doc.pages[self.page];
                    let paper = color(&page.color, Color32::WHITE);
                    let light = 0.299 * f32::from(paper.r())
                        + 0.587 * f32::from(paper.g())
                        + 0.114 * f32::from(paper.b())
                        > 136.;
                    let chosen = config["color"].as_str().filter(|color| *color != "#f1f5f9");
                    let text_color = chosen.unwrap_or(if light { "#0f172a" } else { "#f1f5f9" });
                    let source = hit.map(|(_, item)| item.clone()).unwrap_or_else(|| {
                        json!({
                            "id":id("tx"),"type":"text","x":x,"y":y,"text":"","color":text_color,
                            "size":config["size"],"font":config["font"]
                        })
                    });
                    match text_editor::TextSession::new(
                        doc.id.clone(),
                        page.clone(),
                        hit.map(|(n, _)| n),
                        source,
                    ) {
                        Ok(session) => {
                            self.selected.clear();
                            self.pen.take_paste();
                            self.text_session = Some(session);
                            return;
                        }
                        Err(err) => {
                            self.message = format!("Native text editor unavailable. {err}");
                            if hit.is_some_and(|(_, item)| item["runs"].is_array()) {
                                return;
                            }
                        }
                    }
                }
                self.draft = hit
                    .and_then(|(_, item)| item["text"].as_str())
                    .unwrap_or("")
                    .into();
                self.dialog = Some(Dialog::Text {
                    position: [x, y],
                    existing: hit.map(|(n, _)| n),
                });
            }
            "table" => {
                let item = json!({"id":id("t"),"type":"table","x":x,"y":y,"w":(x2-x).abs().max(150.),"h":(y2-y).abs().max(90.),
                    "rows":3,"cols":3,"cells":[["","",""],["","",""],["","",""]],"borderColor":hex,"borderWidth":size});
                self.edit(index, |items| items.push(item));
            }
            "tape" => {
                // A click on tape reveals or covers it; a drag lays new tape.
                if (x2 - x).hypot(y2 - y) <= 6. / canvas.zoom {
                    let hit = tape_at(
                        &self.state.docs[index].pages[self.page].items,
                        egui::pos2(x2, y2),
                    );
                    if let Some(n) = hit {
                        self.toggle_tape(index, n);
                    }
                    return;
                }
                let color = self.state.tools[self.last_pen.as_str()]["color"]
                    .as_str()
                    .unwrap_or("#f472b6")
                    .to_owned();
                let band = Rect::from_two_pos(egui::pos2(x, y), egui::pos2(x2, y2));
                let band = Rect::from_center_size(
                    band.center(),
                    vec2(band.width().max(26.), band.height().max(26.)),
                );
                let item = json!({"id":id("tp"),"type":"shape","kind":"rect","tape":true,
                    "x1":band.left(),"y1":band.top(),"x2":band.right(),"y2":band.bottom(),
                    "size":1.,"color":color,"fillMode":"full","fillColor":color,"fillAlpha":1.,"style":"solid"});
                self.edit(index, |items| items.push(item));
            }
            "shapes" => {
                let mut item = if matches!(
                    config["kind"].as_str(),
                    Some("curved-arrow" | "freehand-arrow")
                ) {
                    freehand_arrow_item(config, &points, 2.5 / canvas.zoom.max(0.25), true)
                } else {
                    shape_item(
                        config,
                        &[x, y, 0.],
                        &[x2, y2, 0.],
                        if self.snap_shapes {
                            8. / canvas.zoom
                        } else {
                            0.
                        },
                    )
                };
                item["id"] = json!(id("sh"));
                self.edit(index, |items| {
                    items.push(item);
                    connector::attach_last(items);
                });
            }
            _ => {
                let ink = matches!(
                    tool,
                    "ballpoint" | "fountain" | "brush" | "pencil" | "monoline"
                );
                if ink
                    && self.state.settings.get("scribbleErase") == Some(&json!(true))
                    && edit_geometry::is_scribble(&points)
                {
                    let victims = edit_geometry::scribbled(
                        &self.state.docs[index].pages[self.page].items,
                        &points,
                    );
                    if !victims.is_empty() {
                        self.selected.clear();
                        self.edit(index, |items| {
                            for n in victims.into_iter().rev() {
                                items.remove(n);
                            }
                        });
                        self.message = "Erased by scribbling. Undo restores it.".into();
                        return;
                    }
                }
                let stroke_id = id("s");
                let item = json!({"id":stroke_id,"type":"stroke","tool":tool,"color":hex,"size":size,"opacity":opacity,"pts":points,"style":config["strokeStyle"].as_str().unwrap_or("solid")});
                self.lasso_candidate = (ink
                    && self.state.settings.get("circleLasso") != Some(&json!(false))
                    && edit_geometry::is_closed_loop(&points))
                .then(|| LassoCandidate {
                    doc: index,
                    page: self.page,
                    id: stroke_id,
                    path: points.clone(),
                    at: std::time::Instant::now(),
                });
                self.edit(index, |items| items.push(item));
            }
        }
    }

    fn paste_image(&mut self, index: usize, position: Option<[f32; 2]>) {
        let result = (|| -> model::Result<_> {
            let read_image = || arboard::Clipboard::new()?.get_image();
            #[cfg(test)]
            let mut read_image = || {
                self.clipboard_image_sample
                    .take()
                    .map_or_else(read_image, Ok)
            };
            let data = read_image()?;
            let size = [u32::try_from(data.width)?, u32::try_from(data.height)?];
            if size.contains(&0)
                || size.iter().any(|&d| d > 8192)
                || u64::from(size[0]) * u64::from(size[1]) > 40_000_000
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "clipboard image dimensions must be between 1 and 8192",
                )
                .into());
            }
            let mut bytes = vec![];
            use image::ImageEncoder as _;
            image::codecs::png::PngEncoder::new(&mut bytes).write_image(
                &data.bytes,
                size[0],
                size[1],
                image::ExtendedColorType::Rgba8,
            )?;
            let ratio = (600. / size[0] as f32).min(600. / size[1] as f32).min(1.);
            let width = size[0] as f32 * ratio;
            let height = size[1] as f32 * ratio;
            let mut item = images::new_item(&self.path, &bytes, width, height)?;
            if let Some([x, y]) = position {
                let [page_width, page_height] = self.state.docs[index].page_dimensions(self.page);
                item["x"] = json!(x.clamp(0., (page_width - width).max(0.)));
                item["y"] = json!(y.clamp(0., (page_height - height).max(0.)));
            }
            Ok(item)
        })();
        match result {
            Ok(item) => self.edit(index, |items| items.push(item)),
            Err(err) => self.message = format!("Clipboard image unavailable. {err}"),
        }
    }

    fn duplicate_selection(&mut self, index: usize) {
        if !self.selection_actions(index).allows("duplicate") {
            return;
        }
        let items = &self.state.docs[index].pages[self.page].items;
        let mut groups = HashMap::new();
        let copies = self
            .selected
            .iter()
            .filter_map(|&n| items.get(n).cloned())
            .map(|mut item| {
                item["id"] = json!(id("i"));
                if let Some(group) = item["groupId"].as_str() {
                    item["groupId"] =
                        json!(groups.entry(group.to_owned()).or_insert_with(|| id("g")));
                }
                offset(&mut item, 18.);
                item
            })
            .collect::<Vec<_>>();
        let start = items.len();
        let count = copies.len();
        self.edit(index, |items| items.extend(copies));
        self.selected = (start..start + count).collect();
    }

    fn recognition_strokes(
        &self,
        index: usize,
    ) -> impl Iterator<Item = (&str, impl Iterator<Item = [f32; 3]>)> {
        let page = &self.state.docs[index].pages[self.page];
        self.selected
            .iter()
            .filter_map(|&n| page.items.get(n))
            .filter_map(|item| {
                if item["type"] != "stroke"
                    || item["locked"] == true
                    || item["tool"] == "highlighter"
                {
                    return None;
                }
                let id = item["id"].as_str()?;
                let points = item["pts"].as_array()?.iter().filter_map(canvas::point);
                (points.clone().next().is_some()).then_some((id, points))
            })
    }

    fn recognize_selection(&mut self, ctx: &egui::Context, index: usize, language: &'static str) {
        let page = &self.state.docs[index].pages[self.page];
        let mut strokes = Vec::new();
        let mut ink_ids = Vec::new();
        let mut origin = [f32::INFINITY; 2];
        for (id, points) in self.recognition_strokes(index) {
            let stroke = points.collect::<Vec<_>>();
            for [x, y, _] in &stroke {
                origin[0] = origin[0].min(*x);
                origin[1] = origin[1].min(*y);
            }
            ink_ids.push(id.to_owned());
            strokes.push(stroke);
        }
        if strokes.is_empty() {
            self.message = "Select handwritten ink before starting recognition.".into();
            return;
        }
        let job = RecognitionJob {
            page_id: page.id.clone(),
            ink_ids,
            origin,
            pending: Some(pdf::worker(ctx.clone(), move || {
                recognition::recognize(strokes, language)
            })),
            error: None,
        };
        self.draft.clear();
        self.dialog = Some(Dialog::Recognition(job));
    }

    fn begin_handwriting_layout(&mut self, ctx: &egui::Context, index: usize) {
        let options = self.perfect_options();
        self.dialog = self
            .handwriting_job(ctx, index, options)
            .map(Dialog::HandwritingLayout);
    }

    /// The adaptive "Perfect" preset: everything that is safe, nothing forced.
    fn perfect_options(&self) -> handwriting_layout::Options {
        let arabic = self.state.settings["hw"]["language"]
            .as_str()
            .is_some_and(|language| language.contains("Arabic") || language.contains("العربية"));
        handwriting_layout::Options {
            rtl: arabic,
            strength: 1.0,
            ..handwriting_layout::Options::default()
        }
    }

    fn handwriting_job(
        &self,
        ctx: &egui::Context,
        index: usize,
        options: handwriting_layout::Options,
    ) -> Option<HandwritingLayoutJob> {
        let page = &self.state.docs[index].pages[self.page];
        let mut slots = self.selected.clone();
        slots.sort_unstable();
        slots.dedup();
        let selected = slots
            .iter()
            .map(|&slot| page.items.get(slot).cloned())
            .collect::<Option<Vec<_>>>()?;
        // A loop often catches text or shapes beside the writing; adjust only the ink.
        let (slots, original): (Vec<usize>, Vec<Value>) = slots
            .into_iter()
            .zip(selected.iter().cloned())
            .filter(|(_, item)| handwriting_layout::is_editable_ink(item))
            .unzip();
        let skipped = selected.len() - original.len();
        // Only the selected writing moves, so a shape or arrow near it is no reason to refuse.
        let analysis = handwriting_layout::Layout::analyze(&original);
        let words = analysis.is_ok().then(|| {
            let strokes: Vec<Vec<[f32; 3]>> = original
                .iter()
                .map(|item| {
                    item["pts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(point)
                        .collect()
                })
                .collect();
            let arabic = self.state.settings["hw"]["language"]
                .as_str()
                .is_some_and(|language| {
                    language.contains("Arabic") || language.contains("العربية")
                });
            let language = if arabic { "Arabic" } else { "English" };
            pdf::worker(ctx.clone(), move || {
                recognition::word_groups(&strokes, language)
            })
        });
        let preview = analysis.as_ref().map_or_else(
            |_| original.clone(),
            |layout| layout.preview(&original, options),
        );
        Some(HandwritingLayoutJob {
            notebook: index,
            page_id: page.id.clone(),
            paper: color(&page.color, Color32::WHITE),
            slots,
            skipped,
            original,
            preview,
            analysis,
            options,
            words,
            started: std::time::Instant::now(),
        })
    }

    /// True when the adjustments were written to the page.
    fn apply_handwriting_layout(&mut self, job: HandwritingLayoutJob) -> bool {
        let Some(page) = self
            .state
            .docs
            .get(job.notebook)
            .and_then(|doc| doc.pages.get(self.page))
        else {
            return false;
        };
        let matches = job
            .slots
            .iter()
            .zip(&job.original)
            .all(|(&slot, original)| page.items.get(slot) == Some(original));
        let mut selection = self.selected.clone();
        selection.sort_unstable();
        selection.dedup();
        if self.active != Some(job.notebook)
            || page.id != job.page_id
            || !matches
            || selection.len() != job.slots.len() + job.skipped
            || !job.slots.iter().all(|slot| selection.contains(slot))
        {
            self.message =
                "The selection changed before the handwriting adjustments were applied.".into();
            return false;
        }
        if job.available() {
            self.edit(job.notebook, |items| {
                for (slot, updated) in job.slots.into_iter().zip(job.preview) {
                    items[slot] = updated;
                }
            });
        }
        true
    }

    /// One click: analyse the selection and apply the adaptive preset when the
    /// recognizer has answered, with a single undo step.
    fn start_beautify(&mut self, ctx: &egui::Context, index: usize) {
        let options = self.perfect_options();
        self.beautify = self.handwriting_job(ctx, index, options);
        if self.beautify.is_none() {
            self.message = "Select some handwriting to beautify.".into();
        }
    }

    fn finish_beautify(&mut self, ctx: &egui::Context) {
        let Some(mut job) = self.beautify.take() else {
            return;
        };
        job.poll_words();
        if job.words.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(40));
            self.beautify = Some(job);
            return;
        }
        if let Err(reason) = &job.analysis {
            self.message = (*reason).into();
        } else if !job.available() {
            self.message = "Already tidy. Nothing needed changing.".into();
        } else {
            if self.apply_handwriting_layout(job) {
                self.message = "Beautified. Undo restores your original handwriting.".into();
            }
        }
    }

    fn handwriting_layout_preview(ui: &mut egui::Ui, job: &mut HandwritingLayoutJob) {
        job.poll_words();
        if job.words.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Finding words…");
            });
        }
        let layout = match &job.analysis {
            Ok(layout) => layout,
            Err(message) => {
                ui.label(*message);
                return;
            }
        };
        if job.skipped > 0 {
            ui.label(
                egui::RichText::new(format!(
                    "{} other selected item(s) are not handwriting and stay as they are.",
                    job.skipped
                ))
                .size(12.)
                .color(design::tok().ink.secondary),
            );
        }
        ui.horizontal(|ui| {
            ui.label("Preset");
            let keep = (job.options.rtl, job.options.reflow, job.options.align);
            for (label, strength, slant) in [
                ("Natural", 0.45, false),
                ("Balanced", 0.7, true),
                ("Perfect", 1.0, false),
            ] {
                let current = (job.options.strength - strength).abs() < 0.01
                    && job.options.slant == slant
                    && job.options.spacing
                    && job.options.baseline;
                if ui.selectable_label(current, label).clicked() {
                    job.options = handwriting_layout::Options {
                        strength,
                        slant,
                        rtl: keep.0,
                        reflow: keep.1,
                        align: keep.2,
                        ..handwriting_layout::Options::default()
                    };
                }
            }
        });
        let before = job.options;
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut job.options.spacing, "Even spacing");
            ui.checkbox(&mut job.options.baseline, "Straighten line");
            ui.checkbox(&mut job.options.slant, "Fix slant");
            ui.checkbox(&mut job.options.lines, "Even lines");
            ui.checkbox(&mut job.options.letters, "Even letters");
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Slider::new(&mut job.options.strength, 0.0..=1.).text("Strength"));
            ui.checkbox(&mut job.options.rtl, "Right to left");
        });
        ui.separator();
        let mut reflow = job.options.reflow > 0.;
        ui.checkbox(&mut reflow, "Reflow to a width (Edit Handwriting)")
            .on_hover_text("Words move to new rows like typed text, keeping your handwriting.");
        if !reflow {
            job.options.reflow = 0.;
        } else {
            if job.options.reflow == 0. {
                job.options.reflow = 0.6;
            }
            ui.add(
                egui::Slider::new(&mut job.options.reflow, 0.2..=1.)
                    .text("Width")
                    .custom_formatter(|value, _| format!("{:.0}%", value * 100.)),
            );
        }
        ui.add_enabled_ui(reflow, |ui| {
            ui.horizontal(|ui| {
                ui.label("Align");
                for (value, label) in [(0, "Start"), (1, "Center"), (2, "End")] {
                    if ui
                        .selectable_label(job.options.align == value, label)
                        .clicked()
                    {
                        job.options.align = value;
                    }
                }
            });
        });
        if job.options != before {
            job.preview = layout.preview(&job.original, job.options);
        }
        let bounds = handwriting_layout::bounds(&job.original)
            .union(handwriting_layout::bounds(&job.preview))
            .expand(8.);
        for (label, items) in [("Before", &job.original), ("After", &job.preview)] {
            ui.label(egui::RichText::new(label).strong());
            let size = vec2(ui.available_width(), 106.);
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            let zoom = (rect.width() / bounds.width())
                .min(rect.height() / bounds.height())
                .min(3.);
            let origin = rect.center() - bounds.center().to_vec2() * zoom;
            let canvas = Canvas {
                rect: Rect::from_min_size(origin, rect.size()),
                zoom,
            };
            let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
            painter.rect_filled(rect, 6., job.paper);
            for item in items {
                canvas.item(&painter, item, None);
            }
        }
        if !job.available() {
            ui.label("No confident adjustment for the selected options.");
        }
    }

    fn paste_selection(&mut self, index: usize) {
        let mut groups = HashMap::new();
        let copies = self
            .clipboard
            .iter()
            .cloned()
            .map(|mut item| {
                item["id"] = json!(id("i"));
                if let Some(group) = item["groupId"].as_str() {
                    item["groupId"] =
                        json!(groups.entry(group.to_owned()).or_insert_with(|| id("g")));
                }
                offset(&mut item, 18.);
                item
            })
            .collect::<Vec<_>>();
        self.edit(index, |items| items.extend(copies));
    }

    /// Asks Windows which formats the clipboard holds, without reading the pixels.
    fn clipboard_offers_image() -> bool {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::DataExchange::{
                IsClipboardFormatAvailable, RegisterClipboardFormatW,
            };
            const CF_DIB: u32 = 8;
            const CF_DIBV5: u32 = 17;
            static PNG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
            // SAFETY: the name is a static, null-terminated Windows string.
            let png = *PNG.get_or_init(|| unsafe {
                RegisterClipboardFormatW(windows::core::w!("PNG").as_ptr())
            });
            // SAFETY: the clipboard format query takes a numeric format identifier.
            unsafe {
                IsClipboardFormatAvailable(CF_DIB) != 0
                    || IsClipboardFormatAvailable(CF_DIBV5) != 0
                    || (png != 0 && IsClipboardFormatAvailable(png) != 0)
            }
        }
        #[cfg(not(windows))]
        {
            arboard::Clipboard::new()
                .and_then(|mut clipboard| clipboard.get_image())
                .is_ok()
        }
    }

    fn has_clipboard_image(ctx: &egui::Context) -> bool {
        let cache = egui::Id::new("clipboard-image-availability");
        let now = ctx.input(|input| input.time);
        if let Some((checked, available)) = ctx.data(|data| data.get_temp::<(f64, bool)>(cache))
            && now - checked < 1.
        {
            return available;
        }
        let available = Self::clipboard_offers_image();
        ctx.data_mut(|data| data.insert_temp(cache, (now, available)));
        available
    }

    fn has_selection_paste(&self, ctx: &egui::Context) -> bool {
        !self.clipboard.is_empty()
            || !self.state.saved_elements.is_empty()
            || Self::has_clipboard_image(ctx)
    }

    fn selection_paste_menu(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        position: Option<[f32; 2]>,
    ) {
        if !self.clipboard.is_empty()
            && Self::menu_action(ui, "Command", "clipboard", "Paste selection", None, false)
        {
            self.paste_selection(index);
            ui.close();
        }
        if Self::has_clipboard_image(ui.ctx())
            && Self::menu_action(ui, "Image", "paste", "Paste image", None, false)
        {
            self.paste_image(index, position);
            ui.close();
        }
        if !self.state.saved_elements.is_empty()
            && Self::menu_action(
                ui,
                "Command",
                "clipboard",
                "Insert saved element",
                None,
                false,
            )
        {
            self.dialog = Some(Dialog::SavedElements(index));
            ui.close();
        }
    }

    fn menu_action(
        ui: &mut egui::Ui,
        group: &str,
        icon: &str,
        label: &str,
        disabled: Option<&str>,
        destructive: bool,
    ) -> bool {
        ui.scope(|ui| {
            let (rect, response) = ui.allocate_exact_size(
                vec2(
                    ui.available_width(),
                    if disabled.is_some() { 56. } else { 44. },
                ),
                if disabled.is_some() {
                    egui::Sense::hover()
                } else {
                    egui::Sense::click()
                },
            );
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    ui.is_enabled() && disabled.is_none(),
                    label,
                )
            });
            let painter = ui.painter();
            if disabled.is_none() && (response.hovered() || response.has_focus()) {
                let border = if response.has_focus() {
                    egui::Stroke::new(1_f32, design::tok().focus())
                } else {
                    egui::Stroke::NONE
                };
                painter.rect(
                    rect,
                    8.,
                    design::tok().bg.raised,
                    border,
                    egui::StrokeKind::Inside,
                );
            }
            let tint = if disabled.is_some() {
                design::tok().ink.secondary
            } else if destructive {
                Color32::from_rgb(255, 124, 140)
            } else {
                design::tok().ink.primary
            };
            tool_icons::paint(
                painter,
                rect.left_center() + vec2(16., 0.),
                group,
                icon,
                tint,
                false,
            );
            painter.text(
                rect.left_center() + vec2(36., if disabled.is_some() { -8. } else { 0. }),
                egui::Align2::LEFT_CENTER,
                label,
                egui::FontId::proportional(13.),
                tint,
            );
            if let Some(reason) = disabled {
                painter.text(
                    rect.left_center() + vec2(36., 9.),
                    egui::Align2::LEFT_CENTER,
                    reason,
                    egui::FontId::proportional(11.),
                    design::tok().ink.secondary,
                );
            }
            response.clicked()
        })
        .inner
    }

    fn page_actions(ui: &mut egui::Ui, page: usize, count: usize) -> Option<PageAction> {
        ui.set_min_width(220.);
        ui.spacing_mut().item_spacing.y = 2.;
        let mut picked = None;
        egui::ScrollArea::vertical()
            .max_height((ui.ctx().content_rect().height() - 64.).max(64.))
            .show(ui, |ui| {
                for (label, group, icon, action, disabled) in [
                    (
                        "Add page above",
                        "Command",
                        "insert-above",
                        PageAction::Above,
                        None,
                    ),
                    (
                        "Add page below",
                        "Command",
                        "insert-below",
                        PageAction::Below,
                        None,
                    ),
                    (
                        "Duplicate page",
                        "SelectionAction",
                        "duplicate",
                        PageAction::Duplicate,
                        None,
                    ),
                    (
                        "Move earlier",
                        "Command",
                        "up",
                        PageAction::Earlier,
                        (page == 0).then_some("Already the first page"),
                    ),
                    (
                        "Move later",
                        "Command",
                        "down",
                        PageAction::Later,
                        (page + 1 >= count).then_some("Already the last page"),
                    ),
                    ("Clear page", "Command", "close", PageAction::Clear, None),
                    (
                        "Delete page",
                        "SelectionAction",
                        "delete",
                        PageAction::Delete,
                        (count <= 1).then_some("Keep at least one page"),
                    ),
                ] {
                    if matches!(action, PageAction::Earlier | PageAction::Clear) {
                        ui.separator();
                    }
                    if Self::menu_action(
                        ui,
                        group,
                        icon,
                        label,
                        disabled,
                        matches!(action, PageAction::Delete),
                    ) {
                        picked = Some(action);
                        ui.close();
                    }
                }
            });
        picked
    }

    fn selection_actions(&self, index: usize) -> SelectionActions {
        let items = &self.state.docs[index].pages[self.page].items;
        let mut actions = SelectionActions {
            selected: self
                .selected
                .iter()
                .copied()
                .filter(|&slot| slot < items.len())
                .collect(),
            ..Default::default()
        };
        actions.selected.sort_unstable();
        actions.selected.dedup();
        for &slot in &actions.selected {
            let item = &items[slot];
            if item["locked"] == true {
                actions.locked = true;
            } else {
                actions.editable.push(slot);
                actions.grouped |= item["groupId"].is_string();
                if item["type"] == "stroke" {
                    actions.ink.push(slot);
                }
            }
        }
        let count = actions.editable.len();
        actions.front = actions
            .editable
            .first()
            .is_some_and(|slot| slot + count < items.len());
        actions.back = actions.editable.last().is_some_and(|slot| slot + 1 > count);
        actions
    }

    fn selection_ink_color(&mut self, ui: &mut egui::Ui, index: usize, actions: &SelectionActions) {
        let Some(&first) = actions.ink.first() else {
            return;
        };
        let items = &self.state.docs[index].pages[self.page].items;
        let initial = color(
            items[first]["color"].as_str().unwrap_or("#0f172a"),
            design::tok().ink.primary,
        );
        let label = if actions.ink.len() == actions.selected.len() {
            "Change selected ink color"
        } else {
            "Change color of unlocked ink only"
        };
        let (rect, control) = ui.allocate_exact_size(vec2(44., 44.), egui::Sense::click());
        control.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        let control = control.on_hover_text(label);
        if control.hovered() || control.has_focus() {
            ui.painter()
                .rect_filled(rect.shrink(4.), 8., design::tok().bg.separator);
        }
        ui.painter().circle(
            rect.center(),
            10.,
            initial,
            egui::Stroke::new(
                if control.has_focus() { 2_f32 } else { 1_f32 },
                design::tok().ink.primary,
            ),
        );
        let draft_id = control.id.with("selection-ink-color");
        if control.clicked() {
            ui.data_mut(|data| data.insert_temp(draft_id, initial));
        }
        if let Some(popup) = egui::Popup::menu(&control)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .frame(glass::tool_surface().inner_margin(10).corner_radius(12))
            .show(|ui| {
                ui.label(label);
                let mut draft = ui
                    .data(|data| data.get_temp::<Color32>(draft_id))
                    .unwrap_or(initial);
                egui::color_picker::color_picker_color32(
                    ui,
                    &mut draft,
                    egui::color_picker::Alpha::Opaque,
                );
                ui.data_mut(|data| data.insert_temp(draft_id, draft));
                if ui.button("Apply color").clicked() {
                    self.recolor_selection(index, &palette_hex(draft));
                    ui.close();
                }
            })
        {
            self.selection_popup_id = Some(egui::Popup::default_response_id(&control));
            self.overlays.push(popup.response.rect);
        }
    }

    fn selection_toolbar(&mut self, ctx: &egui::Context, index: usize, bottom: f32) {
        if self.selected.is_empty()
            || self.dialog.is_some()
            || self.presentation
            || self.editing_text()
            || self.resize.is_some()
            || !self.points.is_empty()
            || self.finger.as_ref().is_some_and(|finger| finger.moving)
        {
            return;
        }
        let Some(view) = self
            .touch_view
            .filter(|view| view.page == (index, self.page))
        else {
            return;
        };
        let canvas = Canvas {
            rect: view.rect,
            zoom: view.zoom,
        };
        let Some(selection) = self.selection_bounds(index, canvas) else {
            return;
        };
        if !selection.intersects(view.viewport) {
            return;
        }
        let toolbar_viewport = Rect::from_min_max(
            view.viewport.min,
            egui::pos2(
                view.viewport.right(),
                bottom
                    .min(view.viewport.bottom())
                    .max(view.viewport.top() + 16.),
            ),
        );
        let actions = self.selection_actions(index);
        // The rotate button hangs below the frame; the toolbar sits under it.
        let mut around = selection.expand(24.);
        if self.transform_active() {
            around.max.y += 40.;
        }
        let (position, pivot) = selection_toolbar_position(toolbar_viewport, around);
        let shape_selection = if let [slot] = self.selected.as_slice() {
            self.state.docs[index].pages[self.page]
                .items
                .get(*slot)
                .filter(|item| item["type"] == "shape" && item["locked"] != true)
                .cloned()
                .map(|item| (*slot, item))
        } else {
            None
        };
        let response = egui::Area::new(egui::Id::new(("selection-toolbar", index, self.page)))
            .fixed_pos(position)
            .pivot(pivot)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                design::glass(design::Material::Regular)
                    .pad(4)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.;
                            if actions.allows("copy")
                                && tool_icons::button(
                                    ui,
                                    "SelectionAction",
                                    "copy",
                                    "Copy selection",
                                    design::tok().ink.primary,
                                    false,
                                )
                                .clicked()
                            {
                                self.copy_selection(ctx, index, false);
                            }
                            if actions.allows("cut")
                                && tool_icons::button(
                                    ui,
                                    "SelectionAction",
                                    "cut",
                                    "Cut selection",
                                    design::tok().ink.primary,
                                    false,
                                )
                                .clicked()
                            {
                                self.copy_selection(ctx, index, true);
                                self.apply_selection_action(index, "delete");
                            }
                            if actions.allows("duplicate")
                                && tool_icons::button(
                                    ui,
                                    "SelectionAction",
                                    "duplicate",
                                    "Duplicate selection",
                                    design::tok().ink.primary,
                                    false,
                                )
                                .clicked()
                            {
                                self.duplicate_selection(index);
                            }
                            if actions.allows("delete")
                                && tool_icons::button(
                                    ui,
                                    "SelectionAction",
                                    "delete",
                                    "Delete selection",
                                    Color32::from_rgb(255, 124, 140),
                                    false,
                                )
                                .clicked()
                            {
                                self.apply_selection_action(index, "delete");
                            }
                            self.selection_ink_color(ui, index, &actions);
                            toolbar_divider(ui, false);
                            if self.transform_corners(index, canvas).is_some()
                                && tool_icons::button(
                                    ui,
                                    "Command",
                                    "transform",
                                    "Move, resize and rotate",
                                    design::tok().ink.primary,
                                    self.transform_active(),
                                )
                                .clicked()
                            {
                                self.transform_for = if self.transform_active() {
                                    None
                                } else {
                                    Some(self.selected.clone())
                                };
                            }
                            if self.selected.len() >= 2
                                && self.recognition_strokes(index).next().is_some()
                                && tool_icons::button(
                                    ui,
                                    "Command",
                                    "beautify",
                                    "Beautify handwriting",
                                    design::tok().ink.primary,
                                    false,
                                )
                                .clicked()
                            {
                                self.start_beautify(ui.ctx(), index);
                            }
                            let more = tool_icons::button(
                                ui,
                                "Command",
                                "more",
                                "More selection actions",
                                design::tok().ink.primary,
                                false,
                            );
                            let popup_id = egui::Popup::default_response_id(&more);
                            let space_left = more.rect.left() - toolbar_viewport.left();
                            let space_right = toolbar_viewport.right() - more.rect.right();
                            let align = if space_right >= space_left {
                                egui::RectAlign::RIGHT_START
                            } else {
                                egui::RectAlign::LEFT_START
                            };
                            let more = egui::Popup::menu(&more)
                                .align(align)
                                .gap(6.)
                                .frame(glass::tool_surface().inner_margin(8).corner_radius(12))
                                .show(|ui| {
                                    ui.set_width(if shape_selection.is_some() {
                                        216.
                                    } else {
                                        214.
                                    });
                                    ui.spacing_mut().item_spacing.y = 2.;
                                    let height = (toolbar_viewport.height() - 24.).clamp(64., 480.);
                                    ui.spacing_mut().scroll = visible_scrollbars();
                                    egui::ScrollArea::vertical().max_height(height).show(
                                        ui,
                                        |ui| {
                                            // Handwriting actions come first: below the fold
                                            // they were unreachable without a visible scrollbar.
                                            if self.recognition_strokes(index).next().is_some() {
                                                glass::section(ui, "Handwriting");
                                                if self.selected.len() >= 2
                                                    && Self::menu_action(
                                                        ui, "Command", "beautify", "Beautify",
                                                        None, false,
                                                    )
                                                {
                                                    self.start_beautify(ui.ctx(), index);
                                                    ui.close();
                                                }
                                                if self.selected.len() >= 2
                                                    && Self::menu_action(
                                                        ui,
                                                        "Pen",
                                                        "fountain",
                                                        "Customize beautify…",
                                                        None,
                                                        false,
                                                    )
                                                {
                                                    self.begin_handwriting_layout(ui.ctx(), index);
                                                    ui.close();
                                                }
                                                for language in ["English", "Arabic"] {
                                                    if Self::menu_action(
                                                        ui,
                                                        "Text",
                                                        "",
                                                        &format!("Convert to text ({language})"),
                                                        None,
                                                        false,
                                                    ) {
                                                        self.recognize_selection(
                                                            ui.ctx(),
                                                            index,
                                                            language,
                                                        );
                                                        ui.close();
                                                    }
                                                }
                                                ui.separator();
                                            }
                                            if let Some((slot, mut shape)) = shape_selection.clone()
                                            {
                                                glass::section(ui, "Shape appearance");
                                                let (changed, popup) =
                                                    Self::shape_appearance(ui, &mut shape, true);
                                                if let Some(rect) = popup {
                                                    self.overlays.push(rect);
                                                }
                                                if changed {
                                                    self.edit(index, |items| items[slot] = shape);
                                                }
                                                ui.separator();
                                            }
                                            if self.has_selection_paste(ui.ctx()) {
                                                glass::section(ui, "Clipboard");
                                                self.selection_paste_menu(ui, index, None);
                                                ui.separator();
                                            }
                                            self.selection_asset_menu(ui, index);
                                            ui.separator();
                                            if self.selection_content_menu(ui, index) {
                                                ui.separator();
                                            }
                                            for (heading, options) in [
                                                (
                                                    "Arrange",
                                                    &[
                                                        ("Bring to front", "front", "up"),
                                                        ("Send to back", "back", "down"),
                                                    ][..],
                                                ),
                                                (
                                                    "Align",
                                                    &[
                                                        ("Align left", "align-left", "align"),
                                                        ("Align center", "align-center", "align"),
                                                        ("Align right", "align-right", "align"),
                                                        ("Align top", "align-top", "align"),
                                                        ("Align middle", "align-middle", "align"),
                                                        ("Align bottom", "align-bottom", "align"),
                                                        (
                                                            "Space evenly across",
                                                            "distribute-h",
                                                            "align",
                                                        ),
                                                        (
                                                            "Space evenly down",
                                                            "distribute-v",
                                                            "align",
                                                        ),
                                                        ("Flip horizontally", "flip-h", "align"),
                                                        ("Flip vertically", "flip-v", "align"),
                                                    ][..],
                                                ),
                                                (
                                                    "Selection",
                                                    &[
                                                        ("Group", "group", "group"),
                                                        ("Ungroup", "ungroup", "ungroup"),
                                                        ("Lock", "lock", "lock"),
                                                        ("Unlock", "unlock", "unlock"),
                                                    ][..],
                                                ),
                                            ] {
                                                if !options
                                                    .iter()
                                                    .any(|&(_, action, _)| actions.allows(action))
                                                {
                                                    continue;
                                                }
                                                glass::section(ui, heading);
                                                for &(label, action, icon) in options {
                                                    if actions.allows(action)
                                                        && Self::menu_action(
                                                            ui, "Command", icon, label, None, false,
                                                        )
                                                    {
                                                        self.apply_selection_action(index, action);
                                                        ui.close();
                                                    }
                                                }
                                                ui.separator();
                                            }
                                        },
                                    );
                                });
                            if let Some(more) = more {
                                self.selection_popup_id = Some(popup_id);
                                self.overlays.push(more.response.rect);
                            }
                        });
                    });
            });
        self.overlays.push(response.response.rect);
    }

    fn copy_selection(&mut self, ctx: &egui::Context, index: usize, cut: bool) {
        let actions = self.selection_actions(index);
        if !actions.allows(if cut { "cut" } else { "copy" }) {
            return;
        }
        let items = &self.state.docs[index].pages[self.page].items;
        self.clipboard = (if cut {
            &actions.editable
        } else {
            &actions.selected
        })
        .iter()
        .map(|&n| items[n].clone())
        .collect();
        if !self.clipboard.is_empty() {
            // Other programs get the words of the selection; ink alone leaves a marker.
            let words: Vec<&str> = self
                .clipboard
                .iter()
                .filter_map(|item| item["text"].as_str().filter(|text| !text.trim().is_empty()))
                .collect();
            self.clipboard_text = if words.is_empty() {
                "QNotes selection".to_owned()
            } else {
                words.join("\n")
            };
            ctx.copy_text(self.clipboard_text.clone());
        }
    }

    fn recolor_selection(&mut self, index: usize, hex: &str) {
        let ink = self.selection_actions(index).ink;
        if ink.is_empty() {
            return;
        }
        self.edit(index, |items| {
            for n in ink {
                items[n]["color"] = json!(hex);
            }
        });
    }

    /// Align, distribute or flip the selected items as one undo step.
    fn arrange_selection(&mut self, index: usize, action: &str, slots: &[usize]) {
        let unit = Canvas {
            rect: Rect::ZERO,
            zoom: 1.,
        };
        let items = &self.state.docs[index].pages[self.page].items;
        let boxes: Vec<(usize, Rect)> = slots
            .iter()
            .filter_map(|&n| {
                let item = items.get(n)?;
                let bounds = unit.bounds(item)?;
                Some((
                    n,
                    Rect::from_points(&edit_geometry::item_corners(bounds, item)),
                ))
            })
            .collect();
        let Some(union) = boxes.iter().map(|b| b.1).reduce(Rect::union) else {
            return;
        };
        if let Some(flip) = action.strip_prefix("flip-") {
            let horizontal = flip == "h";
            let center = union.center();
            self.edit(index, |items| {
                for (n, _) in boxes {
                    if let Some(item) = items.get_mut(n) {
                        edit_geometry::flip_item(item, center, horizontal);
                    }
                }
            });
            return;
        }
        let rects: Vec<Rect> = boxes.iter().map(|b| b.1).collect();
        let shifts = edit_geometry::arrange_shifts(action, &rects);
        if shifts.iter().all(|s| s.length() < 0.01) {
            return;
        }
        self.edit(index, |items| {
            for ((n, _), shift) in boxes.into_iter().zip(shifts) {
                if let Some(item) = items.get_mut(n) {
                    translate(item, shift.x, shift.y);
                }
            }
        });
    }

    fn toggle_tape(&mut self, index: usize, slot: usize) {
        self.edit(index, |items| {
            if let Some(item) = items.get_mut(slot) {
                toggle_tape_item(item);
            }
        });
    }

    fn apply_selection_action(&mut self, index: usize, action: &str) {
        let actions = self.selection_actions(index);
        if !actions.allows(action) {
            return;
        }
        let selected = if action == "unlock" {
            actions.selected
        } else {
            actions.editable
        };
        if action.starts_with("align-")
            || action.starts_with("distribute-")
            || action.starts_with("flip-")
        {
            self.arrange_selection(index, action, &selected);
            return;
        }
        let group = id("g");
        self.edit(index, |items| {
            if matches!(action, "front" | "back" | "delete") {
                let mut picked = Vec::new();
                for &n in selected.iter().rev() {
                    if items.get(n).is_some_and(|i| i["locked"] != true) {
                        picked.push(items.remove(n));
                    }
                }
                picked.reverse();
                if action == "front" {
                    items.extend(picked);
                } else if action == "back" {
                    items.splice(0..0, picked);
                }
            } else {
                for &n in &selected {
                    let Some(item) = items.get_mut(n) else {
                        continue;
                    };
                    match action {
                        "lock" => item["locked"] = json!(true),
                        "unlock" if item["locked"] == true => item["locked"] = json!(false),
                        "group" if item["locked"] != true => item["groupId"] = json!(group),
                        "ungroup" if item["locked"] != true => {
                            if let Some(fields) = item.as_object_mut() {
                                fields.remove("groupId");
                            }
                        }
                        _ => {}
                    }
                }
            }
        });
        if matches!(action, "front" | "back" | "delete") {
            self.selected.clear();
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, index: usize) {
        use egui::{Key, Modifiers};
        if self.state.settings["shortcuts"] == false {
            return;
        }
        let key = |mods, key| ctx.input_mut(|input| input.consume_key(mods, key));
        if key(Modifiers::NONE, Key::Escape) {
            if self.cancel_selection_transform() {
                return;
            }
            self.selected.clear();
            self.presentation = false;
            if self.writing {
                self.writing = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
        }
        if key(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Z) || key(Modifiers::COMMAND, Key::Y)
        {
            self.undo(index, true);
        } else if key(Modifiers::COMMAND, Key::Z) {
            self.undo(index, false);
        }
        if key(Modifiers::COMMAND, Key::S) {
            self.save(true);
        }
        if key(Modifiers::COMMAND, Key::D) {
            self.duplicate_selection(index);
        }
        let (copy_event, cut_event, paste_text) = ctx.input(|input| {
            let mut copy = false;
            let mut cut = false;
            let mut paste = None;
            for event in &input.events {
                match event {
                    egui::Event::Copy => copy = true,
                    egui::Event::Cut => cut = true,
                    egui::Event::Paste(text) => paste = Some(text.clone()),
                    _ => {}
                }
            }
            (copy, cut, paste)
        });
        let cut = cut_event || key(Modifiers::COMMAND, Key::X);
        if cut || copy_event || key(Modifiers::COMMAND, Key::C) {
            self.copy_selection(ctx, index, cut);
        }
        if cut || key(Modifiers::NONE, Key::Delete) {
            self.apply_selection_action(index, "delete");
        }
        let raw_paste = self.pen.take_paste();
        if let Some(text) = paste_text {
            if text == self.clipboard_text && !self.clipboard.is_empty() {
                self.paste_selection(index);
            } else if !text.trim().is_empty() {
                self.edit(index,|items|items.push(json!({"id":id("tx"),"type":"text","x":60,"y":60,"text":text,"color":"#0f172a","size":22,"font":"sans"})));
            }
        } else if raw_paste || key(Modifiers::COMMAND, Key::V) {
            // An image copied from another program wins over an older QNotes copy;
            // copying inside QNotes leaves only text on the clipboard.
            // The check is a format query, not a cached guess, so a picture copied a
            // moment ago is never missed.
            if Self::clipboard_offers_image() || self.clipboard.is_empty() {
                self.paste_image(index, None);
            } else {
                self.paste_selection(index);
            }
        }
        if key(Modifiers::NONE, Key::PageDown) {
            self.change_page(index, self.page + 1);
        }
        if key(Modifiers::NONE, Key::PageUp) {
            self.change_page(index, self.page.saturating_sub(1));
        }
    }

    fn study(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("study-header")
            .frame(glass::panel(design::tok().bg.raised, 16, 8))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add(egui::Button::new("‹ Library").min_size(vec2(78., 44.)))
                        .clicked()
                    {
                        self.study = false;
                    }
                    ui.separator();
                    ui.label(egui::RichText::new("Flashcard decks").strong().size(20.));
                });
            });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(design::tok().bg.canvas)
                    .inner_margin(24.),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.study_card(ui));
            });
    }

    fn study_card(&mut self, ui: &mut egui::Ui) {
        if self.state.decks.is_empty() {
            Self::empty_surface(
                ui,
                "No flashcard decks",
                "Your flashcard decks appear here.",
                |ui| {
                    if ui.button("Back to library").clicked() {
                        self.study = false;
                    }
                },
            );
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for (n, deck) in self.state.decks.iter().enumerate() {
                let name = deck["name"].as_str().unwrap_or("Deck");
                let selected = self.deck == n;
                if ui
                    .add(
                        egui::Button::selectable(selected, name)
                            .min_size(vec2(80., 36.))
                            .corner_radius(8.)
                            .truncate(),
                    )
                    .on_hover_text(name)
                    .clicked()
                {
                    self.deck = n;
                    self.flipped = false;
                }
            }
        });
        ui.add_space(12.);
        let timestamp = now();
        let Some(deck) = self.state.decks.get_mut(self.deck) else {
            Self::empty_surface(
                ui,
                "Choose a deck",
                "Select a deck above to start reviewing.",
                |_| {},
            );
            return;
        };
        let Some(card) = deck["cards"].as_array_mut().and_then(|cards| {
            cards
                .iter_mut()
                .find(|card| card["due"].as_u64().unwrap_or(0) <= timestamp)
        }) else {
            let detail = if deck["cards"]
                .as_array()
                .is_some_and(|cards| !cards.is_empty())
            {
                "You’re caught up with this deck."
            } else {
                "There are no flashcards in this deck."
            };
            Self::empty_surface(ui, "No cards due", detail, |_| {});
            return;
        };
        let side = if self.flipped { "a" } else { "q" };
        let label = if self.flipped { "Answer" } else { "Question" };
        let flip = if self.flipped {
            "Show question"
        } else {
            "Reveal answer"
        };
        let width = (ui.available_width() - 42.).clamp(40., 600.);
        egui::Frame::new()
            .fill(design::tok().bg.sunken)
            .corner_radius(14.)
            .inner_margin(20.)
            .stroke(egui::Stroke::new(1_f32, design::tok().bg.separator))
            .show(ui, |ui| {
                ui.set_width(width);
                ui.label(
                    egui::RichText::new(label)
                        .strong()
                        .color(design::tok().ink.secondary)
                        .size(12.),
                );
                let card_body = egui::Button::new(
                    egui::RichText::new(card[side].as_str().unwrap_or("")).size(20.),
                )
                .wrap()
                .frame(false)
                .min_size(vec2(width, 132.));
                let pressed = ui.add(card_body).on_hover_text(flip).clicked();
                if Self::primary_action(ui, flip, true).clicked() || pressed {
                    self.flipped = !self.flipped;
                }
            });
        if self.flipped {
            ui.add_space(12.);
            ui.label(egui::RichText::new("How well did you remember?").strong());
            let rating = ui
                .horizontal_wrapped(|ui| {
                    ["Again", "Hard", "Good", "Easy"].into_iter().find(|label| {
                        ui.add(
                            egui::Button::new(*label)
                                .corner_radius(8.)
                                .min_size(vec2(76., 44.)),
                        )
                        .clicked()
                    })
                })
                .inner;
            if let Some(rating) = rating {
                schedule(card, rating, timestamp);
                self.flipped = false;
                self.save(false);
            }
        }
    }

    fn settings_group(ui: &mut egui::Ui, title: &str) {
        ui.add_space(4.);
        ui.separator();
        ui.label(
            egui::RichText::new(title)
                .strong()
                .size(13.)
                .color(design::tok().ink.primary),
        );
    }

    fn settings_toggle(&mut self, ui: &mut egui::Ui, key: &str, label: &str) -> bool {
        let mut value = self
            .state
            .settings
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let response = ui.checkbox(&mut value, label);
        if response.changed() {
            self.state.settings.insert(key.into(), json!(value));
        }
        response.changed()
    }

    fn page_appearance(&mut self, ui: &mut egui::Ui, dimensions: [f32; 2], custom: Option<Value>) {
        ui.label(egui::RichText::new("Template").size(13.).strong());
        ui.horizontal_wrapped(|ui| {
            for (group, label) in ["Basic", "Grid", "Study", "Custom"].into_iter().enumerate() {
                if ui
                    .selectable_label(self.template_group == group, label)
                    .clicked()
                {
                    self.template_group = group;
                }
            }
        });
        let mut page = Page {
            id: String::new(),
            template: self.template.clone(),
            color: self.paper.clone(),
            items: Vec::new(),
            extra: Default::default(),
        };
        if let Some(custom) = custom {
            page.extra.insert("customTemplateConfig".into(), custom);
        }
        let (selected_preview, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 96.), egui::Sense::hover());
        paint_template_preview(ui, selected_preview, dimensions, &page);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(5., 5.);
            for &template in TEMPLATES
                .iter()
                .filter(|&&template| template_group(template) == self.template_group)
            {
                let name = match template {
                    "blank" => "Blank",
                    "ruled" => "Ruled",
                    "narrow-ruled" => "Narrow ruled",
                    "grid" => "Grid",
                    "small-grid" => "Small grid",
                    "dotted" => "Dotted",
                    "cornell" => "Cornell",
                    "graph" => "Graph",
                    "planner" => "Planner",
                    "music" => "Music",
                    "engineering" => "Engineering",
                    _ => "Custom",
                };
                let active = self.template == template;
                let (rect, response) = ui.allocate_exact_size(vec2(84., 70.), egui::Sense::click());
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::WidgetType::Button, true, active, name)
                });
                let p = ui.painter();
                p.rect(
                    rect,
                    8.,
                    if active || response.hovered() {
                        design::tok().bg.raised
                    } else {
                        design::tok().bg.canvas
                    },
                    egui::Stroke::new(
                        if active { 2_f32 } else { 1_f32 },
                        if active || response.has_focus() {
                            design::tok().blue()
                        } else {
                            design::tok().bg.separator
                        },
                    ),
                    egui::StrokeKind::Inside,
                );
                let preview_slot = Rect::from_min_size(rect.min + vec2(9., 6.), vec2(66., 41.));
                page.template = template.into();
                paint_template_preview(ui, preview_slot, dimensions, &page);
                p.text(
                    rect.center_bottom() - vec2(0., 12.),
                    egui::Align2::CENTER_CENTER,
                    name,
                    egui::FontId::proportional(11.),
                    design::tok().ink.primary,
                );
                if response.clicked() {
                    self.template = template.into();
                }
            }
        });
        ui.add_space(4.);
        ui.label(egui::RichText::new("Paper color").size(13.).strong());
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(5., 4.);
            for (hex, title) in [
                ("#ffffff", "Pure White"),
                ("#fbf5e4", "Warm Cream"),
                ("#f0f0f3", "Light Gray"),
                ("#e9f1fb", "Soft Ice Blue"),
                ("#e8f5e9", "Soft Mint Green"),
                ("#1a1d24", "Charcoal Dark"),
                ("#12141a", "Midnight Obsidian"),
            ] {
                let active = self.paper == hex;
                let (rect, response) = ui.allocate_exact_size(vec2(89., 44.), egui::Sense::click());
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::WidgetType::Button, true, active, title)
                });
                let p = ui.painter();
                if active || response.hovered() || response.has_focus() {
                    p.rect(
                        rect,
                        7.,
                        design::tok().bg.raised,
                        egui::Stroke::new(
                            1_f32,
                            if active || response.has_focus() {
                                design::tok().blue()
                            } else {
                                design::tok().bg.separator
                            },
                        ),
                        egui::StrokeKind::Inside,
                    );
                }
                let swatch =
                    Rect::from_center_size(rect.center_top() + vec2(0., 11.), vec2(23., 12.));
                p.rect(
                    swatch,
                    4.,
                    color(hex, Color32::WHITE),
                    egui::Stroke::new(1_f32, design::tok().ink.secondary),
                    egui::StrokeKind::Inside,
                );
                p.text(
                    rect.center_bottom() - vec2(0., 10.),
                    egui::Align2::CENTER_CENTER,
                    title,
                    egui::FontId::proportional(10.5),
                    design::tok().ink.primary,
                );
                if response.clicked() {
                    self.paper = hex.into();
                }
            }
        });
    }

    fn cover_appearance(&mut self, ui: &mut egui::Ui, document: Option<usize>) {
        use model::CoverStyle;
        let doc = document.and_then(|index| self.state.docs.get(index));
        let title = doc.map_or(self.draft.trim(), |doc| doc.title.as_str());
        let title = if title.is_empty() {
            "New Notebook"
        } else {
            title
        };
        ui.label(egui::RichText::new("Cover").size(13.).strong());
        ui.horizontal_wrapped(|ui| {
            for style in CoverStyle::ALL {
                let label = match style {
                    CoverStyle::Classic => "Classic",
                    CoverStyle::Solid => "Solid",
                    CoverStyle::Framed => "Framed",
                };
                ui.vertical(|ui| {
                    let (rect, preview) =
                        ui.allocate_exact_size(vec2(78., 104.), egui::Sense::click());
                    let selected = self.cover_draft.0 == style;
                    preview.widget_info(|| {
                        egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, label)
                    });
                    let colors = glass::cover_colors(doc, self.cover_draft.1.as_deref());
                    glass::paint_cover(
                        ui.painter(),
                        rect,
                        title,
                        style,
                        colors,
                        selected || preview.hovered(),
                    );
                    if ui.selectable_label(selected, label).clicked() || preview.clicked() {
                        self.cover_draft.0 = style;
                    }
                });
            }
        });
        ui.horizontal(|ui| {
            ui.label("Cover color");
            let color = glass::cover_colors(doc, self.cover_draft.1.as_deref()).0;
            let mut chosen = [color.r(), color.g(), color.b()];
            if ui.color_edit_button_srgb(&mut chosen).changed() {
                let [red, green, blue] = chosen;
                self.cover_draft.1 = Some(format!("#{red:02x}{green:02x}{blue:02x}"));
            }
        });
    }

    fn pressure_settings_sample(ui: &mut egui::Ui, sensitivity: f32, curve: &str, smoothing: f32) {
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 54.), egui::Sense::hover());
        let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        p.rect_filled(rect, 8., design::tok().bg.canvas);
        let mut points = Vec::<[f32; 3]>::new();
        let scale = (rect.width() - 24.).max(1.);
        for n in 0..39 {
            let t = n as f32 / 38.;
            let ramp = (t * std::f32::consts::PI).sin();
            let mut point = [
                12. + t * scale,
                27. + (t * std::f32::consts::TAU).sin() * 7. + if n % 2 == 0 { 1.5 } else { -1.5 },
                pressure(0.12 + 0.78 * ramp, sensitivity, curve),
            ];
            if let Some(previous) = points.last().copied() {
                let damping = smoothing.clamp(0., 100.) * 0.0045;
                for axis in 0..2 {
                    point[axis] += (previous[axis] - point[axis]) * damping;
                }
                interpolate(previous, point, &mut points);
            } else {
                points.push(point);
            }
        }
        ink::paint(
            &p,
            rect.min,
            1.,
            points,
            "fountain",
            Color32::from_rgb(110, 168, 255),
            5.,
            "solid",
        );
    }

    fn modal(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let title = match dialog {
            Dialog::OutlineEntry(_) => "Add to outline",
            Dialog::EditField { field, .. } => match field {
                "label" => "Text in shape",
                "link" => "Link",
                _ => "Sticky note",
            },
            Dialog::Notebook => "New Notebook",
            Dialog::RenameNotebook(_) => "Rename Notebook",
            Dialog::EditCover(_) => "Edit Cover",
            Dialog::SaveElement(_) => "Save as Element",
            Dialog::SavedElements(_) => "Saved Elements",
            Dialog::Folder => "New Folder",
            Dialog::Page => "Page Settings",
            Dialog::Text {
                existing: Some(_), ..
            } => "Edit Text",
            Dialog::Text { .. } => "Insert Text",
            Dialog::Settings => "Settings",
            Dialog::Recognition(_) => "Handwriting recognition",
            Dialog::HandwritingLayout(_) => "Customize beautify",
            Dialog::ToolbarCustomize => "Customize toolbar",
        };
        let mut close = false;
        let mut submit = false;
        let mut changed = false;
        if let Dialog::Text {
            position: [x, y], ..
        } = dialog
            && let Some(view) = self.touch_view
        {
            let position = Canvas {
                rect: view.rect,
                zoom: view.zoom,
            }
            .screen(x, y);
            let screen = ctx.content_rect();
            let width = screen.width().min(276.);
            let pos = egui::pos2(
                position
                    .x
                    .clamp(screen.left(), (screen.right() - width).max(screen.left())),
                position
                    .y
                    .clamp(screen.top(), (screen.bottom() - 128.).max(screen.top())),
            );
            let response = egui::Area::new(egui::Id::new("inline-page-text"))
                .fixed_pos(pos)
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    design::glass(design::Material::Regular).show(ui, |ui| {
                        ui.set_width((width - 20.).max(40.));
                        let field = ui.add(
                            egui::TextEdit::multiline(&mut self.draft)
                                .desired_rows(2)
                                .desired_width(f32::INFINITY)
                                .hint_text("Type on this page"),
                        );
                        let focus_once = ui.id().with("inline-text-focused");
                        if !ui.data_mut(|data| *data.get_temp_mut_or_default::<bool>(focus_once)) {
                            field.request_focus();
                            ui.data_mut(|data| data.insert_temp(focus_once, true));
                        }
                        ui.horizontal(|ui| {
                            close = ui.button("Cancel").clicked()
                                || ui.input(|input| input.key_pressed(egui::Key::Escape));
                            submit = ui
                                .add_enabled(
                                    !self.draft.trim().is_empty(),
                                    egui::Button::new("Apply"),
                                )
                                .clicked()
                                || (!self.draft.trim().is_empty()
                                    && ui.input(|input| {
                                        input.modifiers.command
                                            && input.key_pressed(egui::Key::Enter)
                                    }));
                        });
                        if close || submit {
                            ui.data_mut(|data| data.remove::<bool>(focus_once));
                        }
                    });
                });
            self.overlays.push(response.response.rect);
        } else {
            let width = (ctx.content_rect().width() - 56.).clamp(100., 400.);
            let height = (ctx.content_rect().height() - 180.).max(96.);
            let frame = glass::tool_surface()
                .fill(design::tok().bg.raised)
                .inner_margin(18.);
            let modal = egui::Modal::new(egui::Id::new("studio-modal")).frame(frame).show(ctx, |ui| {
                ui.set_width(width);
                ui.label(egui::RichText::new(title).strong().size(20.));
                ui.add_space(8.);
                let mut submit_name = false;
                // A visible bar tells people there is more below, such as the notebook cover.
                ui.spacing_mut().scroll = visible_scrollbars();
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 5.;
                if matches!(
                    dialog,
                    Dialog::Notebook | Dialog::Folder | Dialog::RenameNotebook(_) | Dialog::SaveElement(_)
                ) {
                    ui.label("Name");
                    let mut output = egui::TextEdit::singleline(&mut self.draft)
                        .desired_width(f32::INFINITY)
                        .show(ui);
                    let field = output.response;
                    if matches!(dialog, Dialog::Notebook) && field.changed() {
                        self.notebook_default_title = None;
                    }
                    let focus = egui::Id::new("studio-modal-name-focused");
                    if !ctx.data(|data| data.get_temp::<bool>(focus).unwrap_or(false)) {
                        field.request_focus();
                        if matches!(dialog, Dialog::Notebook) {
                            output.state.cursor.set_char_range(Some(
                                egui::text::CCursorRange::two(
                                    egui::text::CCursor::new(0),
                                    egui::text::CCursor::new(self.draft.chars().count()),
                                ),
                            ));
                            output.state.store(ctx, field.id);
                        }
                        ctx.data_mut(|data| data.insert_temp(focus, true));
                    }
                    submit_name = field.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if submit_name && self.draft.trim().is_empty() {
                        field.request_focus();
                    }
                }
                if let Dialog::HandwritingLayout(job) = &mut dialog {
                    Self::handwriting_layout_preview(ui, job);
                }
                if let Dialog::Recognition(job) = &mut dialog {
                    if let Some(result) = job.pending.as_ref().and_then(pdf::poll) {
                        job.pending = None;
                        match result {
                            Ok(text) => self.draft = text,
                            Err(err) => job.error = Some(err),
                        }
                    }
                    if job.pending.is_some() {
                        ui.spinner();
                        ui.label("Recognizing selected ink…");
                    } else if let Some(error) = &job.error {
                        ui.colored_label(Color32::from_rgb(255, 124, 140), error);
                    } else {
                        ui.label("Review and edit the result before replacing the selected ink.");
                        ui.text_edit_multiline(&mut self.draft);
                    }
                }
                if matches!(dialog, Dialog::Text { .. }) {
                    ui.text_edit_multiline(&mut self.draft);
                }
                if matches!(dialog, Dialog::OutlineEntry(_)) {
                    ui.label(
                        egui::RichText::new("A heading for this page in the notebook outline.")
                            .size(12.)
                            .color(design::tok().ink.secondary),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft).desired_width(f32::INFINITY),
                    );
                }
                if let Dialog::EditField { field, .. } = dialog {
                    let input = if field == "link" {
                        ui.label(
                            egui::RichText::new(
                                "A page number such as 3, or a web address starting with https://",
                            )
                            .size(12.)
                            .color(design::tok().ink.secondary),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut self.draft)
                                .desired_width(f32::INFINITY)
                                .hint_text("3  or  https://…"),
                        )
                    } else {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.draft)
                                .desired_rows(5)
                                .desired_width(f32::INFINITY)
                                .hint_text("Write here. Arabic aligns to the right."),
                        )
                    };
                    let focus_once = ui.id().with("edit-field-focused");
                    if !ui.data_mut(|data| *data.get_temp_mut_or_default::<bool>(focus_once)) {
                        input.request_focus();
                        ui.data_mut(|data| data.insert_temp(focus_once, true));
                    }
                }
                if matches!(dialog, Dialog::Notebook | Dialog::Page) {
                    let active = self.active
                        .filter(|_| matches!(dialog, Dialog::Page))
                        .and_then(|index| self.state.docs.get(index));
                    let dimensions = active.map_or([794., 1123.], |doc| doc.page_dimensions(self.page));
                    let custom = active.and_then(|doc| doc.pages[self.page].extra.get("customTemplateConfig")).cloned();
                    self.page_appearance(ui, dimensions, custom);
                }
                match dialog {
                    Dialog::Notebook => {
                        ui.separator();
                        self.cover_appearance(ui, None);
                    }
                    Dialog::EditCover(index) => self.cover_appearance(ui, Some(index)),
                    Dialog::SavedElements(index) => {
                        let mut picked = None;
                        for (element, saved) in self.state.saved_elements.iter().enumerate() {
                            if ui.button(&saved.name).clicked() {
                                picked = Some(element);
                            }
                        }
                        if let Some(element) = picked {
                            self.insert_saved_element(index, element);
                            close = true;
                        }
                    }
                    _ => {}
                }
                if matches!(dialog, Dialog::ToolbarCustomize) {
                    self.toolbar_customize_body(ui);
                }
                if matches!(dialog, Dialog::Settings) {
                    Self::settings_group(ui, "Notebook");
                    ui.horizontal_wrapped(|ui| {
                        changed |= self.settings_toggle(ui, "autosave", "Autosave");
                        changed |= self.settings_toggle(ui, "shortcuts", "Keyboard shortcuts");
                    });
                    ui.collapsing("Storage location", |ui| {
                        ui.label(egui::RichText::new(self.path.display().to_string()).size(11.).color(design::tok().ink.secondary));
                    });
                    Self::settings_group(ui, "Display");
                    let mut side = self
                        .state
                        .settings
                        .get("toolbarSide")
                        .and_then(Value::as_str)
                        .unwrap_or("left")
                        .to_owned();
                    ui.horizontal(|ui| {
                        ui.label("Tool options edge");
                        for (value, label) in [("left", "Left"), ("right", "Right")] {
                            changed |= ui.selectable_value(&mut side, value.into(), label).changed();
                        }
                    });
                    self.state
                        .settings
                        .insert("toolbarSide".into(), json!(side));
                    Self::settings_group(ui, "Writing");
                    let mut sensitivity =
                        self.state.settings["pressureSens"].as_f64().unwrap_or(50.);
                    if ui
                        .add(
                            egui::Slider::new(&mut sensitivity, 0.0..=100.)
                                .text("Pen pressure sensitivity"),
                        )
                        .changed()
                    {
                        self.state
                            .settings
                            .insert("pressureSens".into(), json!(sensitivity));
                        changed = true;
                    }
                    let mut curve = self.state.settings["pressureCurve"]
                        .as_str()
                        .unwrap_or("linear")
                        .to_owned();
                    egui::ComboBox::from_label("Pressure curve")
                        .selected_text(&curve)
                        .show_ui(ui, |ui| {
                            for name in ["linear", "soft", "firm"] {
                                changed |=
                                    ui.selectable_value(&mut curve, name.into(), name).changed();
                            }
                        });
                    self.state
                        .settings
                        .insert("pressureCurve".into(), json!(&curve));
                    let mut smoothing = self.state.settings["smoothing"].as_f64().unwrap_or(40.);
                    if ui
                        .add(egui::Slider::new(&mut smoothing, 0.0..=100.).text("Pen smoothing"))
                        .changed()
                    {
                        self.state
                            .settings
                            .insert("smoothing".into(), json!(smoothing));
                        changed = true;
                    }
                    ui.label(egui::RichText::new("Pressure and smoothing sample").size(11.).color(design::tok().ink.secondary));
                    Self::pressure_settings_sample(ui, sensitivity as f32, &curve, smoothing as f32);
                    ui.horizontal_wrapped(|ui| {
                        changed |= self.settings_toggle(ui, "drawAndHold", "Draw and hold for shapes");
                        changed |= self.settings_toggle(ui, "tilt", "Pencil tilt");
                    });
                }
                });
                ui.separator();
                let settings = matches!(dialog, Dialog::Settings | Dialog::ToolbarCustomize);
                if settings && (self.message.starts_with("Save failed") || self.message.starts_with("Save paused")) {
                    ui.colored_label(Color32::from_rgb(255, 124, 140), &self.message);
                } else if settings && self.read_only {
                    ui.label(egui::RichText::new("Read-only mode").color(design::tok().ink.secondary));
                }
                if matches!(dialog, Dialog::Notebook) && self.draft.trim().is_empty() {
                    ui.label(egui::RichText::new("Enter a notebook name to create it.").size(12.).color(design::tok().ink.secondary));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let action = match dialog {
                        Dialog::Notebook | Dialog::Folder => "Create",
                        Dialog::RenameNotebook(_) => "Rename",
                        Dialog::Recognition(_) => "Replace ink",
                        Dialog::HandwritingLayout(_) => "Apply adjustments",
                        Dialog::Settings | Dialog::ToolbarCustomize | Dialog::SavedElements(_) => "Done",
                        Dialog::SaveElement(_) | Dialog::EditField { .. } => "Save",
                        _ => "Apply",
                    };
                    let valid = match &dialog {
                        Dialog::HandwritingLayout(job) => job.available(),
                        _ => settings || matches!(dialog, Dialog::Page | Dialog::EditCover(_) | Dialog::EditField { .. })
                            || (!self.draft.trim().is_empty()
                                && !matches!(&dialog, Dialog::Recognition(job) if job.pending.is_some() || job.error.is_some())),
                    };
                    let picker = matches!(dialog, Dialog::SavedElements(_));
                    let clicked = Self::primary_action(ui, action, valid || picker).clicked();
                    if settings || picker {
                        close |= clicked;
                    } else {
                        submit = clicked || (valid && submit_name);
                        close = ui.add(egui::Button::new("Cancel").min_size(vec2(72., 44.))).clicked();
                    }
                });
            });
            if !modal.any_popup_open
                && modal.is_top_modal
                && ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                close = true;
            }
            if matches!(dialog, Dialog::Text { .. })
                && !self.draft.trim().is_empty()
                && modal.backdrop_response.clicked()
            {
                submit = true;
            }
        }
        if close || submit {
            ctx.data_mut(|data| data.remove::<bool>(egui::Id::new("studio-modal-name-focused")));
            if let Some(target) = ctx.data_mut(|data| {
                let id = egui::Id::new("studio-modal-return");
                let target = data.get_temp::<egui::Id>(id);
                data.remove::<egui::Id>(id);
                target
            }) {
                ctx.memory_mut(|memory| memory.request_focus(target));
            }
        }
        if changed {
            self.save(true);
        }
        if submit {
            match dialog {
                Dialog::Notebook => self.create_notebook(),
                Dialog::SaveElement(items) => {
                    self.state.saved_elements.push(model::SavedElement {
                        id: id("element"),
                        name: self.draft.trim().into(),
                        items,
                    });
                    self.save(false);
                }
                Dialog::SavedElements(_) => {}
                Dialog::OutlineEntry(page) => {
                    if let Some(index) = self.active
                        && let Some(page_id) = self.state.docs[index]
                            .pages
                            .get(page)
                            .map(|page| page.id.clone())
                    {
                        let doc = &mut self.state.docs[index];
                        let mut outline = doc
                            .extra
                            .get("outline")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        outline.push(json!({"title": self.draft.trim(), "page": page_id}));
                        doc.extra.insert("outline".into(), json!(outline));
                        self.save(false);
                    }
                }
                Dialog::EditField { slot, field } => {
                    if let Some(index) = self.active {
                        let value = self.draft.trim().to_owned();
                        self.edit(index, |items| {
                            if let Some(item) = items.get_mut(slot) {
                                if value.is_empty() && field != "text" {
                                    if let Some(fields) = item.as_object_mut() {
                                        fields.remove(field);
                                    }
                                } else {
                                    item[field] = json!(value);
                                }
                            }
                        });
                    }
                }
                Dialog::RenameNotebook(index) => {
                    let doc = &mut self.state.docs[index];
                    doc.title = self.draft.trim().into();
                    doc.extra.insert("modified".into(), json!(now()));
                    self.save(false);
                }
                Dialog::EditCover(index) => {
                    let doc = &mut self.state.docs[index];
                    let previous_color = doc.extra.get("coverColor").and_then(Value::as_str);
                    if doc.cover_style() != self.cover_draft.0
                        || previous_color != self.cover_draft.1.as_deref()
                    {
                        doc.set_cover(self.cover_draft.0, self.cover_draft.1.as_deref());
                        doc.extra.insert("modified".into(), json!(now()));
                        self.save(false);
                    }
                }
                Dialog::Folder => {
                    let key = id("f");
                    self.state
                        .folders
                        .push(json!({"id":key,"name":self.draft.trim(),"color":"#3b82f6"}));
                    self.folder = Some(key);
                    self.filter = "All Documents".into();
                    self.save(false);
                }
                Dialog::Page => {
                    if let Some(index) = self.active {
                        let page = &mut self.state.docs[index].pages[self.page];
                        if page.template != self.template || page.color != self.paper {
                            let previous = page.clone();
                            page.template.clone_from(&self.template);
                            page.color.clone_from(&self.paper);
                            self.record(
                                index,
                                Revision::Page {
                                    index: self.page,
                                    page: previous,
                                },
                            );
                        }
                    }
                }
                Dialog::Text {
                    position: [x, y],
                    existing,
                } => {
                    if let Some(index) = self.active {
                        let config = &self.state.tools["text"];
                        let paper = color(
                            &self.state.docs[index].pages[self.page].color,
                            Color32::WHITE,
                        );
                        let light = 0.299 * f32::from(paper.r())
                            + 0.587 * f32::from(paper.g())
                            + 0.114 * f32::from(paper.b())
                            > 136.;
                        let chosen = config["color"].as_str().filter(|color| *color != "#f1f5f9");
                        let text_color =
                            chosen.unwrap_or(if light { "#0f172a" } else { "#f1f5f9" });
                        let item = json!({"id":id("tx"),"type":"text","x":x,"y":y,"text":self.draft,"color":text_color,
                            "size":config["size"],"font":config["font"]});
                        self.edit(index, |items| {
                            if let Some(existing) = existing {
                                if let Some(previous) = items.get_mut(existing) {
                                    previous["text"] = item["text"].clone();
                                }
                            } else {
                                items.push(item);
                            }
                        });
                    }
                }
                Dialog::Recognition(job) => {
                    if let Some(index) = self.active
                        && self.state.docs[index].pages[self.page].id == job.page_id
                        && job.pending.is_none()
                        && job.error.is_none()
                    {
                        let [x, y] = job.origin;
                        let text = json!({"id":id("tx"),"type":"text","x":x,"y":y,"text":self.draft,"color":"#2563eb","size":22,"font":"sans"});
                        self.edit(index, |items| {
                            items.retain(|item| {
                                !item["id"]
                                    .as_str()
                                    .is_some_and(|id| job.ink_ids.iter().any(|ink| ink == id))
                            });
                            items.push(text);
                        });
                        self.selected.clear();
                    }
                }
                Dialog::HandwritingLayout(job) => {
                    self.apply_handwriting_layout(job);
                }
                Dialog::Settings | Dialog::ToolbarCustomize => {}
            }
        } else if !close {
            self.dialog = Some(dialog);
        }
    }
}

impl eframe::App for Studio {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.poll_selection_capture(frame);
        design::set_frame_tokens(ctx, &self.state.settings);
        self.settle_saves();
        self.sweep_textures(ctx.input(|input| input.time));
        self.finish_beautify(ctx);
        if self.selected.is_empty() {
            self.frame_angle = None;
        }
        if self.read_only {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.heading("Recovery session");
                ui.label(&self.message);
                if ui.button("Save recovery copy…").clicked()
                    && let Some(folder) = rfd::FileDialog::new().pick_folder()
                    && let Err(err) = self.save_recovery_copy(&folder)
                {
                    self.message = format!("Recovery copy failed. {err}");
                }
            });
            return;
        }
        self.pen.set_area(None);
        self.overlays.clear();
        if self.dialog.is_some() || self.active.is_none() || self.study || self.presentation {
            self.finish_text(false);
        }
        if self.active.is_none() {
            self.tool_popup = None;
            self.touch_view = None;
            self.laser.clear();
        }
        self.intercept_close_request(ctx);
        if self.finish_saved_close(ctx) {
            return;
        }
        if let Some(result) = self.pdf.imported() {
            match result {
                Ok(doc) => {
                    self.state.docs.push(doc);
                    let index = self.state.docs.len() - 1;
                    if self.active == self.pdf_import_origin && !self.study && self.dialog.is_none()
                    {
                        self.message.clear();
                        self.open(index);
                    } else {
                        self.pdf_ready = Some(self.state.docs[index].id.clone());
                        self.message = "PDF imported.".into();
                        self.save(false);
                    }
                }
                Err(err) => {
                    self.message = format!("PDF import failed. {err}");
                }
            }
        }
        if !self.message.is_empty() || self.pdf_ready.is_some() {
            egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(&self.message);
                    if let Some(index) = self
                        .pdf_ready
                        .as_ref()
                        .and_then(|id| self.state.docs.iter().position(|doc| &doc.id == id))
                        && ui.button("Open imported PDF").clicked()
                    {
                        self.pdf_ready = None;
                        self.message.clear();
                        self.open(index);
                    }
                });
            });
        }
        if self.study {
            self.study(ctx);
        } else if let Some(index) = self.active {
            self.editor(ctx, index);
        } else {
            self.library(ctx);
        }
        if self.dialog.is_some() {
            self.finish_text(false);
        }
        self.modal(ctx);
        if self.confirm_close {
            egui::Modal::new(egui::Id::new("unsaved-changes")).show(ctx, |ui| {
                ui.heading("Unsaved changes");
                ui.label(if self.save_queued.is_some() {
                    "Waiting for the current save to finish…"
                } else {
                    "Save your changes before closing QNotes?"
                });
                if self.message.starts_with("Save failed")
                    || self.message.starts_with("Save paused")
                {
                    ui.label(&self.message);
                }
                ui.horizontal(|ui| {
                    let ready = self.save_queued.is_none();
                    if ui
                        .add_enabled(
                            ready && !self.read_only,
                            egui::Button::new("Save and close"),
                        )
                        .clicked()
                    {
                        self.save_and_close();
                    }
                    if ui
                        .add_enabled(ready, egui::Button::new("Discard and close"))
                        .clicked()
                    {
                        self.discard_close(ctx);
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_close = false;
                        self.close_after_save = false;
                    }
                });
            });
        }
        self.pen.set_exclusions(&self.overlays);
        self.pen.take_paste();
        if self.dialog.is_some() || self.confirm_close || self.active.is_none() || self.presentation
        {
            self.pen.set_area(None);
            self.pen.drain();
            self.resize = None;
            self.finger = None;
            self.page_pull.cancel();
            if self.tool == "laser" && !self.points.is_empty() {
                self.laser
                    .end(std::mem::take(&mut self.points), self.laser_time);
            }
            self.pen_tool = None;
            self.held_pen_shape = None;
            self.pen_blank_start.clear();
            self.mouse_blank_start = None;
            self.dismiss_pen_contact = false;
            self.dismiss_mouse_contact = false;
            self.dismiss_touch_contact = None;
            self.points.clear();
        }
    }
}

fn selection_toolbar_position(viewport: Rect, selection: Rect) -> (egui::Pos2, egui::Align2) {
    let safe = viewport.shrink(8.);
    let half_width = 148_f32.min(safe.width() / 2.);
    let x = selection
        .center()
        .x
        .clamp(safe.left() + half_width, safe.right() - half_width);
    let visible_selection = selection.intersect(safe);
    if visible_selection.bottom() + 68. <= safe.bottom() {
        (
            egui::pos2(x, visible_selection.bottom() + 10.),
            egui::Align2::CENTER_TOP,
        )
    } else if visible_selection.top() - 62. >= safe.top() {
        (
            egui::pos2(x, visible_selection.top() - 10.),
            egui::Align2::CENTER_BOTTOM,
        )
    } else {
        (
            egui::pos2(x, safe.bottom() - 12.),
            egui::Align2::CENTER_BOTTOM,
        )
    }
}

fn toolbar_divider(ui: &mut egui::Ui, vertical: bool) {
    let (rect, _) = ui.allocate_exact_size(
        if vertical {
            vec2(44., 5.)
        } else {
            vec2(5., 44.)
        },
        egui::Sense::hover(),
    );
    let span = if vertical {
        vec2(10., 0.)
    } else {
        vec2(0., 10.)
    };
    ui.painter().line_segment(
        [rect.center() - span, rect.center() + span],
        egui::Stroke::new(1_f32, design::tok().bg.separator),
    );
}

/// A scrollbar people can see: a light handle on a solid track, for panels whose
/// content can run past the bottom (dialogs and option panels).
fn visible_scrollbars() -> egui::style::ScrollStyle {
    egui::style::ScrollStyle {
        foreground_color: true,
        bar_width: 8.,
        ..egui::style::ScrollStyle::solid()
    }
}

fn compact_scrollbars() -> egui::style::ScrollStyle {
    egui::style::ScrollStyle {
        bar_width: 5.,
        floating_width: 2.,
        foreground_color: false,
        active_background_opacity: 0.,
        ..egui::style::ScrollStyle::floating()
    }
}

fn paint_laser(
    painter: &egui::Painter,
    canvas: Canvas,
    points: &[[f32; 3]],
    mode: laser::Mode,
    alpha: f32,
) {
    let Some(last) = points.last() else {
        return;
    };
    let color = Color32::from_rgb(255, 60, 85).gamma_multiply(alpha);
    let screen = |point: &[f32; 3]| canvas.screen(point[0], point[1]);
    if mode == laser::Mode::Trail && points.len() > 1 {
        let path = laser_glow_path(points.iter().map(screen));
        let ends = [path[0], path[path.len() - 1]];
        // Many thin translucent layers read as a soft halo; a few wide ones read as
        // a jagged outline because wide strokes spike at every small turn.
        for (width, strength) in [
            (26_f32, 0.035_f32),
            (20., 0.05),
            (15., 0.07),
            (11., 0.10),
            (8., 0.16),
            (5.5, 0.30),
            (3.4, 0.95),
        ] {
            let tint = color.gamma_multiply(strength);
            painter.add(egui::Shape::line(
                path.clone(),
                egui::Stroke::new(width, tint),
            ));
            for end in ends {
                painter.circle_filled(end, width / 2., tint);
            }
        }
        let core = Color32::from_rgb(255, 226, 232).gamma_multiply(alpha);
        painter.add(egui::Shape::line(path, egui::Stroke::new(1.4_f32, core)));
    } else if mode == laser::Mode::Dot {
        painter.circle_filled(screen(last), 4., color);
    }
}

/// Resamples a laser trail to evenly spaced points and rounds its corners, so the
/// wide glow layers do not spike on pen jitter. Always returns at least two points.
fn laser_glow_path(points: impl Iterator<Item = egui::Pos2>) -> Vec<egui::Pos2> {
    let mut path: Vec<egui::Pos2> = Vec::new();
    let mut newest = None;
    for point in points {
        newest = Some(point);
        if path.last().is_none_or(|last| last.distance(point) >= 3.) {
            path.push(point);
        }
    }
    if let Some(newest) = newest
        && path.last() != Some(&newest)
    {
        path.push(newest);
    }
    for _ in 0..2 {
        if path.len() < 3 {
            break;
        }
        let mut rounded = Vec::with_capacity(path.len() * 2);
        rounded.push(path[0]);
        for pair in path.windows(2) {
            rounded.push(pair[0].lerp(pair[1], 0.25));
            rounded.push(pair[0].lerp(pair[1], 0.75));
        }
        rounded.push(path[path.len() - 1]);
        path = rounded;
    }
    if path.len() == 1 {
        path.push(path[0]);
    }
    path
}

fn shape_item(config: &Value, start: &[f32; 3], end: &[f32; 3], snap: f32) -> Value {
    let mut end = *end;
    if matches!(
        config["kind"].as_str(),
        Some("line" | "arrow" | "elbow-arrow")
    ) && snap > 0.
    {
        let dx = (end[0] - start[0]).abs();
        let dy = (end[1] - start[1]).abs();
        if dx > snap && dy < snap {
            end[1] = start[1];
        } else if dy > snap && dx < snap {
            end[0] = start[0];
        }
    }
    let mut item = json!({"type":"shape","kind":config["kind"].as_str().unwrap_or("rect"),
        "x1":start[0],"y1":start[1],"x2":end[0],"y2":end[1],
        "size":num(config, "size", 2.),"color":config["color"].as_str().unwrap_or("#2563eb"),
        "fill":config["fill"] == true,"style":config["strokeStyle"].as_str().unwrap_or("solid")});
    for key in [
        "fillMode",
        "fillColor",
        "fillAlpha",
        "curve",
        "flipY",
        "headStart",
        "headEnd",
        "headStartSize",
        "headEndSize",
        "headStartDirection",
        "headEndDirection",
    ] {
        if let Some(value) = config.get(key) {
            item[key] = value.clone();
        }
    }
    item
}

fn freehand_arrow_item(
    config: &Value,
    points: &[[f32; 3]],
    tolerance: f32,
    finished: bool,
) -> Value {
    let points = edit_geometry::simplify_arrow_path(points, tolerance);
    let points = if finished {
        edit_geometry::finish_arrow_path(&points)
    } else {
        points
    };
    let mut bounds = Rect::NOTHING;
    for point in &points {
        bounds.extend_with(egui::pos2(point[0], point[1]));
    }
    json!({
        "type":"shape",
        "kind":"freehand-arrow",
        "pts":points,
        "x1":bounds.left(),
        "y1":bounds.top(),
        "x2":bounds.right(),
        "y2":bounds.bottom(),
        "size":num(config, "size", 2.),
        "color":config["color"].as_str().unwrap_or("#2563eb"),
        "opacity":num(config, "opacity", 1.).clamp(0., 1.),
        "style":config["strokeStyle"].as_str().unwrap_or("solid"),
        "headStart":config["headStart"].as_str().unwrap_or("none"),
        "headEnd":config["headEnd"].as_str().unwrap_or("triangle"),
        "headStartSize":num(config, "headStartSize", 1.),
        "headEndSize":num(config, "headEndSize", 1.), "headStartDirection":config["headStartDirection"].as_str().unwrap_or("reverse"), "headEndDirection":config["headEndDirection"].as_str().unwrap_or("forward")
    })
}

fn distance_to_page(rect: Rect, y: f32) -> f32 {
    (rect.top() - y).max(y - rect.bottom()).max(0.)
}

fn template_group(template: &str) -> usize {
    match template {
        "blank" | "ruled" | "narrow-ruled" | "dotted" => 0,
        "grid" | "small-grid" | "graph" | "engineering" => 1,
        "cornell" | "planner" | "music" => 2,
        _ => 3,
    }
}

fn paint_template_preview(ui: &egui::Ui, slot: Rect, [width, height]: [f32; 2], page: &Page) {
    // Show the top of the page enlarged instead of the whole sheet: at whole-page
    // scale the rules are thinner than a pixel and every template looks blank.
    let zoom = (slot.width() / (width * 0.45)).min(0.5);
    let size = vec2(width, height) * zoom;
    let left = if size.x > slot.width() {
        slot.left()
    } else {
        slot.center().x - size.x / 2.
    };
    let rect = Rect::from_min_size(egui::pos2(left, slot.top()), size);
    let visible = rect.intersect(slot);
    let painter = ui
        .painter()
        .with_clip_rect(visible.intersect(ui.clip_rect()));
    Canvas { rect, zoom }.paper_styled(&painter, page, true);
    ui.painter().rect_stroke(
        visible,
        2.,
        egui::Stroke::new(1_f32, design::tok().bg.separator),
        egui::StrokeKind::Inside,
    );
}

fn palette_hex(tint: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", tint.r(), tint.g(), tint.b())
}

/// Three quick thicknesses for the tool rail, tuned to what each tool is used for.
fn rail_sizes(tool: &str) -> [f32; 3] {
    match tool {
        "highlighter" => [10., 18., 28.],
        "brush" => [3.5, 6.5, 11.],
        "eraser" => [10., 22., 40.],
        "text" => [16., 22., 32.],
        "pixel" => [2., 4., 8.],
        "sticky" => [13., 16., 22.],
        _ => [1.2, 2.4, 4.5],
    }
}

/// The quick size closest to the current one, if it is close enough to call it selected.
fn rail_nearest_size(sizes: [f32; 3], current: f32) -> Option<usize> {
    let ratio = |size: f32| (current.max(0.01) / size).ln().abs();
    (0..3)
        .min_by(|&a, &b| ratio(sizes[a]).total_cmp(&ratio(sizes[b])))
        .filter(|&i| ratio(sizes[i]) < 0.3)
}

const RAIL_PRESET_COLORS: [&str; 18] = [
    "#000000", "#4b5563", "#9ca3af", "#d1d5db", "#ffffff", "#ef4444", "#d946ef", "#f87171",
    "#f9a8d4", "#f97316", "#2563eb", "#1e3a8a", "#16a34a", "#84cc16", "#fde68a", "#eab308",
    "#9333ea", "#14b8a6",
];

/// Document units to millimetres at 96 dpi, for the thickness readout.
const PX_TO_MM: f32 = 25.4 / 96.;

/// A sample line with round ends, drawn at the real thickness so it shows what
/// the pen will write: solid, dashed or dotted.
fn paint_stroke_preview(
    painter: &egui::Painter,
    center: egui::Pos2,
    half_length: f32,
    thickness: f32,
    style: &str,
    tint: Color32,
) {
    let radius = thickness / 2.;
    let (left, right) = (center.x - half_length, center.x + half_length);
    let dash = |from: f32, to: f32| {
        painter.line_segment(
            [egui::pos2(from, center.y), egui::pos2(to, center.y)],
            egui::Stroke::new(thickness, tint),
        );
        painter.circle_filled(egui::pos2(from, center.y), radius, tint);
        painter.circle_filled(egui::pos2(to, center.y), radius, tint);
    };
    // The same proportions as the line drawn on the page, and only whole dashes and
    // dots: a cut-off last dash used to look like a stray dot at large sizes.
    let length = right - left;
    match style {
        "dashed" => {
            let (mut body, mut gap) = (thickness * 2. + 4., thickness + 6.);
            let mut count = (((length + gap) / (body + thickness + gap)).floor() as usize).max(1);
            if count < 2 {
                // No room for the real proportions: shrink the pattern so that two
                // dashes always show, otherwise one dash looks like a solid line.
                gap = gap.min(thickness * 0.4 + 1.);
                body = ((length - gap - 2. * thickness) / 2.).max(0.);
                count = 2;
            }
            let visible = body + thickness;
            let total = count as f32 * visible + (count - 1) as f32 * gap;
            let start = center.x - total / 2. + radius;
            for n in 0..count {
                let from = start + n as f32 * (visible + gap);
                dash(from, from + body);
            }
        }
        "dotted" => {
            let step = thickness + (thickness * 0.7).max(4.);
            let count = (((length - thickness) / step).floor().max(0.) as usize) + 1;
            let start = center.x - (count - 1) as f32 * step / 2.;
            for n in 0..count {
                painter.circle_filled(
                    egui::pos2(start + n as f32 * step, center.y),
                    radius.max(1.),
                    tint,
                );
            }
        }
        _ => dash(left + radius, right - radius),
    }
}

/// Thickness slider shaped like the stroke it sets: thin on the left, thick on
/// the right, round at both ends, with a round knob. Fine control at thin sizes.
fn tapered_slider(ui: &mut egui::Ui, value: &mut f32, min: f32, max: f32) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), 44.),
        egui::Sense::click_and_drag(),
    );
    let (x0, x1) = (rect.left() + 14., rect.right() - 14.);
    let y = rect.center().y;
    let fill = Color32::from_rgb(150, 146, 146);
    let painter = ui.painter();
    painter.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(x0, y - 1.5),
            egui::pos2(x1, y - 10.),
            egui::pos2(x1, y + 10.),
            egui::pos2(x0, y + 1.5),
        ],
        fill,
        egui::Stroke::NONE,
    ));
    painter.circle_filled(egui::pos2(x1, y), 10., fill);
    painter.circle_filled(egui::pos2(x0, y), 1.5, fill);
    let t = ((*value - min) / (max - min)).clamp(0., 1.).sqrt();
    let knob = egui::pos2(x0 + t * (x1 - x0), y);
    painter.circle_filled(knob, 14., Color32::WHITE);
    painter.circle_filled(knob, 8., Color32::from_rgb(90, 170, 255));
    let mut changed = false;
    if (response.dragged() || response.clicked())
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let t = ((pointer.x - x0) / (x1 - x0)).clamp(0., 1.);
        let next = ((min + t * t * (max - min)) * 20.).round() / 20.;
        if (next - *value).abs() > 0.001 {
            *value = next;
            changed = true;
        }
    }
    changed
}

/// A quick size icon: the line is drawn as thick as the size it saves, in its own style.
fn paint_rail_line(painter: &egui::Painter, rect: Rect, size: f32, style: &str, tint: Color32) {
    let thickness = 1.5 + 7.5 * (1. - (-size / 10.).exp());
    paint_stroke_preview(painter, rect.center(), 11., thickness, style, tint);
}

fn rail_size_button(ui: &mut egui::Ui, size: f32, style: &str, active: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(44., 32.), egui::Sense::click());
    let label = format!("Size {size} · {style}");
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, active, &label));
    let painter = ui.painter();
    if active || response.hovered() || response.has_focus() {
        painter.rect(
            rect.shrink(2.),
            9.,
            design::tok().bg.raised,
            egui::Stroke::new(
                1_f32,
                if active {
                    design::tok().focus()
                } else {
                    design::tok().bg.separator
                },
            ),
            egui::StrokeKind::Inside,
        );
    }
    paint_rail_line(
        painter,
        rect,
        size,
        style,
        if active {
            design::tok().ink.primary
        } else {
            design::tok().ink.secondary
        },
    );
    response.on_hover_text(label)
}

fn rail_color_button(ui: &mut egui::Ui, hex: &str, active: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(44., 32.), egui::Sense::click());
    let label = format!("Choose {hex}");
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, active, &label));
    let painter = ui.painter();
    if active {
        painter.circle_stroke(
            rect.center(),
            15.,
            egui::Stroke::new(2_f32, design::tok().focus()),
        );
    }
    painter.circle(
        rect.center(),
        if active { 11. } else { 12. },
        color(hex, design::tok().blue()),
        egui::Stroke::new(
            1_f32,
            if response.hovered() || response.has_focus() {
                design::tok().ink.primary
            } else {
                design::tok().bg.separator
            },
        ),
    );
    response.on_hover_text(label)
}

fn paint_workspace_dots(painter: &egui::Painter, area: Rect) {
    let tint = Color32::from_white_alpha(16);
    let step = 22.;
    let mut y = area.top() + step / 2.;
    while y < area.bottom() {
        let mut x = area.left() + step / 2.;
        while x < area.right() {
            painter.circle_filled(egui::pos2(x, y), 1.1, tint);
            x += step;
        }
        y += step;
    }
}

/// A small page preview for a notebook tab, like Goodnotes' tab hover card.
fn notebook_preview(ui: &mut egui::Ui, doc: &model::Document, page_index: usize) {
    ui.label(egui::RichText::new(&doc.title).strong());
    ui.label(
        egui::RichText::new(format!("{} pages", doc.pages.len()))
            .size(11.)
            .color(design::tok().ink.secondary),
    );
    let Some(page) = doc.pages.get(page_index) else {
        return;
    };
    let [w, h] = doc.page_dimensions(page_index);
    let zoom = (220. / w).min(280. / h);
    let (rect, _) = ui.allocate_exact_size(vec2(w, h) * zoom, egui::Sense::hover());
    let painter = ui.painter().with_clip_rect(rect);
    let canvas = Canvas { rect, zoom };
    canvas.paper(&painter, page);
    for item in &page.items {
        canvas.item(&painter, item, None);
    }
}

fn zoom_step(zoom: f32, closer: bool) -> f32 {
    let factor = if closer { 1.25 } else { 0.8 };
    let next = zoom * factor;
    // Land on 100% when a step passes it, so the common zoom stays easy to reach.
    if (zoom - 1.).abs() > 0.01 && (zoom - 1.) * (next - 1.) < 0. {
        1.
    } else {
        next
    }
}

fn reading_area(size: egui::Vec2, top: f32, toolbar_right: Option<bool>) -> Rect {
    let side = 66_f32.min((size.x - 1.).max(0.));
    let left = if toolbar_right == Some(false) {
        side
    } else {
        0.
    };
    let right = if toolbar_right == Some(true) {
        side
    } else {
        0.
    };
    let top = top.min((size.y - 1.).max(0.));
    Rect::from_min_max(
        egui::pos2(left, top),
        egui::pos2(size.x - right, (size.y - 56.).max(top + 1.)),
    )
}

fn tool_group(tool: &str) -> &'static str {
    match tool {
        "eraser" => "Eraser",
        "shapes" => "Shapes",
        "lasso" | "rectangle-selection" => "Select",
        "text" => "Text",
        "image" => "Image",
        "table" => "Table",
        "laser" => "Laser",
        "tape" => "Tape",
        "hand" => "Hand",
        "sticky" => "Sticky",
        _ => "Pen",
    }
}

fn tool_settings_sidebar_visible(tool: &str) -> bool {
    !matches!(tool_group(tool), "Select" | "Hand" | "Laser")
}

fn transform_handle(
    corners: [egui::Pos2; 4],
    pos: egui::Pos2,
    allow_rotation: bool,
    finger: bool,
) -> Option<TransformHandle> {
    let hit_size = if finger { 44. } else { 24. };
    let rotation_slop = if finger { 23. } else { 17. };
    if allow_rotation && rotation_handle(corners).distance(pos) <= rotation_slop {
        return Some(TransformHandle::Rotate);
    }
    corners
        .iter()
        .position(|&corner| Rect::from_center_size(corner, vec2(hit_size, hit_size)).contains(pos))
        .map(TransformHandle::Scale)
        .or_else(|| {
            (0..4)
                .find(|&i| {
                    let mid = corners[i].lerp(corners[(i + 1) % 4], 0.5);
                    Rect::from_center_size(mid, vec2(hit_size, hit_size)).contains(pos)
                })
                .map(TransformHandle::Edge)
        })
}

/// The rotate button sits below the frame, away from the content.
fn rotation_handle(corners: [egui::Pos2; 4]) -> egui::Pos2 {
    let bottom = corners[2].lerp(corners[3], 0.5);
    let center = corners[0].lerp(corners[2], 0.5);
    bottom + (bottom - center).normalized() * 34.
}

fn snap_rotation(raw: f32, held: &mut Option<f32>) -> f32 {
    let nearest = (raw / 45.).round() * 45.;
    let distance = |angle: f32| ((raw - angle + 180.).rem_euclid(360.) - 180.).abs();
    if let Some(angle) = *held
        && distance(angle) <= 7.
    {
        return angle;
    }
    *held = (distance(nearest) <= 3.).then_some(nearest);
    held.unwrap_or(raw)
}

fn rotation_delta(origin: [f32; 2], handle: [f32; 2], end: [f32; 2]) -> f32 {
    let direction = |p: [f32; 2]| (p[1] - origin[1]).atan2(p[0] - origin[0]);
    (direction(end) - direction(handle)).to_degrees()
}

fn resize_factor(origin: [f32; 2], handle: [f32; 2], end: [f32; 2]) -> f32 {
    let direction = vec2(handle[0] - origin[0], handle[1] - origin[1]);
    let distance = vec2(end[0] - origin[0], end[1] - origin[1]);
    (distance.dot(direction) / direction.length_sq().max(f32::EPSILON)).clamp(0.05, 20.)
}

fn transform_stroke(item: &mut Value, transform: impl Fn(egui::Pos2) -> egui::Pos2) {
    if let Some(points) = item.get_mut("pts").and_then(Value::as_array_mut) {
        for point in points {
            if let Some([x, y, _]) = canvas::point(point) {
                let p = transform(egui::pos2(x, y));
                point[0] = json!(p.x);
                point[1] = json!(p.y);
            }
        }
    }
}

fn rotate_item(item: &mut Value, origin: [f32; 2], angle: f32, delta: f32) {
    if item["type"] == "stroke" || item["kind"] == "freehand-arrow" {
        transform_stroke(item, |p| {
            edit_geometry::rotate(p, egui::pos2(origin[0], origin[1]), delta)
        });
    } else {
        item["rotation"] = json!((angle + delta).rem_euclid(360.));
    }
}

fn resize_item_axes(
    item: &mut Value,
    canvas: Canvas,
    origin: [f32; 2],
    factors: egui::Vec2,
    angle: f32,
) {
    if (factors.x - factors.y).abs() < f32::EPSILON {
        resize_item(item, origin, factors.x);
        return;
    }
    let pivot = egui::pos2(origin[0], origin[1]);
    if item["type"] == "stroke" || item["kind"] == "freehand-arrow" {
        transform_stroke(item, |p| {
            edit_geometry::scale_in_axes(p, pivot, factors, angle)
        });
        return;
    }
    let Some(bounds) = canvas.bounds(item) else {
        return;
    };
    let center = canvas.document(bounds.center());
    let center = egui::pos2(center[0], center[1]);
    let moved = edit_geometry::scale_in_axes(center, pivot, factors, angle);
    let local =
        edit_geometry::scale_factors_in_local_axes(factors, angle, num(item, "rotation", 0.));
    for (key, anchor, factor) in [
        ("x", center.x, local.x),
        ("x1", center.x, local.x),
        ("x2", center.x, local.x),
        ("y", center.y, local.y),
        ("y1", center.y, local.y),
        ("y2", center.y, local.y),
    ] {
        if let Some(value) = item[key].as_f64() {
            item[key] = json!(anchor + (value as f32 - anchor) * factor);
        }
    }
    for (key, factor) in [("w", local.x), ("h", local.y)] {
        if let Some(value) = item[key].as_f64() {
            item[key] = json!(value * f64::from(factor));
        }
    }
    translate(item, moved.x - center.x, moved.y - center.y);
}

fn resize_item(item: &mut Value, origin: [f32; 2], factor: f32) {
    transform_stroke(item, |p| {
        let a = egui::pos2(origin[0], origin[1]);
        a + (p - a) * factor
    });
    for (key, axis) in [
        ("x", 0),
        ("y", 1),
        ("x1", 0),
        ("x2", 0),
        ("y1", 1),
        ("y2", 1),
    ] {
        if let Some(value) = item[key].as_f64() {
            let anchor = f64::from(origin[axis]);
            item[key] = json!(anchor + (value - anchor) * f64::from(factor));
        }
    }
    if item["type"] == "text" {
        if item["size"].as_f64().is_none() {
            item["size"] = json!(22.);
        }
        if let Some(runs) = item["runs"].as_array_mut() {
            for run in runs {
                if let Some(size) = run["size"].as_f64() {
                    run["size"] = json!(size * f64::from(factor));
                }
            }
        }
    }
    for key in ["w", "h", "size"] {
        if let Some(value) = item[key].as_f64() {
            item[key] = json!(value * f64::from(factor));
        }
    }
}

fn offset(item: &mut Value, distance: f32) {
    translate(item, distance, distance);
}

fn translate(item: &mut Value, dx: f32, dy: f32) {
    if let Some(points) = item.get_mut("pts").and_then(Value::as_array_mut) {
        for point in points {
            for n in 0..2 {
                if let Some(value) = point[n].as_f64() {
                    point[n] = json!(value + f64::from([dx, dy][n]));
                }
            }
        }
    }
    for key in ["x", "y", "x1", "x2", "y1", "y2"] {
        if let Some(value) = item[key].as_f64() {
            item[key] = json!(value + f64::from(if key.starts_with('x') { dx } else { dy }));
        }
    }
}

/// Width and height read from the file header, before any pixel is decoded, so a
/// huge or malformed picture is refused without exhausting memory.
fn checked_image_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    (width > 0
        && height > 0
        && width <= 8192
        && height <= 8192
        && u64::from(width) * u64::from(height) <= 50_000_000)
        .then_some((width, height))
}

fn renew_page_identity(page: &mut Page, groups: &mut HashMap<String, String>) {
    page.id = id("p");
    for item in page.items.iter_mut().filter_map(Value::as_object_mut) {
        item.insert("id".into(), json!(id("i")));
        if let Some(group) = item.get_mut("groupId")
            && let Some(old) = group.as_str()
        {
            *group = json!(groups.entry(old.to_owned()).or_insert_with(|| id("g")));
        }
    }
}

fn renew_notebook_identity(doc: &mut Document) -> usize {
    doc.id = id("d");
    let mut groups = HashMap::new();
    let pages: HashMap<_, _> = doc
        .pages
        .iter_mut()
        .map(|page| {
            let old = page.id.clone();
            renew_page_identity(page, &mut groups);
            (old, page.id.clone())
        })
        .collect();
    let mut missing = 0;
    if let Some(outline) = doc.extra.get_mut("outline").and_then(Value::as_array_mut) {
        for entry in outline {
            if let Some(old) = entry["page"].as_str() {
                if let Some(new) = pages.get(old) {
                    entry["page"] = json!(new);
                } else {
                    missing += 1;
                }
            }
        }
    }
    missing
}

fn texture_for(
    ctx: &egui::Context,
    state: &std::path::Path,
    textures: &mut HashMap<String, (std::time::Instant, Option<TextureHandle>)>,
    item: &Value,
) -> Option<egui::TextureId> {
    let key = image_texture_key(item)?;
    if textures.get(key).is_none_or(|(attempted, texture)| {
        texture.is_none() && attempted.elapsed() >= std::time::Duration::from_secs(2)
    }) {
        let texture = (|| {
            let bytes = images::bytes_of(state, item)?;
            checked_image_size(&bytes)?;
            let image = image::load_from_memory(&bytes).ok()?.into_rgba8();
            let size = [image.width() as usize, image.height() as usize];
            if size.into_iter().any(|v| v > 8192) {
                return None;
            }
            Some(ctx.load_texture(
                "notebook image",
                egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw()),
                egui::TextureOptions::LINEAR,
            ))
        })();
        textures.insert(key.into(), (std::time::Instant::now(), texture));
    }
    textures.get(key)?.1.as_ref().map(TextureHandle::id)
}

fn image_texture_key(item: &Value) -> Option<&str> {
    item["asset"].as_str().or_else(|| item["src"].as_str())
}

fn schedule(card: &mut Value, rating: &str, now: u64) {
    let interval = card["interval"].as_f64().unwrap_or(0.);
    let ease = card["ease"].as_f64().unwrap_or(2.5);
    let (days, ease) = match rating {
        "Again" => (0., (ease - 0.2).max(1.3)),
        "Hard" => ((interval * 1.2).round().max(1.), (ease - 0.15).max(1.3)),
        "Easy" => (
            if interval == 0. {
                3.
            } else {
                (interval * ease * 1.3).round()
            },
            ease + 0.15,
        ),
        _ => (
            if interval == 0. {
                1.
            } else {
                (interval * ease).round()
            },
            ease,
        ),
    };
    if rating != "Again" {
        card["reps"] = json!(card["reps"].as_u64().unwrap_or(0).saturating_add(1));
    }
    card["interval"] = json!(days);
    card["ease"] = json!(ease);
    card["due"] = json!(now.saturating_add((days * 86_400_000.) as u64));
}

#[cfg(test)]
#[path = "studio_tests.rs"]
mod tests;

/// Every tool that can sit on the top bar, in the default order.
const TOOLBAR_TOOLS: [&str; 10] = [
    "Pen", "Eraser", "Shapes", "Select", "Hand", "Laser", "Text", "Sticky", "Image", "Tape",
];

fn toolbar_tool_name(tool: &str) -> &'static str {
    match tool {
        "Pen" => "Pens",
        "Eraser" => "Eraser",
        "Shapes" => "Shapes",
        "Select" => "Select",
        "Hand" => "Move page",
        "Laser" => "Laser pointer",
        "Text" => "Text",
        "Sticky" => "Sticky note",
        "Image" => "Insert image",
        "Tape" => "Tape",
        _ => "Tool",
    }
}

/// The topmost study tape under a point, if any.
fn tape_at(items: &[Value], point: egui::Pos2) -> Option<usize> {
    items.iter().enumerate().rev().find_map(|(n, item)| {
        (item["tape"] == true
            && Rect::from_two_pos(
                egui::pos2(num(item, "x1", 0.), num(item, "y1", 0.)),
                egui::pos2(num(item, "x2", 0.), num(item, "y2", 0.)),
            )
            .contains(point))
        .then_some(n)
    })
}

/// Flips a tape between covering its notes and showing a dashed outline.
fn toggle_tape_item(item: &mut Value) {
    let revealed = item["revealed"] != true;
    let (fill, style, size) = if revealed { ("outline", "dashed", 1.5) } else { ("full", "solid", 1.) };
    item["revealed"] = json!(revealed);
    item["fillMode"] = json!(fill);
    item["style"] = json!(style);
    item["size"] = json!(size);
}

/// A fingerprint of every point of the strokes, so moved or reshaped writing is
/// indexed again even when the number of strokes and points stays the same.
fn ink_signature(strokes: &[Vec<[f32; 3]>]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    strokes.len().hash(&mut hasher);
    for stroke in strokes {
        stroke.len().hash(&mut hasher);
        for point in stroke {
            point[0].to_bits().hash(&mut hasher);
            point[1].to_bits().hash(&mut hasher);
        }
    }
    hasher.finish()
}
