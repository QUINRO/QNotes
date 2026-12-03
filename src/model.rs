use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    error::Error,
    fs,
    io::{self, BufReader, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
type Fields = Map<String, Value>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub id: String,
    pub template: String,
    pub color: String,
    pub items: Vec<Value>,
    #[serde(flatten)]
    pub extra: Fields,
}

impl Page {
    pub fn new(template: String, color: String) -> Self {
        Self {
            id: id("p"),
            template,
            color,
            items: vec![],
            extra: Fields::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    pub pages: Vec<Page>,
    #[serde(flatten)]
    pub extra: Fields,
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

impl Document {
    pub fn new(title: String, folder: Option<&str>, template: String, color: String) -> Self {
        let timestamp = now();
        let fields = json!({"cover":"ocean","folder":folder,"tags":[],"fav":false,"trashed":false,
            "shared":false,"size":"A4","orient":"portrait","created":timestamp,"modified":timestamp,"bookmarks":[]});
        Self {
            id: id("d"),
            kind: "notebook".into(),
            title,
            pages: vec![Page::new(template, color)],
            extra: fields.as_object().cloned().unwrap_or_default(),
        }
    }

    pub fn page_dimensions(&self, index: usize) -> [f32; 2] {
        self.pages
            .get(index)
            .and_then(|page| page.extra.get("pdfSize"))
            .and_then(|value| serde_json::from_value::<[f32; 2]>(value.clone()).ok())
            .filter(|size| size.iter().all(|value| (1.0..=50_000.).contains(value)))
            .unwrap_or_else(|| self.dimensions())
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

    pub fn dimensions(&self) -> [f32; 2] {
        let mut dimensions = match self.extra.get("size").and_then(Value::as_str) {
            Some("Letter") => [816., 1056.],
            Some("A5") => [559., 794.],
            Some("Square") => [900., 900.],
            _ => [794., 1123.],
        };
        if self.extra.get("orient").and_then(Value::as_str) == Some("landscape") {
            dimensions.swap(0, 1);
        }
        dimensions
    }

    pub fn flag(&self, key: &str) -> bool {
        self.extra
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// Drops page items whose numbers or point lists are malformed (hand-edited or
    /// damaged files), so one bad item cannot break drawing or cost endless work.
    /// Returns how many were dropped.
    pub fn repair(&mut self) -> usize {
        let mut dropped = 0;
        for page in &mut self.pages {
            let before = page.items.len();
            page.items.retain(item_is_sound);
            dropped += before - page.items.len();
        }
        dropped
    }

    fn validate(&self) -> Result<()> {
        if self.id.is_empty()
            || self.title.trim().is_empty()
            || self.pages.is_empty()
            || !matches!(self.kind.as_str(), "notebook" | "pdf")
            || self
                .pages
                .iter()
                .any(|page| page.id.is_empty() || page.items.iter().any(|item| !item.is_object()))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid notebook metadata or page data",
            )
            .into());
        }
        Ok(())
    }
}

const MAX_COORDINATE: f64 = 1.0e7;
const MAX_POINTS: usize = 2_000_000;

fn number_is_sound(value: &Value) -> bool {
    value
        .as_f64()
        .is_some_and(|n| n.is_finite() && n.abs() <= MAX_COORDINATE)
}

/// A coordinate-like field is either absent or a finite, sane number.
fn field_is_sound(item: &Value, key: &str) -> bool {
    match item.get(key) {
        None | Some(Value::Null) => true,
        Some(value) => number_is_sound(value),
    }
}

fn item_is_sound(item: &Value) -> bool {
    if !["x", "y", "w", "h"]
        .iter()
        .all(|key| field_is_sound(item, key))
    {
        return false;
    }
    if item["type"] == "image"
        && ["w", "h"]
            .iter()
            .any(|key| item[*key].as_f64().is_some_and(|n| n <= 0.))
    {
        return false;
    }
    match item.get("pts") {
        None | Some(Value::Null) => true,
        Some(Value::Array(points)) => {
            points.len() <= MAX_POINTS
                && points.iter().all(|point| {
                    point
                        .as_array()
                        .is_some_and(|p| p.len() >= 2 && p.iter().all(number_is_sound))
                })
        }
        Some(_) => false,
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub docs: Vec<Document>,
    #[serde(
        default,
        rename = "savedElements",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub saved_elements: Vec<SavedElement>,
    #[serde(default)]
    pub folders: Vec<Value>,
    #[serde(default)]
    pub decks: Vec<Value>,
    #[serde(default)]
    pub settings: Fields,
    #[serde(default)]
    pub tools: Fields,
    #[serde(flatten)]
    pub extra: Fields,
    /// Damaged items dropped while loading; never written to the file.
    #[serde(skip)]
    pub dropped: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedElement {
    pub id: String,
    pub name: String,
    pub items: Vec<Value>,
}

impl State {
    pub fn seed() -> Result<Self> {
        Ok(serde_json::from_str(include_str!("../assets/seed.json"))?)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let mut state: Self = serde_json::from_reader(BufReader::new(fs::File::open(path)?))?;
        for doc in &mut state.docs {
            doc.validate()?;
            state.dropped += doc.repair();
        }
        let defaults = Self::seed()?;
        for (key, value) in defaults.settings {
            state.settings.entry(key).or_insert(value);
        }
        for (key, value) in defaults.tools {
            state.tools.entry(key).or_insert(value);
        }
        Ok(state)
    }
}

#[cfg(test)]
pub fn load_notebook(path: &Path) -> Result<Document> {
    let data = serde_json::from_reader(BufReader::new(fs::File::open(path)?))?;
    parse_notebook(&data)
}

pub fn parse_notebook(mut data: &Value) -> Result<Document> {
    if data.get("doc").is_some() {
        if data["format"] != "goodnotes-liquid-glass" || data["version"] != 2 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported notebook export format or version",
            )
            .into());
        }
        data = &data["doc"];
    }
    let document = Document::deserialize(data)?;
    document.validate()?;
    Ok(document)
}

pub fn save_notebook(path: &Path, document: &Document) -> Result<()> {
    #[derive(Serialize)]
    struct Export<'a> {
        format: &'static str,
        version: u8,
        doc: &'a Document,
    }
    save_json(
        path,
        &Export {
            format: "goodnotes-liquid-glass",
            version: 2,
            doc: document,
        },
    )
}

pub fn save_json(path: &Path, data: &impl Serialize) -> Result<()> {
    write_atomically(path, &serde_json::to_vec(data)?)
}

/// Writes through a temporary file and renames it, so a crash never leaves half a
/// file. One write call instead of thousands of tiny ones (about 250 ms saved).
pub fn write_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.flush()?;
    file.as_file().sync_all()?;
    let staged = file.into_temp_path();
    fs::rename(&staged, path)?;
    Ok(())
}

pub fn library_path(path: &Path) -> io::Result<PathBuf> {
    match fs::canonicalize(path) {
        Ok(path) => Ok(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let name = path.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "the library needs a file name")
            })?;
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            fs::create_dir_all(parent)?;
            Ok(fs::canonicalize(parent)?.join(name))
        }
        Err(err) => Err(err),
    }
}

pub fn lock_library(path: &Path) -> io::Result<fs::File> {
    // The state file is replaced on save, so keep the lock on the asset namespace instead.
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("assets.lock"))?;
    lock.try_lock().map_err(|err| match err {
        fs::TryLockError::WouldBlock => io::Error::new(
            io::ErrorKind::WouldBlock,
            "the library is open for writing in another QNotes window",
        ),
        fs::TryLockError::Error(err) => err,
    })?;
    Ok(lock)
}

pub fn preserve_damaged(path: &Path) -> io::Result<PathBuf> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing library directory"))?;
    let prefix = format!(
        "{}-damaged-",
        path.file_stem().unwrap_or_default().to_string_lossy()
    );
    let mut copy = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(".json")
        .tempfile_in(parent)?;
    io::copy(&mut fs::File::open(path)?, &mut copy)?;
    copy.as_file().sync_all()?;
    let (_, kept) = copy.keep().map_err(|err| err.error)?;
    Ok(kept)
}

struct SaveJob {
    path: PathBuf,
    bytes: Vec<u8>,
    generation: u64,
}

pub struct SaveCompletion {
    pub generation: u64,
    pub result: std::result::Result<(), String>,
}

/// Writes saves on a background thread, so the disk never stalls the interface.
/// The state is turned into bytes on the caller's side; only the write is deferred.
/// Saves that pile up are merged: only the newest one for a file reaches the disk.
pub struct Saver {
    sender: Option<std::sync::mpsc::Sender<SaveJob>>,
    completions: std::sync::mpsc::Receiver<SaveCompletion>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Saver {
    pub fn new(ctx: &eframe::egui::Context) -> Self {
        Self::with_writer(ctx, write_atomically)
    }

    pub(crate) fn with_writer(
        ctx: &eframe::egui::Context,
        mut write: impl FnMut(&Path, &[u8]) -> Result<()> + Send + 'static,
    ) -> Self {
        let (sender, receiver) = std::sync::mpsc::channel::<SaveJob>();
        let (report, completions) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        let worker = std::thread::spawn(move || {
            let mut publish = |job: SaveJob| {
                let result = write(&job.path, &job.bytes).map_err(|err| err.to_string());
                let _ = report.send(SaveCompletion {
                    generation: job.generation,
                    result,
                });
                ctx.request_repaint();
            };
            while let Ok(mut job) = receiver.recv() {
                while let Ok(next) = receiver.try_recv() {
                    if job.path != next.path {
                        publish(job);
                    }
                    job = next;
                }
                publish(job);
            }
        });
        Self {
            sender: Some(sender),
            completions,
            worker: Some(worker),
        }
    }

    pub fn write(&self, path: &Path, bytes: Vec<u8>, generation: u64) -> io::Result<()> {
        self.sender
            .as_ref()
            .ok_or_else(|| io::Error::other("the save thread stopped"))?
            .send(SaveJob {
                path: path.to_path_buf(),
                bytes,
                generation,
            })
            .map_err(|_| io::Error::other("the save thread stopped"))
    }

    pub fn poll(&self) -> std::result::Result<SaveCompletion, std::sync::mpsc::TryRecvError> {
        self.completions.try_recv()
    }

    #[cfg(test)]
    pub fn receive(
        &self,
    ) -> std::result::Result<SaveCompletion, std::sync::mpsc::RecvTimeoutError> {
        self.completions
            .recv_timeout(std::time::Duration::from_secs(10))
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub fn id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::new_v4().simple())
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as u64)
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
