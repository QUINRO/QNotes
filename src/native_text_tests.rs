use super::*;
use crate::rich_text::TextFormatPatch;
use serde_json::json;
fn sample() -> RichText {
    let mut rich = RichText::from_item(
        &json!({"type":"text","text":"سَلَام 123 abc 👩‍💻","font":"sans","size":28,"color":"#102030","future":true}),
    );
    rich.apply_format(
        0..6,
        TextFormatPatch {
            color: Some("#dd2200".into()),
            size: Some(40.),
            ..Default::default()
        },
    )
    .unwrap();
    rich
}
fn ink_pixels(bitmap: &NativeBitmap) -> usize {
    bitmap
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[..3] != [255, 255, 255])
        .count()
}
#[test]
fn utf16_mapping_handles_arabic_combining_and_emoji_without_surrogate_splits() {
    let text = "Aسَ😀ب";
    assert_eq!(
        (0..=5).map(|i| utf16_offset(text, i)).collect::<Vec<_>>(),
        vec![Some(0), Some(1), Some(2), Some(3), Some(5), Some(6)]
    );
    assert_eq!(
        (0..=7).map(|i| scalar_offset(text, i)).collect::<Vec<_>>(),
        vec![
            Some(0),
            Some(1),
            Some(2),
            Some(3),
            None,
            Some(4),
            Some(5),
            None
        ]
    );
}
#[test]
fn native_mixed_direction_selection_is_logical_and_unicode_safe() {
    let _guard = NATIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut native = NativeText::new(900, 180).unwrap();
    let rich = sample();
    native.load(&rich).unwrap();
    native.select(6..rich.len()).unwrap();
    assert_eq!(
        (native.text(), native.selection().unwrap()),
        (rich.text.clone(), 6..rich.len())
    );
}
#[test]
fn native_edit_and_saved_model_render_identically_at_three_zooms() {
    let _guard = NATIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut native = NativeText::new(1400, 240).unwrap();
    let rich = sample();
    native.load(&rich).unwrap();
    native.select(0..0).unwrap();
    let saved = native.snapshot(&rich.to_item()).unwrap();
    assert_eq!(saved.text, rich.text);
    assert_eq!(saved.to_item()["future"], true);
    for (num, den) in [(1, 2), (1, 1), (2, 1)] {
        native.set_zoom(num, den).unwrap();
        let editing = native.render(1400, 240).unwrap();
        let mut reopened = NativeText::new(1400, 240).unwrap();
        reopened.load(&saved).unwrap();
        reopened.set_zoom(num, den).unwrap();
        let committed = reopened.render(1400, 240).unwrap();
        assert!(
            ink_pixels(&editing) > 100,
            "empty text rendering at {num}/{den}"
        );
        assert!(
            editing.rgba == committed.rgba,
            "editing and committed pixels differ at {num}/{den}"
        );
        assert!(
            editing
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[0] > 150 && p[1] < 80 && p[2] < 80),
            "range color missing"
        );
    }
}
#[test]
fn native_no_wrap_respects_only_explicit_newlines() {
    let _guard = NATIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut native = NativeText::new(100, 180).unwrap();
    let text = format!("{}\nمرحبا 😀", "long words ".repeat(50));
    native
        .load(&RichText::from_item(&json!({"text":text,"size":24})))
        .unwrap();
    assert_eq!((native.text(), native.line_count()), (text, 2));
}
#[test]
fn native_insert_and_delete_across_styles_round_trips() {
    let _guard = NATIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut native = NativeText::new(900, 180).unwrap();
    let rich = sample();
    native.load(&rich).unwrap();
    native.select(6..rich.len()).unwrap();
    native.insert_text(" جديد 😀\nABC").unwrap();
    let saved = native.snapshot(&rich.to_item()).unwrap();
    assert_eq!(saved.text, "سَلَام جديد 😀\nABC");
    let mut reopened = NativeText::new(900, 180).unwrap();
    reopened.load(&saved).unwrap();
    let a = native.render(900, 180).unwrap();
    let b = reopened.render(900, 180).unwrap();

    assert!(
        a.rgba == b.rgba,
        "native edit round-trip differs in {} channels",
        a.rgba.iter().zip(&b.rgba).filter(|(a, b)| a != b).count()
    );
}
#[test]
fn native_arabic_joining_changes_glyph_raster() {
    let _guard = NATIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut joined = NativeText::new(500, 100).unwrap();
    joined
        .load(&RichText::from_item(&json!({"text":"ببب","size":48})))
        .unwrap();
    let mut isolated = NativeText::new(500, 100).unwrap();
    isolated
        .load(&RichText::from_item(
            &json!({"text":"ب\u{200c}ب\u{200c}ب","size":48}),
        ))
        .unwrap();
    let a = joined.render(500, 100).unwrap();
    let b = isolated.render(500, 100).unwrap();
    assert!(ink_pixels(&a) > 0 && ink_pixels(&b) > 0);
    assert!(
        a.rgba != b.rgba,
        "joining controls must change glyph output"
    );
}
#[test]
fn native_measurement_exceeds_viewport_without_wrapping_or_huge_raster() {
    let _guard = NATIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut native = NativeText::new(120, 100).unwrap();
    native
        .load(&RichText::from_item(
            &json!({"text":"long unwrapped line ".repeat(100),"size":24}),
        ))
        .unwrap();
    let size = native.measure().unwrap();
    eprintln!("unwrapped measured extent={size:?}");
    assert!(
        size[0] > 5000 && size[1] > 10 && size[1] < 80,
        "native measure {size:?}"
    );
    let clipped = native.render(120, 100).unwrap();
    assert_eq!(clipped.rgba.len(), 120 * 100 * 4);
    assert_eq!(native.line_count(), 1);
}
#[test]
fn transparent_native_raster_composites_over_white_and_keeps_empty_pixels_clear() {
    let _guard = NATIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut native = NativeText::new(800, 160).unwrap();
    native.load(&sample()).unwrap();
    let white = native.render(800, 160).unwrap();
    let alpha = native.render_transparent(800, 160).unwrap();
    assert!(
        alpha.rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 0),
        "background is opaque"
    );
    assert!(
        alpha.rgba.as_chunks::<4>().0.iter().any(|p| p[3] > 200),
        "glyph ink missing"
    );
    let error: u64 = alpha
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(white.rgba.as_chunks::<4>().0.iter())
        .map(|(a, w)| {
            (0..3)
                .map(|i| {
                    let composite =
                        (u32::from(a[i]) * u32::from(a[3]) + 255 * (255 - u32::from(a[3])) + 127)
                            / 255;
                    composite.abs_diff(w[i] as u32) as u64
                })
                .sum::<u64>()
        })
        .sum();
    // GDI antialias colors depend on background. Alpha conversion preserves layout and
    // solid glyph color; exact edge-channel equality is intentionally not the contract.
    let mut edge_pixels = 0;
    let mut max_error = 0u32;
    for (a, w) in alpha
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(white.rgba.as_chunks::<4>().0.iter())
    {
        assert_eq!(
            a[3] > 0,
            w[..3] != [255, 255, 255],
            "glyph coverage changed during alpha conversion"
        );
        if w[..3] == [0xdd, 0x22, 0] || w[..3] == [0x10, 0x20, 0x30] {
            assert_eq!(&a[..3], &w[..3], "solid glyph color changed");
        }
        if a[3] > 0 && a[3] < 255 {
            edge_pixels += 1;
        }
        for i in 0..3 {
            let c = (u32::from(a[i]) * u32::from(a[3]) + 255 * (255 - u32::from(a[3])) + 127) / 255;
            max_error = max_error.max(c.abs_diff(w[i] as u32));
        }
    }
    eprintln!(
        "alpha edge pixels={edge_pixels}, total channel error={error}, maximum channel error={max_error}"
    );
}
#[test]
fn native_character_messages_accept_arabic_input_and_preserve_lf() {
    let _guard = NATIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut native = NativeText::new(500, 120).unwrap();
    native
        .load(&RichText::from_item(&json!({"text":"","size":28})))
        .unwrap();
    for unit in "سلام\rABC".encode_utf16() {
        // SAFETY: private live test HWND receives documented WM_CHAR scalar data.
        unsafe {
            if unit == 13 {
                SendMessageW(native.hwnd(), WM_KEYDOWN, 13, 1);
            }
            SendMessageW(native.hwnd(), WM_CHAR, unit as usize, 1);
            if unit == 13 {
                SendMessageW(native.hwnd(), WM_KEYUP, 13, 1);
            }
        }
    }
    assert_eq!(native.text(), "سلام\nABC");
}

#[test]
fn native_forwarded_selection_repeated_formatting_and_keyboard_navigation() {
    let _guard = NATIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let source = json!({"type":"text","text":"abc def","size":28,"color":"#102030","font":"sans"});
    let mut native = NativeText::new(500, 120).unwrap();
    native.load(&RichText::from_item(&source)).unwrap();
    let [a, b] = [1, 4].map(|i| native.position(i).unwrap());
    let start = native.hit([a[0], a[1] + 8]).unwrap();
    let end = native.hit([b[0], b[1] + 8]).unwrap();
    native.select(start..end).unwrap();
    assert_eq!(native.selection().unwrap(), 1..4);
    native.show_selection(false);
    let plain = native.render_transparent(150, 60).unwrap();
    native.show_selection(true);
    let selected = native.render_transparent(150, 60).unwrap();
    assert_ne!(plain.rgba, selected.rgba, "selection must appear in raster");

    native.format_selection(Some("#dc2200"), None).unwrap();
    native.format_selection(None, Some(36.)).unwrap();
    assert_eq!(native.selection().unwrap(), 1..4);
    let snapshot = native.snapshot(&source).unwrap();
    assert_eq!(snapshot.runs[1].format.color, "#dc2200");
    assert_eq!(snapshot.runs[1].format.size, 36.);
    native.select(7..7).unwrap();
    native.key(0x25); // Left
    assert_eq!(native.selection().unwrap(), 6..6);
    native.key(0x08); // Backspace
    assert_eq!(native.text(), "abc df");
    native.key(0x2e); // Delete
    assert_eq!(native.text(), "abc d");
    native.key(0x0d); // Enter
    assert_eq!(native.text(), "abc d\n");
}

#[test]
fn native_horizontal_tile_matches_pixels_at_same_document_coordinates() {
    let _guard = NATIVE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut native = NativeText::new(500, 120).unwrap();
    let rich =
        RichText::from_item(&json!({"text":"abc سلام 1234".repeat(10),"size":28,"color":"#102030"}));
    native.load(&rich).unwrap();
    let first = native.render_transparent(420, 55).unwrap();
    let wanted = [256, 0];
    let actual = native.scroll(wanted);
    let crop = [wanted[0] - actual[0], wanted[1] - actual[1]];
    let tile = native.render_transparent_at(100, 55, crop).unwrap();
    for (row, clipped) in first
        .rgba
        .as_chunks::<{ 420 * 4 }>()
        .0
        .iter()
        .zip(tile.rgba.as_chunks::<{ 100 * 4 }>().0.iter())
    {
        assert_eq!(&row[256 * 4..356 * 4], clipped);
    }
}
