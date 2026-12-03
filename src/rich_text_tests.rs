use super::*;
use serde_json::json;

#[test]
fn legacy_item_preserves_style_text_and_unknown_fields() {
    let item = json!({"type":"text","text":"مرحبا A😀","color":"#123456","font":"hand","size":31,"x":19,"future":{"flag":true}});
    let rich = RichText::from_item(&item);
    assert_eq!(
        rich.runs,
        vec![FormatRun {
            start: 0,
            end: 8,
            format: TextFormat {
                color: "#123456".into(),
                font: "hand".into(),
                size: 31.
            }
        }]
    );
    let result = rich.to_item();
    for (key, value) in item.as_object().unwrap() {
        assert_eq!(&result[key], value, "{key}");
    }
}

#[test]
fn overlapping_format_updates_only_selected_properties_and_merges_neighbors() {
    let mut rich =
        RichText::from_item(&json!({"text":"abcdef","size":20,"color":"#000000","font":"sans"}));
    rich.apply_format(
        1..5,
        TextFormatPatch {
            color: Some("#ff0000".into()),
            ..Default::default()
        },
    )
    .unwrap();
    rich.apply_format(
        2..4,
        TextFormatPatch {
            size: Some(40.),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        rich.runs
            .iter()
            .map(|r| (r.start, r.end, r.format.color.as_str(), r.format.size))
            .collect::<Vec<_>>(),
        vec![
            (0, 1, "#000000", 20.),
            (1, 2, "#ff0000", 20.),
            (2, 4, "#ff0000", 40.),
            (4, 5, "#ff0000", 20.),
            (5, 6, "#000000", 20.)
        ]
    );
    rich.apply_format(
        0..6,
        TextFormatPatch {
            color: Some("#000000".into()),
            size: Some(20.),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!((rich.text.as_str(), rich.runs.len()), ("abcdef", 1));
}

#[test]
fn edits_at_style_boundaries_preserve_unicode_and_neighbor_styles() {
    let mut rich = RichText::from_item(&json!({"text":"A😀بC","color":"#000000"}));
    rich.apply_format(
        1..3,
        TextFormatPatch {
            color: Some("#ff0000".into()),
            ..Default::default()
        },
    )
    .unwrap();
    rich.replace(1..1, "س").unwrap(); // left-affinity at insertion boundary
    assert_eq!(rich.text, "Aس😀بC");
    assert_eq!(
        rich.runs
            .iter()
            .map(|r| (r.start, r.end, r.format.color.as_str()))
            .collect::<Vec<_>>(),
        vec![(0, 2, "#000000"), (2, 4, "#ff0000"), (4, 5, "#000000")]
    );
    rich.replace(1..4, "").unwrap();
    assert_eq!(
        (rich.text.as_str(), rich.runs.len(), rich.runs[0].end),
        ("AC", 1, 2)
    );
}

#[test]
fn reload_normalizes_overlaps_and_retains_unformatted_gaps() {
    let item = json!({"text":"abcde","size":20,"runs":[{"start":1,"end":4,"color":"#ff0000","font":"mono","size":30},{"start":2,"end":3,"color":"#00ff00","font":"mono","size":30}]});
    let rich = RichText::from_item(&item);
    assert_eq!(
        rich.runs
            .iter()
            .map(|r| (r.start, r.end))
            .collect::<Vec<_>>(),
        vec![(0, 1), (1, 2), (2, 3), (3, 4), (4, 5)]
    );
    assert_eq!(RichText::from_item(&rich.to_item()).runs, rich.runs);
}

#[test]
fn invalid_edits_are_atomic_and_empty_text_keeps_default_style() {
    let mut rich = RichText::from_item(&json!({"text":"😀","color":"#123456"}));
    let before = rich.clone();
    assert!(rich.replace(0..2, "x").is_err());
    assert_eq!(rich, before);
    assert!(
        rich.apply_format(
            0..1,
            TextFormatPatch {
                size: Some(f32::NAN),
                ..Default::default()
            }
        )
        .is_err()
    );
    assert_eq!(rich, before);
    rich.replace(0..1, "").unwrap();
    rich.replace(0..0, "ب").unwrap();
    assert_eq!(rich.runs[0].format.color, "#123456");
}
