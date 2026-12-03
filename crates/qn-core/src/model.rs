//! Typed document model.
//!
//! Items used to be bare `serde_json::Value`. They are typed here for the renderer, ink engine and
//! storage, but nothing is ever thrown away:
//!
//! * every struct carries an `extra` map holding the keys it does not model;
//! * an item that does not fit its typed shape (missing field, wrong type, odd point arity) becomes
//!   [`Item::Raw`], which keeps the original object;
//! * `to_value(from_value(x))` is numerically identical to `x` (whole numbers are written as integers
//!   and ink coordinates are single precision, so the equality is numeric, not byte-for-byte).
//!
//! The ported editing modules still work on `Value`; [`Item::to_value`] and [`Item::from_value`] are the
//! bridge until they are retyped.

use crate::ids::{id, now};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};
use serde_json::{Map, Number, Value, json};
use std::fmt;

pub type Fields = Map<String, Value>;
pub type Result<T> = std::result::Result<T, ModelError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelError {
    Invalid(String),
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for ModelError {}

fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(ModelError::Invalid(message.into()))
}

// ---------------------------------------------------------------------------------------------
// JSON helpers

/// A JSON number for `v`: integer when whole, otherwise a float.
fn number(v: f64) -> Value {
    if v.is_finite() && v.fract() == 0. && v.abs() < 9.0e15 {
        Value::from(v as i64)
    } else {
        Number::from_f64(v).map_or(Value::Null, Value::Number)
    }
}

/// Single-precision ink coordinate written with its shortest decimal form, so `69.2` stays `69.2`.
fn number_f32(v: f32) -> Value {
    if !v.is_finite() {
        return Value::Null;
    }
    format!("{v}").parse::<f64>().map_or(Value::Null, number)
}

fn known_removed(map: &Fields, known: &[&str]) -> Fields {
    map.iter().filter(|(k, _)| !known.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()
}

fn get_string(map: &Fields, key: &str) -> Option<String> {
    map.get(key)?.as_str().map(str::to_owned)
}

fn get_f64(map: &Fields, key: &str) -> Option<f64> {
    map.get(key)?.as_f64()
}

/// `Some(None)` when absent, `Some(Some(v))` when a number, `None` when present but not a number.
fn optional_f64(map: &Fields, key: &str) -> Option<Option<f64>> {
    match map.get(key) {
        None => Some(None),
        Some(v) => v.as_f64().map(Some),
    }
}

fn optional_string(map: &Fields, key: &str) -> Option<Option<String>> {
    match map.get(key) {
        None => Some(None),
        Some(v) => v.as_str().map(|s| Some(s.to_owned())),
    }
}

/// Typed field that is removed from `map` only when it converts cleanly. Anything odd stays in `extra`.
fn take<T: DeserializeOwned>(map: &mut Fields, key: &str) -> Option<T> {
    let value = serde_json::from_value(map.get(key)?.clone()).ok()?;
    map.remove(key);
    Some(value)
}

/// Numeric equality of two JSON documents. Whole and fractional representations of the same number match,
/// and numbers may differ by `tolerance` (ink coordinates are stored in single precision).
pub fn json_equivalent(a: &Value, b: &Value, tolerance: f64) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() <= tolerance,
            _ => x == y,
        },
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| json_equivalent(x, y, tolerance))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| json_equivalent(v, w, tolerance)))
        }
        _ => a == b,
    }
}

// ---------------------------------------------------------------------------------------------
// Items

/// One ink sample. Pressure is 0..1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InkPoint {
    pub x: f32,
    pub y: f32,
    pub p: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub id: String,
    pub tool: String,
    pub color: String,
    pub size: f64,
    pub opacity: Option<f64>,
    pub pts: Vec<InkPoint>,
    pub extra: Fields,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub id: String,
    pub kind: String,
    pub x1: Option<f64>,
    pub y1: Option<f64>,
    pub x2: Option<f64>,
    pub y2: Option<f64>,
    pub color: Option<String>,
    pub size: Option<f64>,
    pub extra: Fields,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextBox {
    pub id: String,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub text: String,
    pub size: Option<f64>,
    pub color: Option<String>,
    pub font: Option<String>,
    pub extra: Fields,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageItem {
    pub id: String,
    pub asset: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub extra: Fields,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Stroke(Stroke),
    Shape(Shape),
    Text(TextBox),
    Image(ImageItem),
    /// Notes, tables, stickers, tape, unknown types, and typed items that failed validation.
    Raw(Fields),
}

const STROKE_KEYS: &[&str] = &["id", "type", "tool", "color", "size", "opacity", "pts"];
const SHAPE_KEYS: &[&str] = &["id", "type", "kind", "x1", "y1", "x2", "y2", "color", "size"];
const TEXT_KEYS: &[&str] = &["id", "type", "x", "y", "text", "size", "color", "font"];
const IMAGE_KEYS: &[&str] = &["id", "type", "asset", "x", "y", "w", "h"];

fn parse_points(value: &Value) -> Option<Vec<InkPoint>> {
    value
        .as_array()?
        .iter()
        .map(|p| {
            let p = p.as_array().filter(|p| p.len() == 3)?;
            Some(InkPoint { x: p[0].as_f64()? as f32, y: p[1].as_f64()? as f32, p: p[2].as_f64()? as f32 })
        })
        .collect()
}

fn parse_stroke(map: &Fields) -> Option<Stroke> {
    Some(Stroke {
        id: get_string(map, "id")?,
        tool: get_string(map, "tool")?,
        color: get_string(map, "color")?,
        size: get_f64(map, "size")?,
        opacity: optional_f64(map, "opacity")?,
        pts: parse_points(map.get("pts")?)?,
        extra: known_removed(map, STROKE_KEYS),
    })
}

fn parse_shape(map: &Fields) -> Option<Shape> {
    let optional = |key: &str| optional_f64(map, key);
    Some(Shape {
        id: get_string(map, "id")?,
        kind: get_string(map, "kind")?,
        x1: optional("x1")?,
        y1: optional("y1")?,
        x2: optional("x2")?,
        y2: optional("y2")?,
        color: optional_string(map, "color")?,
        size: optional_f64(map, "size")?,
        extra: known_removed(map, SHAPE_KEYS),
    })
}

fn parse_text(map: &Fields) -> Option<TextBox> {
    Some(TextBox {
        id: get_string(map, "id")?,
        x: optional_f64(map, "x")?,
        y: optional_f64(map, "y")?,
        text: get_string(map, "text")?,
        size: optional_f64(map, "size")?,
        color: optional_string(map, "color")?,
        font: optional_string(map, "font")?,
        extra: known_removed(map, TEXT_KEYS),
    })
}

fn parse_image(map: &Fields) -> Option<ImageItem> {
    Some(ImageItem {
        id: get_string(map, "id")?,
        asset: get_string(map, "asset")?,
        x: get_f64(map, "x")?,
        y: get_f64(map, "y")?,
        w: get_f64(map, "w")?,
        h: get_f64(map, "h")?,
        extra: known_removed(map, IMAGE_KEYS),
    })
}

impl Item {
    /// Types an item. Never fails for an object; odd items stay as [`Item::Raw`].
    pub fn from_value(value: Value) -> Result<Self> {
        let Value::Object(map) = value else {
            return invalid("page item is not an object");
        };
        let typed = match map.get("type").and_then(Value::as_str) {
            Some("stroke") => parse_stroke(&map).map(Self::Stroke),
            Some("shape") => parse_shape(&map).map(Self::Shape),
            Some("text") => parse_text(&map).map(Self::Text),
            Some("image") => parse_image(&map).map(Self::Image),
            _ => None,
        };
        Ok(typed.unwrap_or(Self::Raw(map)))
    }

    pub fn to_value(&self) -> Value {
        Value::Object(self.to_map())
    }

    pub fn to_map(&self) -> Fields {
        match self {
            Self::Stroke(s) => {
                let mut m = s.extra.clone();
                m.insert("id".into(), json!(s.id));
                m.insert("type".into(), json!("stroke"));
                m.insert("tool".into(), json!(s.tool));
                m.insert("color".into(), json!(s.color));
                m.insert("size".into(), number(s.size));
                if let Some(opacity) = s.opacity {
                    m.insert("opacity".into(), number(opacity));
                }
                m.insert(
                    "pts".into(),
                    Value::Array(
                        s.pts.iter().map(|p| Value::Array(vec![number_f32(p.x), number_f32(p.y), number_f32(p.p)])).collect(),
                    ),
                );
                m
            }
            Self::Shape(s) => {
                let mut m = s.extra.clone();
                m.insert("id".into(), json!(s.id));
                m.insert("type".into(), json!("shape"));
                m.insert("kind".into(), json!(s.kind));
                for (key, v) in [("x1", s.x1), ("y1", s.y1), ("x2", s.x2), ("y2", s.y2)] {
                    if let Some(v) = v {
                        m.insert(key.into(), number(v));
                    }
                }
                if let Some(color) = &s.color {
                    m.insert("color".into(), json!(color));
                }
                if let Some(size) = s.size {
                    m.insert("size".into(), number(size));
                }
                m
            }
            Self::Text(t) => {
                let mut m = t.extra.clone();
                m.insert("id".into(), json!(t.id));
                m.insert("type".into(), json!("text"));
                for (key, v) in [("x", t.x), ("y", t.y), ("size", t.size)] {
                    if let Some(v) = v {
                        m.insert(key.into(), number(v));
                    }
                }
                m.insert("text".into(), json!(t.text));
                for (key, v) in [("color", &t.color), ("font", &t.font)] {
                    if let Some(v) = v {
                        m.insert(key.into(), json!(v));
                    }
                }
                m
            }
            Self::Image(i) => {
                let mut m = i.extra.clone();
                m.insert("id".into(), json!(i.id));
                m.insert("type".into(), json!("image"));
                m.insert("asset".into(), json!(i.asset));
                for (key, v) in [("x", i.x), ("y", i.y), ("w", i.w), ("h", i.h)] {
                    m.insert(key.into(), number(v));
                }
                m
            }
            Self::Raw(map) => map.clone(),
        }
    }

    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Stroke(s) => Some(&s.id),
            Self::Shape(s) => Some(&s.id),
            Self::Text(t) => Some(&t.id),
            Self::Image(i) => Some(&i.id),
            Self::Raw(map) => map.get("id").and_then(Value::as_str),
        }
    }

    pub fn kind(&self) -> &str {
        match self {
            Self::Stroke(_) => "stroke",
            Self::Shape(_) => "shape",
            Self::Text(_) => "text",
            Self::Image(_) => "image",
            Self::Raw(map) => map.get("type").and_then(Value::as_str).unwrap_or(""),
        }
    }

    /// True for the four typed variants. A raw `stroke`, `shape`, `text` or `image` means validation failed.
    pub fn is_typed(&self) -> bool {
        !matches!(self, Self::Raw(_))
    }

    /// A raw item whose declared type should have been typed: damaged or unusual data worth reporting.
    pub fn is_degraded(&self) -> bool {
        matches!(self, Self::Raw(map) if matches!(map.get("type").and_then(Value::as_str), Some("stroke" | "shape" | "text" | "image")))
    }
}

// ---------------------------------------------------------------------------------------------
// Soundness (damaged or hand-edited files)

const MAX_COORDINATE: f64 = 1.0e7;
const MAX_POINTS: usize = 2_000_000;

fn number_is_sound(value: &Value) -> bool {
    value.as_f64().is_some_and(|n| n.is_finite() && n.abs() <= MAX_COORDINATE)
}

fn field_is_sound(item: &Value, key: &str) -> bool {
    match item.get(key) {
        None | Some(Value::Null) => true,
        Some(value) => number_is_sound(value),
    }
}

/// Drops items whose numbers or point lists are malformed, so one bad item cannot break drawing or cost
/// endless work.
pub fn item_is_sound(item: &Value) -> bool {
    if !["x", "y", "w", "h", "x1", "y1", "x2", "y2"].iter().all(|key| field_is_sound(item, key)) {
        return false;
    }
    if item["type"] == "image" && ["w", "h"].iter().any(|key| item[*key].as_f64().is_some_and(|n| n <= 0.)) {
        return false;
    }
    match item.get("pts") {
        None | Some(Value::Null) => true,
        Some(Value::Array(points)) => {
            points.len() <= MAX_POINTS
                && points.iter().all(|point| point.as_array().is_some_and(|p| p.len() >= 2 && p.iter().all(number_is_sound)))
        }
        Some(_) => false,
    }
}

// ---------------------------------------------------------------------------------------------
// Pages and documents

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub id: String,
    pub template: String,
    pub color: String,
    pub items: Vec<Item>,
    pub extra: Fields,
}

impl Page {
    pub fn new(template: String, color: String) -> Self {
        Self { id: id("p"), template, color, items: vec![], extra: Fields::new() }
    }

    fn from_value(value: Value, dropped: &mut usize) -> Result<Self> {
        let Value::Object(mut map) = value else {
            return invalid("page is not an object");
        };
        let items = match map.remove("items") {
            Some(Value::Array(items)) => items,
            _ => return invalid("page has no item list"),
        };
        let mut typed = Vec::with_capacity(items.len());
        for item in items {
            if !item.is_object() {
                return invalid("page item is not an object");
            }
            if !item_is_sound(&item) {
                *dropped += 1;
                continue;
            }
            typed.push(Item::from_value(item)?);
        }
        let Some(page_id) = take::<String>(&mut map, "id").filter(|id| !id.is_empty()) else {
            return invalid("page has no id");
        };
        Ok(Self {
            id: page_id,
            template: take(&mut map, "template").unwrap_or_else(|| "blank".into()),
            color: take(&mut map, "color").unwrap_or_else(|| "#ffffff".into()),
            items: typed,
            extra: map,
        })
    }

    pub fn to_value(&self) -> Value {
        let mut map = self.extra.clone();
        map.insert("id".into(), json!(self.id));
        map.insert("template".into(), json!(self.template));
        map.insert("color".into(), json!(self.color));
        map.insert("items".into(), Value::Array(self.items.iter().map(Item::to_value).collect()));
        Value::Object(map)
    }

    /// `pdfSize` override, when valid.
    pub fn pdf_size(&self) -> Option<[f32; 2]> {
        serde_json::from_value::<[f32; 2]>(self.extra.get("pdfSize")?.clone())
            .ok()
            .filter(|size| size.iter().all(|v| (1.0..=50_000.).contains(v)))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoverStyle {
    #[default]
    Classic,
    Solid,
    Framed,
}

impl CoverStyle {
    pub const ALL: [Self; 3] = [Self::Classic, Self::Solid, Self::Framed];

    pub fn key(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Solid => "solid",
            Self::Framed => "framed",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    pub id: String,
    /// `notebook` or `pdf`.
    pub kind: String,
    pub title: String,
    pub pages: Vec<Page>,
    pub folder: Option<String>,
    pub tags: Vec<String>,
    pub fav: bool,
    pub trashed: bool,
    pub shared: bool,
    pub size: String,
    pub orient: String,
    pub created: u64,
    pub modified: u64,
    pub bookmarks: Vec<usize>,
    pub extra: Fields,
}

impl Document {
    pub fn new(title: String, folder: Option<&str>, template: String, color: String) -> Self {
        let timestamp = now();
        let mut extra = Fields::new();
        extra.insert("cover".into(), json!("ocean"));
        Self {
            id: id("d"),
            kind: "notebook".into(),
            title,
            pages: vec![Page::new(template, color)],
            folder: folder.map(str::to_owned),
            tags: vec![],
            fav: false,
            trashed: false,
            shared: false,
            size: "A4".into(),
            orient: "portrait".into(),
            created: timestamp,
            modified: timestamp,
            bookmarks: vec![],
            extra,
        }
    }

    pub fn from_value(value: Value) -> Result<(Self, usize)> {
        let Value::Object(mut map) = value else {
            return invalid("document is not an object");
        };
        let mut dropped = 0;
        let pages = match map.remove("pages") {
            Some(Value::Array(pages)) => {
                pages.into_iter().map(|page| Page::from_value(page, &mut dropped)).collect::<Result<Vec<_>>>()?
            }
            _ => return invalid("document has no pages"),
        };
        let doc = Self {
            id: take(&mut map, "id").unwrap_or_default(),
            kind: take(&mut map, "type").unwrap_or_default(),
            title: take(&mut map, "title").unwrap_or_default(),
            pages,
            folder: take(&mut map, "folder"),
            tags: take(&mut map, "tags").unwrap_or_default(),
            fav: take(&mut map, "fav").unwrap_or(false),
            trashed: take(&mut map, "trashed").unwrap_or(false),
            shared: take(&mut map, "shared").unwrap_or(false),
            size: take(&mut map, "size").unwrap_or_else(|| "A4".into()),
            orient: take(&mut map, "orient").unwrap_or_else(|| "portrait".into()),
            created: take(&mut map, "created").unwrap_or(0),
            modified: take(&mut map, "modified").unwrap_or(0),
            bookmarks: take(&mut map, "bookmarks").unwrap_or_default(),
            extra: map,
        };
        doc.validate()?;
        Ok((doc, dropped))
    }

    pub fn to_value(&self) -> Value {
        let mut map = self.extra.clone();
        map.insert("id".into(), json!(self.id));
        map.insert("type".into(), json!(self.kind));
        map.insert("title".into(), json!(self.title));
        if let Some(folder) = &self.folder {
            map.insert("folder".into(), json!(folder));
        }
        map.insert("tags".into(), json!(self.tags));
        map.insert("fav".into(), json!(self.fav));
        map.insert("trashed".into(), json!(self.trashed));
        map.insert("shared".into(), json!(self.shared));
        map.insert("size".into(), json!(self.size));
        map.insert("orient".into(), json!(self.orient));
        map.insert("created".into(), json!(self.created));
        map.insert("modified".into(), json!(self.modified));
        map.insert("bookmarks".into(), json!(self.bookmarks));
        map.insert("pages".into(), Value::Array(self.pages.iter().map(Page::to_value).collect()));
        Value::Object(map)
    }

    pub fn page_dimensions(&self, index: usize) -> [f32; 2] {
        self.pages.get(index).and_then(Page::pdf_size).unwrap_or_else(|| self.dimensions())
    }

    pub fn dimensions(&self) -> [f32; 2] {
        let mut dimensions = match self.size.as_str() {
            "Letter" => [816., 1056.],
            "A5" => [559., 794.],
            "Square" => [900., 900.],
            _ => [794., 1123.],
        };
        if self.orient == "landscape" {
            dimensions.swap(0, 1);
        }
        dimensions
    }

    pub fn cover_style(&self) -> CoverStyle {
        match self.extra.get("coverStyle").and_then(Value::as_str) {
            Some("solid") => CoverStyle::Solid,
            Some("framed") => CoverStyle::Framed,
            _ => CoverStyle::Classic,
        }
    }

    pub fn set_cover(&mut self, style: CoverStyle, color: Option<&str>) {
        self.extra.insert("coverStyle".into(), json!(style.key()));
        if let Some(color) = color {
            self.extra.insert("coverColor".into(), json!(color));
        }
    }

    pub fn pdf_asset(&self) -> Option<&str> {
        self.extra.get("pdfAsset").and_then(Value::as_str)
    }

    pub fn flag(&self, key: &str) -> bool {
        match key {
            "fav" => self.fav,
            "trashed" => self.trashed,
            "shared" => self.shared,
            other => self.extra.get(other).and_then(Value::as_bool).unwrap_or(false),
        }
    }

    pub fn item_count(&self) -> usize {
        self.pages.iter().map(|page| page.items.len()).sum()
    }

    fn validate(&self) -> Result<()> {
        if self.id.is_empty()
            || self.title.trim().is_empty()
            || self.pages.is_empty()
            || !matches!(self.kind.as_str(), "notebook" | "pdf")
            || self.pages.iter().any(|page| page.id.is_empty())
        {
            return invalid("invalid notebook metadata or page data");
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Library

#[derive(Clone, Debug, PartialEq)]
pub struct Library {
    pub docs: Vec<Document>,
    pub folders: Vec<Value>,
    pub decks: Vec<Value>,
    pub settings: Fields,
    pub tools: Fields,
    /// `presets`, `recordings`, `savedElements` and anything a newer version added.
    pub extra: Fields,
}

impl Library {
    pub fn empty() -> Self {
        Self {
            docs: vec![],
            folders: vec![],
            decks: vec![],
            settings: Fields::new(),
            tools: Fields::new(),
            extra: Fields::new(),
        }
    }

    /// Returns the library and how many damaged items were dropped while loading.
    pub fn from_value(value: Value) -> Result<(Self, usize)> {
        let Value::Object(mut map) = value else {
            return invalid("library is not an object");
        };
        let docs = match map.remove("docs") {
            Some(Value::Array(docs)) => docs,
            _ => return invalid("library has no document list"),
        };
        let mut dropped = 0;
        let mut typed = Vec::with_capacity(docs.len());
        for doc in docs {
            let (doc, d) = Document::from_value(doc)?;
            dropped += d;
            typed.push(doc);
        }
        let object = |value: Option<Value>| match value {
            Some(Value::Object(m)) => m,
            _ => Fields::new(),
        };
        let list = |value: Option<Value>| match value {
            Some(Value::Array(a)) => a,
            _ => vec![],
        };
        Ok((
            Self {
                docs: typed,
                folders: list(map.remove("folders")),
                decks: list(map.remove("decks")),
                settings: object(map.remove("settings")),
                tools: object(map.remove("tools")),
                extra: map,
            },
            dropped,
        ))
    }

    pub fn to_value(&self) -> Value {
        let mut map = self.extra.clone();
        map.insert("docs".into(), Value::Array(self.docs.iter().map(Document::to_value).collect()));
        map.insert("folders".into(), Value::Array(self.folders.clone()));
        map.insert("decks".into(), Value::Array(self.decks.clone()));
        map.insert("settings".into(), Value::Object(self.settings.clone()));
        map.insert("tools".into(), Value::Object(self.tools.clone()));
        Value::Object(map)
    }
}

impl Serialize for Document {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Document {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        Self::from_value(Value::deserialize(deserializer)?).map(|(doc, _)| doc).map_err(serde::de::Error::custom)
    }
}

/// Parses a legacy single-notebook export (`goodnotes-liquid-glass` v2) or a bare document.
pub fn parse_notebook(mut data: &Value) -> Result<Document> {
    if data.get("doc").is_some() {
        if data["format"] != "goodnotes-liquid-glass" || data["version"] != 2 {
            return invalid("unsupported notebook export format or version");
        }
        data = &data["doc"];
    }
    Document::from_value(data.clone()).map(|(doc, _)| doc)
}

/// The legacy v2 envelope around one document.
pub fn notebook_export(document: &Document) -> Value {
    json!({"format": "goodnotes-liquid-glass", "version": 2, "doc": document.to_value()})
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: &str = include_str!("../../../assets/seed.json");

    fn seed() -> Library {
        Library::from_value(serde_json::from_str(SEED).unwrap()).unwrap().0
    }

    #[test]
    fn seed_round_trips_numerically_with_no_degraded_items() {
        let original: Value = serde_json::from_str(SEED).unwrap();
        let (library, dropped) = Library::from_value(original.clone()).unwrap();
        assert_eq!(dropped, 0);
        let degraded: usize =
            library.docs.iter().flat_map(|d| &d.pages).flat_map(|p| &p.items).filter(|i| i.is_degraded()).count();
        assert_eq!(degraded, 0, "every stroke, shape and text item in the seed fits its typed shape");
        assert!(json_equivalent(&original, &library.to_value(), 1e-5));
    }

    #[test]
    fn typed_variants_cover_the_seed_item_kinds() {
        let library = seed();
        let kinds: std::collections::BTreeSet<&str> =
            library.docs.iter().flat_map(|d| &d.pages).flat_map(|p| &p.items).map(Item::kind).collect();
        assert!(kinds.contains("stroke") && kinds.contains("shape") && kinds.contains("text"));
        let strokes =
            library.docs.iter().flat_map(|d| &d.pages).flat_map(|p| &p.items).filter(|i| matches!(i, Item::Stroke(_))).count();
        assert_eq!(strokes, 7);
    }

    #[test]
    fn unknown_fields_survive_in_extra() {
        let item = json!({"id":"s1","type":"stroke","tool":"pen","color":"#000","size":2,"opacity":1,
            "pts":[[1,2,0.5],[3,4,0.6]],"style":{"nib":"round"},"futureField":[1,2,3]});
        let typed = Item::from_value(item.clone()).unwrap();
        let Item::Stroke(stroke) = &typed else { panic!("expected a typed stroke") };
        assert_eq!(stroke.extra["futureField"], json!([1, 2, 3]));
        assert_eq!(stroke.extra["style"], json!({"nib": "round"}));
        assert!(json_equivalent(&typed.to_value(), &item, 1e-6));
    }

    #[test]
    fn odd_items_stay_raw_and_lossless() {
        let odd_arity = json!({"id":"s2","type":"stroke","tool":"pen","color":"#000","size":2,"pts":[[1,2],[3,4]]});
        let typed = Item::from_value(odd_arity.clone()).unwrap();
        assert!(typed.is_degraded());
        assert_eq!(typed.to_value(), odd_arity);
        let table = json!({"id":"t1","type":"table","rows":2,"cols":2,"cells":[["a","b"],["c","d"]]});
        let typed = Item::from_value(table.clone()).unwrap();
        assert!(!typed.is_degraded() && !typed.is_typed());
        assert_eq!(typed.to_value(), table);
    }

    #[test]
    fn ink_coordinates_keep_their_short_decimal_form() {
        let item = json!({"id":"s","type":"stroke","tool":"pen","color":"#000","size":2,"opacity":1,"pts":[[69.2,71.8,0.43]]});
        let out = Item::from_value(item).unwrap().to_value();
        assert_eq!(out["pts"][0][0], json!(69.2));
        assert_eq!(out["pts"][0][1], json!(71.8));
        assert_eq!(out["pts"][0][2], json!(0.43));
    }

    #[test]
    fn unsound_items_are_dropped_and_counted() {
        let doc = json!({"id":"d","type":"notebook","title":"t","pages":[{"id":"p","template":"blank","color":"#fff","items":[
            {"id":"ok","type":"text","x":1,"y":2,"text":"hi"},
            {"id":"huge","type":"shape","kind":"line","x1":1e12,"y1":0,"x2":1,"y2":1},
            {"id":"flat","type":"image","asset":"a","x":0,"y":0,"w":0,"h":10},
            {"id":"bad","type":"stroke","pts":"nope"}
        ]}]});
        let (doc, dropped) = Document::from_value(doc).unwrap();
        assert_eq!(dropped, 3);
        assert_eq!(doc.pages[0].items.len(), 1);
    }

    #[test]
    fn invalid_documents_are_rejected() {
        for bad in [
            json!({"id":"","type":"notebook","title":"t","pages":[{"id":"p","items":[]}]}),
            json!({"id":"d","type":"notebook","title":"  ","pages":[{"id":"p","items":[]}]}),
            json!({"id":"d","type":"folder","title":"t","pages":[{"id":"p","items":[]}]}),
            json!({"id":"d","type":"notebook","title":"t","pages":[]}),
            json!({"id":"d","type":"notebook","title":"t","pages":[{"id":"p","items":[5]}]}),
        ] {
            assert!(Document::from_value(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn rich_and_legacy_text_keep_runs_and_crlf() {
        let items = vec![
            json!({"id":"rich","type":"text","x":3,"y":4,"text":"سَلَام 123 abc 👩‍💻","runs":[
                {"start":0,"end":6,"color":"#cc1100","size":36,"font":"sans"},
                {"start":6,"end":18,"color":"#2255aa","size":20,"font":"mono"}]}),
            json!({"id":"legacy","type":"text","text":"قديم\r\nnote","color":"#121212","size":24,"font":"sans"}),
        ];
        for item in items {
            let typed = Item::from_value(item.clone()).unwrap();
            assert!(typed.is_typed());
            assert!(json_equivalent(&typed.to_value(), &item, 0.), "{item}");
        }
    }

    #[test]
    fn notebook_export_round_trips_and_checks_version() {
        let library = seed();
        let export = notebook_export(&library.docs[0]);
        let back = parse_notebook(&export).unwrap();
        assert!(json_equivalent(&back.to_value(), &library.docs[0].to_value(), 0.));
        let mut future = export.clone();
        future["version"] = json!(3);
        assert!(parse_notebook(&future).is_err());
    }

    #[test]
    fn cover_appearance_is_kept_beside_the_legacy_cover() {
        let mut doc = Document::new("Cover".into(), None, "music".into(), "#fbf5e4".into());
        doc.extra.insert("cover".into(), json!("forest"));
        assert_eq!(doc.cover_style(), CoverStyle::Classic);
        doc.set_cover(CoverStyle::Framed, Some("#126b68"));
        let back = parse_notebook(&notebook_export(&doc)).unwrap();
        assert_eq!(back.cover_style(), CoverStyle::Framed);
        assert_eq!(back.extra["coverColor"], "#126b68");
        assert_eq!(back.extra["cover"], "forest");
        assert_eq!(back.pages[0].template, "music");
    }

    #[test]
    fn a_folder_that_is_json_null_is_preserved() {
        let value = json!({"id":"d","type":"notebook","title":"t","folder":null,"pages":[{"id":"p","items":[]}]});
        let (doc, _) = Document::from_value(value.clone()).unwrap();
        assert_eq!(doc.folder, None);
        assert_eq!(doc.to_value()["folder"], Value::Null);
    }

    #[test]
    fn page_dimensions_prefer_a_valid_pdf_size() {
        let mut doc = Document::new("d".into(), None, "blank".into(), "#fff".into());
        assert_eq!(doc.page_dimensions(0), [794., 1123.]);
        doc.pages[0].extra.insert("pdfSize".into(), json!([612., 792.]));
        assert_eq!(doc.page_dimensions(0), [612., 792.]);
        doc.pages[0].extra.insert("pdfSize".into(), json!([0., 792.]));
        assert_eq!(doc.page_dimensions(0), [794., 1123.]);
        doc.orient = "landscape".into();
        assert_eq!(doc.page_dimensions(0), [1123., 794.]);
    }
}
