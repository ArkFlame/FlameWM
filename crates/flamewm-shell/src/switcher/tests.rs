/// The card markup is compiled once at startup; a duplicate `id` makes the whole document
/// fail to build and the Alt+Tab card is then never shown (the shell only logs it).
#[test]
fn switcher_markup_has_unique_ids_and_every_row_id_paint_writes() {
    let html = include_str!("../../../../ui/shell/switcher.html");
    let mut ids: Vec<&str> = Vec::new();
    for part in html.split("id=\"").skip(1) {
        ids.push(part.split('"').next().unwrap_or_default());
    }
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    let before = sorted.len();
    sorted.dedup();
    assert_eq!(
        before,
        sorted.len(),
        "duplicate ids in switcher.html: {ids:?}"
    );
    for row in 1..=ROWS {
        for suffix in ["", "-label", "-icon", "-thumb", "-state"] {
            let id = format!("switcher-row-{row}{suffix}");
            assert!(ids.contains(&id.as_str()), "switcher.html lacks id {id}");
        }
    }
    assert!(ids.contains(&"switcher-highlight"));
    // `text_ref` needs an existing text child: the markup carries a zero-width space.
    for row in 1..=ROWS {
        for suffix in ["-label", "-state"] {
            let open = format!("id=\"switcher-row-{row}{suffix}\"");
            let at = html.find(&open).expect("id present");
            let tail = &html[at..];
            let body = &tail[tail.find('>').expect("tag end") + 1..];
            assert!(
                !body.starts_with('<'),
                "switcher-row-{row}{suffix} has no text child (use &#8203;)"
            );
        }
    }
}
use super::*;

fn entry(title: &str, app_id: &str) -> SwitcherEntry {
    SwitcherEntry {
        title: title.to_owned(),
        app_id: app_id.to_owned(),
        minimised: false,
        other_workspace: false,
        thumb: None,
    }
}

fn thumb_entry(generation: u64, rgba: Vec<u8>) -> SwitcherEntry {
    SwitcherEntry {
        title: String::new(),
        app_id: String::new(),
        minimised: false,
        other_workspace: false,
        thumb: Some(SwitcherThumb {
            width: 1,
            height: 1,
            generation,
            rgba: Arc::new(rgba),
        }),
    }
}

fn switcher_row(title: &str, minimised: bool, other_workspace: bool) -> SwitcherEntry {
    SwitcherEntry {
        title: title.to_owned(),
        app_id: String::new(),
        thumb: None,
        minimised,
        other_workspace,
    }
}

// A minimised or other-workspace row dims its preview and names its state; a visible row does neither.
#[test]
fn hidden_rows_dim_their_preview_and_name_their_state() {
    let frame = SwitcherFrame {
        open: true,
        immediate: false,
        selected: 0,
        entries: vec![
            switcher_row("Visible", false, false),
            switcher_row("Minimised", true, false),
            switcher_row("Elsewhere", false, true),
        ],
        previews: vec![None, None, None],
    };
    let mut inner = crate::test_recorder::NullDocument;
    let mut doc = crate::test_recorder::Recording::new(&mut inner);
    let no_icons = SwitcherIcons {
        applications: &[],
        loader: None,
    };
    paint(&mut doc, &frame, None, no_icons).expect("paint");
    let rec = &doc.recorded;
    assert_eq!(rec.opacities.get("switcher-row-1-thumb"), Some(&1.0));
    assert_eq!(
        rec.opacities.get("switcher-row-2-thumb"),
        Some(&HIDDEN_PREVIEW_OPACITY)
    );
    assert_eq!(
        rec.opacities.get("switcher-row-3-icon"),
        Some(&HIDDEN_PREVIEW_OPACITY)
    );
    assert_eq!(rec.visible.get("switcher-row-1-state"), Some(&false));
    assert_eq!(
        rec.texts.get("switcher-row-2-state").map(String::as_str),
        Some("minimised")
    );
    assert_eq!(
        rec.texts.get("switcher-row-3-state").map(String::as_str),
        Some("other workspace")
    );
}

// A tracked preview is identified by generation: the record keeps no pixels and an equal repeat matches.
#[test]
fn applied_record_matches_tracked_previews_without_pixels() {
    let signal = vec![thumb_entry(7, vec![9, 9, 9, 255])];
    let applied = AppliedSwitcher::record(true, false, 0, &signal);
    assert!(applied.entries[0]
        .thumb
        .as_ref()
        .is_some_and(|t| t.rgba.is_empty()));
    assert!(applied.matches(true, false, 0, &signal));
    let mut reference = thumb_entry(7, Vec::new());
    assert!(applied.matches(true, false, 0, std::slice::from_ref(&reference)));
    assert!(!applied.matches(true, false, 1, &signal));
    reference.thumb = None;
    assert!(!applied.matches(true, false, 0, std::slice::from_ref(&reference)));
}

// Regression: an unchanged preview arrives as a reference and the shell reuses the same
// buffer handle, so resolution and repaint never copy preview bytes.
#[test]
fn thumb_cache_reuses_pixels_for_reference_entries() {
    let mut cache = SwitcherThumbCache::default();
    let mut first = vec![thumb_entry(5, vec![1, 2, 3, 255])];
    let fresh = cache.resolve(&mut first);
    let fresh = fresh[0].as_ref().expect("fresh preview");
    assert_eq!(*fresh.pixels, vec![1, 2, 3, 255]);
    assert_eq!(fresh.source(), "switcher-thumb-1x1-g5");
    assert!(
        first[0].thumb.as_ref().is_some_and(|t| t.rgba.is_empty()),
        "the entry keeps metadata only"
    );

    let mut again = vec![thumb_entry(5, Vec::new())];
    let reused = cache.resolve(&mut again);
    let reused = reused[0].as_ref().expect("cached preview");
    assert!(
        Arc::ptr_eq(&fresh.pixels, &reused.pixels),
        "a reference shares the cached buffer instead of copying it"
    );
}

// Regression: the cache keeps only generations the latest snapshot names; a missing one
// yields no preview instead of an empty image.
#[test]
fn thumb_cache_prunes_unnamed_generations_and_drops_missing_references() {
    let mut cache = SwitcherThumbCache::default();
    let named = cache.resolve(&mut [
        thumb_entry(5, vec![1, 2, 3, 255]),
        thumb_entry(6, vec![0; 4]),
    ]);
    assert!(named.iter().all(Option::is_some));
    assert_eq!(cache.len(), 2);

    let kept = cache.resolve(&mut [thumb_entry(6, Vec::new())]);
    assert_eq!(cache.len(), 1, "generation 5 is no longer named");
    assert!(kept[0].is_some());

    let mut stale = vec![thumb_entry(5, Vec::new())];
    assert!(cache.resolve(&mut stale)[0].is_none());
    assert_eq!(stale[0].thumb, None);

    cache.resolve(&mut []);
    assert!(cache.is_empty(), "a closed snapshot names nothing");
}

// LEGACY-DEFAULT: pixels with generation 0 (older WMs) render directly, uncached.
#[test]
fn thumb_cache_leaves_untracked_pixels_alone() {
    let mut cache = SwitcherThumbCache::default();
    let mut rows = vec![thumb_entry(0, vec![9, 9, 9, 255])];
    let previews = cache.resolve(&mut rows);
    assert_eq!(
        previews[0].as_ref().map(|p| p.pixels.as_ref().clone()),
        Some(vec![9, 9, 9, 255])
    );
    assert_eq!(cache.len(), 0);
}

fn frame(open: bool, immediate: bool, count: usize) -> SwitcherFrame {
    SwitcherFrame {
        open,
        immediate,
        selected: 0,
        entries: (0..count).map(|i| entry(&format!("w{i}"), "")).collect(),
        previews: vec![None; count],
    }
}

#[test]
fn window_scrolls_only_past_the_visible_rows() {
    assert_eq!(visible_window(3, 2), 0..3);
    assert_eq!(visible_window(20, 0), 0..8);
    assert_eq!(visible_window(20, 7), 0..8);
    assert_eq!(visible_window(20, 8), 1..9);
    assert_eq!(visible_window(20, 19), 12..20);
    assert_eq!(visible_window(0, 0), 0..0);
}

#[test]
fn card_height_follows_the_visible_row_count() {
    assert_eq!(
        card_size(1),
        (CARD_WIDTH, CARD_CHROME + LIST_GAP + ROW_HEIGHT)
    );
    assert_eq!(
        card_size(50).1,
        CARD_CHROME + LIST_GAP + ROW_HEIGHT * ROWS as i32
    );
}

#[test]
fn card_centres_on_the_output_and_clamps() {
    let output = Rect::new(1920, 0, 1000, 800);
    assert_eq!(placement(output, 400, 200), Rect::new(2220, 300, 400, 200));
    assert_eq!(placement(output, 2000, 2000), Rect::new(1920, 0, 1000, 800));
}

fn output(
    id: &str,
    geometry: Rect,
    connected: bool,
    scale_percent: u16,
) -> flamewm_api::display::OutputSnapshot {
    flamewm_api::display::OutputSnapshot {
        id: flamewm_api::OutputId::new(id),
        connector: id.to_owned(),
        edid_identity: String::new(),
        connected,
        primary: false,
        geometry,
        current_mode: flamewm_api::ModeId(1),
        modes: Vec::new(),
        shell_scale_percent: scale_percent,
        rotation: flamewm_api::display::Rotation::Normal,
    }
}

#[test]
fn switcher_targets_accept_one_output_or_many() {
    let left = Rect::new(0, 0, 1920, 1080);
    assert_eq!(
        (left, 1.0).switcher_targets(),
        vec![(left, 1.0)],
        "a single output keeps the legacy one-target paint"
    );
    let both = vec![(left, 1.0), (Rect::new(1920, 0, 1280, 1024), 1.5)];
    assert_eq!(both.clone().switcher_targets(), both);
}

#[test]
fn output_targets_include_every_active_output_with_a_positive_size() {
    let mut snapshot = ShellSnapshot::default();
    let left = Rect::new(0, 0, 1920, 1080);
    let right = Rect::new(1920, 0, 1280, 1024);
    snapshot.displays.outputs = vec![
        output("LEFT", left, true, 100),
        output("OFF", Rect::new(0, 0, 800, 600), false, 100),
        output("ZERO", Rect::new(0, 0, 0, 1080), true, 100),
        output("RIGHT", right, true, 150),
    ];
    assert_eq!(
        output_targets(&snapshot),
        vec![(left, 1.0), (right, 1.5)],
        "disconnected and zero-size outputs stay excluded"
    );
    // Every active output gets the same card, centred on its own rectangle.
    let (width, height) = card_size(2);
    assert_eq!(
        placement(left, width, height),
        Rect::new(750, 488, 420, 104)
    );
    assert_eq!(
        placement(right, width, height),
        Rect::new(2350, 460, 420, 104)
    );
    snapshot.displays.outputs.clear();
    assert_eq!(output_targets(&snapshot), Vec::new());
}

#[test]
fn row_label_prefers_title_then_app_class() {
    assert_eq!(row_label(&entry("Files", "org.files")), "Files");
    assert_eq!(row_label(&entry("", "org.files")), "org.files");
    assert_eq!(row_label(&entry("", "")), "Window");
}

#[test]
fn non_immediate_open_waits_for_the_hold_delay() {
    let mut controller = SwitcherController::default();
    let now = Instant::now();
    assert!(!controller.apply(frame(true, false, 3), now));
    assert_eq!(controller.deadline(), Some(now + HOLD_DELAY));
    assert!(!controller.visible, "not shown before the delay");
}

#[test]
fn immediate_open_shows_without_waiting() {
    let mut controller = SwitcherController::default();
    controller.apply(frame(true, true, 3), Instant::now());
    assert!(controller.visible);
    assert_eq!(controller.deadline(), None);
}

// Idle repaint guard: a repeated snapshot with the same selection and preview generations
// marks nothing dirty, while a selection move still repaints.
#[test]
fn repeated_snapshot_does_not_repaint() {
    let mut controller = SwitcherController::default();
    let now = Instant::now();
    controller.apply(frame(true, true, 2), now);
    controller.dirty = false;
    controller.apply(frame(true, true, 2), now);
    assert!(!controller.dirty, "an identical snapshot repaints nothing");
    let mut moved = frame(true, true, 2);
    moved.selected = 1;
    controller.apply(moved, now);
    assert!(controller.dirty, "a selection move repaints");
}

#[test]
fn quick_tap_close_cancels_the_pending_show() {
    let mut controller = SwitcherController::default();
    let now = Instant::now();
    controller.apply(frame(true, false, 3), now);
    let hide = controller.apply(frame(false, false, 0), now);
    assert!(!hide, "a card that never showed has nothing to hide");
    assert_eq!(controller.deadline(), None);
    assert!(controller.frame.is_none());
}

// The hold delay ends on its own: the pending show fires at its deadline with no further
// snapshot or input, and then there is no deadline left to wake for.
#[test]
fn pending_show_fires_at_its_deadline_without_input() {
    let mut controller = SwitcherController::default();
    let now = Instant::now();
    controller.apply(frame(true, false, 3), now);
    let just_before = (now + HOLD_DELAY)
        .checked_sub(Duration::from_millis(1))
        .unwrap();
    assert!(!controller.advance_show(just_before));
    assert!(!controller.visible);
    assert!(controller.advance_show(now + HOLD_DELAY));
    assert!(controller.visible && controller.dirty);
    assert_eq!(controller.deadline(), None, "no wake is armed once shown");
    assert!(!controller.advance_show(now + HOLD_DELAY * 2), "shows once");
}

// An immediate snapshot that arrives during the hold shows the card now and drops the wait.
#[test]
fn immediate_snapshot_supersedes_a_pending_hold() {
    let mut controller = SwitcherController::default();
    let now = Instant::now();
    controller.apply(frame(true, false, 3), now);
    controller.apply(frame(true, true, 3), now + Duration::from_millis(10));
    assert!(controller.visible);
    assert_eq!(controller.deadline(), None);
}

// Single window: the WM never opens the switcher below two windows, so no open snapshot
// arrives and the card stays hidden. A close without an open is a no-op.
#[test]
fn close_without_an_open_card_is_a_no_op() {
    let mut controller = SwitcherController::default();
    assert!(!controller.apply(frame(false, false, 0), Instant::now()));
    assert!(!controller.visible);
    assert_eq!(controller.deadline(), None);
}

#[test]
fn fullscreen_focus_output_needs_a_focused_fullscreen_window() {
    // (focused, fullscreen, output)
    let picked = fullscreen_focus_output([
        (false, true, 1),
        (true, false, 2),
        (true, true, 3),
        (true, true, 4),
    ]);
    assert_eq!(picked, Some(3), "first focused fullscreen window wins");
    assert_eq!(fullscreen_focus_output([(true, false, 2)]), None);
    assert_eq!(
        fullscreen_focus_output(Vec::<(bool, bool, u8)>::new()),
        None
    );
}

#[test]
fn close_after_show_requests_a_hide() {
    let mut controller = SwitcherController::default();
    controller.apply(frame(true, true, 2), Instant::now());
    assert!(controller.apply(frame(false, false, 0), Instant::now()));
    assert!(!controller.visible);
}

#[test]
fn switcher_row_icons_are_image_nodes_with_row_ids() {
    let html = include_str!("../../../../ui/shell/switcher.html");
    for row in 1..=ROWS {
        let open = format!("<img id=\"switcher-row-{row}-icon\"");
        assert!(html.contains(&open), "row {row} icon must be an img node");
    }
}

#[test]
fn switcher_row_icon_target_maps_to_its_node_and_surface() {
    use crate::icon_loader::DependentSurface;
    assert_eq!(
        crate::async_projection::icon_node_id_for_target(IconTarget::SwitcherRow(3)),
        "switcher-row-3-icon"
    );
    assert_eq!(
        IconLoader::dependent_surface(IconTarget::SwitcherRow(1)),
        DependentSurface::Switcher
    );
}

fn app(id: &str, icon: &str, wm_class: &str) -> DesktopApplication {
    DesktopApplication {
        id: flamewm_api::DesktopAppId::new(id),
        name: id.to_owned(),
        generic_name: String::new(),
        comment: String::new(),
        startup_wm_class: wm_class.to_owned(),
        argv: Vec::new(),
        keywords: Vec::new(),
        icon_name: icon.to_owned(),
        categories: Vec::new(),
    }
}

// A known appId asks its desktop icon for its own row; the name resolves by id, then by
// StartupWMClass.
#[test]
fn known_app_id_requests_its_desktop_icon_on_the_row() {
    assert_eq!(
        switcher_icon_name(
            "org.switcher.Files",
            &[app("org.switcher.Files", "files-icon", "")]
        ),
        "files-icon"
    );
    assert_eq!(
        switcher_icon_name(
            "editor-wm",
            &[app("org.switcher.Editor", "editor-icon", "editor-wm")]
        ),
        "editor-icon"
    );

    let _guard = crate::async_projection::icon_test_lock().lock();
    crate::async_projection::test_reset_icon_bindings();
    let applications = vec![app("org.switcher.Files", "switcher-test-files-icon", "")];
    let frame = SwitcherFrame {
        open: true,
        immediate: true,
        selected: 0,
        entries: vec![entry("Files", "org.switcher.Files")],
        previews: vec![None],
    };
    let (mut loader, requests) = crate::icon_loader::test_loader();
    let mut inner = crate::test_recorder::NullDocument;
    let mut doc = crate::test_recorder::Recording::new(&mut inner);
    let icons = SwitcherIcons {
        applications: &applications,
        loader: Some(&mut loader),
    };
    paint(&mut doc, &frame, None, icons).expect("paint");
    assert!(loader.is_pending(
        IconTarget::SwitcherRow(1),
        "switcher-test-files-icon",
        SWITCHER_ICON_PX,
        SWITCHER_ICON_PX
    ));
    assert!(matches!(
        requests.try_recv(),
        Ok(crate::icon_loader::WorkerMsg::Icon(req))
            if req.target == IconTarget::SwitcherRow(1) && req.name == "switcher-test-files-icon"
    ));
}

// An unknown or empty appId requests the generic application glyph, never a brand icon.
#[test]
fn unknown_app_id_falls_back_to_the_generic_application_icon() {
    assert_eq!(
        switcher_icon_name("org.switcher.Missing", &[]),
        GENERIC_APP_ICON
    );
    assert_eq!(switcher_icon_name("", &[]), GENERIC_APP_ICON);

    let _guard = crate::async_projection::icon_test_lock().lock();
    crate::async_projection::test_reset_icon_bindings();
    let frame = SwitcherFrame {
        open: true,
        immediate: true,
        selected: 0,
        entries: vec![entry("Missing", "org.switcher.Missing")],
        previews: vec![None],
    };
    let (mut loader, _requests) = crate::icon_loader::test_loader();
    let mut inner = crate::test_recorder::NullDocument;
    let mut doc = crate::test_recorder::Recording::new(&mut inner);
    let icons = SwitcherIcons {
        applications: &[],
        loader: Some(&mut loader),
    };
    paint(&mut doc, &frame, None, icons).expect("paint");
    assert!(loader.is_pending(
        IconTarget::SwitcherRow(1),
        GENERIC_APP_ICON,
        SWITCHER_ICON_PX,
        SWITCHER_ICON_PX
    ));
}
