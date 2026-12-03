//! Pictures live as files next to the state file instead of Base64 text inside it.
//!
//! The notebook stays small, saving and undo no longer copy megabytes of text, and
//! the same picture used twice is stored once (the file name is its content hash).
//! Old notebooks keep working: a `src` data URI is still read, and it is moved to a
//! file the first time the library is opened.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub fn root_for(state: &Path) -> PathBuf {
    state.with_extension("assets")
}

pub(crate) const MAX_IMAGE_BYTES: u64 = 128 * 1024 * 1024;

pub(crate) fn name_is_safe(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("img_") else {
        return false;
    };
    let Some((hash, extension)) = rest.split_once('.') else {
        return false;
    };
    hash.len() == 16
        && hash.bytes().all(|b| b.is_ascii_hexdigit())
        && matches!(extension, "png" | "jpg" | "gif" | "webp" | "bmp")
}

/// A stable 64-bit fingerprint (FNV-1a) of the picture bytes.
fn fingerprint(bytes: &[u8]) -> u64 {
    use std::hash::Hasher;
    let mut hash = fnv::FnvHasher::default();
    hash.write(bytes);
    hash.finish() ^ (bytes.len() as u64).rotate_left(17)
}

fn extension_of(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::Png => Some("png"),
        image::ImageFormat::Jpeg => Some("jpg"),
        image::ImageFormat::Gif => Some("gif"),
        image::ImageFormat::WebP => Some("webp"),
        image::ImageFormat::Bmp => Some("bmp"),
        _ => None,
    }
}

pub(crate) fn name_for(bytes: &[u8]) -> io::Result<String> {
    let extension = extension_of(bytes)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unsupported picture format"))?;
    Ok(format!("img_{:016x}.{extension}", fingerprint(bytes)))
}

pub(crate) fn read_bounded(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let read = || -> io::Result<Vec<u8>> {
        let file = fs::File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid asset size or type",
            ));
        }
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "asset exceeds its size limit",
            ));
        }
        Ok(bytes)
    };
    read().map_err(|err| io::Error::new(err.kind(), format!("{}: {err}", path.display())))
}

pub(crate) fn install_asset(path: &Path, bytes: &[u8]) -> io::Result<()> {
    install_asset_tracked(path, bytes).map(|_| ())
}

fn install_asset_tracked(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    let write = || -> io::Result<bool> {
        let root = path
            .parent()
            .ok_or_else(|| io::Error::other("missing asset directory"))?;
        fs::create_dir_all(root)?;
        if !path.exists() {
            let mut staged = tempfile::NamedTempFile::new_in(root)?;
            staged.write_all(bytes)?;
            staged.as_file().sync_all()?;
            match staged.persist_noclobber(path) {
                Ok(_) => return Ok(true),
                Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(err.error),
            }
        }
        let mut existing = fs::File::open(path)?;
        if existing.metadata()?.len() == bytes.len() as u64 {
            let mut buffer = [0; 8192];
            for chunk in bytes.chunks(buffer.len()) {
                existing.read_exact(&mut buffer[..chunk.len()])?;
                if chunk != &buffer[..chunk.len()] {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "different asset already exists",
                    ));
                }
            }
            return Ok(false);
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "different asset already exists",
        ))
    };
    write().map_err(|err| io::Error::new(err.kind(), format!("{}: {err}", path.display())))
}

#[derive(Default)]
pub(crate) struct ImportAssets {
    created: Vec<std::path::PathBuf>,
}

impl ImportAssets {
    pub(crate) fn install(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        if install_asset_tracked(path, bytes)? {
            self.created.push(path.to_owned());
        }
        Ok(())
    }

    pub(crate) fn commit(mut self) {
        self.created.clear();
    }
}

impl Drop for ImportAssets {
    fn drop(&mut self) {
        for path in self.created.iter().rev() {
            if let Err(err) = fs::remove_file(path) {
                eprintln!(
                    "Could not roll back imported asset {}: {err}",
                    path.display()
                );
            }
        }
    }
}

/// Saves the picture and returns the asset name to put in the item.
pub fn store(state: &Path, bytes: &[u8]) -> io::Result<String> {
    let name = name_for(bytes)?;
    install_asset(&root_for(state).join(&name), bytes)?;
    Ok(name)
}

pub(crate) fn portable_bytes(item: &Value, state: &Path) -> io::Result<Vec<u8>> {
    if let Some(asset) = item.get("asset") {
        let name = asset
            .as_str()
            .filter(|name| name_is_safe(name))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid image asset name {asset}"),
                )
            })?;
        return read_bounded(&root_for(state).join(name), MAX_IMAGE_BYTES);
    }
    let (header, data) = item["src"]
        .as_str()
        .and_then(|src| src.split_once(','))
        .filter(|(header, _)| header.starts_with("data:image/") && header.ends_with(";base64"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid inline image"))?;
    if data.len() as u64 > MAX_IMAGE_BYTES.div_ceil(3) * 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "inline image exceeds its size limit",
        ));
    }
    let bytes = STANDARD.decode(data).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid {header} image: {err}"),
        )
    })?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "inline image exceeds its size limit",
        ));
    }
    Ok(bytes)
}

/// The picture bytes of an image item, from its file or from an old data URI.
pub fn bytes_of(state: &Path, item: &Value) -> Option<Vec<u8>> {
    if let Some(name) = item["asset"].as_str() {
        if !name_is_safe(name) {
            return None;
        }
        return read_bounded(&root_for(state).join(name), MAX_IMAGE_BYTES).ok();
    }
    let (header, data) = item["src"].as_str()?.split_once(',')?;
    if !header.starts_with("data:image/")
        || !header.ends_with(";base64")
        || data.len() as u64 > MAX_IMAGE_BYTES.div_ceil(3) * 4
    {
        return None;
    }
    STANDARD
        .decode(data)
        .ok()
        .filter(|bytes| bytes.len() as u64 <= MAX_IMAGE_BYTES)
}

/// A new image item for the picture bytes, placed at the page corner.
pub fn new_item(state: &Path, bytes: &[u8], width: f32, height: f32) -> io::Result<Value> {
    let asset = store(state, bytes)?;
    Ok(
        json!({"id":crate::model::id("i"),"type":"image","asset":asset,
        "x":60,"y":60,"w":width,"h":height}),
    )
}

/// Moves an old inline picture into a file. True when the item changed.
pub fn externalize(item: &mut Value, state: &Path) -> bool {
    if item["type"] != "image" || !item["src"].is_string() {
        return false;
    }
    let Some(bytes) = bytes_of(state, item) else {
        return false;
    };
    let Ok(asset) = store(state, &bytes) else {
        return false;
    };
    item["asset"] = json!(asset);
    if let Some(fields) = item.as_object_mut() {
        fields.remove("src");
    }
    true
}

/// Puts the picture back inside the item, for files that leave the library.
/// False when the item refers to a picture file that cannot be read.
pub fn inline(item: &mut Value, state: &Path) -> bool {
    if item["type"] != "image" {
        return true;
    }
    let Some(name) = item["asset"].as_str().map(str::to_owned) else {
        return true;
    };
    if !name_is_safe(&name) {
        return false;
    }
    let Ok(bytes) = fs::read(root_for(state).join(&name)) else {
        return false;
    };
    let mime = match name.rsplit('.').next() {
        Some("jpg") => "jpeg",
        Some("gif") => "gif",
        Some("webp") => "webp",
        Some("bmp") => "bmp",
        _ => "png",
    };
    item["src"] = json!(format!(
        "data:image/{mime};base64,{}",
        STANDARD.encode(bytes)
    ));
    if let Some(fields) = item.as_object_mut() {
        fields.remove("asset");
    }
    true
}

pub fn externalize_document(doc: &mut crate::model::Document, state: &Path) -> usize {
    let mut moved = 0;
    for page in &mut doc.pages {
        for item in &mut page.items {
            moved += usize::from(externalize(item, state));
        }
    }
    moved
}

/// Puts every picture inside the document. Returns the pictures that were missing.
pub fn inline_document(doc: &mut crate::model::Document, state: &Path) -> Vec<String> {
    let mut missing = Vec::new();
    for page in &mut doc.pages {
        for item in &mut page.items {
            let name = item["asset"].as_str().map(str::to_owned);
            if !inline(item, state)
                && let Some(name) = name
            {
                missing.push(name);
            }
        }
    }
    missing
}

/// Every picture file a set of documents refers to.
pub fn assets_used(docs: &[crate::model::Document]) -> Vec<String> {
    docs.iter()
        .flat_map(|doc| &doc.pages)
        .flat_map(|page| &page.items)
        .filter(|item| item["type"] == "image")
        .filter_map(|item| item["asset"].as_str().map(str::to_owned))
        .collect()
}

/// Every picture file a whole library refers to: pages and saved Elements.
pub fn assets_of_state(state: &crate::model::State) -> Vec<String> {
    let mut names = assets_used(&state.docs);
    names.extend(
        state
            .saved_elements
            .iter()
            .flat_map(|element| &element.items)
            .filter(|item| item["type"] == "image")
            .filter_map(|item| item["asset"].as_str().map(str::to_owned)),
    );
    names
}

/// Moves old inline pictures of saved Elements into files.
pub fn externalize_elements(state: &mut crate::model::State, path: &Path) -> usize {
    let mut moved = 0;
    for element in &mut state.saved_elements {
        for item in &mut element.items {
            moved += usize::from(externalize(item, path));
        }
    }
    moved
}

/// Copies the picture files a library uses. Returns the names that could not be copied
/// because the file is missing or the name is not a valid asset name.
pub fn copy_assets(from: &Path, to: &Path, names: &[String]) -> io::Result<Vec<String>> {
    let (source, destination) = (root_for(from), root_for(to));
    let mut missing = Vec::new();
    for name in names {
        let file = source.join(name);
        if !name_is_safe(name) || !file.is_file() {
            missing.push(name.clone());
            continue;
        }
        fs::create_dir_all(&destination)?;
        fs::copy(file, destination.join(name))?;
    }
    Ok(missing)
}

#[cfg(test)]
#[test]
fn failed_import_rolls_back_new_assets_and_keeps_existing_files() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let existing = root.path().join("existing");
    let added = root.path().join("added");
    fs::write(&existing, b"original")?;
    {
        let mut import = ImportAssets::default();
        import.install(&existing, b"original")?;
        import.install(&added, b"new")?;
        let err = import.install(&existing, b"conflict").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    }
    assert!(!added.exists());
    assert_eq!(fs::read(existing)?, b"original");
    Ok(())
}

#[cfg(test)]
#[test]
fn fingerprint_preserves_legacy_asset_names() {
    fn legacy(bytes: &[u8]) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for &byte in bytes {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^ (bytes.len() as u64).rotate_left(17)
    }
    for bytes in [b"".as_slice(), b"QNotes", &[0, 255, 3, 1]] {
        assert_eq!(fingerprint(bytes), legacy(bytes));
    }
}
