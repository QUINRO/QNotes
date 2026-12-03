//! Importer for the legacy `state.json` + `state.assets/` library.
//!
//! The source is only read. Pictures and PDFs are copied into the content-addressed store (SHA-256) and the
//! references in items are rewritten to the new names; the old FNV names stay resolvable through
//! `legacy_asset_alias`. After the import the library is read back from the database and compared with what
//! was imported, so a bad blob or a lost field is reported instead of discovered later.

use crate::{
    Result, Store,
    assets::{legacy_extension, parse_asset_name, sha256_hex},
    error::Error,
};
use qn_core::model::{Item, Library, json_equivalent};
use serde_json::Value;
use std::{
    collections::HashMap,
    fmt, fs,
    path::{Path, PathBuf},
    time::Instant,
};

const MAX_IMAGE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PDF_BYTES: u64 = 1024 * 1024 * 1024;
/// Ink is stored at 1/64 px, so verification allows half of that plus float noise.
pub const COORDINATE_TOLERANCE: f64 = 0.01;

#[derive(Debug, Default)]
pub struct ImportReport {
    pub docs: usize,
    pub pages: usize,
    pub items: usize,
    pub strokes: usize,
    pub points: usize,
    /// Items dropped for being malformed (`item_is_sound`), as the legacy loader did.
    pub dropped: usize,
    /// Typed item kinds that fell back to `Raw`.
    pub degraded: usize,
    pub assets_copied: usize,
    pub assets_missing: Vec<String>,
    pub assets_rejected: Vec<String>,
    pub mismatches: Vec<String>,
    pub millis: u128,
}

impl ImportReport {
    pub fn is_clean(&self) -> bool {
        self.mismatches.is_empty() && self.assets_missing.is_empty() && self.assets_rejected.is_empty() && self.degraded == 0
    }
}

impl fmt::Display for ImportReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "documents {}  pages {}  items {}  strokes {}  points {}", self.docs, self.pages, self.items, self.strokes, self.points)?;
        writeln!(f, "dropped as malformed {}  degraded to raw {}", self.dropped, self.degraded)?;
        writeln!(
            f,
            "assets copied {}  missing {}  rejected {}",
            self.assets_copied,
            self.assets_missing.len(),
            self.assets_rejected.len()
        )?;
        for name in &self.assets_missing {
            writeln!(f, "  missing asset {name}")?;
        }
        for name in &self.assets_rejected {
            writeln!(f, "  rejected asset {name}")?;
        }
        writeln!(f, "verification mismatches {}", self.mismatches.len())?;
        for m in self.mismatches.iter().take(20) {
            writeln!(f, "  {m}")?;
        }
        write!(f, "{} ms", self.millis)
    }
}

/// `img_<16 hex>.<png|jpg|gif|webp|bmp>`
fn legacy_image_name_ok(name: &str) -> bool {
    let Some((hash, ext)) = name.strip_prefix("img_").and_then(|r| r.split_once('.')) else { return false };
    hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && matches!(ext, "png" | "jpg" | "gif" | "webp" | "bmp")
}

/// `pdf_<32 hex>.pdf`
fn legacy_pdf_name_ok(name: &str) -> bool {
    name.strip_prefix("pdf_").and_then(|r| r.strip_suffix(".pdf")).is_some_and(|u| u.len() == 32 && u.bytes().all(|b| b.is_ascii_hexdigit()))
}

struct Mover<'a> {
    store: &'a mut Store,
    root: PathBuf,
    done: HashMap<String, Option<String>>,
    report: &'a mut ImportReport,
}

impl Mover<'_> {
    /// New asset name for a legacy one, copying the file on first use.
    fn resolve(&mut self, legacy: &str, pdf: bool) -> Result<Option<String>> {
        if let Some(known) = self.done.get(legacy) {
            return Ok(known.clone());
        }
        let ok = if pdf { legacy_pdf_name_ok(legacy) } else { legacy_image_name_ok(legacy) };
        let new = if !ok {
            self.report.assets_rejected.push(legacy.to_owned());
            None
        } else {
            let path = self.root.join(legacy);
            let limit = if pdf { MAX_PDF_BYTES } else { MAX_IMAGE_BYTES };
            match fs::metadata(&path) {
                Ok(meta) if meta.is_file() && meta.len() <= limit => {
                    let bytes = fs::read(&path)?;
                    let ext = legacy_extension(legacy).ok_or_else(|| Error::Corrupt(format!("asset {legacy} has no usable extension")))?;
                    let name = self.store.put_asset(&bytes, if pdf { "pdf" } else { "image" }, ext)?;
                    self.store.add_alias(legacy, &name)?;
                    self.report.assets_copied += 1;
                    Some(name)
                }
                Ok(_) => {
                    self.report.assets_rejected.push(legacy.to_owned());
                    None
                }
                Err(_) => {
                    self.report.assets_missing.push(legacy.to_owned());
                    None
                }
            }
        };
        self.done.insert(legacy.to_owned(), new.clone());
        Ok(new)
    }

    fn rewrite_items(&mut self, items: &mut [Item]) -> Result<()> {
        for item in items {
            if let Item::Image(image) = item {
                if let Some(new) = self.resolve(&image.asset.clone(), false)? {
                    image.asset = new;
                }
            }
        }
        Ok(())
    }

    /// Saved elements keep raw JSON items.
    fn rewrite_json(&mut self, value: &mut Value) -> Result<()> {
        match value {
            Value::Object(map) => {
                if map.get("type").and_then(Value::as_str) == Some("image") {
                    if let Some(name) = map.get("asset").and_then(Value::as_str).map(str::to_owned) {
                        if let Some(new) = self.resolve(&name, false)? {
                            map.insert("asset".into(), Value::String(new));
                        }
                    }
                }
                for v in map.values_mut() {
                    self.rewrite_json(v)?;
                }
            }
            Value::Array(list) => {
                for v in list {
                    self.rewrite_json(v)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Parses a legacy state file into a library without touching any store.
pub fn read_legacy_state(state: &Path) -> Result<(Library, usize)> {
    let value: Value = serde_json::from_reader(std::io::BufReader::new(fs::File::open(state)?))?;
    Ok(Library::from_value(value)?)
}

/// Imports `state` (and its `*.assets` folder) into `store`, then verifies the result. The source is not changed.
pub fn import_legacy(state: &Path, store: &mut Store) -> Result<ImportReport> {
    let started = Instant::now();
    let (mut library, dropped) = read_legacy_state(state)?;
    let mut report = ImportReport { dropped, ..ImportReport::default() };
    let root = state.with_extension("assets");
    {
        let mut mover = Mover { store, root, done: HashMap::new(), report: &mut report };
        for doc in &mut library.docs {
            for page in &mut doc.pages {
                mover.rewrite_items(&mut page.items)?;
            }
            if let Some(name) = doc.pdf_asset().map(str::to_owned) {
                if let Some(new) = mover.resolve(&name, true)? {
                    doc.extra.insert("pdfAsset".into(), Value::String(new));
                }
            }
        }
        if let Some(saved) = library.extra.get_mut("savedElements") {
            mover.rewrite_json(saved)?;
        }
    }
    store.save_library(&library)?;
    for doc in &library.docs {
        report.docs += 1;
        report.pages += doc.pages.len();
        for item in doc.pages.iter().flat_map(|p| &p.items) {
            report.items += 1;
            report.degraded += usize::from(item.is_degraded());
            if let Item::Stroke(s) = item {
                report.strokes += 1;
                report.points += s.pts.len();
            }
        }
    }
    report.mismatches = verify_library(&library, store)?;
    report.millis = started.elapsed().as_millis();
    Ok(report)
}

/// Reads the library back and compares it with `expected`. Also checks that every picture and PDF reference
/// resolves to a file whose bytes hash to the name.
pub fn verify_library(expected: &Library, store: &Store) -> Result<Vec<String>> {
    let loaded = store.load_library()?;
    let mut out = Vec::new();
    if loaded.docs.len() != expected.docs.len() {
        out.push(format!("document count {} != {}", loaded.docs.len(), expected.docs.len()));
    }
    for (want, got) in expected.docs.iter().zip(&loaded.docs) {
        if want.id != got.id {
            out.push(format!("document order: {} != {}", got.id, want.id));
            continue;
        }
        if want.pages.len() != got.pages.len() {
            out.push(format!("{}: page count {} != {}", want.id, got.pages.len(), want.pages.len()));
            continue;
        }
        for (wp, gp) in want.pages.iter().zip(&got.pages) {
            if wp.items.len() != gp.items.len() {
                out.push(format!("{}/{}: item count {} != {}", want.id, wp.id, gp.items.len(), wp.items.len()));
            } else if !json_equivalent(&wp.to_value(), &gp.to_value(), COORDINATE_TOLERANCE) {
                let which = wp.items.iter().zip(&gp.items).find(|(a, b)| !json_equivalent(&a.to_value(), &b.to_value(), COORDINATE_TOLERANCE));
                out.push(format!("{}/{}: content differs ({})", want.id, wp.id, which.map_or("page fields".into(), |(a, _)| format!("item {:?}", a.id()))));
            }
        }
        let mut rest = want.to_value();
        let mut rest_got = got.to_value();
        for v in [&mut rest, &mut rest_got] {
            v.as_object_mut().map(|m| m.remove("pages"));
        }
        if !json_equivalent(&rest, &rest_got, 0.) {
            out.push(format!("{}: document fields differ", want.id));
        }
    }
    for (name, a, b) in [("folders", Value::Array(expected.folders.clone()), Value::Array(loaded.folders.clone())), ("decks", Value::Array(expected.decks.clone()), Value::Array(loaded.decks.clone())), ("settings", Value::Object(expected.settings.clone()), Value::Object(loaded.settings.clone())), ("tools", Value::Object(expected.tools.clone()), Value::Object(loaded.tools.clone())), ("extra", Value::Object(expected.extra.clone()), Value::Object(loaded.extra.clone()))] {
        if !json_equivalent(&a, &b, 0.) {
            out.push(format!("library {name} differ"));
        }
    }
    // asset references
    let mut names: Vec<String> = Vec::new();
    for doc in &loaded.docs {
        names.extend(doc.pdf_asset().map(str::to_owned));
        for item in doc.pages.iter().flat_map(|p| &p.items) {
            if let Item::Image(i) = item {
                names.push(i.asset.clone());
            }
        }
    }
    for name in names {
        let Some((hash, _)) = parse_asset_name(&name) else { continue }; // unresolved legacy names are reported as missing
        match store.read_asset(&name) {
            Ok(bytes) if sha256_hex(&bytes) == hash => {}
            Ok(_) => out.push(format!("asset {name}: bytes do not match the hash")),
            Err(e) => out.push(format!("asset {name}: {e}")),
        }
    }
    Ok(out)
}
