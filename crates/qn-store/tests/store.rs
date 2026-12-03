use qn_core::model::{Document, Item, Library, Page, json_equivalent};
use qn_store::{
    Error, Store, Writer,
    import::{COORDINATE_TOLERANCE, import_legacy},
    store::DB_FILE,
};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Instant};

const SEED: &str = include_str!("../../../assets/seed.json");

fn seed() -> Library {
    Library::from_value(serde_json::from_str(SEED).unwrap()).unwrap().0
}

fn stroke(id: &str, n: usize, seed: u64) -> Item {
    let mut s = seed;
    let mut next = || {
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((s >> 33) as f64) / (1u64 << 31) as f64
    };
    let (mut x, mut y) = (next() * 700., next() * 1000.);
    let pts: Vec<[f64; 3]> = (0..n)
        .map(|_| {
            x += next() * 3. - 1.4;
            y += next() * 3. - 1.4;
            [(x * 100.).round() / 100., (y * 100.).round() / 100., (next() * 100.).round() / 100.]
        })
        .collect();
    Item::from_value(json!({"id":id,"type":"stroke","tool":"fountain","color":"#1d4ed8","size":2.2,"opacity":1,"pts":pts})).unwrap()
}

fn page(id: &str, strokes: usize, pts: usize) -> Page {
    let mut p = Page::new("ruled".into(), "#ffffff".into());
    p.id = id.into();
    for i in 0..strokes {
        p.items.push(stroke(&format!("{id}-s{i}"), pts, (i as u64 + 1) * 7919));
    }
    p.items.push(Item::from_value(json!({"id":format!("{id}-t"),"type":"text","x":10,"y":20,"text":"مرحبا hello","size":22})).unwrap());
    p
}

fn eq(a: &Library, b: &Library) -> bool {
    json_equivalent(&a.to_value(), &b.to_value(), COORDINATE_TOLERANCE)
}

#[test]
fn library_round_trips_through_sqlite_and_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let library = seed();
    {
        let mut store = Store::open(dir.path()).unwrap();
        store.save_library(&library).unwrap();
        assert!(eq(&library, &store.load_library().unwrap()));
        assert_eq!(store.integrity_check().unwrap(), "ok");
    }
    let store = Store::open(dir.path()).unwrap();
    assert!(eq(&library, &store.load_library().unwrap()), "data survives closing and reopening");
}

#[test]
fn saving_one_page_bumps_only_that_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let mut library = seed();
    store.save_library(&library).unwrap();
    let doc = &mut library.docs[0];
    assert!(doc.pages.len() >= 2);
    let (first, second) = (doc.pages[0].id.clone(), doc.pages[1].id.clone());
    let (before_first, before_second) = (store.page_revision(&doc.id, &first).unwrap(), store.page_revision(&doc.id, &second).unwrap());
    doc.pages[0].items.push(stroke("added", 10, 1));
    store.write_page(&doc.id, 0, &doc.pages[0]).unwrap();
    assert_eq!(store.page_revision(&doc.id, &first).unwrap().unwrap(), before_first.unwrap() + 1);
    assert_eq!(store.page_revision(&doc.id, &second).unwrap(), before_second, "other pages are not rewritten");
    let back = store.read_page(&doc.id, &first).unwrap().unwrap();
    assert_eq!(back.items.len(), doc.pages[0].items.len());
}

#[test]
fn rewriting_a_document_removes_deleted_pages_and_keeps_order() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let mut doc = Document::new("Order".into(), None, "blank".into(), "#fff".into());
    doc.pages = vec![page("a", 1, 5), page("b", 1, 5), page("c", 1, 5)];
    store.write_doc(&doc, 0).unwrap();
    doc.pages.remove(1);
    doc.pages.reverse();
    store.write_doc(&doc, 0).unwrap();
    let back = store.read_doc(&doc.id).unwrap().unwrap();
    assert_eq!(back.pages.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["c", "a"]);
}

#[test]
fn deleting_a_document_deletes_its_pages() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let library = seed();
    store.save_library(&library).unwrap();
    let id = library.docs[0].id.clone();
    store.delete_doc(&id).unwrap();
    assert!(store.read_doc(&id).unwrap().is_none());
    assert_eq!(store.load_library().unwrap().docs.len(), library.docs.len() - 1);
    assert_eq!(store.read_page(&id, &library.docs[0].pages[0].id).unwrap(), None);
}

#[test]
fn a_newer_schema_is_refused_not_reset() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path()).unwrap().save_library(&seed()).unwrap();
    rusqlite::Connection::open(dir.path().join(DB_FILE)).unwrap().execute_batch("PRAGMA user_version=99").unwrap();
    let Err(Error::Corrupt(message)) = Store::open(dir.path()) else { panic!("must refuse a newer schema") };
    assert!(message.contains("newer"), "{message}");
    assert!(fs::metadata(dir.path().join(DB_FILE)).unwrap().len() > 0, "the file is left alone");
}

#[test]
fn assets_are_deduplicated_and_names_cannot_escape() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let a = store.put_asset(b"picture bytes", "image", "png").unwrap();
    let b = store.put_asset(b"picture bytes", "image", "png").unwrap();
    assert_eq!(a, b);
    assert_eq!(store.asset_count().unwrap(), 1);
    assert_eq!(store.read_asset(&a).unwrap(), b"picture bytes");
    assert!(store.has_asset(&a).unwrap());
    assert!(store.put_asset(b"x", "image", "../png").is_err());
    assert!(store.read_asset("../../library.qndb").is_err());
    assert!(!store.has_asset("nonsense").unwrap());
}

// ---- writer ----

#[test]
fn flush_is_a_barrier_and_another_connection_sees_the_data() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Writer::spawn(Store::open(dir.path()).unwrap());
    let mut doc = Document::new("Live".into(), None, "blank".into(), "#fff".into());
    doc.pages = vec![page("p1", 3, 50)];
    writer.save_doc(doc.clone(), 0).unwrap();
    writer.flush().unwrap();
    let reader = Store::open(dir.path()).unwrap(); // separate connection, WAL allows it while the writer is open
    assert_eq!(reader.read_doc(&doc.id).unwrap().unwrap().pages[0].items.len(), 4);
}

#[test]
fn repeated_saves_of_one_page_are_merged_and_the_last_one_wins() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Writer::spawn(Store::open(dir.path()).unwrap());
    let mut doc = Document::new("Merge".into(), None, "blank".into(), "#fff".into());
    doc.pages = vec![page("p", 0, 0)];
    writer.save_doc(doc.clone(), 0).unwrap();
    writer.flush().unwrap();
    let mut last = 0;
    for n in 1..=300 {
        let mut p = doc.pages[0].clone();
        p.items = vec![stroke("only", n, 3)];
        last = writer.save_page(&doc.id, 0, p).unwrap();
    }
    writer.flush().unwrap();
    let reader = Store::open(dir.path()).unwrap();
    let Item::Stroke(s) = &reader.read_page(&doc.id, "p").unwrap().unwrap().items[0] else { panic!() };
    assert_eq!(s.pts.len(), 300, "the newest snapshot is what is on disk");
    let revision = reader.page_revision(&doc.id, "p").unwrap().unwrap();
    assert!(revision < 301, "bursts are coalesced, not written one by one (revision {revision})");
    let mut top = 0;
    while let Some(c) = writer.poll() {
        assert!(c.result.is_ok());
        assert!(c.generation >= top, "generations never go backwards");
        top = c.generation;
    }
    assert_eq!(top, last, "the final submission is acknowledged");
}

#[test]
fn dropping_the_writer_drains_the_queue_so_quit_cannot_lose_a_save() {
    let dir = tempfile::tempdir().unwrap();
    let mut doc = Document::new("Quit".into(), None, "blank".into(), "#fff".into());
    doc.pages = vec![page("p", 5, 200)];
    {
        let writer = Writer::spawn(Store::open(dir.path()).unwrap());
        writer.save_doc(doc.clone(), 0).unwrap();
        // no flush: the app is quitting
    }
    let reader = Store::open(dir.path()).unwrap();
    assert_eq!(reader.read_doc(&doc.id).unwrap().unwrap().pages[0].items.len(), 6);
}

#[test]
fn a_failed_write_is_reported_by_flush_and_does_not_poison_later_writes() {
    let dir = tempfile::tempdir().unwrap();
    let writer = Writer::spawn(Store::open(dir.path()).unwrap());
    writer.set_kv("settings", json!({"a": 1})).unwrap();
    writer.flush().unwrap();
    rusqlite::Connection::open(dir.path().join(DB_FILE)).unwrap().execute_batch("ALTER TABLE kv RENAME TO kv_gone").unwrap();
    writer.set_kv("settings", json!({"a": 2})).unwrap();
    let err = writer.flush().expect_err("the failure must surface");
    assert!(err.to_string().contains("kv"), "{err}");
    assert!(writer.flush().is_ok(), "the error is reported once, then cleared");
    let mut doc = Document::new("After".into(), None, "blank".into(), "#fff".into());
    doc.pages = vec![page("p", 1, 5)];
    writer.save_doc(doc.clone(), 0).unwrap();
    writer.flush().unwrap();
    assert!(Store::open(dir.path()).unwrap().read_doc(&doc.id).unwrap().is_some());
}

// ---- legacy importer ----

fn legacy_fixture(root: &Path) -> std::path::PathBuf {
    let assets = root.join("state.assets");
    fs::create_dir_all(&assets).unwrap();
    fs::write(assets.join("img_0123456789abcdef.png"), b"\x89PNG fake picture one").unwrap();
    fs::write(assets.join("img_fedcba9876543210.jpg"), b"fake jpeg two").unwrap();
    let pdf = format!("pdf_{}.pdf", "ab".repeat(16));
    fs::write(assets.join(&pdf), b"%PDF-1.4 fake").unwrap();
    let mut library = seed().to_value();
    let image = |id: &str, asset: &str| json!({"id":id,"type":"image","asset":asset,"x":10,"y":10,"w":100,"h":80});
    library["docs"][0]["pages"][0]["items"].as_array_mut().unwrap().extend([
        image("i1", "img_0123456789abcdef.png"),
        image("i2", "img_0123456789abcdef.png"), // same asset twice
        image("i3", "img_fedcba9876543210.jpg"),
        image("gone", "img_1111111111111111.png"), // missing file
        image("evil", "../../etc/passwd"),         // not a legal name
    ]);
    library["docs"][1]["pdfAsset"] = json!(pdf);
    library["savedElements"] = json!([{"id":"se","name":"saved","items":[image("i4","img_fedcba9876543210.jpg")]}]);
    let state = root.join("state.json");
    fs::write(&state, serde_json::to_vec(&library).unwrap()).unwrap();
    state
}

#[test]
fn the_importer_copies_dedupes_rewrites_and_reports_problem_assets() {
    let src = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let state = legacy_fixture(src.path());
    let before = fs::read(&state).unwrap();
    let mut store = Store::open(out.path()).unwrap();
    let report = import_legacy(&state, &mut store).unwrap();
    assert_eq!(report.assets_copied, 3, "two pictures and one PDF, the repeated picture is copied once");
    assert_eq!(report.assets_missing, ["img_1111111111111111.png"]);
    assert_eq!(report.assets_rejected, ["../../etc/passwd"]);
    assert!(report.mismatches.is_empty(), "{:?}", report.mismatches);
    assert_eq!(report.degraded, 0);

    let library = store.load_library().unwrap();
    let names: Vec<String> = library.docs[0]
        .pages[0]
        .items
        .iter()
        .filter_map(|i| if let Item::Image(i) = i { Some(i.asset.clone()) } else { None })
        .collect();
    assert_eq!(names.len(), 5);
    assert_eq!(names[0], names[1], "identical pictures share one stored asset");
    assert_ne!(names[0], names[2]);
    assert!(store.has_asset(&names[0]).unwrap() && store.has_asset(&names[2]).unwrap());
    assert_eq!(names[3], "img_1111111111111111.png", "an unresolved reference is kept, never invented");
    assert_eq!(names[4], "../../etc/passwd");
    assert_eq!(store.alias("img_0123456789abcdef.png").unwrap().unwrap(), names[0].split('.').next().unwrap());
    let pdf = library.docs[1].pdf_asset().unwrap();
    assert!(pdf.ends_with(".pdf") && store.has_asset(pdf).unwrap());
    assert_eq!(library.extra["savedElements"][0]["items"][0]["asset"], json!(names[2]), "saved elements are rewritten too");
    assert_eq!(fs::read(&state).unwrap(), before, "the legacy file is never modified");
}

#[test]
fn importing_twice_is_safe() {
    let src = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let state = legacy_fixture(src.path());
    let mut store = Store::open(out.path()).unwrap();
    let first = import_legacy(&state, &mut store).unwrap();
    let second = import_legacy(&state, &mut store).unwrap();
    assert_eq!((first.docs, first.items, first.points), (second.docs, second.items, second.points));
    assert!(second.mismatches.is_empty());
    assert_eq!(store.asset_count().unwrap(), 3);
    assert_eq!(store.load_library().unwrap().docs.len(), 7);
}

#[test]
fn a_damaged_state_file_is_an_error_and_nothing_is_written() {
    let src = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let state = src.path().join("state.json");
    fs::write(&state, b"{\"docs\": [ {\"id\": \"d\" ").unwrap();
    let mut store = Store::open(out.path()).unwrap();
    assert!(import_legacy(&state, &mut store).is_err());
    assert!(store.load_library().unwrap().docs.is_empty());
}

#[test]
fn items_with_absurd_numbers_are_dropped_like_the_legacy_loader_did() {
    let src = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let mut library = seed().to_value();
    library["docs"][0]["pages"][0]["items"].as_array_mut().unwrap().push(json!({"id":"bad","type":"shape","kind":"line","x1":1e15,"y1":0,"x2":1,"y2":1}));
    let state = src.path().join("state.json");
    fs::write(&state, serde_json::to_vec(&library).unwrap()).unwrap();
    let mut store = Store::open(out.path()).unwrap();
    let report = import_legacy(&state, &mut store).unwrap();
    assert_eq!(report.dropped, 1);
    let loaded = store.load_library().unwrap();
    assert!(!loaded.docs[0].pages[0].items.iter().any(|i| i.id() == Some("bad")));
}

// ---- scale ----

fn synthetic(docs: usize, pages: usize, strokes: usize, pts: usize) -> Library {
    let mut library = Library::empty();
    for d in 0..docs {
        let mut doc = Document::new(format!("Synthetic {d}"), None, "ruled".into(), "#ffffff".into());
        doc.id = format!("d_{d}");
        doc.pages = (0..pages).map(|p| page(&format!("d{d}p{p}"), strokes, pts)).collect();
        library.docs.push(doc);
    }
    library
}

#[test]
fn a_2000_page_library_saves_loads_and_edits_quickly() {
    let library = synthetic(40, 50, 20, 100); // 2,000 pages, 40,000 strokes, 4,000,000 points
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();

    let t = Instant::now();
    store.save_library(&library).unwrap();
    let save_ms = t.elapsed().as_millis();
    let size = fs::metadata(dir.path().join(DB_FILE)).unwrap().len() + fs::metadata(dir.path().join(format!("{DB_FILE}-wal"))).map_or(0, |m| m.len());

    let t = Instant::now();
    let loaded = store.load_library().unwrap();
    let load_ms = t.elapsed().as_millis();
    assert_eq!(loaded.docs.len(), 40);
    assert_eq!(loaded.docs.iter().map(|d| d.pages.len()).sum::<usize>(), 2000);

    let mut times = Vec::new();
    let target = library.docs[7].pages[13].clone();
    for _ in 0..30 {
        let t = Instant::now();
        store.write_page("d_7", 13, &target).unwrap();
        times.push(t.elapsed().as_secs_f64() * 1000.);
    }
    times.sort_by(f64::total_cmp);
    let t = Instant::now();
    let one = store.read_page("d_7", &target.id).unwrap().unwrap();
    let read_page_ms = t.elapsed().as_secs_f64() * 1000.;
    assert_eq!(one.items.len(), target.items.len());
    println!(
        "2000 pages / 4M points: save {save_ms} ms, load {load_ms} ms, db {:.1} MB, one-page write median {:.2} ms max {:.2} ms, one-page read {read_page_ms:.2} ms",
        size as f64 / 1e6,
        times[times.len() / 2],
        times[times.len() - 1]
    );
    assert!(save_ms < 120_000 && load_ms < 120_000, "generous bound for unoptimised test builds");
    assert!(size < 200_000_000);
}

#[test]
fn a_json_library_this_large_would_have_been_far_bigger() {
    let library = synthetic(2, 10, 20, 100);
    let json_len = serde_json::to_vec(&library.to_value()).unwrap().len();
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    store.save_library(&library).unwrap();
    drop(store);
    let db = fs::metadata(dir.path().join(DB_FILE)).unwrap().len();
    // the wal may still hold pages; reopen to checkpoint on close is not guaranteed, so compare with the larger of both files
    let wal = fs::metadata(dir.path().join(format!("{DB_FILE}-wal"))).map_or(0, |m| m.len());
    println!("JSON {json_len} bytes vs database {} bytes", db.max(wal));
    assert!((db.max(wal) as usize) * 2 < json_len);
    let _ = Value::Null;
}
