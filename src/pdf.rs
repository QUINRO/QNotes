use crate::{
    images,
    model::{Document, Page, Result, id},
};
use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
};
use windows::{
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Storage::{
        StorageFile,
        Streams::{DataReader, DataWriter, InMemoryRandomAccessStream},
    },
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

pub(crate) struct Apartment;
impl Apartment {
    pub(crate) fn start() -> windows::core::Result<Self> {
        // SAFETY: initialization is thread-local and this guard balances it on the same worker.
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED)?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: construction only succeeds after successful initialization on this thread.
        unsafe {
            RoUninitialize();
        }
    }
}

fn open(path: &Path) -> Result<PdfDocument> {
    const MAX_PDF_BYTES: u64 = 256 * 1024 * 1024;
    if fs::metadata(path)?.len() > MAX_PDF_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "PDF exceeds the 256 MiB import limit",
        )
        .into());
    }
    // Reading straight from the file avoids a second copy of a big PDF in memory; the
    // in-memory stream stays as the fallback for paths the file API refuses.
    if let Ok(document) = open_from_file(path) {
        return Ok(document);
    }
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream.GetOutputStreamAt(0)?)?;
    let data = fs::read(path)?;
    writer.WriteBytes(&data)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    Ok(PdfDocument::LoadFromStreamAsync(&stream)?.join()?)
}

fn open_from_file(path: &Path) -> windows::core::Result<PdfDocument> {
    let absolute = std::path::absolute(path).map_err(|_| windows::core::Error::empty())?;
    let file =
        StorageFile::GetFileFromPathAsync(&windows::core::HSTRING::from(absolute.as_os_str()))?
            .join()?;
    PdfDocument::LoadFromFileAsync(&file)?.join()
}

fn asset_root(state: &Path) -> PathBuf {
    state.with_extension("assets")
}

pub(crate) fn asset_path(root: &Path, asset: &str) -> Option<PathBuf> {
    let uuid = asset.strip_prefix("pdf_")?.strip_suffix(".pdf")?;
    (uuid.len() == 32 && uuid.bytes().all(|b| b.is_ascii_hexdigit())).then(|| root.join(asset))
}

pub fn copy_recovery_assets(
    from: &Path,
    to: &Path,
    state: &crate::model::State,
) -> Result<Vec<String>> {
    let docs = &state.docs;
    let missing = crate::images::copy_assets(from, to, &crate::images::assets_of_state(state))?;
    let source = asset_root(from);
    let destination = asset_root(to);
    for asset in docs
        .iter()
        .filter_map(|doc| doc.extra.get("pdfAsset").and_then(Value::as_str))
    {
        let from = asset_path(&source, asset)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid PDF asset name"))?;
        let to = destination.join(asset);
        std::fs::create_dir_all(&destination)?;
        std::fs::copy(from, to)?;
    }
    Ok(missing)
}

fn import(source: &Path, root: &Path, folder: Option<&str>) -> Result<Document> {
    let _apartment = Apartment::start()?;
    let pdf = open(source)?;
    let count = pdf.PageCount()?;
    if !(1..=5000).contains(&count) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "PDF must have between 1 and 5000 pages",
        )
        .into());
    }
    let title = source
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut document = Document::new(title, folder, "blank".into(), "#ffffff".into());
    document.kind = "pdf".into();
    document.extra.insert("cover".into(), json!("graphite"));
    document.pages.clear();
    for index in 0..count {
        let source_page = pdf.GetPage(index)?;
        let size = source_page.Size()?;
        source_page.Close()?;
        if !size.Width.is_finite()
            || !size.Height.is_finite()
            || size.Width <= 0.
            || size.Height <= 0.
        {
            return Err(
                io::Error::new(io::ErrorKind::InvalidData, "invalid PDF page dimensions").into(),
            );
        }
        let mut page = Page::new("blank".into(), "#ffffff".into());
        page.extra.insert("pdfPage".into(), json!(index));
        page.extra
            .insert("pdfSize".into(), json!([size.Width, size.Height]));
        document.pages.push(page);
    }
    fs::create_dir_all(root)?;
    let filename = format!("{}.pdf", id("pdf"));
    let mut staging = tempfile::NamedTempFile::new_in(root)?;
    io::copy(&mut fs::File::open(source)?, staging.as_file_mut())?;
    staging.as_file().sync_all()?;
    let staged = staging.into_temp_path();
    fs::rename(&staged, root.join(&filename))?;
    document.extra.insert("pdfAsset".into(), json!(filename));
    Ok(document)
}

fn render(path: &Path, index: u32, width: u32) -> Result<ColorImage> {
    let _apartment = Apartment::start()?;
    let document = open(path)?;
    let page = document.GetPage(index)?;
    let size = page.Size()?;
    let max_width = (4096. * size.Width / size.Height).clamp(1., 4096.) as u32;
    let stream = InMemoryRandomAccessStream::new()?;
    let options = PdfPageRenderOptions::new()?;
    options.SetDestinationWidth(width.min(max_width))?;
    page.RenderWithOptionsToStreamAsync(&stream, &options)?
        .join()?;
    let size = u32::try_from(stream.Size()?)?;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    let operation = reader.LoadAsync(size)?;
    let result: windows_future::IAsyncOperation<u32> = windows::core::Interface::cast(&operation)?;
    let loaded = result.join()?;
    let mut bytes = vec![0; loaded as usize];
    reader.ReadBytes(&mut bytes)?;
    reader.DetachStream()?;
    page.Close()?;
    stream.Close()?;
    let image = image::load_from_memory(&bytes)?.into_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        image.as_raw(),
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Key {
    path: PathBuf,
    index: u32,
    width: u32,
}
type Loaded = std::result::Result<ColorImage, String>;

#[derive(Default)]
pub struct Pdf {
    importing: Option<Receiver<std::result::Result<Document, String>>>,
    pages: RenderCache,
    thumbnails: RenderCache,
}

/// Several pages render at once, so a page scrolled into view does not wait behind
/// one that is already off screen.
const MAX_PARALLEL: usize = 3;

#[derive(Default)]
struct RenderCache {
    /// Pages being drawn by separate worker processes, at most `MAX_PARALLEL`.
    rendering: Vec<(Key, Receiver<Loaded>)>,
    cached: VecDeque<(Key, std::result::Result<TextureHandle, String>)>,
    /// Pages that failed to render and when; they are tried again after a pause.
    failed: Vec<(Key, std::time::Instant, String)>,
}

impl Pdf {
    pub fn busy(&self) -> bool {
        self.importing.is_some()
    }

    pub fn start_import(
        &mut self,
        ctx: Context,
        source: PathBuf,
        state: &Path,
        folder: Option<String>,
    ) {
        let root = asset_root(state);
        self.importing = Some(worker(ctx, move || {
            import(&source, &root, folder.as_deref())
        }));
    }

    pub fn imported(&mut self) -> Option<std::result::Result<Document, String>> {
        let result = poll(self.importing.as_ref()?)?;
        self.importing = None;
        Some(result)
    }

    pub fn texture(
        &mut self,
        ctx: &Context,
        state: &Path,
        doc: &Document,
        page: &Page,
        pixel_width: f32,
    ) -> std::result::Result<Option<eframe::egui::TextureId>, String> {
        let width = (pixel_width.ceil() as u32)
            .clamp(512, 4096)
            .next_power_of_two();
        self.pages.texture(ctx, state, doc, page, width, 3)
    }

    pub fn thumbnail(
        &mut self,
        ctx: &Context,
        state: &Path,
        doc: &Document,
        page: &Page,
        pixel_width: f32,
    ) -> std::result::Result<Option<eframe::egui::TextureId>, String> {
        let width = (pixel_width.ceil() as u32)
            .clamp(128, 512)
            .next_power_of_two();
        self.thumbnails.texture(ctx, state, doc, page, width, 24)
    }
}

impl RenderCache {
    fn texture(
        &mut self,
        ctx: &Context,
        state: &Path,
        doc: &Document,
        page: &Page,
        width: u32,
        capacity: usize,
    ) -> std::result::Result<Option<eframe::egui::TextureId>, String> {
        let mut finished = Vec::new();
        self.rendering
            .retain(|(key, receiver)| match poll(receiver) {
                Some(result) => {
                    finished.push((key.clone(), result));
                    false
                }
                None => true,
            });
        for (key, result) in finished {
            let key = &key;
            let name = format!("pdf-{}-{}-{}", key.path.display(), key.index, key.width);
            match result {
                Ok(image) => {
                    let texture = ctx.load_texture(name, image, TextureOptions::LINEAR);
                    self.cached.push_back((key.clone(), Ok(texture)));
                    if self.cached.len() > capacity {
                        self.cached.pop_front();
                    }
                }
                // A failure is remembered for a few seconds only, never as a page.
                Err(message) => self
                    .failed
                    .push((key.clone(), std::time::Instant::now(), message)),
            }
        }
        let asset = doc
            .extra
            .get("pdfAsset")
            .and_then(Value::as_str)
            .ok_or("Invalid PDF asset reference")?;
        let path = asset_path(&asset_root(state), asset).ok_or("Invalid PDF asset filename")?;
        let Some(index) = page
            .extra
            .get("pdfPage")
            .and_then(Value::as_u64)
            .and_then(|index| u32::try_from(index).ok())
        else {
            return Ok(None);
        };
        let key = Key { path, index, width };
        self.failed
            .retain(|(_, at, _)| at.elapsed() < std::time::Duration::from_secs(4));
        if let Some((_, _, message)) = self.failed.iter().find(|(failed, _, _)| *failed == key) {
            return Err(message.clone());
        }
        if let Some(position) = self.cached.iter().position(|(cached, _)| *cached == key)
            && let Some(entry) = self.cached.remove(position)
        {
            let texture = entry.1.as_ref().map(|t| Some(t.id())).map_err(Clone::clone);
            self.cached.push_back(entry);
            return texture;
        }
        if self.rendering.len() < MAX_PARALLEL
            && !self.rendering.iter().any(|(busy, _)| *busy == key)
        {
            let source = key.clone();
            self.rendering.push((
                key.clone(),
                worker(ctx.clone(), move || {
                    render_isolated(&source.path, source.index, source.width)
                }),
            ));
        }
        Ok(self.cached.iter().rev().find_map(|(cached, result)| {
            (cached.path == key.path && cached.index == key.index)
                .then(|| result.as_ref().ok().map(TextureHandle::id))
                .flatten()
        }))
    }
}

pub(crate) fn worker<T: Send + 'static>(
    ctx: Context,
    f: impl FnOnce() -> Result<T> + Send + 'static,
) -> Receiver<std::result::Result<T, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f().map_err(|e| e.to_string()));
        ctx.request_repaint();
    });
    rx
}

pub(crate) fn poll<T>(
    receiver: &Receiver<std::result::Result<T, String>>,
) -> Option<std::result::Result<T, String>> {
    match receiver.try_recv() {
        Ok(value) => Some(value),
        Err(mpsc::TryRecvError::Empty) => None,
        Err(mpsc::TryRecvError::Disconnected) => {
            Some(Err("PDF worker stopped unexpectedly".into()))
        }
    }
}

/// A separate process owns the Windows PDF graphics runtime. This prevents
/// native renderer or driver failures from terminating the notebook editor.
fn render_isolated(path: &Path, index: u32, width: u32) -> Result<ColorImage> {
    render_with_worker(&std::env::current_exe()?, path, index, width)
}

pub fn capture_background(
    ctx: &Context,
    state: &Path,
    doc: &Document,
    page: &Page,
) -> std::result::Result<Option<Receiver<Loaded>>, String> {
    let (Some(asset), Some(page)) = (doc.extra.get("pdfAsset"), page.extra.get("pdfPage")) else {
        return Ok(None);
    };
    let path = asset
        .as_str()
        .and_then(|asset| asset_path(&asset_root(state), asset))
        .ok_or("Invalid PDF asset reference")?;
    let index = page
        .as_u64()
        .and_then(|index| u32::try_from(index).ok())
        .ok_or("Invalid PDF page number")?;
    Ok(Some(worker(ctx.clone(), move || {
        render_isolated(&path, index, 2048)
    })))
}

fn render_with_worker(
    executable: &Path,
    path: &Path,
    index: u32,
    width: u32,
) -> Result<ColorImage> {
    use std::os::windows::process::CommandExt;
    let dir = tempfile::tempdir()?;
    let output = dir.path().join("page.png");
    let mut child = std::process::Command::new(executable)
        .arg("--qnotes-render-pdf")
        .arg(path)
        .arg(index.to_string())
        .arg(width.to_string())
        .arg(&output)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()?;
    let started = std::time::Instant::now();
    let mut published_at = None;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if output.exists() && published_at.is_none() {
            published_at = Some(std::time::Instant::now());
        }
        if started.elapsed() > std::time::Duration::from_secs(45)
            || published_at.is_some_and(|time| time.elapsed() > std::time::Duration::from_secs(2))
        {
            child.kill()?;
            child.wait()?;
            if !output.exists() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Windows PDF renderer timed out",
                )
                .into());
            }
            eprintln!("PDF worker did not exit after publishing page {index}.");
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    // The worker publishes the file only after encoding and syncing all pixels.
    // A native fault during teardown can follow a successfully completed render.
    if let Some(status) = status
        && !status.success()
    {
        eprintln!("PDF worker exited with {status} for page {index}.");
        if status.code() != Some(0xc0000005_u32 as i32) || !output.exists() {
            return Err(
                io::Error::other(format!("Windows PDF renderer exited with {status}")).into(),
            );
        }
    }
    let pixels = image::open(&output)?.into_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied(
        [pixels.width() as usize, pixels.height() as usize],
        pixels.as_raw(),
    ))
}

pub fn worker_main(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<()> {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
    };
    // SAFETY: this is the renderer subprocess, which must report failures without a modal system dialog.
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    }
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid PDF worker arguments");
    let source = args.next().map(PathBuf::from).ok_or_else(invalid)?;
    let index = args
        .next()
        .and_then(|s| s.to_str()?.parse::<u32>().ok())
        .ok_or_else(invalid)?;
    let width = args
        .next()
        .and_then(|s| s.to_str()?.parse::<u32>().ok())
        .filter(|w| (1..=4096).contains(w))
        .ok_or_else(invalid)?;
    let output = args.next().map(PathBuf::from).ok_or_else(invalid)?;
    let parent = output.parent().ok_or_else(invalid)?;
    let image = render(&source, index, width)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    let rgba = image
        .pixels
        .iter()
        .flat_map(|p| p.to_array())
        .collect::<Vec<_>>();
    use image::ImageEncoder as _;
    image::codecs::png::PngEncoder::new(staged.as_file_mut()).write_image(
        &rgba,
        image.width() as u32,
        image.height() as u32,
        image::ExtendedColorType::Rgba8,
    )?;
    staged.as_file().sync_all()?;
    let staged = staged.into_temp_path();
    fs::rename(&staged, output)?;
    Ok(())
}

const MAX_BUNDLE_BYTES: u64 = 384 * 1024 * 1024;
pub(crate) const MAX_PDF_BYTES: u64 = 256 * 1024 * 1024;

pub(crate) fn read_asset(state: &Path, asset: &str) -> io::Result<Vec<u8>> {
    let source = asset_path(&asset_root(state), asset).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid PDF asset name {asset}"),
        )
    })?;
    images::read_bounded(&source, MAX_PDF_BYTES)
}

pub(crate) fn validate_asset(document: &Document, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let mut staged = tempfile::Builder::new().suffix(".pdf").tempfile()?;
    staged.write_all(bytes)?;
    let count = std::thread::scope(|scope| -> Result<u64> {
        std::thread::Builder::new()
            .spawn_scoped(scope, || -> Result<u64> {
                let _apartment = Apartment::start()?;
                Ok(u64::from(open(staged.path())?.PageCount()?))
            })?
            .join()
            .map_err(|_| io::Error::other("PDF validation worker stopped"))?
    })?;
    for page in &document.pages {
        if let Some(index) = page.extra.get("pdfPage")
            && !index.as_u64().is_some_and(|index| index < count)
        {
            return Err(io::Error::other(format!(
                "page {} refers to invalid bundled PDF page {index}",
                page.id
            ))
            .into());
        }
    }
    Ok(())
}

pub fn save_portable_notebook(destination: &Path, state: &Path, document: &Document) -> Result<()> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    // Pictures are files in the library; a portable notebook carries them inside.
    let mut inlined = document.clone();
    let missing = crate::images::inline_document(&mut inlined, state);
    if !missing.is_empty() {
        return Err(io::Error::other(format!(
            "export stopped: {} picture file(s) are missing ({})",
            missing.len(),
            missing.join(", ")
        ))
        .into());
    }
    let document = &inlined;
    let Some(asset) = document.extra.get("pdfAsset").and_then(Value::as_str) else {
        return crate::model::save_notebook(destination, document);
    };
    let bytes = read_asset(state, asset)?;
    crate::model::save_json(
        destination,
        &json!({
            "format":"goodnotes-liquid-glass","version":2,"doc":document,"pdfBase64":STANDARD.encode(bytes)
        }),
    )
}

pub fn load_portable_notebook(source: &Path, state: &Path) -> Result<Document> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let file = fs::File::open(source)?;
    if file.metadata()?.len() > MAX_BUNDLE_BYTES {
        return Err(io::Error::other("notebook exceeds the bundle size limit").into());
    }
    let value: Value = serde_json::from_reader(io::BufReader::new(io::Read::take(
        file,
        MAX_BUNDLE_BYTES + 1,
    )))?;
    let mut document = crate::model::parse_notebook(&value)?;
    let mut assets = Vec::new();
    if let Some(asset) = document.extra.get("pdfAsset").and_then(Value::as_str) {
        let asset_file = asset_path(&asset_root(source), asset)
            .ok_or_else(|| io::Error::other(format!("invalid PDF asset name {asset}")))?;
        let bytes = if let Some(encoded) = value.get("pdfBase64").and_then(Value::as_str) {
            if encoded.len() as u64 > MAX_PDF_BYTES.div_ceil(3) * 4 {
                return Err(io::Error::other("PDF exceeds the bundle size limit").into());
            }
            let bytes = STANDARD.decode(encoded)?;
            if bytes.len() as u64 > MAX_PDF_BYTES {
                return Err(io::Error::other("PDF exceeds the bundle size limit").into());
            }
            bytes
        } else {
            match images::read_bounded(&asset_file, MAX_PDF_BYTES) {
                Err(err) if err.kind() == io::ErrorKind::NotFound && source != state => {
                    read_asset(state, asset).map_err(|fallback| {
                        if fallback.kind() == io::ErrorKind::NotFound {
                            err
                        } else {
                            fallback
                        }
                    })?
                }
                result => result?,
            }
        };
        validate_asset(&document, &bytes)?;
        let name = format!("{}.pdf", id("pdf"));
        assets.push((asset_root(state).join(&name), bytes));
        document.extra.insert("pdfAsset".into(), json!(name));
    }
    for page in &mut document.pages {
        for item in &mut page.items {
            if item["type"] != "image" || (item.get("asset").is_none() && item.get("src").is_none())
            {
                continue;
            }
            let bytes = match images::portable_bytes(item, source) {
                Err(err) if err.kind() == io::ErrorKind::NotFound && source != state => {
                    images::portable_bytes(item, state).map_err(|fallback| {
                        if fallback.kind() == io::ErrorKind::NotFound {
                            err
                        } else {
                            fallback
                        }
                    })?
                }
                result => result?,
            };
            let name = images::name_for(&bytes)?;
            assets.push((images::root_for(state).join(&name), bytes));
            item["asset"] = json!(name);
            if let Some(fields) = item.as_object_mut() {
                fields.remove("src");
            }
        }
    }
    let mut transaction = images::ImportAssets::default();
    for (path, bytes) in assets {
        transaction.install(&path, &bytes)?;
    }
    transaction.commit();
    Ok(document)
}

#[cfg(test)]
#[path = "pdf_tests.rs"]
mod tests;
