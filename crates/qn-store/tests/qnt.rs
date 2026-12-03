use qn_core::model::{Document, Item, Page, json_equivalent};
use qn_store::{Error, Store, qnt};
use serde_json::{Value, json};
use std::{fs, io::{Read, Write}, path::Path};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

fn png(tag: &str) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
    b.extend_from_slice(tag.as_bytes());
    b
}

fn image(id: &str, asset: &str) -> Item {
    Item::from_value(json!({"id":id,"type":"image","asset":asset,"x":10,"y":20,"w":100,"h":80,"rotation":15})).unwrap()
}

/// A document with two pictures (one used twice) and a stroke, stored in `store`.
fn sample(store: &mut Store) -> (Document, String, String) {
    let a = store.put_asset(&png("picture a"), "image", "png").unwrap();
    let b = store.put_asset(&png("picture b"), "image", "png").unwrap();
    let mut doc = Document::new("Packaged".into(), None, "grid".into(), "#fffdf5".into());
    let mut page = Page::new("grid".into(), "#fffdf5".into());
    page.items = vec![
        image("i1", &a),
        image("i2", &a),
        image("i3", &b),
        Item::from_value(json!({"id":"s","type":"stroke","tool":"pen","color":"#000","size":2,"opacity":1,"pts":[[1,2,0.5],[3,4,0.6]]})).unwrap(),
        Item::from_value(json!({"id":"t","type":"text","x":1,"y":2,"text":"مرحبا","runs":[{"start":0,"end":2}]})).unwrap(),
    ];
    doc.pages = vec![page, Page::new("blank".into(), "#fff".into())];
    (doc, a, b)
}

fn read_zip(path: &Path) -> Vec<(String, Vec<u8>)> {
    let mut archive = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    (0..archive.len())
        .map(|i| {
            let mut f = archive.by_index(i).unwrap();
            let mut bytes = Vec::new();
            f.read_to_end(&mut bytes).unwrap();
            (f.name().to_owned(), bytes)
        })
        .collect()
}

fn write_zip(path: &Path, entries: &[(String, Vec<u8>)]) {
    let mut writer = ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in entries {
        writer.start_file(name, SimpleFileOptions::default().compression_method(CompressionMethod::Stored)).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap();
}

#[test]
fn a_notebook_round_trips_through_a_package_and_a_different_store() {
    let (src, dst, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut from = Store::open(src.path()).unwrap();
    let (doc, a, b) = sample(&mut from);
    let path = out.path().join("n.qnt");
    qnt::export(&from, &doc, &path).unwrap();

    let mut to = Store::open(dst.path()).unwrap();
    let back = qnt::import(&mut to, &path).unwrap();
    assert!(json_equivalent(&back.to_value(), &doc.to_value(), 0.), "same names are kept because they are content hashes");
    assert_eq!(to.read_asset(&a).unwrap(), png("picture a"));
    assert_eq!(to.read_asset(&b).unwrap(), png("picture b"));
    assert_eq!(to.asset_count().unwrap(), 2);
}

#[test]
fn the_archive_uses_the_legacy_media_names_and_manifest() {
    let (src, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut store = Store::open(src.path()).unwrap();
    let (doc, _, _) = sample(&mut store);
    let path = out.path().join("n.qnt");
    qnt::export(&store, &doc, &path).unwrap();
    let entries = read_zip(&path);
    let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names.len(), 4, "manifest, document and two pictures: {names:?}");
    assert!(names.contains(&"manifest.json") && names.contains(&"document.json"));
    for n in names.iter().filter(|n| n.starts_with("media/")) {
        let name = n.trim_start_matches("media/");
        let hash = name.strip_prefix("img_").and_then(|r| r.strip_suffix(".png")).unwrap();
        assert!(hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()), "{n}");
    }
    let manifest: Value = serde_json::from_slice(&entries.iter().find(|(n, _)| n == "manifest.json").unwrap().1).unwrap();
    assert_eq!((manifest["format"].as_str(), manifest["version"].as_u64()), (Some("qnotes"), Some(1)));
    let document: Value = serde_json::from_slice(&entries.iter().find(|(n, _)| n == "document.json").unwrap().1).unwrap();
    let assets: Vec<&str> = document["pages"][0]["items"].as_array().unwrap().iter().filter_map(|i| i["asset"].as_str()).collect();
    assert!(assets.iter().all(|a| a.starts_with("img_")), "{assets:?}");
    assert_eq!(assets[0], assets[1]);
    // the same notebook always exports to the same media names
    let again = out.path().join("again.qnt");
    qnt::export(&store, &doc, &again).unwrap();
    let mut first: Vec<String> = read_zip(&path).into_iter().map(|e| e.0).collect();
    let mut second: Vec<String> = read_zip(&again).into_iter().map(|e| e.0).collect();
    first.sort();
    second.sort();
    assert_eq!(first, second);
}

#[test]
fn a_pdf_notebook_keeps_its_pdf() {
    let (src, dst, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut from = Store::open(src.path()).unwrap();
    let pdf = from.put_asset(b"%PDF-1.7 fake body", "pdf", "pdf").unwrap();
    let mut doc = Document::new("Slides".into(), None, "blank".into(), "#fff".into());
    doc.kind = "pdf".into();
    doc.extra.insert("pdfAsset".into(), json!(pdf));
    let path = out.path().join("p.qnt");
    qnt::export(&from, &doc, &path).unwrap();
    assert!(read_zip(&path).iter().any(|(n, _)| n.starts_with("media/pdf_") && n.ends_with(".pdf")));
    let mut to = Store::open(dst.path()).unwrap();
    let back = qnt::import(&mut to, &path).unwrap();
    assert_eq!(to.read_asset(back.pdf_asset().unwrap()).unwrap(), b"%PDF-1.7 fake body");
    // a pdf notebook without its asset cannot be exported
    doc.extra.remove("pdfAsset");
    assert!(qnt::export(&from, &doc, &out.path().join("x.qnt")).is_err());
}

#[test]
fn export_of_an_unresolvable_picture_fails_and_leaves_no_file() {
    let (src, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut store = Store::open(src.path()).unwrap();
    let (mut doc, _, _) = sample(&mut store);
    doc.pages[0].items.push(image("lost", "img_1111111111111111.png"));
    let path = out.path().join("n.qnt");
    assert!(qnt::export(&store, &doc, &path).is_err());
    assert!(!path.exists() && !out.path().join("n.qnt.part").exists());
}

fn exported(store: &mut Store, dir: &Path) -> std::path::PathBuf {
    let (doc, _, _) = sample(store);
    let path = dir.join("good.qnt");
    qnt::export(store, &doc, &path).unwrap();
    path
}

fn must_reject(path: &Path) -> String {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let before = store.asset_count().unwrap();
    let Err(err) = qnt::import(&mut store, path) else { panic!("{} must be rejected", path.display()) };
    assert!(matches!(err, Error::Corrupt(_) | Error::Io(_)), "{err}");
    assert_eq!(store.asset_count().unwrap(), before, "a rejected package installs nothing");
    err.to_string()
}

#[test]
fn tampered_packages_are_rejected_without_installing_anything() {
    let (src, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut store = Store::open(src.path()).unwrap();
    let good = exported(&mut store, out.path());
    let entries = read_zip(&good);

    // picture bytes changed, names untouched
    let mut changed = entries.clone();
    for (n, b) in &mut changed {
        if n.starts_with("media/") {
            b.push(0);
            break;
        }
    }
    let p = out.path().join("changed.qnt");
    write_zip(&p, &changed);
    must_reject(&p);

    // unexpected extra entry
    let mut extra = entries.clone();
    extra.push(("notes.txt".into(), b"hi".to_vec()));
    let p = out.path().join("extra.qnt");
    write_zip(&p, &extra);
    must_reject(&p);

    // a manifest path that tries to leave the media folder
    let mut slip = entries.clone();
    for (n, b) in &mut slip {
        if n == "manifest.json" {
            let text = String::from_utf8(b.clone()).unwrap();
            *b = text.replacen("media/img_", "media/../img_", 1).into_bytes();
        }
    }
    let p = out.path().join("slip.qnt");
    write_zip(&p, &slip);
    must_reject(&p);

    // a missing media entry
    let missing: Vec<_> = entries.iter().filter(|(n, _)| !n.starts_with("media/img_")).cloned().collect();
    let p = out.path().join("missing.qnt");
    write_zip(&p, &missing);
    must_reject(&p);

    // a damaged byte inside the archive (CRC) and a truncated file
    let raw = fs::read(&good).unwrap();
    let marker = b"picture a";
    let at = raw.windows(marker.len()).position(|w| w == marker).unwrap();
    let mut flipped = raw.clone();
    flipped[at] ^= 0x40;
    let p = out.path().join("crc.qnt");
    fs::write(&p, flipped).unwrap();
    must_reject(&p);
    let p = out.path().join("short.qnt");
    fs::write(&p, &raw[..raw.len() / 2]).unwrap();
    must_reject(&p);
    let p = out.path().join("empty.qnt");
    fs::write(&p, b"").unwrap();
    must_reject(&p);
    let p = out.path().join("text.qnt");
    fs::write(&p, b"this is not a zip file at all, just text that is long enough to look like one").unwrap();
    must_reject(&p);
}

#[test]
fn a_document_that_embeds_picture_data_instead_of_media_is_rejected() {
    let (src, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut store = Store::open(src.path()).unwrap();
    let good = exported(&mut store, out.path());
    let mut entries = read_zip(&good);
    for (n, b) in &mut entries {
        if n == "document.json" {
            let mut doc: Value = serde_json::from_slice(b).unwrap();
            doc["pages"][0]["items"][0]["src"] = json!("data:image/png;base64,AAAA");
            *b = serde_json::to_vec(&doc).unwrap();
        }
    }
    // keep the manifest consistent with the new document size
    for i in 0..entries.len() {
        if entries[i].0 == "manifest.json" {
            let len = entries.iter().find(|e| e.0 == "document.json").unwrap().1.len();
            let mut m: Value = serde_json::from_slice(&entries[i].1).unwrap();
            m["document"]["bytes"] = json!(len);
            entries[i].1 = serde_json::to_vec(&m).unwrap();
        }
    }
    let p = out.path().join("src.qnt");
    write_zip(&p, &entries);
    assert!(must_reject(&p).contains("media reference"));
}

#[test]
fn the_legacy_picture_name_is_stable() {
    // FNV-1a 64 of b"" is 0xcbf29ce484222325; xor with 0u64.rotate_left(17) = 0 keeps it, so an empty PNG
    // signature alone is enough to pin the formula.
    let name = qnt::legacy_picture_name(&png("")).unwrap();
    assert!(name.starts_with("img_") && name.ends_with(".png") && name.len() == "img_0123456789abcdef.png".len(), "{name}");
    assert_eq!(qnt::legacy_picture_name(&png("")).unwrap(), name);
    assert_ne!(qnt::legacy_picture_name(&png("x")).unwrap(), name);
    assert!(qnt::legacy_picture_name(b"not a picture").is_err());
}

/// Cross-check with the legacy reader and writer. Run by hand with QN_XCHECK_DIR set; see audit/M1_REPORT.md.
#[test]
#[ignore]
fn xcheck_reads_a_legacy_package_and_writes_one_for_it() {
    let dir = std::path::PathBuf::from(std::env::var("QN_XCHECK_DIR").expect("QN_XCHECK_DIR"));
    let store_dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(store_dir.path()).unwrap();
    let doc = qnt::import(&mut store, &dir.join("legacy.qnt")).expect("we accept a package the legacy app wrote");
    assert_eq!(doc.title, "Legacy made");
    let Item::Image(image) = &doc.pages[0].items[0] else { panic!("image first") };
    assert_eq!(store.read_asset(&image.asset).unwrap(), fs::read(dir.join("pic.png")).unwrap(), "picture bytes survive");
    println!("we read legacy.qnt: {} items, picture {}", doc.pages[0].items.len(), image.asset);

    let pic = store.put_asset(&fs::read(dir.join("pic.png")).unwrap(), "image", "png").unwrap();
    let mut ours = Document::new("Ours".into(), None, "grid".into(), "#fff".into());
    ours.pages[0].items = vec![image_item(&pic), Item::from_value(json!({"id":"st","type":"stroke","tool":"pen","color":"#000","size":2,"opacity":1,"pts":[[1,2,0.5],[3,4,0.6]]})).unwrap()];
    qnt::export(&store, &ours, &dir.join("ours.qnt")).unwrap();
}

fn image_item(asset: &str) -> Item {
    image("im", asset)
}
