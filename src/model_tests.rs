use super::*;

#[test]
fn cover_appearance_survives_notebook_export_and_keeps_legacy_cover() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cover.json");
    let mut doc = Document::new("Cover".into(), None, "music".into(), "#fbf5e4".into());
    doc.extra.insert("cover".into(), json!("forest"));
    assert_eq!(doc.cover_style(), CoverStyle::Classic);
    assert!(!doc.extra.contains_key("coverColor"));
    doc.set_cover(CoverStyle::Framed, Some("#126b68"));
    save_notebook(&path, &doc)?;
    let restored = load_notebook(&path)?;
    assert_eq!(restored.cover_style(), CoverStyle::Framed);
    assert_eq!(restored.extra["coverColor"], "#126b68");
    assert_eq!(restored.extra["cover"], "forest");
    assert_eq!(restored.pages[0].template, "music");
    assert_eq!(restored.pages[0].color, "#fbf5e4");
    Ok(())
}

#[test]
fn notebook_original_export_preserves_full_document() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("original.json");
    let state = State::seed()?;
    let original = &state.docs[0];
    let value = json!({"format": "goodnotes-liquid-glass", "version": 2, "doc": original});
    fs::write(&path, serde_json::to_vec(&value)?)?;
    let doc = load_notebook(&path)?;
    save_notebook(&path, &doc)?;
    let saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(saved, value);
    Ok(())
}

#[test]
fn notebook_invalid_export_version_is_rejected() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("future.json");
    let state = State::seed()?;
    save_json(
        &path,
        &json!({"format": "goodnotes-liquid-glass", "version": 3, "doc": state.docs[0]}),
    )?;
    assert!(load_notebook(&path).is_err());
    Ok(())
}

#[test]
fn state_empty_library_survives_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let mut original = State::seed()?;
    original.docs.clear();
    save_json(&path, &original)?;
    assert_eq!(State::load(&path)?, original);
    Ok(())
}

#[test]
fn state_serialization_failure_keeps_previous_file() -> Result<()> {
    struct Fails;
    impl Serialize for Fails {
        fn serialize<S: serde::Serializer>(&self, _: S) -> std::result::Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("fixture serialization failure"))
        }
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let previous = State::seed()?;
    save_json(&path, &previous)?;
    assert!(save_json(&path, &Fails).is_err());
    assert_eq!(State::load(&path)?, previous);
    Ok(())
}

#[test]
fn rich_and_legacy_text_survive_state_and_notebook_round_trips() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let state_path = dir.path().join("state.json");
    let notebook_path = dir.path().join("notebook.json");
    let mut state = State::seed()?;
    let items = vec![
        json!({"id":"rich","type":"text","x":3,"y":4,"text":"سَلَام 123 abc 👩‍💻","runs":[
            {"start":0,"end":6,"color":"#cc1100","size":36,"font":"sans"},
            {"start":6,"end":18,"color":"#2255aa","size":20,"font":"mono"}
        ]}),
        json!({"id":"legacy","type":"text","text":"قديم\r\nnote","color":"#121212","size":24,"font":"sans"}),
    ];
    state.docs[0].pages[0].items = items.clone();
    save_json(&state_path, &state)?;
    assert_eq!(State::load(&state_path)?.docs[0].pages[0].items, items);
    save_notebook(&notebook_path, &state.docs[0])?;
    assert_eq!(load_notebook(&notebook_path)?.pages[0].items, items);
    Ok(())
}
