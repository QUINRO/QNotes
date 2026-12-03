//! QNT v1 notebook packages (a ZIP with `manifest.json`, `document.json` and `media/*`).
//!
//! The format is the legacy one, byte-compatible in structure: pictures are named `img_<fnv>.<ext>` and PDFs
//! `pdf_<32 hex>.pdf` inside the archive, and the reader keeps the legacy hardening (entry count and size
//! limits, no duplicate or unexpected entries, CRC checked at EOF, media names must match their bytes).
//! Inside the store the same media live under their SHA-256, so export renames on the way out and import
//! renames on the way in.
//!
//! Pictures are checked by magic number and size only. Full decode validation happens where pictures are
//! decoded (the render layer).

use crate::{
    Result, Store,
    assets::{legacy_extension, parse_asset_name, sha256_hex},
    error::{Error, corrupt},
};
use qn_core::model::{Document, Item, notebook_export, parse_notebook};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fs,
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const MANIFEST: &str = "manifest.json";
const DOCUMENT: &str = "document.json";
const PREVIEW: &str = "preview.png";
const FORMAT: &str = "qnotes";
const VERSION: u32 = 1;
const MAX_ENTRIES: usize = 8192;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_DOCUMENT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_CONTENT_BYTES: u64 = 384 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 400 * 1024 * 1024;
const MAX_IMAGE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PDF_BYTES: u64 = 300 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
struct Manifest {
    format: String,
    version: u32,
    document: Media,
    media: Vec<Media>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preview: Option<Media>,
}

#[derive(Deserialize, Serialize)]
struct Media {
    path: String,
    bytes: u64,
}

fn bad<T>(message: impl Into<String>) -> Result<T> {
    corrupt(message)
}

/// The legacy picture fingerprint: FNV-1a 64 of the bytes, xor the rotated length.
fn fingerprint(bytes: &[u8]) -> u64 {
    use std::hash::Hasher;
    let mut hash = fnv::FnvHasher::default();
    hash.write(bytes);
    hash.finish() ^ (bytes.len() as u64).rotate_left(17)
}

pub fn sniff_picture(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] => Some("png"),
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        [b'G', b'I', b'F', b'8', ..] => Some("gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("webp"),
        [b'B', b'M', ..] => Some("bmp"),
        _ => None,
    }
}

/// `img_<fnv>.<ext>` for picture bytes.
pub fn legacy_picture_name(bytes: &[u8]) -> Result<String> {
    let ext = sniff_picture(bytes).ok_or_else(|| Error::Corrupt("unsupported picture format".into()))?;
    Ok(format!("img_{:016x}.{ext}", fingerprint(bytes)))
}

fn legacy_image_name_ok(name: &str) -> bool {
    let Some((hash, ext)) = name.strip_prefix("img_").and_then(|r| r.split_once('.')) else { return false };
    hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && matches!(ext, "png" | "jpg" | "gif" | "webp" | "bmp")
}

fn legacy_pdf_name_ok(name: &str) -> bool {
    name.strip_prefix("pdf_").and_then(|r| r.strip_suffix(".pdf")).is_some_and(|u| u.len() == 32 && u.bytes().all(|b| b.is_ascii_hexdigit()))
}

// ---------------------------------------------------------------------------------------------
// Export

pub fn export(store: &Store, document: &Document, destination: &Path) -> Result<()> {
    let mut document = document.clone();
    let mut media = BTreeMap::<String, Vec<u8>>::new();
    let mut total = 0u64;
    let mut renamed = BTreeMap::<String, String>::new();
    for page in &mut document.pages {
        for item in &mut page.items {
            let Item::Image(image) = item else { continue };
            let new = if let Some(known) = renamed.get(&image.asset) {
                known.clone()
            } else {
                if parse_asset_name(&image.asset).is_none() {
                    return bad(format!("image {} refers to {}, which is not stored", image.id, image.asset));
                }
                let bytes = store.read_asset(&image.asset).map_err(|e| Error::Corrupt(format!("image {}: {e}", image.id)))?;
                let name = legacy_picture_name(&bytes).map_err(|e| Error::Corrupt(format!("image {}: {e}", image.id)))?;
                match media.entry(name.clone()) {
                    Entry::Occupied(e) if e.get() != &bytes => return bad(format!("different pictures share media ID {name}")),
                    Entry::Occupied(_) => {}
                    Entry::Vacant(e) => {
                        total += bytes.len() as u64;
                        if total > MAX_CONTENT_BYTES {
                            return bad("notebook media exceeds its size limit");
                        }
                        e.insert(bytes);
                    }
                }
                renamed.insert(image.asset.clone(), name.clone());
                name
            };
            image.asset = new;
        }
    }
    if let Some(asset) = document.pdf_asset().map(str::to_owned) {
        let Some((hash, "pdf")) = parse_asset_name(&asset) else { return bad(format!("invalid PDF asset name {asset}")) };
        let bytes = store.read_asset(&asset)?;
        total += bytes.len() as u64;
        let name = format!("pdf_{}.pdf", &hash[..32]);
        media.insert(name.clone(), bytes);
        document.extra.insert("pdfAsset".into(), json!(name));
    } else if document.kind == "pdf" || document.pages.iter().any(|p| p.extra.contains_key("pdfPage")) {
        return bad("document is missing its PDF asset");
    }
    if media.len() + 2 > MAX_ENTRIES {
        return bad("notebook contains too many media entries");
    }
    let document_json = serde_json::to_vec(&document.to_value())?;
    let manifest = serde_json::to_vec(&Manifest {
        format: FORMAT.into(),
        version: VERSION,
        document: Media { path: DOCUMENT.into(), bytes: document_json.len() as u64 },
        media: media.iter().map(|(name, bytes)| Media { path: format!("media/{name}"), bytes: bytes.len() as u64 }).collect(),
        preview: None,
    })?;
    if document_json.len() as u64 > MAX_DOCUMENT_BYTES
        || manifest.len() as u64 > MAX_MANIFEST_BYTES
        || total + document_json.len() as u64 + manifest.len() as u64 > MAX_CONTENT_BYTES
    {
        return bad("notebook exceeds the QNT package limits");
    }

    let parent = destination.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let staged_path = destination.with_extension("qnt.part");
    {
        let mut file = fs::File::create(&staged_path)?;
        let mut writer = ZipWriter::new(&mut file);
        let text = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let binary = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let zip_err = |e: zip::result::ZipError| Error::Corrupt(format!("zip: {e}"));
        writer.start_file(MANIFEST, text).map_err(zip_err)?;
        writer.write_all(&manifest)?;
        writer.start_file(DOCUMENT, text).map_err(zip_err)?;
        writer.write_all(&document_json)?;
        for (name, bytes) in &media {
            writer.start_file(format!("media/{name}"), binary).map_err(zip_err)?;
            writer.write_all(bytes)?;
        }
        writer.finish().map_err(zip_err)?;
        file.sync_all()?;
    }
    fs::rename(&staged_path, destination)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Import

fn open_archive(source: &Path) -> Result<ZipArchive<BufReader<fs::File>>> {
    const FOOTER: i64 = 22;
    let mut reader = BufReader::new(fs::File::open(source)?);
    let size = reader.get_ref().metadata()?.len();
    if !(FOOTER as u64..=MAX_ARCHIVE_BYTES).contains(&size) {
        return bad("invalid QNT archive size");
    }
    reader.seek(SeekFrom::End(-FOOTER))?;
    let mut footer = [0; FOOTER as usize];
    reader.read_exact(&mut footer)?;
    let entries = usize::from(u16::from_le_bytes([footer[10], footer[11]]));
    let directory_bytes = u64::from(u32::from_le_bytes([footer[12], footer[13], footer[14], footer[15]]));
    let directory_start = u64::from(u32::from_le_bytes([footer[16], footer[17], footer[18], footer[19]]));
    if &footer[..8] != b"PK\x05\x06\0\0\0\0"
        || footer[8..10] != footer[10..12]
        || footer[20..22] != [0; 2]
        || !(2..=MAX_ENTRIES).contains(&entries)
        || directory_bytes < entries as u64 * 46
        || directory_bytes > MAX_MANIFEST_BYTES
        || directory_start + directory_bytes != size - FOOTER as u64
    {
        return bad("invalid QNT ZIP directory");
    }
    let archive = ZipArchive::with_config(zip::read::Config { archive_offset: zip::read::ArchiveOffset::Known(0) }, reader)
        .map_err(|e| Error::Corrupt(format!("zip: {e}")))?;
    if archive.len() != entries || archive.offset() != 0 || archive.central_directory_start() != directory_start {
        return bad("duplicate or invalid QNT ZIP entries");
    }
    Ok(archive)
}

fn read_entry<R: Read + Seek>(archive: &mut ZipArchive<R>, path: &str, expected: Option<u64>, limit: u64) -> Result<Vec<u8>> {
    let directory_start = archive.central_directory_start();
    let file = archive.by_name(path).map_err(|e| Error::Corrupt(format!("{path}: {e}")))?;
    let size = file.size();
    if file.name_raw() != path.as_bytes()
        || !file.is_file()
        || file.encrypted()
        || !matches!(file.compression(), CompressionMethod::Stored | CompressionMethod::Deflated)
        || expected.is_some_and(|e| e != size)
        || size > limit
        || file.data_start().and_then(|s| s.checked_add(file.compressed_size())).is_none_or(|end| end > directory_start)
    {
        return bad(format!("invalid ZIP entry {path}"));
    }
    let mut bytes = Vec::new();
    // One byte past the declared length makes the reader check the CRC at EOF.
    file.take(size + 1).read_to_end(&mut bytes).map_err(|e| Error::Corrupt(format!("{path}: {e}")))?;
    if bytes.len() as u64 != size {
        return bad(format!("invalid uncompressed length for {path}"));
    }
    Ok(bytes)
}

/// Reads a package into the store. Media are stored under their SHA-256 and the document's references are
/// renamed; the old names remain resolvable through the alias table. Nothing is written to the store unless
/// the whole package validates.
pub fn import(store: &mut Store, source: &Path) -> Result<Document> {
    let mut archive = open_archive(source).map_err(|e| with_path(source, e))?;
    read_package(store, &mut archive).map_err(|e| with_path(source, e))
}

fn with_path(path: &Path, e: Error) -> Error {
    match e {
        Error::Corrupt(m) => Error::Corrupt(format!("{}: {m}", path.display())),
        other => other,
    }
}

fn read_package(store: &mut Store, archive: &mut ZipArchive<BufReader<fs::File>>) -> Result<Document> {
    let metadata = read_entry(archive, MANIFEST, None, MAX_MANIFEST_BYTES)?;
    let manifest: Manifest = serde_json::from_slice(&metadata).map_err(|e| Error::Corrupt(format!("{MANIFEST}: {e}")))?;
    if manifest.format != FORMAT
        || manifest.version != VERSION
        || manifest.document.path != DOCUMENT
        || manifest.media.len() + 2 + usize::from(manifest.preview.is_some()) != archive.len()
    {
        return bad("unsupported QNT manifest or unexpected ZIP entries");
    }
    let bytes = read_entry(archive, DOCUMENT, Some(manifest.document.bytes), MAX_DOCUMENT_BYTES)?;
    let envelope = json!({"format": "goodnotes-liquid-glass", "version": 2, "doc": serde_json::from_slice::<Value>(&bytes).map_err(|e| Error::Corrupt(format!("{DOCUMENT}: {e}")))?});
    let mut document = parse_notebook(&envelope).map_err(|e| Error::Corrupt(format!("{DOCUMENT}: {e}")))?;

    let pdf = match document.extra.get("pdfAsset") {
        Some(v) => Some(v.as_str().filter(|n| legacy_pdf_name_ok(n)).map(str::to_owned).ok_or_else(|| Error::Corrupt(format!("invalid PDF asset name {v}")))?),
        None if document.kind == "pdf" || document.pages.iter().any(|p| p.extra.contains_key("pdfPage")) => {
            return bad("document is missing its PDF asset");
        }
        None => None,
    };
    let mut expected = BTreeSet::new();
    if let Some(pdf) = &pdf {
        expected.insert(format!("media/{pdf}"));
    }
    for item in document.pages.iter().flat_map(|p| &p.items) {
        if let Item::Image(image) = item {
            if !legacy_image_name_ok(&image.asset) || image.extra.contains_key("src") {
                return bad(format!("invalid media reference for image {}", image.id));
            }
            expected.insert(format!("media/{}", image.asset));
        }
    }

    let mut total = metadata.len() as u64 + manifest.document.bytes;
    let mut staged: BTreeMap<String, (Vec<u8>, bool)> = BTreeMap::new();
    for media in manifest.media {
        let name = media.path.strip_prefix("media/").unwrap_or_default().to_owned();
        if !expected.remove(&media.path) {
            return bad(format!("unexpected or duplicate media path {}", media.path));
        }
        let is_pdf = pdf.as_deref() == Some(name.as_str());
        total = total.checked_add(media.bytes).filter(|&t| t <= MAX_CONTENT_BYTES).ok_or_else(|| Error::Corrupt("QNT package exceeds its uncompressed size limit".into()))?;
        let data = read_entry(archive, &media.path, Some(media.bytes), if is_pdf { MAX_PDF_BYTES } else { MAX_IMAGE_BYTES })?;
        if is_pdf {
            if !data.starts_with(b"%PDF-") {
                return bad(format!("{}: not a PDF", media.path));
            }
        } else if legacy_picture_name(&data).ok().as_deref() != Some(name.as_str()) {
            return bad(format!("picture bytes do not match media ID {}", media.path));
        }
        staged.insert(name, (data, is_pdf));
    }
    if let Some(missing) = expected.first() {
        return bad(format!("missing media entry {missing}"));
    }
    if let Some(preview) = manifest.preview {
        if preview.path != PREVIEW || preview.bytes > MAX_CONTENT_BYTES - total {
            return bad(format!("invalid {PREVIEW}"));
        }
        let data = read_entry(archive, PREVIEW, Some(preview.bytes), MAX_IMAGE_BYTES)?;
        if sniff_picture(&data) != Some("png") {
            return bad(format!("invalid {PREVIEW}"));
        }
    }

    // Everything validated: install media and rename references.
    let mut renamed = BTreeMap::<String, String>::new();
    for (legacy, (data, is_pdf)) in &staged {
        let ext = legacy_extension(legacy).ok_or_else(|| Error::Corrupt(format!("media {legacy} has no usable extension")))?;
        let name = store.put_asset(data, if *is_pdf { "pdf" } else { "image" }, ext)?;
        store.add_alias(legacy, &name)?;
        renamed.insert(legacy.clone(), name);
    }
    for item in document.pages.iter_mut().flat_map(|p| &mut p.items) {
        if let Item::Image(image) = item {
            image.asset = renamed[&image.asset].clone();
        }
    }
    if let Some(pdf) = pdf {
        document.extra.insert("pdfAsset".into(), json!(renamed[&pdf]));
    }
    debug_assert!(renamed.values().all(|n| parse_asset_name(n).is_some() && sha256_hex(b"").len() == 64));
    Ok(document)
}

/// The notebook as a legacy JSON v2 export document (no media), for tools that only want the structure.
pub fn json_export(document: &Document) -> Value {
    notebook_export(document)
}
