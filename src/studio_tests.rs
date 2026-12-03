use super::*;

#[test]
fn settings_sidebar_is_hidden_for_navigation_and_selection_tools() {
    for tool in ["lasso", "rectangle-selection", "hand", "laser"] {
        assert!(!tool_settings_sidebar_visible(tool), "{tool}");
    }
    for tool in ["ballpoint", "eraser", "shapes", "text"] {
        assert!(tool_settings_sidebar_visible(tool), "{tool}");
    }
}

#[test]
fn freehand_arrow_commits_a_simplified_editable_vector_item() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let mut studio = Studio::new(&egui::Context::default(), path.clone())?;
    studio.state.docs[0].pages[0].items.clear();
    studio.state.tools["shapes"]["kind"] = json!("freehand-arrow");
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(800., 600.)),
        zoom: 1.,
    };
    let points = vec![
        [20., 20., 0.5],
        [30., 20., 0.5],
        [40., 20., 0.5],
        [40., 30., 0.5],
        [40., 40., 0.5],
    ];
    studio.commit_pointer(0, canvas, "shapes", points.clone());
    let item = &studio.state.docs[0].pages[0].items[0];
    assert_eq!(item["type"], "shape");
    assert_eq!(item["kind"], "freehand-arrow");
    assert!(item["pts"].as_array().unwrap().len() > 3);
    assert_eq!(item["pts"][0][0], 20.);
    assert_eq!(item["pts"].as_array().unwrap().last().unwrap()[0], 40.);
    assert_eq!(item["headEnd"], "triangle");
    assert!(canvas.bounds(item).is_some());
    assert!(edit_geometry::select(
        item,
        canvas,
        &[[40., 30., 0.5]],
        false
    ));
    let (mut geometry, closed) = edit_geometry::geometry(item, canvas);
    assert!(!closed);
    let heads = edit_geometry::arrow_heads(item, &mut geometry, canvas.zoom);
    assert!(heads[0].points.len() > 3, "rounded arrowhead outline");
    assert!(heads[0].points.iter().all(|p| p.is_finite()));
    let saved = item.clone();
    let mut transformed = saved.clone();
    resize_item(&mut transformed, [20., 20.], 2.);
    let last = transformed["pts"].as_array().unwrap().len() - 1;
    assert_eq!(transformed["pts"][last][0], 60.);
    rotate_item(&mut transformed, [20., 20.], 0., 90.);
    assert!((transformed["pts"][last][0].as_f64().unwrap() + 20.).abs() < 0.001);
    assert!((transformed["pts"][last][1].as_f64().unwrap() - 60.).abs() < 0.001);
    studio.save(true);
    let reopened = Studio::new(&egui::Context::default(), path)?;
    assert_eq!(reopened.state.docs[0].pages[0].items[0], saved);
    studio.undo(0, false);
    assert!(studio.state.docs[0].pages[0].items.is_empty());
    Ok(())
}

#[test]
fn selection_actions_hide_unavailable_commands_and_reject_them_at_execution() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    studio.state.docs[0].pages[0].items = vec![
        json!({"id":"locked", "type":"stroke", "locked":true}),
        json!({"id":"photo", "type":"image"}),
        json!({"id":"ink", "type":"stroke", "groupId":"g"}),
    ];
    studio.selected = vec![0];
    let actions = studio.selection_actions(0);
    assert!(actions.allows("copy") && actions.allows("unlock"));
    for unavailable in ["delete", "cut", "group", "ungroup", "lock", "front", "back"] {
        assert!(!actions.allows(unavailable));
        studio.apply_selection_action(0, unavailable);
    }
    assert!(studio.history.is_empty());

    studio.selected = vec![0, 1, 2, 2, 500];
    let actions = studio.selection_actions(0);
    assert_eq!(actions.ink, [2]);
    assert!(actions.allows("group") && actions.allows("ungroup") && actions.allows("back"));
    assert!(!actions.allows("front"));
    studio.apply_selection_action(0, "front");
    assert!(studio.history.is_empty());
    studio.apply_selection_action(0, "unlock");
    let items = &studio.state.docs[0].pages[0].items;
    assert_eq!(items[0]["locked"], false);
    assert!(items[1].get("locked").is_none());
    Ok(())
}

#[test]
fn blank_pen_tap_clears_selection_and_drag_replays_the_first_sample() -> model::Result<()> {
    use pen::Phase::{Down, Move, Up};
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    let page = &mut studio.state.docs[0].pages[0];
    page.items =
        vec![json!({"id":"selected","type":"shape","kind":"rect","x":15.,"y":15.,"w":40.,"h":40.})];
    let original = page.items.clone();
    let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 600.));
    studio.touch_view = Some(TouchView {
        page: (0, 0),
        rect,
        viewport: rect,
        offset: egui::Vec2::ZERO,
        zoom: 1.,
    });
    let sample = |phase, x| pen::Sample {
        phase,
        position: egui::pos2(x, 200.),
        time_ms: None,
        pressure: 0.5,
        tilt: [0; 2],
        barrel: false,
        eraser: false,
    };
    let route = |studio: &mut Studio| {
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            studio.route_editor_dismissal(ctx, 0, rect)
        });
    };
    studio.selected = vec![0];
    studio
        .pen
        .push_test_samples([sample(Down, 200.), sample(Up, 202.)]);
    route(&mut studio);
    assert!(studio.selected.is_empty());
    assert!(studio.pen.drain().is_empty());
    assert_eq!(studio.state.docs[0].pages[0].items, original);
    assert!(studio.history.is_empty());

    studio.selected = vec![0];
    studio
        .pen
        .push_test_samples([sample(Down, 200.), sample(Move, 202.)]);
    route(&mut studio);
    assert!(studio.pen.drain().is_empty());
    studio
        .pen
        .push_test_samples([sample(Move, 210.), sample(Up, 230.)]);
    route(&mut studio);
    let replayed = studio.pen.drain();
    assert_eq!(
        replayed
            .iter()
            .map(|sample| sample.position.x)
            .collect::<Vec<_>>(),
        [200., 202., 210., 230.]
    );
    assert_eq!(studio.selected, [0]);
    Ok(())
}

#[test]
fn blank_mouse_click_consumes_popup_dismissal_then_clears_selection() -> model::Result<()> {
    use egui::{Event, Key, Modifiers, PointerButton};
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 600.));
    let frame = |studio: &mut Studio, events| {
        let _ = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                studio.route_editor_dismissal(ctx, 0, rect);
                assert!(ctx.input(|input| {
                    input
                        .events
                        .iter()
                        .all(|event| !matches!(event, Event::PointerButton { .. }))
                }));
            },
        );
    };
    let click = |pressed| Event::PointerButton {
        pos: egui::pos2(100., 200.),
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let escape = Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    studio.selected = vec![0];
    studio.tool_popup = Some("Pen");
    frame(&mut studio, vec![escape]);
    assert!(studio.tool_popup.is_none());
    assert_eq!(studio.selected, [0]);
    studio.tool_popup = Some("Pen");
    frame(&mut studio, vec![click(true), click(false)]);
    assert!(studio.tool_popup.is_none());
    assert_eq!(studio.selected, [0]);
    frame(&mut studio, vec![click(true), click(false)]);
    assert!(studio.selected.is_empty());
    assert!(studio.history.is_empty());
    Ok(())
}
use crate::canvas::hit_stroke;

#[test]
fn handwriting_layout_preview_is_non_destructive_and_commit_has_one_undo() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let mut studio = Studio::new(&egui::Context::default(), path.clone())?;
    studio.active = Some(0);
    let items: Vec<_> = [0., 15., 40.].into_iter().map(|x| {
        json!({"id":id("s"),"type":"stroke","tool":"ballpoint","pts":[[x,0.,0.3],[x+5.,20.,0.8]]})
    }).collect();
    studio.state.docs[0].pages[0].items.clone_from(&items);
    studio.selected = vec![0, 1, 2];
    studio.begin_handwriting_layout(&egui::Context::default(), 0);
    assert!(matches!(
        studio.dialog.take(),
        Some(Dialog::HandwritingLayout(_))
    ));
    assert_eq!(studio.state.docs[0].pages[0].items, items);

    studio.begin_handwriting_layout(&egui::Context::default(), 0);
    let Some(Dialog::HandwritingLayout(job)) = studio.dialog.take() else {
        panic!("handwriting preview should open");
    };
    assert!(job.available());
    studio.apply_handwriting_layout(job);
    let changed = &studio.state.docs[0].pages[0].items;
    assert_ne!(changed, &items);
    assert_eq!(&State::load(&path)?.docs[0].pages[0].items, changed);
    studio.undo(0, false);
    assert_eq!(studio.state.docs[0].pages[0].items, items);

    studio.selected = vec![0, 1, 2];
    studio.begin_handwriting_layout(&egui::Context::default(), 0);
    let Some(Dialog::HandwritingLayout(stale)) = studio.dialog.take() else {
        panic!("handwriting preview should open");
    };
    studio.state.docs[0].pages[0].items[1]["color"] = json!("#ff0000");
    studio.apply_handwriting_layout(stale);
    assert_eq!(studio.state.docs[0].pages[0].items[1]["color"], "#ff0000");
    assert_eq!(
        studio.state.docs[0].pages[0].items[1]["pts"],
        items[1]["pts"]
    );
    Ok(())
}

#[test]
fn notebook_default_title_skips_existing_names_outside_trash() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    assert_eq!(studio.available_notebook_title(), "New Notebook");
    for title in ["new notebook", "New Notebook 1"] {
        studio.state.docs.push(Document::new(
            title.into(),
            None,
            "blank".into(),
            "#ffffff".into(),
        ));
    }
    assert_eq!(studio.available_notebook_title(), "New Notebook 2");
    studio
        .state
        .docs
        .last_mut()
        .unwrap()
        .extra
        .insert("trashed".into(), json!(true));
    assert_eq!(studio.available_notebook_title(), "New Notebook 1");
    Ok(())
}

#[test]
fn notebook_creation_rechecks_the_default_after_a_background_import() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    studio.state.docs.clear();
    studio.draft = studio.available_notebook_title();
    studio.notebook_default_title = Some(studio.draft.clone());
    studio.template = "cornell".into();
    studio.paper = "#fbf5e4".into();
    studio.cover_draft = (model::CoverStyle::Solid, Some("#126b68".into()));
    studio.state.docs.push(Document::new(
        studio.draft.clone(),
        None,
        "blank".into(),
        "#ffffff".into(),
    ));
    studio.create_notebook();
    let notebook = &studio.state.docs[1];
    assert_eq!(notebook.title, "New Notebook 1");
    assert_eq!(notebook.pages[0].template, "cornell");
    assert_eq!(notebook.pages[0].color, "#fbf5e4");
    assert_eq!(notebook.cover_style(), model::CoverStyle::Solid);
    assert_eq!(notebook.extra["coverColor"], "#126b68");

    studio.draft = "  My title  ".into();
    assert_eq!(studio.notebook_title_for_creation(), "My title");
    Ok(())
}

#[test]
fn recolor_only_changes_selected_unlocked_strokes_and_undo_restores_them() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    let original = vec![
        json!({"type":"stroke","color":"#111111","pts":[[1,2,0.4]],"size":2}),
        json!({"type":"stroke","color":"#111111","locked":true}),
        json!({"type":"text","color":"#111111"}),
        json!({"type":"stroke","color":"#111111"}),
    ];
    studio.state.docs[0].pages[0].items = original.clone();
    studio.selected = vec![0, 1, 2];
    studio.recolor_selection(0, "#3b82f6");
    let items = &studio.state.docs[0].pages[0].items;
    assert_eq!(items[0]["color"], "#3b82f6");
    assert_eq!(items[0]["pts"], original[0]["pts"]);
    assert_eq!(&items[1..], &original[1..]);
    studio.undo(0, false);
    assert_eq!(studio.state.docs[0].pages[0].items, original);
    Ok(())
}

#[test]
fn pen_hold_keeps_preview_through_drag_and_commits_once() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio.tool = "ballpoint".into();
    studio.state.settings["drawAndHold"] = json!(true);
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(300., 300.)),
        zoom: 1.,
    };
    let sample = |phase, x, y| pen::Sample {
        phase,
        position: egui::pos2(x, y),
        time_ms: None,
        pressure: 0.5,
        tilt: [0, 0],
        barrel: false,
        eraser: false,
    };
    let start_hold = |studio: &mut Studio| {
        studio.native_pen_input(
            0,
            canvas,
            [
                sample(pen::Phase::Down, 10., 10.),
                sample(pen::Phase::Move, 90., 10.),
            ],
            |_, _| true,
        );
        studio.pen_hold_motion = edit_geometry::HoldMotion::default();
        studio.pen_hold_motion.observe(
            std::time::Instant::now() - std::time::Duration::from_secs(1),
            None,
            egui::pos2(90., 10.),
        );
        studio.held_pen_shape = studio.recognize_pen_hold(canvas);
        assert_eq!(studio.held_pen_item().unwrap()["kind"], "line");
    };
    let initial_items = studio.state.docs[0].pages[0].items.len();
    start_hold(&mut studio);
    studio.native_pen_input(0, canvas, [sample(pen::Phase::Move, 120., 40.)], |_, _| {
        true
    });
    assert_eq!(studio.held_pen_item().unwrap()["y2"], 40.);
    studio.native_pen_input(0, canvas, [sample(pen::Phase::Up, 130., 55.)], |_, _| true);
    let items = &studio.state.docs[0].pages[0].items;
    assert_eq!(items.len(), initial_items + 1);
    assert_eq!(items.last().unwrap()["type"], "shape");
    assert_eq!(items.last().unwrap()["y2"], 55.);
    studio.undo(0, false);
    assert_eq!(studio.state.docs[0].pages[0].items.len(), initial_items);
    start_hold(&mut studio);
    studio.native_pen_input(
        0,
        canvas,
        [sample(pen::Phase::Cancel, 120., 40.)],
        |_, _| true,
    );
    assert!(studio.held_pen_shape.is_none());
    assert_eq!(studio.state.docs[0].pages[0].items.len(), initial_items);
    Ok(())
}

#[test]
fn interpolation_fast_motion_preserves_pressure_and_endpoint() {
    let mut result = Vec::new();
    interpolate([0., 0., 0.1], [60., 80., 0.9], &mut result);
    assert_eq!(result.len(), 36);
    let last = result.last().expect("interpolated endpoint");
    assert_eq!([last[0], last[1]], [60., 80.]);
    assert!((last[2] - 0.9).abs() < f32::EPSILON);
    assert!(result.windows(2).all(|pair| pair[0][2] <= pair[1][2]));
}

#[test]
fn eraser_sparse_stroke_hits_between_samples() {
    let stroke = json!({"type":"stroke","size":4,"pts":[[10.,10.,0.1],[110.,10.,0.9]]});
    assert!(hit_stroke(&stroke, egui::pos2(60., 14.), 2.));
    assert!(!hit_stroke(&stroke, egui::pos2(60., 14.01), 2.));
}

#[test]
fn schedule_again_preserves_repetition_count_and_resets_due() {
    let mut card = json!({"id":"test","reps":3,"ease":1.4,"interval":4,"due":0});
    schedule(&mut card, "Again", 1_000_000);
    assert_eq!(
        card,
        json!({"id":"test","reps":3,"ease":1.3,"interval":0.0,"due":1_000_000})
    );
}

#[test]
fn partial_eraser_splits_crossed_ink_and_preserves_protected_objects() {
    let ink =
        json!({"id":"s","type":"stroke","size":2,"style":"dashed","pts":[[0,0,0.2],[100,0,0.8]]});
    let protected = [
        json!({"id":"t","type":"text","x":45,"y":0,"text":"safe"}),
        json!({"id":"i","type":"image","x":45,"y":0,"w":10,"h":10}),
        json!({"id":"l","type":"stroke","locked":true,"size":2,"pts":[[0,0,0.2],[100,0,0.8]]}),
    ];
    let mut items = vec![ink];
    items.extend(protected.iter().cloned());
    edit_geometry::erase(&mut items, &[[50., -10., 0.5], [50., 10., 0.5]], 4., true);
    assert_eq!(&items[2..], &protected);
    assert!(items[..2].iter().all(|item| item["style"] == "dashed"));
    assert!(
        items[0]["pts"]
            .as_array()
            .expect("left run")
            .iter()
            .all(|p| p[0].as_f64().expect("x") < 45.)
    );
    assert!(
        items[1]["pts"]
            .as_array()
            .expect("right run")
            .iter()
            .all(|p| p[0].as_f64().expect("x") > 55.)
    );
}

#[test]
fn selection_accepts_small_crossing_and_rejects_empty_bbox_region() {
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(100., 100.)),
        zoom: 1.,
    };
    let ink = json!({"type":"stroke","size":2,"pts":[[0,0,0.5],[100,100,0.5]]});
    assert!(edit_geometry::select(
        &ink,
        canvas,
        &[[49., 48., 0.], [51., 52., 0.]],
        true
    ));
    assert!(!edit_geometry::select(
        &ink,
        canvas,
        &[[70., 5., 0.], [92., 25., 0.]],
        true
    ));
}

#[test]
fn physical_eraser_overrides_barrel_and_barrel_selects() {
    let mut sample = pen::Sample {
        phase: pen::Phase::Down,
        position: egui::Pos2::ZERO,
        time_ms: None,
        pressure: 0.4,
        tilt: [0, 0],
        barrel: true,
        eraser: false,
    };
    assert_eq!(sample.tool("ballpoint"), "lasso");
    sample.eraser = true;
    assert_eq!(sample.tool("ballpoint"), "eraser");
    sample.eraser = false;
    sample.barrel = false;
    assert_eq!(sample.tool("ballpoint"), "ballpoint");
}

#[test]
fn page_layout_and_ink_share_history_and_survive_reopen() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let mut studio = Studio::new(&egui::Context::default(), path.clone())?;
    studio.state.docs = vec![Document::new(
        "History".into(),
        None,
        "grid".into(),
        "#ffffff".into(),
    )];
    studio.open(0);
    let ink = json!({"id":"ink","type":"stroke","pts":[[1,2,0.5],[3,4,0.6]]});
    studio.edit(0, |items| items.push(ink.clone()));
    studio.add_page(0);
    studio.edit(0, |items| {
        items.push(json!({"id":"text","type":"text","text":"second"}))
    });
    studio.undo(0, false);
    studio.undo(0, false);
    assert_eq!(studio.state.docs[0].pages.len(), 1);
    assert_eq!(studio.state.docs[0].pages[0].items, vec![ink]);
    studio.undo(0, true);
    studio.undo(0, true);
    assert_eq!(studio.page, 1);
    assert_eq!(State::load(&path)?.docs, studio.state.docs);
    Ok(())
}

#[test]
fn draw_and_hold_distinguishes_long_line_and_small_scribble() {
    let line = (0..24)
        .map(|i| [i as f32 * 3., (i % 2) as f32, 0.5])
        .collect::<Vec<_>>();
    let shape = edit_geometry::held_shape(&line).expect("recognized line");
    assert_eq!(shape, ("line", [0., 0., 69., 1.]));
    let small = (0..24)
        .map(|i| [(i % 5) as f32, (i % 3) as f32, 0.5])
        .collect::<Vec<_>>();
    assert_eq!(edit_geometry::held_shape(&small), None);
}

#[test]
fn corrupt_primary_loads_backup_without_overwriting_original() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let mut state = State::seed()?;
    state.docs.truncate(1);
    model::save_json(&path, &state)?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, path.clone())?;
    studio.state.docs.clear();
    studio.save(true);
    assert_eq!(State::load(&path)?.docs.len(), 0);
    std::fs::write(&path, "{ broken")?;
    let mut recovered = Studio::new(&ctx, path.clone())?;
    assert!(recovered.read_only);
    assert_eq!(recovered.state.docs, state.docs);
    recovered.save(true);
    assert_eq!(std::fs::read_to_string(path)?, "{ broken");
    Ok(())
}

#[test]
fn rectangle_and_horizontal_eraser_process_press_move_release_in_one_frame() -> model::Result<()> {
    use egui::{Event, Modifiers, PointerButton, RawInput, Sense, pos2};
    let ctx = egui::Context::default();
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&ctx, dir.path().join("test.json"))?;
    studio.state.docs = vec![Document::new(
        "Test".into(),
        None,
        "blank".into(),
        "#ffffff".into(),
    )];
    let item = json!({"id":"square","type":"shape","kind":"rect","x1":40,"y1":40,"x2":100,"y2":100,"size":2});
    studio.state.docs[0].pages[0].items.push(item);
    let frame = |studio: &mut Studio, events: Vec<Event>| {
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(500., 500.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(300., 300.), Sense::click_and_drag());
                        studio.pointer(
                            ui,
                            0,
                            Canvas { rect, zoom: 1. },
                            &response,
                            ui.painter(),
                            false,
                        );
                    });
            },
        );
    };
    let gesture = |a, b| {
        vec![
            Event::PointerMoved(a),
            Event::PointerButton {
                pos: a,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerMoved(b),
            Event::PointerButton {
                pos: b,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]
    };
    studio.tool = "rectangle-selection".into();
    frame(&mut studio, vec![]);
    frame(&mut studio, gesture(pos2(20., 20.), pos2(120., 120.)));
    assert_eq!(studio.selected, vec![0]);
    studio.tool = "eraser".into();
    frame(&mut studio, gesture(pos2(15., 70.), pos2(125., 70.)));
    assert!(studio.state.docs[0].pages[0].items.is_empty());
    Ok(())
}

#[test]
fn manual_save_clears_dirty_state_after_autosave_is_disabled() -> model::Result<()> {
    let ctx = egui::Context::default();
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let mut studio = Studio::new(&ctx, path.clone())?;
    studio
        .state
        .settings
        .insert("autosave".into(), json!(false));
    studio.save(false);
    assert!(studio.dirty);
    assert!(!path.exists());
    studio.save(true);
    assert!(!studio.dirty);
    assert_eq!(State::load(&path)?.settings["autosave"], false);
    Ok(())
}

#[test]
fn library_write_ownership_is_exclusive_across_processes() -> model::Result<()> {
    const CHILD: &str = "QNOTES_TEST_LIBRARY_LOCK_CHILD";
    const CASE: &str = "tests::library_write_ownership_is_exclusive_across_processes";
    if let Ok(mode) = std::env::var(CHILD) {
        let mut studio = Studio::new(
            &egui::Context::default(),
            PathBuf::from("alias/../state.json"),
        )?;
        assert_eq!(studio.read_only, mode == "busy", "{}", studio.message);
        studio.state.docs[0].title = "child edit".into();
        studio.save(true);
        if mode == "busy" {
            studio.save_recovery_copy(std::path::Path::new("."))?;
            assert!(!studio.read_only);
            assert_eq!(State::load(&studio.path)?.docs[0].title, "child edit");
        }
        return Ok(());
    }

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    std::fs::create_dir(dir.path().join("alias"))?;
    let mut owner = Studio::new(&egui::Context::default(), path.clone())?;
    owner.state.docs[0].title = "owner edit".into();
    owner.save(true);
    let check_child = |mode| -> model::Result<()> {
        let output = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", CASE, "--nocapture"])
            .env(CHILD, mode)
            .current_dir(dir.path())
            .output()?;
        assert!(
            output.status.success(),
            "child status {}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    };
    check_child("busy")?;
    assert_eq!(State::load(&path)?.docs[0].title, "owner edit");
    assert!(!path.with_extension("json.bak").exists());
    drop(owner);
    check_child("free")?;
    assert_eq!(State::load(&path)?.docs[0].title, "child edit");
    let reopened = Studio::new(&egui::Context::default(), path)?;
    assert!(!reopened.read_only);
    Ok(())
}

#[test]
fn discarding_a_failed_save_keeps_the_previous_snapshot_on_disk() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, path.clone())?;
    studio.state.docs[0].title = "saved".into();
    studio.save(true);
    studio.saver = model::Saver::with_writer(&ctx, |_, _| {
        Err(std::io::Error::other("fixture write refused").into())
    });
    studio.state.docs[0].title = "discard me".into();
    studio.confirm_close = true;
    studio.save_and_close();
    let completion = studio.saver.receive()?;
    studio.complete_save(completion);
    assert!(studio.dirty && studio.confirm_close);
    assert!(studio.message.contains("fixture write refused"));
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        assert!(!studio.finish_saved_close(ctx));
        studio.discard_close(ctx);
    });
    assert!(
        output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
    eframe::App::on_exit(&mut studio, None);
    drop(studio);
    assert_eq!(State::load(&path)?.docs[0].title, "saved");
    Ok(())
}

#[test]
fn resizing_image_keeps_aspect_ratio_and_opposite_corner() {
    let mut image = json!({"type":"image","x":30,"y":20,"w":200,"h":100});
    let factor = resize_factor([30., 20.], [230., 120.], [430., 220.]);
    resize_item(&mut image, [30., 20.], factor);
    assert_eq!(
        image,
        json!({"type":"image","x":30.0,"y":20.0,"w":400.0,"h":200.0})
    );
}

#[test]
fn rotation_is_used_by_shape_and_image_hit_testing() {
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(200., 200.)),
        zoom: 1.,
    };
    let image = json!({"type":"image","x":30,"y":60,"w":120,"h":40,"rotation":90});
    assert!(edit_geometry::select(
        &image,
        canvas,
        &[[90., 30., 0.5]],
        true
    ));
    assert!(!edit_geometry::select(
        &image,
        canvas,
        &[[40., 80., 0.5]],
        true
    ));
    assert!((rotation_delta([0., 0.], [0., -10.], [10., 0.]) - 90.).abs() < 0.001);
}

#[test]
fn pinch_zooms_around_the_same_document_point() {
    let sizes = [[800., 1000.]];
    let reading = reading_area(vec2(600., 600.), 0., Some(false));
    let stack = page_view::PageStack::new(&sizes, 1., 600., reading, 0.);
    let offset = vec2(stack.center(), 50.);
    let center = egui::pos2(200., 220.);
    let movement = vec2(12., 18.);
    let document_point = center - movement - stack.rect(0, offset).min;
    assert_eq!(
        stack.anchor(0, document_point, center, 1.),
        offset - movement
    );
}

#[test]
fn toolbar_second_click_keeps_tool_settings_in_the_rail() -> model::Result<()> {
    use egui::{Event, Modifiers, PointerButton, RawInput, pos2};
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    let frame = |studio: &mut Studio, events: Vec<Event>| {
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 600.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.group_button(ui, "Shapes"));
            },
        );
    };
    let point = pos2(25., 24.);
    let button = |pressed| Event::PointerButton {
        pos: point,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(&mut studio, vec![]);
    frame(&mut studio, vec![Event::PointerMoved(point), button(true)]);
    frame(&mut studio, vec![button(false)]);
    assert_eq!(studio.tool, "shapes");
    assert_eq!(studio.tool_popup, None);
    frame(&mut studio, vec![button(true)]);
    frame(&mut studio, vec![button(false)]);
    assert_eq!(studio.tool_popup, None);
    Ok(())
}

#[test]
fn drag_from_inside_hollow_selection_moves_shape_without_touching_outline() -> model::Result<()> {
    let ctx = egui::Context::default();
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    studio.state.docs = vec![Document::new(
        "Move".into(),
        None,
        "blank".into(),
        "#ffffff".into(),
    )];
    studio.state.docs[0].pages[0].items.push(json!({"id":"box","type":"shape","kind":"rect","x1":10,"y1":10,"x2":110,"y2":110,"fill":false}));
    studio.selected = vec![0];
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(400., 400.)),
        zoom: 1.,
    };
    studio.commit_pointer(
        0,
        canvas,
        "rectangle-selection",
        vec![[60., 60., 0.5], [82., 75., 0.5]],
    );
    let shape = &studio.state.docs[0].pages[0].items[0];
    assert_eq!(
        [shape["x1"].as_f64(), shape["y1"].as_f64()],
        [Some(32.), Some(25.)]
    );
    studio.undo(0, false);
    assert_eq!(studio.state.docs[0].pages[0].items[0]["x1"], 10);
    Ok(())
}

#[test]
fn stacked_pages_have_fixed_vertical_gap_and_nearest_touch_target() {
    let reading = reading_area(vec2(900., 700.), 12., None);
    let stack = page_view::PageStack::new(&[[800., 800.], [600., 900.]], 1., 900., reading, 12.);
    let offset = vec2(stack.center(), 800.);
    assert_eq!(stack.nearest(offset, 120.), 1);
    let page = stack.rect(1, offset);
    assert_eq!(page.min, egui::pos2(150., 36.));
    assert_eq!(page.top() - stack.rect(0, offset).bottom(), 24.);
}

#[test]
fn single_finger_pan_keeps_tracking_across_page_focus_changes() -> model::Result<()> {
    use egui::{Event, RawInput, TouchDeviceId, TouchId, TouchPhase, pos2};
    let ctx = egui::Context::default();
    let temp = tempfile::tempdir()?;
    let mut studio = Studio::new(&ctx, temp.path().join("state.json"))?;
    studio.state.docs[0].pages[0].items.clear();
    let viewport = Rect::from_min_size(egui::Pos2::ZERO, vec2(500., 500.));
    let view = TouchView {
        page: (0, 0),
        rect: viewport,
        viewport,
        offset: vec2(0., 100.),
        zoom: 1.,
    };
    let event = |phase, pos| Event::Touch {
        device_id: TouchDeviceId(1),
        id: TouchId(2),
        phase,
        pos,
        force: None,
    };
    let frame = |studio: &mut Studio, events: Vec<Event>| {
        let mut result = egui::Vec2::ZERO;
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(viewport),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| result = studio.finger_input(ui, 0, view));
            },
        );
        result
    };
    frame(&mut studio, vec![]);
    assert_eq!(
        frame(
            &mut studio,
            vec![
                event(TouchPhase::Start, pos2(100., 100.)),
                event(TouchPhase::Move, pos2(100., 70.))
            ]
        ),
        vec2(0., -30.)
    );
    studio.focus_page(0, 1);
    assert_eq!(
        frame(
            &mut studio,
            vec![
                event(TouchPhase::Move, pos2(110., 50.)),
                event(TouchPhase::End, pos2(110., 45.))
            ]
        ),
        vec2(10., -25.)
    );
    assert!(studio.finger.is_none());
    Ok(())
}

#[test]
fn rotation_has_gentle_detents_and_releases_after_continued_motion() {
    let mut held = None;
    assert_eq!(snap_rotation(40., &mut held), 40.);
    assert_eq!(snap_rotation(43., &mut held), 45.);
    assert_eq!(snap_rotation(51., &mut held), 45.);
    assert_eq!(snap_rotation(53., &mut held), 53.);
    assert_eq!(snap_rotation(88., &mut held), 90.);
    assert_eq!(snap_rotation(359., &mut None), 360.);
}

#[test]
fn resizing_and_rotating_ink_preserves_pressure() {
    let mut ink = json!({"type":"stroke","size":2,"pts":[[10,10,0.4],[20,10,0.8]]});
    resize_item(&mut ink, [10., 10.], 2.);
    rotate_item(&mut ink, [10., 10.], 0., 90.);
    let point = canvas::point(&ink["pts"][1]).expect("ink point");
    assert!((point[0] - 10.).abs() < 0.001 && (point[1] - 30.).abs() < 0.001);
    assert!((point[2] - 0.8).abs() < 0.001);
    assert_eq!(ink["size"], 4.0);
}
#[test]
fn tool_chooser_preserves_variant_selection_below_the_fixed_toolbar() -> model::Result<()> {
    use egui::{Event, Modifiers, PointerButton, RawInput, pos2};

    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    let viewport = Rect::from_min_size(egui::Pos2::ZERO, vec2(800., 600.));
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let frame = |studio: &mut Studio, events: Vec<Event>| {
        studio.overlays.clear();
        ctx.run(
            RawInput {
                screen_rect: Some(viewport),
                events,
                ..Default::default()
            },
            |ctx| {
                studio.floating_tools(ctx, 0, viewport);
            },
        )
    };
    fn label_pos(shape: &egui::Shape, text: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(shape) if shape.galley.job.text == text => {
                Some(shape.visual_bounding_rect().center())
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| label_pos(shape, text)),
            _ => None,
        }
    }
    let click = |studio: &mut Studio, point| {
        frame(
            studio,
            vec![Event::PointerMoved(point), button(point, true)],
        );
        frame(studio, vec![button(point, false)])
    };

    for right in [false, true] {
        studio.state.settings.insert(
            "toolbarSide".into(),
            json!(if right { "right" } else { "left" }),
        );
        studio.tool_popup = Some("Pen");
        frame(&mut studio, vec![]);
        let output = frame(&mut studio, vec![]);
        let toolbar = studio.overlays[0];
        let popup = studio.overlays[1];
        assert!(popup.top() > toolbar.bottom());
        assert!(viewport.contains_rect(popup));
        let pos_of = |output: &egui::FullOutput, label| {
            output
                .shapes
                .iter()
                .find_map(|shape| label_pos(&shape.shape, label))
                .unwrap_or_else(|| panic!("missing chooser label {label}"))
        };
        assert!(popup.contains(pos_of(&output, "Size")));
        assert!(popup.contains(pos_of(&output, "Line style")));
        let (label, key) = if right {
            ("Ballpoint", "ballpoint")
        } else {
            ("Fountain", "fountain")
        };
        click(&mut studio, pos_of(&output, label));
        assert_eq!(studio.tool, key);
        assert_eq!(studio.tool_popup, Some("Pen"));

        frame(
            &mut studio,
            vec![
                Event::PointerMoved(pos2(785., 580.)),
                button(pos2(785., 580.), true),
            ],
        );
        assert_eq!(studio.tool_popup, None);
        frame(&mut studio, vec![button(pos2(785., 580.), false)]);
    }
    Ok(())
}

#[test]
fn touch_can_paste_an_image_without_a_selection_or_keyboard() -> model::Result<()> {
    use egui::{Event, Modifiers, PointerButton, RawInput, TouchDeviceId, TouchId, TouchPhase};

    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let path = dir.path().join("state.json");
    let mut studio = Studio::new(&ctx, path.clone())?;
    studio.state.docs[0].pages[0].items.clear();
    let rgba = vec![255, 0, 0, 255, 0, 255, 0, 128];
    studio.clipboard_image_sample = Some(arboard::ImageData {
        width: 2,
        height: 1,
        bytes: rgba.clone().into(),
    });
    let viewport = Rect::from_min_size(egui::Pos2::ZERO, vec2(800., 600.));
    let toolbar = std::cell::Cell::new(Rect::NOTHING);
    let frame = |studio: &mut Studio, events| {
        studio.overlays.clear();
        ctx.run(
            RawInput {
                screen_rect: Some(viewport),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    studio.group_button(ui, "Image");
                    toolbar.set(ui.min_rect());
                });
                if let Some(group) = studio.tool_popup {
                    studio.show_tool_popup(ctx, 0, viewport, toolbar.get(), false, group);
                }
            },
        )
    };
    let tap = |studio: &mut Studio, pos| {
        let touch = |phase| Event::Touch {
            device_id: TouchDeviceId(0),
            id: TouchId(0),
            phase,
            pos,
            force: None,
        };
        let primary = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        // egui-winit delivers these primary-pointer events alongside a single touch.
        frame(
            studio,
            vec![
                touch(TouchPhase::Start),
                Event::PointerMoved(pos),
                primary(true),
            ],
        );
        frame(
            studio,
            vec![touch(TouchPhase::End), primary(false), Event::PointerGone],
        );
    };
    fn paste_label(shape: &egui::Shape) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.job.text == "Paste image" => {
                Some(text.visual_bounding_rect().center())
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(paste_label),
            _ => None,
        }
    }

    frame(&mut studio, vec![]);
    let image_button = toolbar.get().left_top() + vec2(22., 22.);
    tap(&mut studio, image_button);
    assert_eq!(
        studio.tool_popup,
        Some("Image"),
        "one tap opens the image actions"
    );
    let output = frame(&mut studio, vec![]);
    let paste = output
        .shapes
        .iter()
        .find_map(|shape| paste_label(&shape.shape))
        .expect("visible Paste image action");
    tap(&mut studio, paste);

    let [item] = studio.state.docs[0].pages[0].items.as_slice() else {
        panic!("one tap should insert exactly one image");
    };
    assert_eq!(item["type"], "image");
    assert_eq!([&item["w"], &item["h"]], [&json!(2.), &json!(1.)]);
    let bytes = images::bytes_of(&path, item).expect("image in the current library");
    assert_eq!(
        image::load_from_memory(&bytes)?.into_rgba8().into_raw(),
        rgba
    );
    assert!(studio.tool_popup.is_none());
    studio.undo(0, false);
    assert!(studio.state.docs[0].pages[0].items.is_empty());
    Ok(())
}

#[test]
fn touch_can_paste_an_image_from_the_page_context_menu() -> model::Result<()> {
    use egui::{Event, Modifiers, PointerButton, RawInput, TouchDeviceId, TouchId, TouchPhase};

    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let path = dir.path().join("state.json");
    let mut studio = Studio::new(&ctx, path.clone())?;
    studio.state.docs[0].pages.truncate(1);
    studio.state.docs[0].pages[0].items.clear();
    studio.open(0);
    let pixels = vec![10, 20, 30, 128, 40, 50, 60, 255];
    studio.clipboard_image_sample = Some(arboard::ImageData {
        width: 2,
        height: 1,
        bytes: pixels.clone().into(),
    });
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(1000., 800.));
    let frame = |studio: &mut Studio, time, events| {
        studio.overlays.clear();
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("clipboard-image-availability"), (time, true));
        });
        ctx.run(
            RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ctx| {
                studio.editor(ctx, 0);
                studio.pen.set_exclusions(&studio.overlays);
            },
        )
    };
    let contact = |pos, pressed| {
        let mut events = vec![Event::Touch {
            device_id: TouchDeviceId(0),
            id: TouchId(0),
            phase: if pressed {
                TouchPhase::Start
            } else {
                TouchPhase::End
            },
            pos,
            force: None,
        }];
        if pressed {
            events.push(Event::PointerMoved(pos));
        }
        events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        if !pressed {
            events.push(Event::PointerGone);
        }
        events
    };
    fn paste_label(shape: &egui::Shape) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.job.text == "Paste image" => {
                Some(text.visual_bounding_rect().center())
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(paste_label),
            _ => None,
        }
    }

    frame(&mut studio, 0., vec![]);
    frame(&mut studio, 0.02, vec![]);
    let view = studio.touch_view.expect("visible notebook page");
    let hold = view.rect.intersect(view.viewport).center();
    let expected = Canvas {
        rect: view.rect,
        zoom: view.zoom,
    }
    .document(hold);
    frame(&mut studio, 0.1, contact(hold, true));
    frame(&mut studio, 0.92, vec![]);
    frame(&mut studio, 0.95, contact(hold, false));
    let output = frame(&mut studio, 0.97, vec![]);
    let paste = output
        .shapes
        .iter()
        .find_map(|shape| paste_label(&shape.shape))
        .expect("long press opens the page's Paste image action");
    assert!(
        studio.pen.excludes(paste),
        "the canvas must give the menu its touch"
    );
    frame(&mut studio, 0.99, contact(paste, true));
    frame(&mut studio, 1.04, contact(paste, false));

    let [item] = studio.state.docs[0].pages[0].items.as_slice() else {
        panic!("the visible page menu must insert exactly one image");
    };
    assert_eq!(item["type"], "image");
    assert!((num(item, "x", 0.) - expected[0]).abs() < 1.);
    assert!((num(item, "y", 0.) - expected[1]).abs() < 1.);
    let bytes = images::bytes_of(&path, item).expect("clipboard image stored in this library");
    assert_eq!(
        image::load_from_memory(&bytes)?.into_rgba8().into_raw(),
        pixels
    );
    assert!(!egui::Popup::is_any_open(&ctx));
    Ok(())
}

#[test]
fn selection_toolbar_anchors_below_and_flips_above_near_the_bottom() {
    use egui::{Align2, pos2};
    let viewport = Rect::from_min_max(pos2(100., 50.), pos2(700., 550.));
    let middle = Rect::from_min_max(pos2(325., 200.), pos2(425., 260.));
    assert_eq!(
        selection_toolbar_position(viewport, middle),
        (pos2(375., 270.), Align2::CENTER_TOP)
    );
    let lower_left = Rect::from_min_max(pos2(110., 450.), pos2(175., 510.));
    let (position, pivot) = selection_toolbar_position(viewport, lower_left);
    assert_eq!(pivot, Align2::CENTER_BOTTOM);
    assert_eq!(position.y, 440.);
    assert!(position.x - 120. >= viewport.left());
}

#[cfg(windows)]
#[test]
fn text_session_autosaves_cancel_restores_and_commit_is_one_undo() -> model::Result<()> {
    let _guard = native_text::NATIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, path.clone())?;
    studio.state.settings.insert("autosave".into(), json!(true));
    studio.open(0);
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 800.)),
        zoom: 1.,
    };
    let type_text = |studio: &mut Studio, text: &str| -> model::Result<()> {
        let mut session = studio.text_session.take().unwrap();
        let input = egui::RawInput {
            events: vec![egui::Event::Text(text.into())],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            session
                .events(ctx, canvas, canvas.rect, egui::LayerId::background())
                .unwrap();
        });
        studio.flush_text(&mut session)?;
        studio.text_session = Some(session);
        Ok(())
    };
    let previous = studio.state.docs[0].pages[0].items.clone();
    studio.commit_pointer(0, canvas, "text", vec![[420., 500., 0.5]]);
    type_text(&mut studio, "مرحبا")?;
    assert_eq!(
        State::load(&path)?.docs[0].pages[0].items.last().unwrap()["text"],
        "مرحبا"
    );
    studio.finish_text(true);
    assert_eq!(State::load(&path)?.docs[0].pages[0].items, previous);
    studio.commit_pointer(0, canvas, "text", vec![[420., 500., 0.5]]);
    type_text(&mut studio, "سَلَام")?;
    type_text(&mut studio, " abc 👩‍💻")?;
    studio.finish_text(false);
    let committed = studio.state.docs[0].pages[0].items.clone();
    assert_eq!(committed.last().unwrap()["text"], "سَلَام abc 👩‍💻");
    studio.undo(0, false);
    assert_eq!(studio.state.docs[0].pages[0].items, previous);
    studio.undo(0, true);
    assert_eq!(studio.state.docs[0].pages[0].items, committed);
    Ok(())
}

#[test]
fn pulling_past_the_document_end_adds_one_page_on_touch_release() -> model::Result<()> {
    use egui::{Event, RawInput, TouchDeviceId, TouchId, TouchPhase};
    let ctx = egui::Context::default();
    let temp = tempfile::tempdir()?;
    let mut studio = Studio::new(&ctx, temp.path().join("state.json"))?;
    studio.open(0);
    studio.state.docs[0].pages.truncate(1);
    studio.state.docs[0].pages[0].items.clear();
    studio.zoom = 0.2;
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(1120., 820.));
    let frame = |studio: &mut Studio, events: Vec<Event>| {
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| {
                studio.overlays.clear();
                studio.editor(ctx, 0);
            },
        );
    };
    frame(&mut studio, vec![]);
    let view = studio.touch_view.unwrap();
    let start = view.rect.center();
    let end = start - vec2(0., 110.);
    let touch = |phase, pos| Event::Touch {
        device_id: TouchDeviceId(7),
        id: TouchId(1),
        phase,
        pos,
        force: None,
    };
    studio.page_pull.drag(90., 0.);
    frame(&mut studio, vec![touch(TouchPhase::Start, start)]);
    assert!(!studio.page_pull.ready());
    frame(&mut studio, vec![touch(TouchPhase::Move, end)]);
    assert_eq!(studio.state.docs[0].pages.len(), 1);
    assert!(studio.page_pull.ready());
    let reversed = end + vec2(0., 20.);
    frame(&mut studio, vec![touch(TouchPhase::Move, reversed)]);
    frame(&mut studio, vec![touch(TouchPhase::End, reversed)]);
    assert_eq!(studio.state.docs[0].pages.len(), 1);
    frame(&mut studio, vec![touch(TouchPhase::Start, start)]);
    frame(&mut studio, vec![touch(TouchPhase::Move, end)]);
    frame(&mut studio, vec![touch(TouchPhase::End, end)]);
    frame(&mut studio, vec![]);
    assert_eq!(studio.state.docs[0].pages.len(), 2);
    Ok(())
}

#[cfg(windows)]
#[test]
fn paste_while_editing_text_never_creates_a_second_canvas_item() -> model::Result<()> {
    let _guard = native_text::NATIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    let ctx = egui::Context::default();
    let temp = tempfile::tempdir()?;
    let mut studio = Studio::new(&ctx, temp.path().join("state.json"))?;
    studio.open(0);
    let count = studio.state.docs[0].pages[0].items.len();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(1120., 820.));
    let canvas = Canvas {
        rect: screen,
        zoom: 1.,
    };
    studio.commit_pointer(0, canvas, "text", vec![[420., 500., 0.5]]);
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::Paste("مرحبا".into())],
            ..Default::default()
        },
        |ctx| studio.editor(ctx, 0),
    );
    assert!(studio.editing_text());
    studio.finish_text(false);
    let items = &studio.state.docs[0].pages[0].items;
    assert_eq!(items.len(), count + 1);
    assert_eq!(items.last().unwrap()["text"], "مرحبا");
    Ok(())
}

#[test]
fn finger_inside_selection_moves_under_pen_tool_and_cancel_preserves_state() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    let selected =
        json!({"id":"shape","type":"shape","kind":"rectangle","x1":80,"y1":80,"x2":160,"y2":160});
    studio.state.docs[0].pages[0].items = vec![selected.clone()];
    studio.selected = vec![0];
    studio.tool = "ballpoint".into();
    let bounds = Rect::from_min_size(egui::Pos2::ZERO, vec2(500., 500.));
    let view = TouchView {
        page: (0, 0),
        rect: bounds,
        viewport: bounds,
        offset: vec2(0., 0.),
        zoom: 1.,
    };
    let mut send = |phase, pos| {
        let event = egui::Event::Touch {
            device_id: egui::TouchDeviceId(1),
            id: egui::TouchId(1),
            phase,
            pos,
            force: None,
        };
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(bounds),
                events: vec![event],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert_eq!(studio.finger_input(ui, 0, view), vec2(0., 0.));
                });
            },
        );
    };
    send(egui::TouchPhase::Start, egui::pos2(110., 110.));
    send(egui::TouchPhase::Move, egui::pos2(190., 190.));
    send(egui::TouchPhase::Cancel, egui::pos2(190., 190.));
    assert_eq!(studio.state.docs[0].pages[0].items, vec![selected]);
    assert!(studio.history.is_empty());
    Ok(())
}

#[test]
fn pen_selection_move_uses_original_contact_and_skips_locked_objects() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    let shape =
        json!({"id":"shape","type":"shape","kind":"rectangle","x1":80,"y1":80,"x2":160,"y2":160});
    let locked = json!({"id":"locked","type":"image","locked":true,"x":220,"y":220,"w":45,"h":45});
    studio.state.docs[0].pages[0].items = vec![shape.clone(), locked.clone()];
    studio.selected = vec![0, 1];
    studio.tool = "ballpoint".into();
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(500., 500.)),
        zoom: 2.,
    };
    assert!(!studio.start_selection_transform(
        0,
        canvas,
        egui::pos2(25., 25.),
        TransformContact::Pen
    ));
    assert!(studio.start_selection_transform(
        0,
        canvas,
        egui::pos2(200., 200.),
        TransformContact::Pen
    ));
    studio.advance_selection_transform(0, canvas, pen::Phase::Move, egui::pos2(300., 340.));
    assert_eq!(
        studio.state.docs[0].pages[0].items,
        vec![shape.clone(), locked.clone()]
    );
    assert!(studio.history.is_empty());
    studio.advance_selection_transform(0, canvas, pen::Phase::Up, egui::pos2(300., 340.));
    assert_eq!(
        studio.state.docs[0].pages[0].items[0]["x1"].as_f64(),
        Some(130.)
    );
    assert_eq!(
        studio.state.docs[0].pages[0].items[0]["y1"].as_f64(),
        Some(150.)
    );
    assert_eq!(studio.state.docs[0].pages[0].items[1], locked);
    let document = &studio.state.docs[0].id;
    assert_eq!(studio.history[document].undo.len(), 1);
    studio.undo(0, false);
    assert_eq!(studio.state.docs[0].pages[0].items, vec![shape, locked]);
    Ok(())
}

#[test]
fn finger_handle_takes_precedence_and_previews_geometry_before_commit() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    let shape =
        json!({"id":"shape","type":"shape","kind":"rectangle","x1":80,"y1":80,"x2":160,"y2":160});
    studio.state.docs[0].pages[0].items = vec![shape.clone()];
    studio.selected = vec![0];
    studio.transform_for = Some(vec![0]);
    studio.tool = "ballpoint".into();
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(500., 500.)),
        zoom: 1.,
    };
    let contact = TransformContact::Finger(egui::TouchId(1));
    let start = egui::pos2(158., 158.);
    let end = egui::pos2(238., 238.);
    assert!(studio.start_selection_transform(0, canvas, start, contact));
    studio.advance_selection_transform(0, canvas, pen::Phase::Move, end);
    let preview = studio.resize.unwrap();
    assert!(
        matches!(preview.change, SelectionChange::Scale { factors, .. } if (factors - vec2(2.,2.)).length() < 0.001)
    );
    let mut resized = shape.clone();
    preview
        .change
        .apply(&mut resized, canvas, preview.origin, false);
    assert_eq!(resized["x2"].as_f64(), Some(240.));
    assert_eq!(studio.state.docs[0].pages[0].items, vec![shape.clone()]);
    studio.advance_selection_transform(0, canvas, pen::Phase::Cancel, end);
    assert!(studio.resize.is_none());
    assert!(studio.history.is_empty());
    assert_eq!(studio.state.docs[0].pages[0].items, vec![shape]);
    assert!(studio.start_selection_transform(0, canvas, start, contact));
    studio.advance_selection_transform(0, canvas, pen::Phase::Up, end);
    assert_eq!(studio.state.docs[0].pages[0].items, vec![resized]);
    Ok(())
}

#[test]
fn native_pen_dispatch_preserves_ink_queued_after_a_transform() -> model::Result<()> {
    use pen::Phase::{Down, Move, Up};
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    let shape =
        json!({"id":"shape","type":"shape","kind":"rectangle","x1":80,"y1":80,"x2":160,"y2":160});
    studio.state.docs[0].pages[0].items = vec![shape.clone()];
    studio.selected = vec![0];
    studio.tool = "ballpoint".into();
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(500., 500.)),
        zoom: 1.,
    };
    let samples = [
        (Down, 110., 110.),
        (Move, 130., 130.),
        (Up, 130., 130.),
        (Down, 250., 260.),
        (Move, 290., 270.),
        (Up, 320., 280.),
    ]
    .map(|(phase, x, y)| pen::Sample {
        phase,
        position: egui::pos2(x, y),
        time_ms: None,
        pressure: 0.5,
        tilt: [0; 2],
        barrel: false,
        eraser: false,
    });
    studio.native_pen_input(0, canvas, samples, |_, _| true);
    assert_eq!(studio.state.docs[0].pages[0].items.len(), 2);
    assert_eq!(
        studio.state.docs[0].pages[0].items[0]["x1"].as_f64(),
        Some(100.)
    );
    studio.undo(0, false);
    assert_eq!(studio.state.docs[0].pages[0].items.len(), 1);
    assert_eq!(
        studio.state.docs[0].pages[0].items[0]["x1"].as_f64(),
        Some(100.)
    );
    studio.undo(0, false);
    assert_eq!(studio.state.docs[0].pages[0].items, vec![shape]);
    Ok(())
}

#[test]
fn recognition_eligibility_filters_non_writing_and_preserves_mixed_ink() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    studio.state.docs[0].pages[0].items = vec![
        json!({"type": "image"}),
        json!({"type": "text"}),
        json!({"type": "stroke", "id": "locked", "locked": true, "pts": [[0,0,0.5],[2,2,0.5]]}),
        json!({"type": "stroke", "id": "highlight", "tool": "highlighter", "pts": [[0,0,0.5],[2,2,0.5]]}),
        json!({"type": "stroke", "id": "dot", "pts": [[0,0,0.5]]}),
        json!({"type": "stroke", "id": "writing", "pts": [[0,0,0.5],[2,2,0.5]]}),
    ];
    studio.selected = (0..5).collect();
    // A lone dot (a dot of a letter, a diacritic) is writing too; the recogniser gets a
    // second point for it.
    assert_eq!(studio.recognition_strokes(0).count(), 1);
    studio.selected.push(5);
    let eligible = studio
        .recognition_strokes(0)
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    assert_eq!(eligible, ["dot", "writing"]);
    Ok(())
}

#[test]
fn pen_favorite_restores_type_color_and_size_after_reopening() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, path.clone())?;
    studio.tool = "fountain".into();
    studio.state.tools.get_mut("fountain").unwrap()["color"] = json!("#a136ea");
    studio.state.tools.get_mut("fountain").unwrap()["size"] = json!(4.25);
    studio.state.tools.get_mut("fountain").unwrap()["strokeStyle"] = json!("dashed");
    studio.state.tools.get_mut("fountain").unwrap()["opacity"] = json!(0.38);
    studio.store_pen_favorite();
    studio.store_pen_favorite();
    studio.save(true);

    let mut reopened = Studio::new(&ctx, path)?;
    let favorites = reopened.saved_pen_favorites();
    assert_eq!(favorites.len(), 1);
    reopened.state.tools.get_mut("fountain").unwrap()["color"] = json!("#111111");
    reopened.state.tools.get_mut("fountain").unwrap()["size"] = json!(1.5);
    reopened.state.tools.get_mut("fountain").unwrap()["strokeStyle"] = json!("solid");
    reopened.state.tools.get_mut("fountain").unwrap()["opacity"] = json!(1.);
    reopened.recall_pen_favorite(&favorites[0]);
    assert_eq!(reopened.tool, "fountain");
    assert_eq!(reopened.last_pen, "fountain");
    assert_eq!(reopened.state.tools["fountain"]["color"], "#a136ea");
    assert_eq!(reopened.state.tools["fountain"]["size"], 4.25);
    assert_eq!(reopened.state.tools["fountain"]["strokeStyle"], "dashed");
    assert_eq!(reopened.state.tools["fountain"]["opacity"], 0.38);
    Ok(())
}

#[test]
fn legacy_pen_favorite_and_custom_palette_round_trip() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, path.clone())?;
    assert_eq!(
        studio.palette_colors(),
        ["#0f172a", "#3b82f6", "#ef4444", "#10b981"]
    );
    studio.state.settings.insert(
        "penFavorites".into(),
        json!([
            {"tool": "ballpoint", "color": "#a13331", "size": 3.}
        ]),
    );
    let ordered = ["#ef4444", "#cc23a1"].map(str::to_owned);
    studio.save_palette(&ordered);
    studio.save(true);
    let mut reopened = Studio::new(&ctx, path)?;
    assert_eq!(reopened.palette_colors(), ordered);
    let legacy = reopened.saved_pen_favorites().pop().unwrap();
    reopened.recall_pen_favorite(&legacy);
    assert_eq!(reopened.state.tools["ballpoint"]["color"], "#a13331");
    assert_eq!(reopened.state.tools["ballpoint"]["size"], 3.);
    Ok(())
}

#[test]
fn docked_rail_reserves_edges_only_for_tools_with_settings() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(1200., 800.));
    for (side, tool, has_rail) in [
        ("left", "ballpoint", true),
        ("right", "ballpoint", true),
        ("left", "eraser", true),
        ("left", "hand", false),
        ("right", "lasso", false),
    ] {
        studio
            .state
            .settings
            .insert("toolbarSide".into(), json!(side));
        studio.tool = tool.into();
        studio.overlays.clear();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                studio.tool_options_rail(ctx);
                let page = ctx.available_rect();
                let reserved = screen.width() - page.width();
                assert_eq!(reserved, 0., "{tool} floating rail must not reserve space");
            },
        );
        if has_rail {
            let rail = studio.overlays.first().copied().expect("rail is shown");
            assert!(rail.width() <= 64., "rail is {} wide", rail.width());
        } else {
            assert!(
                studio.overlays.is_empty(),
                "{tool} has no settings overlays"
            );
        }
    }
    // Tools without ink options edit the last pen, and picking a size returns to it.
    studio.tool = "hand".into();
    assert_eq!(studio.rail_target(), studio.last_pen);
    for tool in ["ballpoint", "highlighter", "eraser"] {
        let sizes = rail_sizes(tool);
        assert!(sizes[0] < sizes[1] && sizes[1] < sizes[2]);
    }
    assert_eq!(rail_nearest_size(rail_sizes("ballpoint"), 2.2), Some(1));
    assert_eq!(rail_nearest_size(rail_sizes("ballpoint"), 12.), None);
    Ok(())
}

#[test]
fn each_quick_size_keeps_its_own_line_style() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    let defaults = studio.rail_slots("ballpoint");
    assert!(defaults.iter().all(|(_, style)| style == "solid"));
    studio.state.tools["ballpoint"]["railSlots"] = json!([
        {"size": 1.0, "style": "dotted"},
        {"size": 2.5, "style": "solid"},
        {"size": 5.0, "style": "dashed"},
    ]);
    let slots = studio.rail_slots("ballpoint");
    assert_eq!(slots[0], (1.0, "dotted".to_owned()));
    assert_eq!(slots[2], (5.0, "dashed".to_owned()));
    studio.state.tools["ballpoint"]["railSlots"][1]["style"] = json!("wavy");
    assert_eq!(studio.rail_slots("ballpoint")[1].1, "solid");
    Ok(())
}

#[cfg(windows)]
#[test]
fn requesting_window_close_preserves_text_selection_until_confirmation() -> model::Result<()> {
    let _guard = native_text::NATIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    studio.open(0);
    studio
        .state
        .settings
        .insert("autosave".into(), json!(false));
    studio.dirty = false;
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 800.)),
        zoom: 1.,
    };
    studio.commit_pointer(0, canvas, "text", vec![[420., 500., 0.5]]);
    let select_all = egui::Event::Key {
        key: egui::Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    };
    let _ = ctx.run(
        egui::RawInput {
            events: vec![egui::Event::Text("مرحبا".into()), select_all],
            ..Default::default()
        },
        |ctx| {
            studio
                .text_session
                .as_mut()
                .unwrap()
                .events(ctx, canvas, canvas.rect, egui::LayerId::background())
                .unwrap();
        },
    );
    let mut close = egui::RawInput::default();
    close
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    let _ = ctx.run(close, |ctx| studio.intercept_close_request(ctx));
    assert!(studio.confirm_close);
    assert!(studio.editing_text());
    studio.confirm_close = false;
    let session = studio.text_session.as_mut().unwrap();
    session.apply_format(Some("#ed4222"), None)?;
    let draft = session.snapshot()?;
    assert_eq!(draft["text"], "مرحبا");
    assert_eq!(draft["runs"][0]["color"], "#ed4222");
    Ok(())
}

#[cfg(windows)]
#[test]
fn text_scale_handle_preserves_proportions_and_range_colors() -> model::Result<()> {
    let _guard = native_text::NATIVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    let item = json!({"id":"rich","type":"text","text":"abcd","x":80,"y":80,"size":20,"runs":[
        {"start":0,"end":2,"font":"sans","color":"#445566","size":30},
        {"start":2,"end":4,"font":"sans","color":"#778899","size":12}
    ]});
    studio.state.docs[0].pages[0].items = vec![item];
    studio.selected = vec![0];
    studio.transform_for = Some(vec![0]);
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 800.)),
        zoom: 1.,
    };
    let corners = studio.transform_corners(0, canvas).unwrap();
    assert!(!studio.start_selection_transform(
        0,
        canvas,
        rotation_handle(corners),
        TransformContact::Mouse
    ));
    let start = corners[2];
    let end = start + (start - corners[0]);
    assert!(studio.start_selection_transform(0, canvas, start, TransformContact::Mouse));
    studio.advance_selection_transform(0, canvas, pen::Phase::Up, end);
    let scaled = &studio.state.docs[0].pages[0].items[0];
    assert_eq!(scaled["size"].as_f64(), Some(40.));
    assert_eq!(scaled["runs"][0]["size"].as_f64(), Some(60.));
    assert_eq!(scaled["runs"][1]["size"].as_f64(), Some(24.));
    assert_eq!(scaled["runs"][0]["color"], "#445566");
    assert_eq!(scaled["runs"][1]["color"], "#778899");
    Ok(())
}

#[test]
fn recovery_copy_switches_saves_without_replacing_original_or_backup() -> model::Result<()> {
    let directory = tempfile::tempdir()?;
    let original = directory.path().join("state.json");
    let backup = original.with_extension("json.bak");
    std::fs::write(&original, b"damaged")?;
    model::save_json(&backup, &State::seed()?)?;
    let previous = std::fs::read(&backup)?;
    let mut studio = Studio::new(&egui::Context::default(), original.clone())?;
    assert!(studio.read_only);
    assert!(
        studio
            .save_recovery_copy(&directory.path().join("missing"))
            .is_err()
    );
    assert!(studio.read_only);
    studio.save_recovery_copy(directory.path())?;
    assert!(!studio.read_only);
    studio.state.docs[0].title = "Recovered edit".into();
    studio.save(true);
    assert_eq!(State::load(&studio.path)?.docs[0].title, "Recovered edit");
    assert_eq!(std::fs::read(&original)?, b"damaged");
    assert_eq!(std::fs::read(&backup)?, previous);
    Ok(())
}

#[test]
fn undo_on_another_page_requests_a_viewport_jump() -> model::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut studio = Studio::new(
        &egui::Context::default(),
        directory.path().join("state.json"),
    )?;
    studio.open(0);
    studio.add_page(0);
    let edited = studio.page;
    studio.edit(0, |items| {
        items.push(json!({"type":"text","text":"undo this"}))
    });
    studio.focus_page(0, 0);
    studio.scroll_to_page = false;
    studio.undo(0, false);
    assert_eq!(studio.page, edited);
    assert!(studio.scroll_to_page);
    Ok(())
}

#[test]
fn custom_library_navigation_activates_with_enter() {
    use egui::{Event, Key, Modifiers, RawInput};
    let ctx = egui::Context::default();
    let _ = ctx.run(RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            glass::nav(ui, "★", "Favorites", false, None, design::tok().blue()).request_focus();
        });
    });
    let mut activated = false;
    let _ = ctx.run(
        RawInput {
            events: vec![Event::Key {
                key: Key::Enter,
                physical_key: Some(Key::Enter),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                activated =
                    glass::nav(ui, "★", "Favorites", false, None, design::tok().blue()).clicked();
            });
        },
    );
    assert!(activated);
}

#[test]
fn pen_pan_consumes_contact_only_with_the_hand_tool() -> model::Result<()> {
    use pen::Phase::{Down, Move, Up};
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    let sample = |phase, x, y| pen::Sample {
        phase,
        position: egui::pos2(x, y),
        time_ms: None,
        pressure: 0.5,
        tilt: [0; 2],
        barrel: false,
        eraser: false,
    };
    studio.tool = "ballpoint".into();
    studio
        .pen
        .push_test_samples([sample(Down, 80., 90.), sample(Move, 72., 70.)]);
    assert_eq!(studio.pen_pan_delta(), egui::Vec2::ZERO);
    assert_eq!(studio.pen.drain().len(), 2);
    studio.tool = "hand".into();
    studio
        .pen
        .push_test_samples([sample(Down, 80., 90.), sample(Move, 72., 70.)]);
    assert_eq!(studio.pen_pan_delta(), vec2(-8., -20.));
    studio.pen.push_test_samples([sample(Up, 69., 66.)]);
    assert_eq!(studio.pen_pan_delta(), vec2(-3., -4.));
    assert!(studio.pen_pan_last.is_none());
    Ok(())
}

#[test]
fn create_notebook_enter_requires_a_name_and_applies_staged_appearance() -> model::Result<()> {
    use egui::{Event, Key, Modifiers, RawInput};
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    let count = studio.state.docs.len();
    studio.dialog = Some(Dialog::Notebook);
    studio.template = "grid".into();
    studio.paper = "#fbf5e4".into();
    studio.cover_draft = (model::CoverStyle::Solid, Some("#126b68".into()));
    let frame = |studio: &mut Studio, events| {
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800., 600.))),
                events,
                ..Default::default()
            },
            |ctx| studio.modal(ctx),
        );
    };
    let enter = |pressed| Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    frame(&mut studio, vec![]);
    frame(&mut studio, vec![enter(true)]);
    assert_eq!(studio.state.docs.len(), count);
    assert!(matches!(studio.dialog, Some(Dialog::Notebook)));
    frame(
        &mut studio,
        vec![enter(false), Event::Text("Draft notebook".into())],
    );
    frame(&mut studio, vec![enter(true)]);
    let created = &studio.state.docs[count];
    assert_eq!(created.title, "Draft notebook");
    assert_eq!(created.pages[0].template, "grid");
    assert_eq!(created.pages[0].color, "#fbf5e4");
    assert_eq!(created.cover_style(), model::CoverStyle::Solid);
    assert_eq!(created.extra["coverColor"], "#126b68");

    let previous = created.pages[0].clone();
    studio.dialog = Some(Dialog::Page);
    studio.template = "blank".into();
    studio.paper = "#12141a".into();
    frame(
        &mut studio,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert!(studio.dialog.is_none());
    assert_eq!(studio.state.docs[count].pages[0], previous);

    studio.dialog = Some(Dialog::EditCover(count));
    studio.cover_draft = (model::CoverStyle::Framed, Some("#ffffff".into()));
    frame(
        &mut studio,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    frame(
        &mut studio,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert!(studio.dialog.is_none());
    assert_eq!(
        studio.state.docs[count].cover_style(),
        model::CoverStyle::Solid
    );
    assert_eq!(studio.state.docs[count].extra["coverColor"], "#126b68");
    Ok(())
}

#[test]
fn tapping_the_selected_rail_color_toggles_its_editor_and_pen_choice_persists() -> model::Result<()>
{
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    let anchor = Rect::from_min_size(egui::pos2(10., 300.), vec2(44., 32.));
    let rail = Rect::from_min_size(egui::pos2(0., 200.), vec2(60., 400.));
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(1200., 800.));
    let run = |studio: &mut Studio, clicked| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| studio.rail_color_editor(ctx, "ballpoint", clicked, rail),
        );
    };
    run(&mut studio, Some((1, anchor)));
    assert_eq!(studio.rail_color_edit.map(|(slot, _)| slot), Some(1));
    run(&mut studio, None);
    assert!(
        studio.rail_color_edit.is_some(),
        "stays open without an outside tap"
    );
    run(&mut studio, Some((1, anchor)));
    assert!(studio.rail_color_edit.is_none(), "a second tap closes it");

    studio.select_pen("fountain");
    assert_eq!(studio.tool, "fountain");
    assert_eq!(studio.last_pen, "fountain");
    assert_eq!(studio.state.settings["lastPen"], "fountain");
    Ok(())
}

#[test]
fn bottom_bar_fades_after_idle_and_returns_on_scroll() -> model::Result<()> {
    let ctx = egui::Context::default();
    let temp = tempfile::tempdir()?;
    let mut studio = Studio::new(&ctx, temp.path().join("state.json"))?;
    studio.open(0);
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(1120., 820.));
    let frame = |studio: &mut Studio, time: f64| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                ..Default::default()
            },
            |ctx| {
                studio.overlays.clear();
                studio.editor(ctx, 0);
            },
        );
    };
    for step in 0..4 {
        frame(&mut studio, f64::from(step) * 0.1);
    }
    assert!(studio.nav_rect.is_positive());
    let shown = studio.overlays.contains(&studio.nav_rect);
    assert!(shown, "the bar is visible right after opening");
    for step in 0..20 {
        frame(&mut studio, 5. + f64::from(step) * 0.05);
    }
    assert!(
        !studio.overlays.contains(&studio.nav_rect),
        "after idling the bar no longer blocks the pen"
    );
    studio.nav_seen_view = None;
    for step in 0..10 {
        frame(&mut studio, 7. + f64::from(step) * 0.05);
    }
    assert!(
        studio.overlays.contains(&studio.nav_rect),
        "scrolling brings it back"
    );
    Ok(())
}

fn blank_studio() -> model::Result<(tempfile::TempDir, Studio, Canvas)> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio.active = Some(0);
    studio.page = 0;
    studio.state.docs[0].pages[0].items.clear();
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(800., 1100.)),
        zoom: 1.,
    };
    Ok((dir, studio, canvas))
}

#[test]
fn sticky_note_tap_creates_a_note_and_opens_its_editor() -> model::Result<()> {
    let (_dir, mut studio, canvas) = blank_studio()?;
    studio.tool = "sticky".into();
    studio.commit_pointer(0, canvas, "sticky", vec![[300., 300., 0.5]]);
    let items = &studio.state.docs[0].pages[0].items;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["type"], "note");
    assert!(matches!(
        studio.dialog,
        Some(Dialog::EditField {
            slot: 0,
            field: "text"
        })
    ));
    // Tapping the same note again edits it instead of adding another.
    studio.dialog = None;
    studio.commit_pointer(0, canvas, "sticky", vec![[310., 310., 0.5]]);
    assert_eq!(studio.state.docs[0].pages[0].items.len(), 1);
    assert!(studio.dialog.is_some());
    Ok(())
}

#[test]
fn clear_page_and_add_at_end_are_undoable() -> model::Result<()> {
    let (_dir, mut studio, canvas) = blank_studio()?;
    studio.tool = "ballpoint".into();
    studio.commit_pointer(
        0,
        canvas,
        "ballpoint",
        vec![[10., 10., 0.5], [80., 40., 0.5]],
    );
    let pages = studio.state.docs[0].pages.len();
    studio.manage_page(0, 0, PageAction::Clear);
    assert!(studio.state.docs[0].pages[0].items.is_empty());
    studio.undo(0, false);
    assert_eq!(studio.state.docs[0].pages[0].items.len(), 1);
    studio.manage_page(0, 0, PageAction::End);
    assert_eq!(studio.state.docs[0].pages.len(), pages + 1);
    assert_eq!(studio.page, pages);
    Ok(())
}

#[test]
fn strokes_that_start_on_the_ruler_edge_follow_it() -> model::Result<()> {
    let (_dir, mut studio, _canvas) = blank_studio()?;
    studio.zoom = 1.;
    studio.pen_tool = Some("ballpoint".into());
    studio.ruler = Some(Ruler {
        center: [200., 200.],
        angle: 0.,
    });
    studio.add_sample([60., 200. + RULER_HALF + 6., 0.5], 0.);
    studio.add_sample([160., 260., 0.5], 0.);
    assert!(
        studio
            .points
            .iter()
            .all(|p| (p[1] - (200. + RULER_HALF)).abs() < 0.01)
    );
    // Far from the edge the pen draws freely.
    studio.points.clear();
    studio.add_sample([60., 500., 0.5], 0.);
    studio.add_sample([90., 540., 0.5], 0.);
    assert!(studio.points.iter().any(|p| p[1] > 520.));
    Ok(())
}

#[test]
fn page_links_jump_and_bad_links_explain() -> model::Result<()> {
    let (_dir, mut studio, _canvas) = blank_studio()?;
    let ctx = egui::Context::default();
    let count = studio.state.docs[0].pages.len();
    studio.follow_link(&ctx, 0, &count.to_string());
    assert_eq!(studio.page, count - 1);
    studio.follow_link(&ctx, 0, "page:1");
    assert_eq!(studio.page, 0);
    studio.follow_link(&ctx, 0, "somewhere");
    assert!(studio.message.contains("page number"));
    Ok(())
}

#[test]
fn circle_to_lasso_selects_what_the_loop_surrounds() -> model::Result<()> {
    let (_dir, mut studio, canvas) = blank_studio()?;
    studio.tool = "ballpoint".into();
    studio.commit_pointer(
        0,
        canvas,
        "ballpoint",
        vec![[95., 100., 0.5], [105., 102., 0.5]],
    );
    studio.commit_pointer(
        0,
        canvas,
        "ballpoint",
        vec![[400., 400., 0.5], [420., 410., 0.5]],
    );
    let circle: Vec<_> = (0..=40)
        .map(|i| {
            let a = i as f32 / 40. * std::f32::consts::TAU * 0.96;
            [100. + 60. * a.cos(), 100. + 50. * a.sin(), 0.5]
        })
        .collect();
    studio.commit_pointer(0, canvas, "ballpoint", circle);
    assert!(studio.lasso_candidate.is_some());
    assert!(studio.circle_to_lasso(0, canvas));
    let items = &studio.state.docs[0].pages[0].items;
    assert_eq!(items.len(), 2, "the loop itself is removed");
    assert_eq!(studio.selected, vec![0]);
    assert_eq!(studio.tool, "lasso");
    assert_eq!(studio.gesture_return.as_deref(), Some("ballpoint"));
    Ok(())
}

#[test]
fn scribbling_over_writing_erases_it_when_enabled() -> model::Result<()> {
    let (_dir, mut studio, canvas) = blank_studio()?;
    studio.tool = "ballpoint".into();
    let word = vec![
        [10., 10., 0.5],
        [20., 0., 0.5],
        [30., 12., 0.5],
        [40., 2., 0.5],
        [50., 10., 0.5],
    ];
    studio.commit_pointer(0, canvas, "ballpoint", word.clone());
    let zigzag: Vec<_> = (0..=48)
        .map(|i| {
            let t = i as f32 / 8.;
            let forward = (t as usize).is_multiple_of(2);
            let x = if forward { t.fract() } else { 1. - t.fract() };
            [5. + x * 50., 2. + (i as f32 * 0.7) % 10., 0.5]
        })
        .collect();
    studio.commit_pointer(0, canvas, "ballpoint", zigzag.clone());
    assert_eq!(
        studio.state.docs[0].pages[0].items.len(),
        2,
        "off by default"
    );
    studio
        .state
        .settings
        .insert("scribbleErase".into(), json!(true));
    studio.state.docs[0].pages[0].items.truncate(1);
    studio.commit_pointer(0, canvas, "ballpoint", zigzag);
    assert!(studio.state.docs[0].pages[0].items.is_empty());
    Ok(())
}

#[test]
fn tools_capsule_takes_a_second_row_instead_of_covering_the_notebook_buttons() -> model::Result<()>
{
    let ctx = egui::Context::default();
    let temp = tempfile::tempdir()?;
    let mut studio = Studio::new(&ctx, temp.path().join("state.json"))?;
    studio.open(0);
    for (width, wraps) in [(1500., false), (800., true), (965., true)] {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 700.));
        for step in 0..6 {
            studio.overlays.clear();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(f64::from(step) * 0.1),
                    ..Default::default()
                },
                |ctx| studio.editor(ctx, 0),
            );
        }
        assert_eq!(studio.tools_wrapped, wraps, "width {width}");
        let tools = studio
            .overlays
            .iter()
            .find(|rect| rect.top() < 140. && rect.width() > 250. && rect.height() < 80.)
            .copied()
            .expect("tools capsule is shown");
        if wraps {
            assert!(
                tools.top() >= TOP_ROW - 8.,
                "second row at width {width}: {tools:?}"
            );
            assert!(
                tools.right() <= width,
                "inside the window at width {width}: {tools:?}"
            );
        } else {
            assert!(
                tools.top() < TOP_ROW,
                "same row at width {width}: {tools:?}"
            );
            assert!(
                tools.left() > studio.header_right,
                "clear of the header at {width}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_new_ruler_appears_inside_the_visible_part_of_the_page() -> model::Result<()> {
    let ctx = egui::Context::default();
    let temp = tempfile::tempdir()?;
    let mut studio = Studio::new(&ctx, temp.path().join("state.json"))?;
    studio.open(0);
    studio.zoom = 2.;
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(1200., 700.));
    for step in 0..4 {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(f64::from(step) * 0.1),
                ..Default::default()
            },
            |ctx| studio.editor(ctx, 0),
        );
    }
    let view = studio.touch_view.expect("page is laid out");
    let ruler = studio.ruler_start(0);
    let canvas = Canvas {
        rect: view.rect,
        zoom: view.zoom,
    };
    let on_screen = canvas.screen(ruler.center[0], ruler.center[1]);
    assert!(
        view.viewport.contains(on_screen),
        "{on_screen:?} not in {:?}",
        view.viewport
    );
    Ok(())
}

#[test]
fn adjusting_handwriting_ignores_other_selected_items() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio.active = Some(0);
    let mut items: Vec<_> = [0., 15., 40.].into_iter().map(|x| {
        json!({"id":id("s"),"type":"stroke","tool":"ballpoint","pts":[[x,0.,0.3],[x+5.,20.,0.8]]})
    }).collect();
    items.push(json!({"id":id("t"),"type":"text","x":0.,"y":-60.,"w":200.,"text":"typed line"}));
    studio.state.docs[0].pages[0].items.clone_from(&items);
    studio.selected = vec![0, 1, 2, 3];
    studio.begin_handwriting_layout(&egui::Context::default(), 0);
    let Some(Dialog::HandwritingLayout(job)) = studio.dialog.take() else {
        panic!("handwriting preview should open");
    };
    assert!(
        job.analysis.is_ok(),
        "the typed line must not block the ink"
    );
    assert_eq!((job.skipped, job.slots.len()), (1, 3));
    studio.apply_handwriting_layout(job);
    assert_eq!(studio.state.docs[0].pages[0].items[3], items[3]);
    Ok(())
}

#[test]
fn beautify_is_one_click_with_one_undo_and_leaves_other_items_alone() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio.active = Some(0);
    let mut items: Vec<_> = [(0., 0.), (15., 2.), (40., 5.), (55., 9.), (80., 11.), (95., 15.)].into_iter().map(|(x, dy)| {
        json!({"id":id("s"),"type":"stroke","tool":"ballpoint","pts":[[x,dy,0.3],[x+5.,dy+20.,0.8]]})
    }).collect();
    items.push(json!({"id":id("t"),"type":"text","x":0.,"y":-60.,"w":200.,"text":"typed line"}));
    studio.state.docs[0].pages[0].items.clone_from(&items);
    studio.selected = vec![0, 1, 2, 3, 4, 5, 6];
    let ctx = egui::Context::default();
    studio.start_beautify(&ctx, 0);
    for _ in 0..200 {
        studio.finish_beautify(&ctx);
        if studio.beautify.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        studio.beautify.is_none(),
        "beautify should finish by itself"
    );
    let changed = studio.state.docs[0].pages[0].items.clone();
    assert_ne!(
        changed[..6],
        items[..6],
        "the drifting line should be levelled: {}",
        studio.message
    );
    assert_eq!(changed[6], items[6], "typed text is not handwriting");
    studio.undo(0, false);
    assert_eq!(
        studio.state.docs[0].pages[0].items, items,
        "one undo restores everything"
    );
    Ok(())
}

#[test]
fn the_resize_frame_appears_only_on_request_and_follows_the_selection() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio.active = Some(0);
    studio.state.docs[0].pages[0].items = vec![json!({"id":id("s"),"type":"shape","kind":"rect",
        "color":"#ff0000","size":2,"x1":10.,"y1":10.,"x2":110.,"y2":90.})];
    studio.selected = vec![0];
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 800.)),
        zoom: 1.,
    };
    assert!(
        studio.transform_handles(0, canvas).is_none(),
        "hidden by default"
    );
    let corners = studio.transform_corners(0, canvas).unwrap();
    assert!(!studio.start_selection_transform(0, canvas, corners[2], TransformContact::Mouse));
    studio.transform_for = Some(studio.selected.clone());
    assert!(
        studio.transform_handles(0, canvas).is_some(),
        "shown when asked"
    );
    // Edge handle: dragging the middle of the right edge scales the shape.
    let edge = corners[1].lerp(corners[2], 0.5);
    assert!(studio.start_selection_transform(0, canvas, edge, TransformContact::Mouse));
    studio.resize = None;
    // The rotate button is below the frame, not above.
    assert!(rotation_handle(corners).y > corners[2].y);
    // A different selection hides the frame again.
    studio.selected = vec![];
    assert!(!studio.transform_active());
    Ok(())
}

#[test]
fn the_frame_of_a_rotated_group_turns_with_it() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio.active = Some(0);
    studio.state.docs[0].pages[0].items = vec![
        json!({"id":"a","type":"shape","kind":"rectangle","x1":100,"y1":100,"x2":200,"y2":160}),
        json!({"id":"b","type":"shape","kind":"rectangle","x1":220,"y1":100,"x2":320,"y2":160}),
    ];
    studio.selected = vec![0, 1];
    studio.transform_for = Some(vec![0, 1]);
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 600.)),
        zoom: 1.,
    };
    let before = studio.transform_handles(0, canvas).unwrap();
    assert!((before[1].y - before[0].y).abs() < 0.01, "level at first");
    let grab = rotation_handle(before);
    let centre = before[0].lerp(before[2], 0.5);
    // Swing the rotate button a quarter turn around the frame centre.
    let end = edit_geometry::rotate(grab, centre, 90.);
    assert!(studio.start_selection_transform(0, canvas, grab, TransformContact::Mouse));
    studio.advance_selection_transform(0, canvas, pen::Phase::Move, end);
    studio.advance_selection_transform(0, canvas, pen::Phase::Up, end);
    let after = studio.transform_handles(0, canvas).unwrap();
    let tilt = (after[1].y - after[0].y)
        .atan2(after[1].x - after[0].x)
        .to_degrees();
    assert!(
        (tilt.abs() - 90.).abs() < 3. || (tilt.abs() - 0.).abs() < 3.,
        "tilt {tilt}"
    );
    assert!(studio.frame_angle.is_some(), "the tilt is remembered");
    // The tilted frame is tight: its area does not grow like an axis-aligned box would.
    let area = |c: [egui::Pos2; 4]| c[0].distance(c[1]) * c[1].distance(c[2]);
    assert!(area(after) <= area(before) * 1.05, "tight frame");
    studio.selected.clear();
    Ok(())
}

#[test]
fn a_group_rotated_by_thirty_degrees_gets_a_tilted_frame() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio.active = Some(0);
    studio.state.docs[0].pages[0].items = vec![
        json!({"id":"a","type":"shape","kind":"rectangle","x1":100,"y1":100,"x2":200,"y2":160}),
        json!({"id":"b","type":"shape","kind":"rectangle","x1":220,"y1":100,"x2":320,"y2":160}),
    ];
    studio.selected = vec![0, 1];
    studio.transform_for = Some(vec![0, 1]);
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 600.)),
        zoom: 1.,
    };
    let before = studio.transform_handles(0, canvas).unwrap();
    let grab = rotation_handle(before);
    let centre = before[0].lerp(before[2], 0.5);
    let end = edit_geometry::rotate(grab, centre, 30.);
    assert!(studio.start_selection_transform(0, canvas, grab, TransformContact::Mouse));
    studio.advance_selection_transform(0, canvas, pen::Phase::Move, end);
    studio.advance_selection_transform(0, canvas, pen::Phase::Up, end);
    let after = studio.transform_handles(0, canvas).unwrap();
    let tilt = (after[1].y - after[0].y)
        .atan2(after[1].x - after[0].x)
        .to_degrees();
    assert!((tilt - 30.).abs() < 4., "tilt {tilt}");
    Ok(())
}

#[test]
fn quick_sizes_are_independent_save_slots_in_any_order() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio.state.tools.get_mut("ballpoint").unwrap()["railSlots"] = json!([
        {"size": 6.0, "style": "solid"},
        {"size": 0.4, "style": "dashed"},
        {"size": 3.0, "style": "dotted"},
    ]);
    let slots = studio.rail_slots("ballpoint");
    assert_eq!(
        slots[0],
        (6.0, "solid".to_owned()),
        "first may be the thickest"
    );
    assert_eq!(
        slots[1],
        (0.4, "dashed".to_owned()),
        "each slot keeps its own style"
    );
    assert_eq!(slots[2], (3.0, "dotted".to_owned()));
    // Another pen keeps its own defaults.
    assert_ne!(studio.rail_slots("fountain")[1].1, "dashed");
    Ok(())
}

#[test]
fn align_distribute_and_flip_work_on_the_selection_with_one_undo() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio.active = Some(0);
    let shape = |id: &str, x: f64, y: f64| json!({"id":id,"type":"shape","kind":"rectangle","x1":x,"y1":y,"x2":x+20.,"y2":y+10.});
    let items = vec![
        shape("a", 10., 10.),
        shape("b", 60., 40.),
        shape("c", 140., 25.),
    ];
    studio.state.docs[0].pages[0].items.clone_from(&items);
    studio.selected = vec![0, 1, 2];
    studio.apply_selection_action(0, "align-left");
    let aligned = studio.state.docs[0].pages[0].items.clone();
    assert!(aligned.iter().all(|i| i["x1"] == 10.), "shared left edge");
    studio.undo(0, false);
    assert_eq!(
        studio.state.docs[0].pages[0].items, items,
        "one undo restores"
    );
    studio.selected = vec![0, 1, 2];
    studio.apply_selection_action(0, "distribute-h");
    let spread = studio.state.docs[0].pages[0].items.clone();
    let gap_a = spread[1]["x1"].as_f64().unwrap() - spread[0]["x2"].as_f64().unwrap();
    let gap_b = spread[2]["x1"].as_f64().unwrap() - spread[1]["x2"].as_f64().unwrap();
    assert!((gap_a - gap_b).abs() < 0.01, "gaps {gap_a} {gap_b}");
    studio.undo(0, false);
    studio.selected = vec![0, 1, 2];
    studio.apply_selection_action(0, "flip-h");
    assert_eq!(
        studio.state.docs[0].pages[0].items[0]["x1"].as_f64(),
        Some(160.),
        "mirrored across the group"
    );
    Ok(())
}

#[test]
fn quick_note_is_one_click_tagged_and_gets_a_fresh_name_each_time() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    let before = studio.state.docs.len();
    studio.create_quick_note();
    studio.create_quick_note();
    assert_eq!(studio.state.docs.len(), before + 2);
    let (first, second) = (&studio.state.docs[before], &studio.state.docs[before + 1]);
    assert_eq!(
        (first.title.as_str(), second.title.as_str()),
        ("Quick note", "Quick note 2")
    );
    assert_eq!(first.extra["tags"], json!(["quick"]));
    assert_eq!(studio.active, Some(before + 1), "the new note is open");
    assert_eq!(
        State::load(&dir.path().join("state.json"))?.docs.len(),
        before + 2,
        "saved"
    );
    Ok(())
}

#[test]
fn the_toolbar_layout_follows_the_saved_order_and_keeps_one_tool_visible() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio.state.settings.remove("toolbar");
    let (shown, kept) = studio.toolbar_layout();
    assert_eq!(shown.first(), Some(&"Pen"));
    assert!(
        kept.contains(&"Image") && kept.contains(&"Tape"),
        "defaults live in the menu"
    );
    studio.save_toolbar_layout(&["Eraser", "Pen", "Tape"], &["Pen", "Hand"]);
    let (shown, kept) = studio.toolbar_layout();
    assert_eq!(shown[0], "Eraser", "saved order first");
    assert!(shown.contains(&"Tape") && !shown.contains(&"Pen") && kept.contains(&"Pen"));
    assert!(
        shown.contains(&"Shapes"),
        "tools missing from the saved list are appended"
    );
    // Hiding everything still leaves a tool on the bar.
    let all = TOOLBAR_TOOLS;
    studio.save_toolbar_layout(&all, &all);
    let (shown, _) = studio.toolbar_layout();
    assert_eq!(shown.len(), 1);
    // A reopened session keeps the layout.
    let reopened = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    assert_eq!(reopened.toolbar_layout().0.len(), 1);
    Ok(())
}

#[test]
fn tape_covers_notes_a_click_reveals_it_and_undo_restores_each_step() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio.active = Some(0);
    studio.state.docs[0].pages[0].items.clear();
    let canvas = Canvas {
        rect: Rect::ZERO,
        zoom: 1.,
    };
    studio.commit_pointer(
        0,
        canvas,
        "tape",
        vec![[100., 100., 0.5], [260., 108., 0.5]],
    );
    let items = studio.state.docs[0].pages[0].items.clone();
    assert_eq!(items.len(), 1);
    assert_eq!(
        (items[0]["tape"] == true, items[0]["fillMode"].as_str()),
        (true, Some("full"))
    );
    assert!(
        items[0]["y2"].as_f64().unwrap() - items[0]["y1"].as_f64().unwrap() >= 26.,
        "a band, not a hairline"
    );
    // A click inside reveals it.
    studio.commit_pointer(
        0,
        canvas,
        "tape",
        vec![[180., 104., 0.5], [180., 104., 0.5]],
    );
    let revealed = studio.state.docs[0].pages[0].items[0].clone();
    assert_eq!(
        (revealed["revealed"] == true, revealed["fillMode"].as_str()),
        (true, Some("outline"))
    );
    // Another click covers it again; a click outside does nothing.
    studio.commit_pointer(
        0,
        canvas,
        "tape",
        vec![[500., 500., 0.5], [500., 500., 0.5]],
    );
    assert_eq!(studio.state.docs[0].pages[0].items.len(), 1);
    studio.commit_pointer(
        0,
        canvas,
        "tape",
        vec![[180., 104., 0.5], [180., 104., 0.5]],
    );
    assert_eq!(studio.state.docs[0].pages[0].items[0]["fillMode"], "full");
    studio.undo(0, false);
    assert_eq!(
        studio.state.docs[0].pages[0].items[0]["fillMode"], "outline",
        "undo steps back"
    );
    Ok(())
}

#[test]
fn search_notices_moved_writing_and_forgets_erased_writing() -> model::Result<()> {
    let a = vec![[0., 0., 0.5], [10., 10., 0.5]];
    let moved = vec![[0., 0., 0.5], [10., 11., 0.5]];
    assert_ne!(
        ink_signature(std::slice::from_ref(&a)),
        ink_signature(&[moved]),
        "same counts, new points"
    );
    assert_eq!(
        ink_signature(std::slice::from_ref(&a)),
        ink_signature(std::slice::from_ref(&a))
    );
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio.state.docs[0].pages[0].items.clear();
    let page = studio.state.docs[0].pages[0].id.clone();
    studio
        .search_ink
        .insert(page.clone(), (1, "old words".into()));
    studio.start_search_index(&egui::Context::default(), 0);
    assert!(
        !studio.search_ink.contains_key(&page),
        "no strokes left, no stale words"
    );
    Ok(())
}

#[test]
fn elements_can_hold_text_and_images_and_get_fresh_ids() {
    let items = vec![
        json!({"id":"a","type":"image","src":"data:image/png;base64,AA==","x":10.,"y":10.,"w":40.,"h":30.}),
        json!({"id":"b","type":"text","x":60.,"y":10.,"w":80.,"h":20.,"text":"hi"}),
    ];
    assert!(selection_assets::can_save(&items));
    let again = selection_assets::instantiate(&items, vec2(100., 100.));
    assert_ne!(
        again[0]["id"], items[0]["id"],
        "a new image id, so it gets its own texture"
    );
    assert_eq!(again[0]["x"].as_f64(), Some(110.));
}

#[test]
fn a_huge_picture_is_refused_from_its_header_alone() {
    let mut png = Vec::new();
    {
        use image::ImageEncoder as _;
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[0, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
    }
    assert_eq!(checked_image_size(&png), Some((1, 1)));
    assert_eq!(checked_image_size(b"not a picture"), None);
    // Patch the PNG header to claim 20000 x 20000 pixels: refused without decoding.
    let mut huge = png.clone();
    huge[16..20].copy_from_slice(&20_000_u32.to_be_bytes());
    huge[20..24].copy_from_slice(&20_000_u32.to_be_bytes());
    assert_eq!(checked_image_size(&huge), None);
}

#[test]
fn the_library_view_is_remembered_after_a_restart() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let mut studio = Studio::new(&egui::Context::default(), path.clone())?;
    studio
        .state
        .settings
        .insert("defaultView".into(), json!("list"));
    studio.save(true);
    let reopened = Studio::new(&egui::Context::default(), path)?;
    assert!(reopened.list, "list view survives a restart");
    Ok(())
}

fn tiny_png(shade: u8) -> Vec<u8> {
    use image::ImageEncoder as _;
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&[shade, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
        .unwrap();
    bytes
}

#[test]
fn pictures_are_stored_once_as_files_and_old_inline_pictures_move_out() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let png = tiny_png(9);
    // The same bytes always give the same file, so a repeated picture costs nothing.
    let first = images::store(&path, &png)?;
    assert_eq!(first, images::store(&path, &png)?);
    assert_ne!(first, images::store(&path, &tiny_png(10))?);
    assert_eq!(std::fs::read(images::root_for(&path).join(&first))?, png);
    // An old notebook with the picture inline is migrated when the library opens.
    let mut studio = Studio::new(&egui::Context::default(), path.clone())?;
    let inline = format!(
        "data:image/png;base64,{}",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &png)
    );
    studio.state.docs[0].pages[0].items =
        vec![json!({"id":"old","type":"image","src":inline,"x":0,"y":0,"w":10,"h":10})];
    studio.save(true);
    drop(studio);
    let reopened = Studio::new(&egui::Context::default(), path.clone())?;
    let item = &reopened.state.docs[0].pages[0].items[0];
    assert!(item["src"].is_null(), "no Base64 left in the notebook");
    assert_eq!(item["asset"], json!(first));
    let size = std::fs::metadata(&path)?.len();
    assert!(size < 200_000, "the notebook file stays small: {size}");
    // It still draws: the texture is read from the file.
    let ctx = egui::Context::default();
    let mut textures = HashMap::new();
    assert!(texture_for(&ctx, &reopened.path, &mut textures, item).is_some());
    Ok(())
}

#[test]
fn a_portable_notebook_carries_its_pictures_and_brings_them_back_as_files() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let state = dir.path().join("state.json");
    let mut studio = Studio::new(&egui::Context::default(), state.clone())?;
    let item = images::new_item(&state, &tiny_png(3), 10., 10.)?;
    studio.state.docs[0].pages[0].items = vec![item];
    let export = dir.path().join("note.json");
    pdf::save_portable_notebook(&export, &state, &studio.state.docs[0])?;
    let text = std::fs::read_to_string(&export)?;
    assert!(
        text.contains("data:image/png;base64,") && !text.contains("img_"),
        "inlined for export"
    );
    let other = dir.path().join("other").join("state.json");
    let loaded = pdf::load_portable_notebook(&export, &other)?;
    assert!(
        loaded.pages[0].items[0]["asset"].is_string(),
        "files again after import"
    );
    Ok(())
}

#[test]
fn background_saving_keeps_the_newest_state_and_reports_failures() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("a.json");
    let saver = model::Saver::new(&egui::Context::default());
    for n in 0..50 {
        saver.write(&file, format!("{{\"n\":{n}}}").into_bytes(), n)?;
    }
    loop {
        let completion = saver.receive()?;
        assert!(completion.result.is_ok(), "{:?}", completion.result);
        if completion.generation == 49 {
            break;
        }
    }
    assert_eq!(
        std::fs::read_to_string(&file)?,
        "{\"n\":49}",
        "the last save wins"
    );
    saver.write(&file.join("inside.json"), b"x".to_vec(), 50)?;
    let failed = saver.receive()?;
    assert_eq!(failed.generation, 50);
    assert!(failed.result.is_err());
    saver.write(&file, b"{}".to_vec(), 51)?;
    let retried = saver.receive()?;
    assert_eq!(retried.generation, 51);
    assert!(retried.result.is_ok());
    assert_eq!(std::fs::read(&file)?, b"{}");
    Ok(())
}

#[test]
fn pictures_nobody_uses_any_more_release_their_texture() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio
        .textures
        .insert("deleted-picture".into(), (std::time::Instant::now(), None));
    studio.sweep_textures(5.);
    assert!(
        studio.textures.contains_key("deleted-picture"),
        "not before the sweep interval"
    );
    studio.sweep_textures(20.);
    assert!(
        !studio.textures.contains_key("deleted-picture"),
        "gone after the sweep"
    );
    Ok(())
}

#[test]
fn save_and_close_waits_for_the_latest_snapshot() -> model::Result<()> {
    use std::{sync::mpsc, time::Duration};

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, path.clone())?;
    let (started, writing) = mpsc::channel();
    let (release, proceed) = mpsc::channel();
    studio.saver = model::Saver::with_writer(&ctx, move |path, bytes| {
        started.send(())?;
        proceed.recv_timeout(Duration::from_secs(5))?;
        model::write_atomically(path, bytes)
    });

    studio.state.docs[0].title = "earlier edit".into();
    studio.queue_save(false);
    writing.recv_timeout(Duration::from_secs(5))?;
    studio.state.docs[0].title = "latest edit".into();
    studio.confirm_close = true;
    studio.save_and_close();
    let first_frame = ctx.run(egui::RawInput::default(), |ctx| {
        assert!(!studio.finish_saved_close(ctx));
    });
    assert!(
        !first_frame.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
    release.send(())?;
    let earlier = studio.saver.receive()?;
    studio.complete_save(earlier);
    writing.recv_timeout(Duration::from_secs(5))?;
    assert!(studio.dirty);
    assert_eq!(State::load(&path)?.docs[0].title, "earlier edit");

    release.send(())?;
    let latest = studio.saver.receive()?;
    studio.complete_save(latest);
    let last_frame = ctx.run(egui::RawInput::default(), |ctx| {
        assert!(studio.finish_saved_close(ctx));
    });
    assert!(
        last_frame.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
    assert!(!studio.dirty);
    assert_eq!(State::load(&path)?.docs[0].title, "latest edit");
    Ok(())
}

#[test]
fn a_recovery_copy_keeps_reading_and_saving_pictures_next_to_the_new_file() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let state = dir.path().join("lib").join("state.json");
    let mut studio = Studio::new(&egui::Context::default(), state.clone())?;
    let page_picture = images::new_item(&state, &tiny_png(21), 10., 10.)?;
    let element_picture = images::new_item(&state, &tiny_png(22), 10., 10.)?;
    studio.state.docs[0].pages[0].items = vec![page_picture];
    studio.state.saved_elements.push(model::SavedElement {
        id: "e".into(),
        name: "only in elements".into(),
        items: vec![element_picture.clone()],
    });
    studio.save_recovery_copy(dir.path())?;
    // The old library disappears: the copy must stand on its own.
    std::fs::remove_dir_all(state.parent().unwrap())?;
    assert!(
        images::bytes_of(&studio.path, &element_picture).is_some(),
        "elements pictures were copied and are read from the new place"
    );
    let fresh = images::new_item(&studio.path, &tiny_png(23), 10., 10.)?;
    assert!(images::bytes_of(&studio.path, &fresh).is_some());
    Ok(())
}

#[test]
fn each_studio_reads_its_own_images_before_and_after_recovery() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let first_path = dir.path().join("first/state.json");
    let second_path = dir.path().join("second/state.json");
    let first_ctx = egui::Context::default();
    let second_ctx = egui::Context::default();

    let mut original = Studio::new(&first_ctx, first_path.clone())?;
    let inline = format!(
        "data:image/png;base64,{}",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, tiny_png(61))
    );
    original.state.docs[0].pages[0].items =
        vec![json!({"id":"old","type":"image","src":inline,"x":0,"y":0,"w":10,"h":10})];
    original.save(true);
    drop(original);

    let mut first = Studio::new(&first_ctx, first_path.clone())?;
    let first_image = first.state.docs[0].pages[0].items[0].clone();
    assert!(first_image.get("src").is_none());
    let mut second = Studio::new(&second_ctx, second_path.clone())?;
    let second_image = images::new_item(&second_path, &tiny_png(62), 10., 10.)?;

    assert!(
        texture_for(&first_ctx, &first.path, &mut first.textures, &first_image).is_some(),
        "opening another library must not hide the migrated image"
    );
    assert!(
        texture_for(
            &second_ctx,
            &second.path,
            &mut second.textures,
            &second_image
        )
        .is_some()
    );
    assert!(
        texture_for(&first_ctx, &first.path, &mut first.textures, &second_image).is_none(),
        "an image present only in the second library must stay missing in the first"
    );

    first.save_recovery_copy(dir.path())?;
    assert!(
        first.textures.is_empty(),
        "recovery changes the cache's source"
    );
    std::fs::rename(
        images::root_for(&first_path),
        dir.path().join("original-assets"),
    )?;
    assert!(texture_for(&first_ctx, &first.path, &mut first.textures, &first_image).is_some());
    let fresh_image = images::new_item(&first.path, &tiny_png(63), 10., 10.)?;
    assert!(texture_for(&first_ctx, &first.path, &mut first.textures, &fresh_image).is_some());

    second.textures.clear();
    assert!(
        texture_for(
            &second_ctx,
            &second.path,
            &mut second.textures,
            &second_image
        )
        .is_some(),
        "switching the first studio to recovery must not affect the second studio"
    );
    Ok(())
}

#[test]
fn old_inline_pictures_of_saved_elements_move_to_files_too() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let mut studio = Studio::new(&egui::Context::default(), path.clone())?;
    let inline = format!(
        "data:image/png;base64,{}",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, tiny_png(30))
    );
    studio.state.saved_elements.push(model::SavedElement {
        id: "e".into(),
        name: "old".into(),
        items: vec![json!({"id":"p","type":"image","src":inline,"x":0,"y":0,"w":5,"h":5})],
    });
    studio.save(true);
    drop(studio);
    let reopened = Studio::new(&egui::Context::default(), path)?;
    let item = &reopened.state.saved_elements[0].items[0];
    assert!(item["src"].is_null() && item["asset"].is_string());
    Ok(())
}

#[test]
fn exporting_a_notebook_with_a_missing_picture_file_stops_with_an_error() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let state = dir.path().join("state.json");
    let mut studio = Studio::new(&egui::Context::default(), state.clone())?;
    let item = images::new_item(&state, &tiny_png(40), 10., 10.)?;
    let name = item["asset"].as_str().unwrap().to_owned();
    studio.state.docs[0].pages[0].items = vec![item];
    std::fs::remove_file(images::root_for(&state).join(name))?;
    let export = dir.path().join("note.json");
    assert!(pdf::save_portable_notebook(&export, &state, &studio.state.docs[0]).is_err());
    Ok(())
}

#[test]
fn loading_drops_malformed_items_but_keeps_healthy_ones() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let mut state = model::State::seed()?;
    state.docs[0].pages[0].items = vec![
        json!({"id":"ok","type":"stroke","pts":[[1,2,0.5],[3,4,0.5]]}),
        json!({"id":"nan","type":"image","x":"far","w":10,"h":10}),
        json!({"id":"huge","type":"shape","x":1e12,"y":0}),
        json!({"id":"flat","type":"image","w":0,"h":5}),
        json!({"id":"pts","type":"stroke","pts":"nope"}),
        json!({"id":"short","type":"stroke","pts":[[1]]}),
    ];
    model::save_json(&path, &state)?;
    let loaded = model::State::load(&path)?;
    let ids: Vec<&str> = loaded.docs[0].pages[0]
        .items
        .iter()
        .filter_map(|item| item["id"].as_str())
        .collect();
    assert_eq!(ids, ["ok"]);
    Ok(())
}

#[test]
fn many_edits_undo_and_redo_exactly_through_item_deltas() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    studio.state.docs[0].pages[0].items = vec![];
    let mut states = vec![studio.state.docs[0].pages[0].items.clone()];
    for n in 0..30 {
        studio.edit(0, |items| match n % 3 {
            0 => items.push(json!({"id":format!("s{n}"),"type":"stroke","pts":[[0,0,1],[n,n,1]]})),
            1 => items[0]["color"] = json!(format!("#00{n:02}00")),
            _ => items.rotate_left(1),
        });
        let now = studio.state.docs[0].pages[0].items.clone();
        if states.last() != Some(&now) {
            states.push(now);
        }
    }
    // Only the last 50 steps are kept; 30 edits all fit.
    for expected in states.iter().rev().skip(1) {
        studio.undo(0, false);
        assert_eq!(&studio.state.docs[0].pages[0].items, expected);
    }
    for expected in states.iter().skip(1) {
        studio.undo(0, true);
        assert_eq!(&studio.state.docs[0].pages[0].items, expected);
    }
    Ok(())
}

#[test]
fn a_recovery_copy_reports_pictures_it_could_not_copy() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let state = dir.path().join("lib").join("state.json");
    let mut studio = Studio::new(&egui::Context::default(), state.clone())?;
    let item = images::new_item(&state, &tiny_png(50), 10., 10.)?;
    let name = item["asset"].as_str().unwrap().to_owned();
    studio.state.docs[0].pages[0].items = vec![item];
    std::fs::remove_file(images::root_for(&state).join(name))?;
    studio.save_recovery_copy(dir.path())?;
    assert!(studio.message.contains("missing"), "{}", studio.message);
    Ok(())
}

#[test]
fn repeated_recovery_preserves_each_damaged_original() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.json");
    let mut state = model::State::seed()?;
    state.docs[0].pages[0].items = vec![
        json!({"id":"ok","type":"stroke","pts":[[1,2,3],[4,5,6]]}),
        json!({"id":"bad","type":"shape","x":"far"}),
    ];
    let mut originals = Vec::new();
    for title in ["first damaged", "second damaged"] {
        state.docs[0].title = title.into();
        model::save_json(&path, &state)?;
        originals.push(std::fs::read(&path)?);
        let studio = Studio::new(&egui::Context::default(), path.clone())?;
        assert!(studio.message.contains("damaged"));
        assert!(!studio.read_only);
    }
    let mut copies = Vec::new();
    for entry in std::fs::read_dir(dir.path())? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("state-damaged-")
        {
            copies.push(std::fs::read(entry.path())?);
        }
    }
    originals.sort();
    copies.sort();
    assert_eq!(copies, originals);
    Ok(())
}

#[test]
fn shape_axis_snapping_is_local_and_can_be_bypassed() {
    let config = serde_json::json!({"kind":"arrow"});
    let start = [10., 20., 0.5];
    let end = [110., 24., 0.5];
    let snapped = super::shape_item(&config, &start, &end, 8.);
    assert_eq!(snapped["y2"], 20.);
    let free = super::shape_item(&config, &start, &end, 0.);
    assert_eq!(free["y2"], 24.);
    let diagonal = super::shape_item(&config, &start, &[110., 90., 0.5], 8.);
    assert_eq!(diagonal["y2"], 90.);
    let vertical = super::shape_item(&config, &start, &[14., 120., 0.5], 8.);
    assert_eq!(vertical["x2"], 10.);
}

#[test]
fn object_hit_and_alignment_are_independent_of_selected_tool() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut studio = Studio::new(&ctx, dir.path().join("state.json"))?;
    studio.state.docs[0].pages[0].items = vec![
        json!({"type":"shape","kind":"rect","x1":20.,"y1":20.,"x2":100.,"y2":100.,"fill":true}),
        json!({"type":"shape","kind":"rect","x1":200.,"y1":200.,"x2":280.,"y2":280.,"fill":true}),
    ];
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 800.)),
        zoom: 1.,
    };
    for tool in ["pen", "eraser", "shapes", "hand", "select"] {
        studio.tool = tool.into();
        assert_eq!(
            studio.object_at(0, canvas, egui::pos2(20., 50.), 6.),
            Some(0)
        );
    }
    studio.selected = vec![0];
    let shift = vec2(177., 40.);
    let aligned = studio.snap_selection_move(0, canvas, shift);
    assert!((aligned.x - 180.).abs() < 0.01);
    assert_eq!(aligned.y, 40.);
    studio.snap_shapes = false;
    assert_eq!(studio.snap_selection_move(0, canvas, shift), shift);
    studio.state.docs[0].pages[0].items[0]["locked"] = json!(true);
    assert_eq!(studio.object_at(0, canvas, egui::pos2(20., 50.), 6.), None);
    Ok(())
}

#[test]
fn edge_resize_changes_only_its_axis_and_keeps_opposite_edge_fixed() {
    let canvas = Canvas {
        rect: Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 800.)),
        zoom: 1.,
    };
    let original = json!({"type":"shape","kind":"rect","x1":20.,"y1":30.,"x2":120.,"y2":80.});
    let mut width = original.clone();
    resize_item_axes(&mut width, canvas, [20., 55.], vec2(2., 1.), 0.);
    assert_eq!(width["x1"], 20.);
    assert_eq!(width["x2"], 220.);
    assert_eq!(width["y1"], 30.);
    assert_eq!(width["y2"], 80.);
    let mut height = original.clone();
    resize_item_axes(&mut height, canvas, [70., 30.], vec2(1., 2.), 0.);
    assert_eq!(height["x1"], 20.);
    assert_eq!(height["x2"], 120.);
    assert_eq!(height["y1"], 30.);
    assert_eq!(height["y2"], 130.);
    let mut corner = original;
    resize_item_axes(&mut corner, canvas, [20., 30.], vec2(2., 2.), 0.);
    assert_eq!(num(&corner, "x2", 0.) - num(&corner, "x1", 0.), 200.);
    assert_eq!(num(&corner, "y2", 0.) - num(&corner, "y1", 0.), 100.);
}

#[test]
fn rejected_history_step_preserves_page_and_both_stacks() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    let doc = &mut studio.state.docs[0];
    let id = doc.id.clone();
    let original = vec![json!({"id":"present"})];
    doc.pages[0].items = original.clone();
    let missing = vec![json!({"id":"missing"})];
    let history = studio.history.entry(id.clone()).or_default();
    history.undo.push(Revision::Items {
        index: 0,
        delta: item_delta::ItemsDelta::between(&missing, &missing),
    });
    studio.undo(0, false);
    assert_eq!(studio.state.docs[0].pages[0].items, original);
    assert_eq!(studio.history[&id].undo.len(), 1);
    assert!(studio.history[&id].redo.is_empty());

    // The same step can succeed once its required item is available again.
    studio.state.docs[0].pages[0].items.push(missing[0].clone());
    studio.undo(0, false);
    assert_eq!(studio.state.docs[0].pages[0].items, missing);
    assert!(studio.history[&id].undo.is_empty());
    assert_eq!(studio.history[&id].redo.len(), 1);
    Ok(())
}

#[test]
fn notebook_copies_keep_outline_and_groups_without_reusing_identity() -> model::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut studio = Studio::new(&egui::Context::default(), dir.path().join("state.json"))?;
    let doc = &mut studio.state.docs[0];
    doc.extra.insert(
        "outline".into(),
        json!([{"page":doc.pages[0].id,"title":"Start"}]),
    );
    doc.pages[0].items = vec![
        json!({"id":"photo","type":"image","asset":"sample.png","groupId":"pair"}),
        json!({"id":"shape","type":"shape","groupId":"pair"}),
    ];
    studio.duplicate_notebook(0);
    let original = &studio.state.docs[0];
    let copy = studio.state.docs.last().unwrap();
    assert_ne!(original.id, copy.id);
    assert_ne!(original.pages[0].id, copy.pages[0].id);
    assert_eq!(copy.extra["outline"][0]["page"], copy.pages[0].id);
    let items = &copy.pages[0].items;
    assert_ne!(items[0]["id"], original.pages[0].items[0]["id"]);
    assert_ne!(items[1]["id"], original.pages[0].items[1]["id"]);
    assert_eq!(items[0]["asset"], "sample.png");
    assert_eq!(items[0]["groupId"], items[1]["groupId"]);
    assert_ne!(items[0]["groupId"], "pair");
    Ok(())
}
