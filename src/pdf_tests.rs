use super::*;
#[path = "../tests/support/mod.rs"]
mod support;

use support::pdf_fixture;

#[test]
fn native_pdf_import_preserves_original_after_source_removal() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("fixture.pdf");
    let assets = temp.path().join("assets");
    let original = pdf_fixture();
    fs::write(&source, &original)?;
    let doc = import(&source, &assets, None)?;
    fs::remove_file(&source)?;
    let asset = asset_path(
        &assets,
        doc.extra["pdfAsset"].as_str().expect("asset reference"),
    )
    .expect("valid asset");
    assert_eq!(fs::read(&asset)?, original.as_bytes());
    let [page] = doc.pages.as_slice() else {
        panic!("fixture should import exactly one page");
    };
    assert_eq!(page.extra["pdfPage"], 0);
    let [width, height]: [f32; 2] = serde_json::from_value(page.extra["pdfSize"].clone())?;
    assert!(height > 0. && (width / height - 2.).abs() < 0.01);
    Ok(())
}

#[test]
fn thumbnail_reuses_small_raster_without_displacing_the_page_texture() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let state = temp.path().join("state.json");
    let mut doc = Document::new("PDF".into(), None, "blank".into(), "#ffffff".into());
    let asset = "pdf_00000000000000000000000000000001.pdf";
    doc.extra
        .insert("pdfAsset".into(), serde_json::json!(asset));
    let page = &mut doc.pages[0];
    page.extra.insert("pdfPage".into(), serde_json::json!(0));
    let path = asset_path(&asset_root(&state), asset).expect("valid asset");
    let ctx = Context::default();
    let page_texture = ctx.load_texture(
        "full page",
        ColorImage::filled([1, 1], eframe::egui::Color32::WHITE),
        TextureOptions::LINEAR,
    );
    let page_id = page_texture.id();
    let mut pdf = Pdf::default();
    pdf.pages.cached.push_back((
        Key {
            path: path.clone(),
            index: 0,
            width: 512,
        },
        Ok(page_texture),
    ));
    let (sender, receiver) = mpsc::channel();
    sender.send(Ok(ColorImage::filled(
        [128, 64],
        eframe::egui::Color32::WHITE,
    )))?;
    pdf.thumbnails.rendering = vec![(
        Key {
            path,
            index: 0,
            width: 128,
        },
        receiver,
    )];
    let page = &doc.pages[0];
    let thumbnail = pdf
        .thumbnail(&ctx, &state, &doc, page, 100.)?
        .expect("thumbnail ready");
    assert_ne!(thumbnail, page_id);
    assert_eq!(
        pdf.thumbnail(&ctx, &state, &doc, page, 100.)?,
        Some(thumbnail)
    );
    assert_eq!(pdf.texture(&ctx, &state, &doc, page, 512.)?, Some(page_id));
    Ok(())
}

#[test]
fn native_pdf_invalid_file_creates_no_asset() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("broken.pdf");
    let assets = temp.path().join("assets");
    fs::write(&path, "invalid PDF")?;
    assert!(import(&path, &assets, None).is_err());
    assert!(!assets.exists());
    Ok(())
}

#[test]
fn pdf_notebook_bundle_restores_original_and_annotations_in_separate_library() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let original = temp.path().join("original.pdf");
    fs::write(&original, pdf_fixture())?;
    let source = temp.path().join("source.json");
    let target = temp.path().join("target.json");
    let mut doc = import(&original, &asset_root(&source), None)?;
    let note = json!({"id":"mark","type":"stroke","pts":[[10,20,0.5],[30,40,0.5]]});
    doc.pages[0].items.push(note.clone());
    let bundle = temp.path().join("portable.json");
    save_portable_notebook(&bundle, &source, &doc)?;
    let restored = load_portable_notebook(&bundle, &target)?;
    let asset = restored.extra["pdfAsset"].as_str().expect("restored asset");
    let path = asset_path(&asset_root(&target), asset).expect("asset is inside new library");
    assert_eq!(fs::read(&original)?, fs::read(path)?);
    assert_eq!(restored.pages[0].items, vec![note]);
    assert_ne!(restored.extra["pdfAsset"], doc.extra["pdfAsset"]);
    Ok(())
}

#[test]
fn legacy_pdf_export_with_missing_asset_reports_missing_file() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("legacy.json");
    let mut doc = Document::new("PDF".into(), None, "blank".into(), "#ffffff".into());
    doc.kind = "pdf".into();
    doc.extra
        .insert("pdfAsset".into(), json!(format!("{}.pdf", id("pdf"))));
    crate::model::save_notebook(&path, &doc)?;
    let result = load_portable_notebook(&path, &temp.path().join("library.json"));
    assert_eq!(
        result
            .expect_err("missing asset")
            .downcast_ref::<io::Error>()
            .map(io::Error::kind),
        Some(io::ErrorKind::NotFound)
    );
    Ok(())
}

#[test]
fn legacy_import_with_missing_picture_does_not_publish_pdf_asset() -> Result<()> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let temp = tempfile::tempdir()?;
    let bundle = temp.path().join("legacy.json");
    let target = temp.path().join("target.json");
    let original = temp.path().join("original.pdf");
    fs::write(&original, pdf_fixture())?;
    let mut doc = import(&original, &asset_root(&bundle), None)?;
    doc.pages[0].items.push(json!({
        "id":"missing-picture","type":"image","asset":"invalid-path/asset.png",
        "x":0,"y":0,"w":10,"h":10
    }));
    let mut value = serde_json::to_value(doc)?;
    value["pdfBase64"] = json!(STANDARD.encode(pdf_fixture()));
    fs::write(&bundle, serde_json::to_vec(&value)?)?;

    assert!(load_portable_notebook(&bundle, &target).is_err());
    assert!(!asset_root(&target).exists());
    Ok(())
}
