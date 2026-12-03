use crate::{
    images,
    model::{self, Document, Result, id},
    pdf,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fs,
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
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

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn with_path<T>(path: &Path, result: Result<T>) -> Result<T> {
    result.map_err(|err| io::Error::other(format!("{}: {err}", path.display())).into())
}

fn validate_picture(bytes: &[u8], path: &str) -> io::Result<()> {
    crate::checked_image_size(bytes)
        .ok_or_else(|| invalid(format!("{path}: invalid or oversized picture dimensions")))?;
    image::load_from_memory(bytes).map_err(|err| invalid(format!("{path}: {err}")))?;
    Ok(())
}

fn image_items(document: &mut Document) -> impl Iterator<Item = &mut Value> {
    document
        .pages
        .iter_mut()
        .flat_map(|page| &mut page.items)
        .filter(|item| item["type"] == "image")
}

fn pdf_name(document: &Document) -> io::Result<Option<&str>> {
    match document.extra.get("pdfAsset") {
        Some(value) => value
            .as_str()
            .filter(|name| pdf::asset_path(Path::new(""), name).is_some())
            .map(Some)
            .ok_or_else(|| invalid(format!("invalid PDF asset name {value}"))),
        None if document.kind == "pdf"
            || document
                .pages
                .iter()
                .any(|page| page.extra.contains_key("pdfPage")) =>
        {
            Err(invalid("document is missing its PDF asset"))
        }
        None => Ok(None),
    }
}

pub fn save(destination: &Path, state: &Path, document: &Document) -> Result<()> {
    with_path(destination, write_archive(destination, state, document))
}

fn write_archive(destination: &Path, state: &Path, document: &Document) -> Result<()> {
    let mut document = document.clone();
    let mut assets = BTreeMap::<String, Vec<u8>>::new();
    let mut media_bytes = 0;
    let mut prior_names = BTreeMap::<String, String>::new();
    for item in image_items(&mut document) {
        let original = item["asset"].as_str().map(str::to_owned);
        let name = if let Some(name) = original.as_ref().and_then(|name| prior_names.get(name)) {
            name.clone()
        } else {
            let bytes = images::portable_bytes(item, state)
                .map_err(|err| invalid(format!("image {}: {err}", item["id"])))?;
            let name = images::name_for(&bytes)
                .map_err(|err| invalid(format!("image {}: {err}", item["id"])))?;
            match assets.entry(name.clone()) {
                Entry::Occupied(entry) if entry.get() != &bytes => {
                    return Err(invalid(format!("different pictures share media ID {name}")).into());
                }
                Entry::Occupied(_) => {}
                Entry::Vacant(entry) => {
                    media_bytes += bytes.len() as u64;
                    if media_bytes > MAX_CONTENT_BYTES {
                        return Err(invalid("notebook media exceeds its size limit").into());
                    }
                    entry.insert(bytes);
                }
            }
            if assets.len() + 2 > MAX_ENTRIES {
                return Err(invalid("notebook contains too many media entries").into());
            }
            if let Some(original) = original {
                prior_names.insert(original, name.clone());
            }
            name
        };
        item["asset"] = json!(name);
        if let Some(fields) = item.as_object_mut() {
            fields.remove("src");
        }
    }
    if let Some(name) = pdf_name(&document)? {
        let bytes = pdf::read_asset(state, name)?;
        media_bytes += bytes.len() as u64;
        assets.insert(name.to_owned(), bytes);
    }
    let document = serde_json::to_vec(&document)?;
    let manifest = serde_json::to_vec(&Manifest {
        format: FORMAT.into(),
        version: VERSION,
        document: Media {
            path: DOCUMENT.into(),
            bytes: document.len() as u64,
        },
        media: assets
            .iter()
            .map(|(name, bytes)| Media {
                path: format!("media/{name}"),
                bytes: bytes.len() as u64,
            })
            .collect(),
        preview: None,
    })?;
    if assets.len() + 2 > MAX_ENTRIES
        || document.len() as u64 > MAX_DOCUMENT_BYTES
        || manifest.len() as u64 > MAX_MANIFEST_BYTES
        || media_bytes + document.len() as u64 + manifest.len() as u64 > MAX_CONTENT_BYTES
    {
        return Err(invalid("notebook exceeds the QNT package limits").into());
    }

    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    let mut writer = ZipWriter::new(staged.as_file_mut());
    let text = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let binary = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    writer.start_file(MANIFEST, text)?;
    writer.write_all(&manifest)?;
    writer.start_file(DOCUMENT, text)?;
    writer.write_all(&document)?;
    for (name, bytes) in assets {
        writer.start_file(format!("media/{name}"), binary)?;
        writer.write_all(&bytes)?;
    }
    writer.finish()?.sync_all()?;
    staged.persist(destination).map_err(|err| err.error)?;
    Ok(())
}

pub fn load(source: &Path, state: &Path) -> Result<Document> {
    with_path(source, read_archive(source, state))
}

// QNT v1 fits ZIP32. Check the entry count before allocating ZIP metadata.
// zip indexes entries by raw name, so a smaller parsed count means a duplicate.
fn open_archive(source: &Path) -> Result<ZipArchive<BufReader<fs::File>>> {
    const FOOTER_BYTES: i64 = 22;
    let mut reader = BufReader::new(fs::File::open(source)?);
    let size = reader.get_ref().metadata()?.len();
    if !(FOOTER_BYTES as u64..=MAX_ARCHIVE_BYTES).contains(&size) {
        return Err(invalid("invalid QNT archive size").into());
    }
    reader.seek(SeekFrom::End(-FOOTER_BYTES))?;
    let mut footer = [0; FOOTER_BYTES as usize];
    reader.read_exact(&mut footer)?;
    let entries = usize::from(u16::from_le_bytes([footer[10], footer[11]]));
    let directory_bytes = u64::from(u32::from_le_bytes(footer[12..16].try_into()?));
    let directory_start = u64::from(u32::from_le_bytes(footer[16..20].try_into()?));
    if &footer[..8] != b"PK\x05\x06\0\0\0\0"
        || footer[8..10] != footer[10..12]
        || footer[20..22] != [0; 2]
        || !(2..=MAX_ENTRIES).contains(&entries)
        || directory_bytes < entries as u64 * 46
        || directory_bytes > MAX_MANIFEST_BYTES
        || directory_start + directory_bytes != size - FOOTER_BYTES as u64
    {
        return Err(invalid("invalid QNT ZIP directory").into());
    }
    let archive = ZipArchive::with_config(
        zip::read::Config {
            archive_offset: zip::read::ArchiveOffset::Known(0),
        },
        reader,
    )?;
    if archive.len() != entries
        || archive.offset() != 0
        || archive.central_directory_start() != directory_start
    {
        return Err(invalid("duplicate or invalid QNT ZIP entries").into());
    }
    Ok(archive)
}

fn read_entry<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    path: &str,
    expected: Option<u64>,
    limit: u64,
) -> Result<Vec<u8>> {
    let directory_start = archive.central_directory_start();
    let file = archive
        .by_name(path)
        .map_err(|err| invalid(format!("{path}: {err}")))?;
    let size = file.size();
    if file.name_raw() != path.as_bytes()
        || !file.is_file()
        || file.encrypted()
        || !matches!(
            file.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        )
        || expected.is_some_and(|expected| expected != size)
        || size > limit
        || file
            .data_start()
            .and_then(|start| start.checked_add(file.compressed_size()))
            .is_none_or(|end| end > directory_start)
    {
        return Err(invalid(format!("invalid ZIP entry {path}")).into());
    }
    let mut bytes = Vec::new();
    // Reading one byte past the declared length triggers the ZIP reader's CRC validation at EOF.
    file.take(size + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| invalid(format!("{path}: {err}")))?;
    if bytes.len() as u64 != size {
        return Err(invalid(format!("invalid uncompressed length for {path}")).into());
    }
    Ok(bytes)
}

fn read_archive(source: &Path, state: &Path) -> Result<Document> {
    let mut archive = open_archive(source)?;
    let metadata = read_entry(&mut archive, MANIFEST, None, MAX_MANIFEST_BYTES)?;
    let manifest: Manifest =
        serde_json::from_slice(&metadata).map_err(|err| invalid(format!("{MANIFEST}: {err}")))?;
    if manifest.format != FORMAT
        || manifest.version != VERSION
        || manifest.document.path != DOCUMENT
        || manifest.media.len() + 2 + usize::from(manifest.preview.is_some()) != archive.len()
    {
        return Err(invalid("unsupported QNT manifest or unexpected ZIP entries").into());
    }
    let mut document = {
        let bytes = read_entry(
            &mut archive,
            DOCUMENT,
            Some(manifest.document.bytes),
            MAX_DOCUMENT_BYTES,
        )?;
        let mut envelope = json!({"format":"goodnotes-liquid-glass","version":2});
        envelope["doc"] =
            serde_json::from_slice(&bytes).map_err(|err| invalid(format!("{DOCUMENT}: {err}")))?;
        model::parse_notebook(&envelope).map_err(|err| invalid(format!("{DOCUMENT}: {err}")))?
    };
    let pdf = pdf_name(&document)?.map(str::to_owned);
    let mut expected = BTreeSet::new();
    if let Some(pdf) = &pdf {
        expected.insert(format!("media/{pdf}"));
    }
    for item in image_items(&mut document) {
        let name = item["asset"]
            .as_str()
            .filter(|name| {
                images::name_is_safe(name)
                    && !item.as_object().is_some_and(|map| map.contains_key("src"))
            })
            .ok_or_else(|| invalid(format!("invalid media reference for image {}", item["id"])))?;
        expected.insert(format!("media/{name}"));
    }
    let mut total = metadata.len() as u64 + manifest.document.bytes;
    let mut assets = BTreeMap::new();
    for media in manifest.media {
        let name = media.path.strip_prefix("media/").unwrap_or_default();
        if !expected.remove(&media.path) {
            return Err(
                invalid(format!("unexpected or duplicate media path {}", media.path)).into(),
            );
        }
        let is_pdf = pdf.as_deref() == Some(name);
        let limit = if is_pdf {
            pdf::MAX_PDF_BYTES
        } else {
            images::MAX_IMAGE_BYTES
        };
        total = total
            .checked_add(media.bytes)
            .filter(|&total| total <= MAX_CONTENT_BYTES)
            .ok_or_else(|| invalid("QNT package exceeds its uncompressed size limit"))?;
        let bytes = read_entry(&mut archive, &media.path, Some(media.bytes), limit)?;
        if is_pdf {
            pdf::validate_asset(&document, &bytes)
                .map_err(|err| invalid(format!("{}: {err}", media.path)))?;
        } else {
            if images::name_for(&bytes).as_deref().ok() != Some(name) {
                return Err(invalid(format!(
                    "picture bytes do not match media ID {}",
                    media.path
                ))
                .into());
            }
            validate_picture(&bytes, &media.path)?;
        }
        assets.insert(name.to_owned(), bytes);
    }
    if let Some(missing) = expected.first() {
        return Err(invalid(format!("missing media entry {missing}")).into());
    }
    if let Some(preview) = manifest.preview {
        if preview.path != PREVIEW || preview.bytes > MAX_CONTENT_BYTES - total {
            return Err(invalid(format!("invalid {PREVIEW}")).into());
        }
        let bytes = read_entry(
            &mut archive,
            PREVIEW,
            Some(preview.bytes),
            images::MAX_IMAGE_BYTES,
        )?;
        if image::guess_format(&bytes).ok() != Some(image::ImageFormat::Png) {
            return Err(invalid(format!("invalid {PREVIEW}")).into());
        }
        validate_picture(&bytes, PREVIEW)?;
    }

    let root = images::root_for(state);
    let mut transaction = images::ImportAssets::default();
    for (name, bytes) in assets {
        match transaction.install(&root.join(&name), &bytes) {
            Err(err)
                if err.kind() == io::ErrorKind::AlreadyExists
                    && pdf.as_deref() == Some(name.as_str()) =>
            {
                let new_name = format!("{}.pdf", id("pdf"));
                transaction.install(&root.join(&new_name), &bytes)?;
                document.extra.insert("pdfAsset".into(), json!(new_name));
            }
            result => result?,
        }
    }
    transaction.commit();
    Ok(document)
}
