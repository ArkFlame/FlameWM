use super::*;
use crate::async_projection::tests::*;

#[test]
fn flyout_bottom_never_passes_the_gap_the_rail_keeps_above_the_panel() {
    let work_area = flamewm_api::Rect::new(0, 0, 1350, 700);
    for scale in [1.0, 1.25, 2.0] {
        let rail = flamewm_api::Rect::new(8, 700 - 8 - 234, 255, 234);
        let flyout = flamewm_api::Size::new(255, 400);
        let rect = start_flyout_rect(rail, scale, Some(3), flyout, work_area, START_FLYOUT_GAP)
            .expect("flyout placed");
        assert_eq!(rect.bottom(), rail.bottom(), "scale {scale}");
    }
}

#[test]
fn flyout_rect_sits_right_of_the_rail_and_top_aligns_with_the_hovered_row() {
    let rail = flamewm_api::Rect::new(100, 100, 255, 234);
    let work_area = flamewm_api::Rect::new(0, 0, 1350, 597);
    let rect = start_flyout_rect(
        rail,
        1.0,
        Some(3),
        flamewm_api::Size::new(255, 200),
        work_area,
        START_FLYOUT_GAP,
    )
    .expect("flyout placed");
    assert_eq!(rect.x, rail.right() + START_FLYOUT_GAP as i32);
    assert_eq!(
        rect.y,
        rail.y + 1 + START_PANEL_PADDING as i32 + 3 * START_CATEGORY_ROW_HEIGHT as i32,
        "top-aligned with the hovered category row"
    );
    assert_eq!((rect.width, rect.height), (255, 200));
}

#[test]
fn flyout_top_offset_follows_the_core_row_height() {
    let rail = flamewm_api::Rect::new(100, 100, 255, 234);
    let work_area = flamewm_api::Rect::new(0, 0, 1350, 597);
    let top = |row| {
        start_flyout_rect(
            rail,
            1.0,
            Some(row),
            flamewm_api::Size::new(255, 100),
            work_area,
            START_FLYOUT_GAP,
        )
        .expect("flyout placed")
        .y
    };
    assert_eq!(
        top(3) - top(0),
        flamewm_shell_core::start_menu::start_menu_height(
            3,
            START_CATEGORY_ROW_HEIGHT as u32,
            u32::MAX
        ) as i32
    );
}

#[test]
fn flyout_rect_flips_left_when_the_right_side_has_no_room() {
    let rail = flamewm_api::Rect::new(1000, 100, 255, 234);
    let work_area = flamewm_api::Rect::new(0, 0, 1350, 597);
    let rect = start_flyout_rect(
        rail,
        1.0,
        Some(0),
        flamewm_api::Size::new(255, 200),
        work_area,
        START_FLYOUT_GAP,
    )
    .expect("flyout placed");
    assert_eq!(rect.x, rail.x - 255 - START_FLYOUT_GAP as i32);
    assert!(
        rect.right() <= rail.x,
        "flipped flyout stays left of the rail"
    );
}

#[test]
fn flyout_is_hidden_without_an_open_category() {
    let model = StartModel::new(Vec::new());
    let session = SessionCapabilities::default();
    assert_eq!(
        start_flyout_row_index(&model, StartCategory::All, "", &session),
        None
    );
    assert_eq!(
        start_flyout_rect(
            flamewm_api::Rect::new(0, 0, 255, 234),
            1.0,
            None,
            flamewm_api::Size::new(255, 200),
            flamewm_api::Rect::new(0, 0, 1350, 597),
            START_FLYOUT_GAP,
        ),
        None
    );
    // Search results live in the rail, so a typed query never opens the flyout.
    assert_eq!(
        start_flyout_row_index(&model, StartCategory::All, "calc", &session),
        None
    );
    // All Programs still keeps its flyout even with no category selected.
    let mut all_programs = model;
    all_programs.view = flamewm_shell_core::start_menu::StartView::AllPrograms;
    assert_eq!(
        start_flyout_row_index(&all_programs, StartCategory::All, "", &session),
        Some(0)
    );
}

#[test]
fn flyout_rows_survive_an_empty_category_projected_before_them() {
    // Regression: an empty category hides every app slot. The next category's row pitch then
    // measured 0 (no laid-out row), the window came out empty, and its rows stayed hidden.
    let model = StartModel::new(vec![
        start_test_app("org.example.chess", "Chess", "Game"),
        start_test_app("org.example.gimp", "GIMP", "Graphics"),
    ]);
    let session = SessionCapabilities::default();
    let mut doc = FakeDoc::default();
    project_start_flyout(
        &mut doc,
        &model,
        StartCategory::Internet,
        "",
        &session,
        None,
        0,
        false,
    )
    .expect("the empty category projects");
    assert_eq!(doc.visible.get("start-app-slot-1"), Some(&false));
    project_start_flyout(
        &mut doc,
        &model,
        StartCategory::Games,
        "",
        &session,
        None,
        0,
        false,
    )
    .expect("the populated category projects");
    assert_eq!(doc.visible.get("start-app-slot-1"), Some(&true));
    assert_eq!(
        doc.texts.get("start-app-slot-1-label").map(String::as_str),
        Some("Chess")
    );
    assert_eq!(doc.visible.get("start-app-slot-2"), Some(&false));
}

#[test]
fn flyout_note_never_presents_a_projection_for_another_category() {
    let model = StartModel::new(vec![
        start_test_app("org.example.chess", "Chess", "Game"),
        start_test_app("org.example.gimp", "GIMP", "Graphics"),
    ]);
    let games = StartFlyoutContent::new(&model, StartCategory::Games, "");
    let mut note = StartFlyoutNote::default();
    note.mark_projected(games.clone());
    assert_eq!(note.presentation(&games, Some(1), true), Some(1));
    note.mark_shown(&games);

    let graphics = StartFlyoutContent::new(&model, StartCategory::Graphics, "");
    assert!(
        !note.is_stale(&graphics),
        "the document is rewritten in place; presentation gates the stale frame"
    );
    assert_eq!(
        note.presentation(&graphics, Some(2), true),
        None,
        "the previous category's projection must never be presented"
    );

    note.mark_projected(graphics.clone());
    assert_eq!(note.presentation(&graphics, Some(2), true), Some(2));
    assert_eq!(
        note.presentation(&graphics, Some(2), false),
        None,
        "an empty flyout stays hidden"
    );
    assert_eq!(
        note.presentation(&graphics, None, true),
        None,
        "no rail row keeps the flyout hidden"
    );
}

#[test]
fn hidden_empty_category_shifts_the_flyout_row_index() {
    let model = StartModel::new(vec![
        start_test_app("org.example.calc", "Calculator", "Utility"),
        start_test_app("org.example.chess", "Chess", "Game"),
    ]);
    let session = SessionCapabilities::default();
    // Development is empty and hidden, so Games is the first rail row.
    assert_eq!(
        start_flyout_row_index(&model, StartCategory::Games, "", &session),
        Some(0)
    );
    assert_eq!(
        start_flyout_row_index(&model, StartCategory::Utilities, "", &session),
        Some(1)
    );
    assert_eq!(
        start_flyout_row_index(&model, StartCategory::Development, "", &session),
        None,
        "a category the rail hides has no flyout row"
    );
}

#[test]
fn flyout_content_requires_rows_or_session_actions() {
    let model = StartModel::new(vec![start_test_app("org.example.chess", "Chess", "Game")]);
    let session = SessionCapabilities::default();
    assert!(start_flyout_has_content(
        &model,
        StartCategory::Games,
        "",
        &session
    ));
    assert!(!start_flyout_has_content(
        &model,
        StartCategory::Graphics,
        "",
        &session
    ));
    assert!(!start_flyout_has_content(
        &model,
        StartCategory::All,
        "",
        &session
    ));
    let power_session = SessionCapabilities {
        shutdown: true,
        ..SessionCapabilities::default()
    };
    assert!(start_flyout_has_content(
        &model,
        StartCategory::Power,
        "",
        &power_session
    ));
}

#[test]
fn hibernate_capability_projects_its_session_row() {
    let _guard = icon_test_lock().lock();
    let model = StartModel::new(Vec::new());
    let session = SessionCapabilities {
        hibernate: true,
        ..SessionCapabilities::default()
    };
    assert!(start_flyout_has_content(
        &model,
        StartCategory::Power,
        "",
        &session
    ));
    let mut doc = FakeDoc::default();
    project_start_flyout(
        &mut doc,
        &model,
        StartCategory::Power,
        "",
        &session,
        None,
        0,
        false,
    )
    .expect("projects");
    assert_eq!(doc.visible.get("start-group-power"), Some(&true));
    assert_eq!(doc.visible.get("start-session-hibernate"), Some(&true));
    assert_eq!(doc.visible.get("start-session-suspend"), Some(&false));
}

#[test]
fn reused_flyout_replaces_rows_when_switching_between_categories() {
    let _guard = icon_test_lock().lock();
    let model = StartModel::new(vec![
        start_test_app("org.example.calc", "Calculator", "Utility"),
        start_test_app("org.example.web", "Browser", "Network"),
        start_test_app("org.example.monitor", "Monitor", "System"),
    ]);
    let session = SessionCapabilities {
        lock: true,
        logout: true,
        shutdown: true,
        ..SessionCapabilities::default()
    };
    let mut doc = FakeDoc::default();
    for (category, label) in [
        (StartCategory::Utilities, Some("Calculator")),
        (StartCategory::Power, None),
        (StartCategory::Internet, Some("Browser")),
        (StartCategory::System, Some("Monitor")),
        (StartCategory::Power, None),
        (StartCategory::Utilities, Some("Calculator")),
    ] {
        project_start_flyout(&mut doc, &model, category, "", &session, None, 0, false)
            .expect("each category projects into the same flyout");
        assert_eq!(doc.visible.get("start-app-slot-1"), Some(&label.is_some()));
        assert_eq!(
            doc.texts.get("start-app-slot-1-label").map(String::as_str),
            Some(label.unwrap_or(""))
        );
        assert_eq!(doc.visible.get("start-group-power"), Some(&label.is_none()));
        assert_eq!(
            doc.visible.get("start-session-lock"),
            Some(&label.is_none())
        );
    }
}

#[test]
fn first_power_hover_from_another_category_projects_the_same_flyout_as_the_click() {
    let _guard = icon_test_lock().lock();
    let model = StartModel::new(vec![start_test_app("org.example.chess", "Chess", "Game")]);
    let session = SessionCapabilities {
        lock: true,
        logout: true,
        shutdown: true,
        ..SessionCapabilities::default()
    };
    // One live flyout document is reused across categories: a hover reprojects into the
    // document the previous category left (its Power / Session rows still hidden), it is
    // never a freshly loaded document.
    let mut doc = FakeDoc::default();
    project_start_flyout(
        &mut doc,
        &model,
        StartCategory::Games,
        "",
        &session,
        None,
        0,
        false,
    )
    .expect("the previous category projects");
    project_start_flyout(
        &mut doc,
        &model,
        StartCategory::Power,
        "",
        &session,
        None,
        0,
        false,
    )
    .expect("the first Power hover projects");
    let flyout = |doc: &FakeDoc| {
        let mut visible: Vec<(String, bool)> =
            doc.visible.iter().map(|(id, v)| (id.clone(), *v)).collect();
        visible.sort();
        (visible, doc.sizes.get(START_FLYOUT_ROOT).copied())
    };
    let hover = flyout(&doc);
    // Clicking the same category reprojects the same state.
    project_start_flyout(
        &mut doc,
        &model,
        StartCategory::Power,
        "",
        &session,
        None,
        0,
        false,
    )
    .expect("the click reprojects");
    assert_eq!(
        hover,
        flyout(&doc),
        "a hover and a click on Power / Session must produce the same flyout nodes"
    );
    let empty_height = START_PANEL_BORDER * 2.0 + START_PANEL_PADDING * 2.0;
    let height = hover.1.expect("the flyout root is sized").1;
    assert!(
        height > empty_height,
        "Power / Session must not be sized to an empty column"
    );
    assert_eq!(doc.visible.get("start-group-power"), Some(&true));
    assert_eq!(doc.visible.get("start-session-lock"), Some(&true));
    assert_eq!(doc.visible.get("start-session-shutdown"), Some(&true));
}

#[test]
fn rail_projection_hides_empty_categories() {
    let _guard = icon_test_lock().lock();
    let model = StartModel::new(vec![start_test_app("org.example.chess", "Chess", "Game")]);
    let doc = project_start_doc(&model, StartCategory::All, "");
    assert_eq!(doc.visible.get("start-category-games"), Some(&true));
    assert_eq!(doc.visible.get("start-category-development"), Some(&false));
    assert_eq!(doc.visible.get("start-category-utilities"), Some(&false));
    assert_eq!(doc.visible.get("start-category-favorites"), Some(&false));
    assert_eq!(doc.visible.get("start-category-power"), Some(&false));
}

#[test]
fn async_start_submenu_hides_empty_slots() {
    let _guard = icon_test_lock().lock();
    let doc = project_start_doc(&StartModel::new(Vec::new()), StartCategory::All, "");
    assert_eq!(doc.visible.get("start-app-slot-1"), Some(&false));
}

#[test]
fn search_replaces_the_rail_with_matches_and_hides_the_flyout() {
    let _guard = icon_test_lock().lock();
    let model = StartModel::new(vec![
        start_test_app("org.example.calc", "Calculator", "Utility"),
        start_test_app("org.example.chess", "Chess", "Game"),
    ]);
    let session = SessionCapabilities::default();
    let doc = project_start_doc(&model, StartCategory::Games, "calc");
    assert_eq!(
        doc.texts.get("start-app-slot-1-label").map(String::as_str),
        Some("Calculator"),
        "search ignores the selected category"
    );
    assert_eq!(doc.visible.get("start-app-slot-2"), Some(&false));
    assert_eq!(
        doc.visible.get("start-categories"),
        Some(&false),
        "the result list replaces the category rail"
    );
    assert_eq!(doc.visible.get("start-search-results"), Some(&true));
    assert_eq!(doc.visible.get("start-group-power"), Some(&false));
    // No second popup column while searching.
    assert_eq!(
        start_flyout_row_index(&model, StartCategory::Games, "calc", &session),
        None
    );
    assert!(!start_flyout_has_content(
        &model,
        StartCategory::Games,
        "calc",
        &session
    ));
    let content = StartFlyoutContent::new(&model, StartCategory::Games, "calc");
    let mut note = StartFlyoutNote::default();
    note.mark_projected(content.clone());
    assert_eq!(
        note.presentation(
            &content,
            start_flyout_row_index(&model, StartCategory::Games, "calc", &session),
            start_flyout_has_content(&model, StartCategory::Games, "calc", &session),
        ),
        None,
        "a search projection is never presented in the flyout"
    );

    // Empty query: the category rail is back and the flyout owns the category list.
    let doc = project_start_doc(&model, StartCategory::Games, "");
    assert_eq!(doc.visible.get("start-categories"), Some(&true));
    assert_eq!(doc.visible.get("start-search-results"), Some(&false));
    assert_eq!(
        doc.texts.get("start-app-slot-1-label").map(String::as_str),
        Some("Chess")
    );
    assert_eq!(
        start_flyout_row_index(&model, StartCategory::Games, "", &session),
        Some(0)
    );
}

#[test]
fn start_click_slot_maps_to_the_projected_row() {
    let _guard = icon_test_lock().lock();
    let model = StartModel::new(vec![
        start_test_app("org.example.calc", "Calculator", "Utility"),
        start_test_app("org.example.chess", "Chess", "Game"),
    ]);
    let doc = project_start_doc(&model, StartCategory::Games, "calc");
    let projected = doc.texts.get("start-app-slot-1-label").cloned();
    assert_eq!(
        crate::projection::start_application_name_for_slot(&model, StartCategory::Games, "calc", 0),
        projected,
        "click on slot 1 launches the row that was projected"
    );
}

#[test]
fn empty_query_restores_selected_category_view() {
    let _guard = icon_test_lock().lock();
    let model = StartModel::new(vec![
        start_test_app("org.example.calc", "Calculator", "Utility"),
        start_test_app("org.example.chess", "Chess", "Game"),
    ]);
    let doc = project_start_doc(&model, StartCategory::Games, "");
    assert_eq!(
        doc.texts.get("start-app-slot-1-label").map(String::as_str),
        Some("Chess")
    );
    assert_eq!(doc.visible.get("start-app-slot-2"), Some(&false));
    assert_eq!(doc.visible.get("start-categories"), Some(&true));
}

#[test]
fn flyout_surface_is_sized_from_content_not_a_fixed_height() {
    let _guard = icon_test_lock().lock();
    let model = StartModel::new(
        (1..=4)
            .map(|n| {
                start_test_app(
                    &format!("org.example.app{n:02}"),
                    &format!("App{n:02}"),
                    "Utility",
                )
            })
            .collect(),
    );
    let doc = project_start_doc(&model, StartCategory::Utilities, "");
    // The flyout is its own surface: 1px outline + 5px padding top/bottom + four 36px rows.
    assert_eq!(doc.sizes.get("start-flyout"), Some(&(255.0, 156.0)));
    let closed = project_start_doc(&model, StartCategory::All, "");
    // No rows: only the outline and the two 5px padding bands. The surface stays hidden at runtime.
    assert_eq!(closed.sizes.get("start-flyout"), Some(&(255.0, 12.0)));
    let css = include_str!("../../../../../ui/shell/flamewm.css");
    let rule = |selector: &str| -> &str {
        let start = css
            .find(&format!("{selector} {{"))
            .unwrap_or_else(|| panic!("missing rule {selector}"));
        let end = css[start..].find('}').expect("rule end") + start;
        &css[start..end]
    };
    assert!(!rule(".start-menu").contains("height:420px"));
    assert!(rule(".start-flyout").contains("max-height:100%"));
}

#[test]
fn error_status_row_grows_the_flyout() {
    let _guard = icon_test_lock().lock();
    let model = StartModel::new(Vec::new());
    let mut doc = FakeDoc::default();
    project_start_flyout(
        &mut doc,
        &model,
        StartCategory::Games,
        "",
        &SessionCapabilities::default(),
        None,
        0,
        true,
    )
    .expect("projects");
    assert_eq!(
        doc.sizes.get("start-flyout"),
        Some(&(255.0, 12.0 + START_STATUS_ROW_HEIGHT)),
        "the error line gets its own row"
    );
}

#[test]
fn start_view_note_gates_redundant_hover_only_after_a_projection() {
    use flamewm_shell_core::start_menu::StartView;
    let mut note = StartViewNote::default();
    assert!(note.note_start_view(StartView::Categories, StartCategory::All, ""));
    // No flyout document landed: the same row must be retried, not deduplicated away.
    assert!(note.note_start_view(StartView::Categories, StartCategory::All, ""));
    note.mark_projected();
    assert!(!note.note_start_view(StartView::Categories, StartCategory::All, ""));
    assert!(note.note_start_view(StartView::Categories, StartCategory::Games, ""));
    note.mark_projected();
    assert!(note.note_start_view(StartView::AllPrograms, StartCategory::Games, ""));
}

#[test]
fn fast_cross_category_hover_presents_only_the_final_row() {
    use flamewm_shell_core::start_menu::StartView;
    let model = StartModel::new(vec![
        start_test_app("org.example.chess", "Chess", "Game"),
        start_test_app("org.example.gimp", "GIMP", "Graphics"),
    ]);
    let games = StartFlyoutContent::new(&model, StartCategory::Games, "");
    let graphics = StartFlyoutContent::new(&model, StartCategory::Graphics, "");
    let session = SessionCapabilities::default();
    let games_row = start_flyout_row_index(&model, StartCategory::Games, "", &session);
    let graphics_row = start_flyout_row_index(&model, StartCategory::Graphics, "", &session);
    assert_ne!(games_row, graphics_row, "two distinct rail rows");

    let mut view_note = StartViewNote::default();
    let mut flyout = StartFlyoutNote::default();
    // Three rapid hovers, each with its own projection. The last one must own the surface.
    for category in [
        StartCategory::Games,
        StartCategory::Graphics,
        StartCategory::Games,
    ] {
        assert!(view_note.note_start_view(StartView::Categories, category, ""));
        view_note.mark_projected();
        flyout.mark_projected(StartFlyoutContent::new(&model, category, ""));
    }
    // A stale generation from an earlier row can never be presented.
    flyout.mark_shown(&graphics);
    assert_eq!(flyout.presentation(&graphics, graphics_row, true), None);
    assert_eq!(flyout.presentation(&games, games_row, true), games_row);
    flyout.mark_shown(&games);
    assert_eq!(flyout.shown_content(), Some(&games));
    assert_eq!(flyout.presentation(&games, games_row, true), games_row);
}

#[test]
fn cancelled_hover_forces_a_fresh_projection_on_reentry() {
    use flamewm_shell_core::start_menu::StartView;
    let mut note = StartViewNote::default();
    assert!(note.note_start_view(StartView::Categories, StartCategory::Games, ""));
    note.mark_projected();
    assert!(!note.note_start_view(StartView::Categories, StartCategory::Games, ""));

    let last = note.hover_generation();
    note.cancel_hover();
    assert!(note.note_start_view(StartView::Categories, StartCategory::Games, ""));
    assert!(
        note.hover_generation() > last,
        "re-entry is a new hover generation"
    );
    // With no projection for the re-entry, a second motion still retries.
    assert!(note.note_start_view(StartView::Categories, StartCategory::Games, ""));
    note.mark_projected();
    assert!(!note.note_start_view(StartView::Categories, StartCategory::Games, ""));
}

#[test]
fn flyout_rewrite_keeps_the_surface_mapped_until_presentation() {
    let model = StartModel::new(vec![
        start_test_app("org.example.chess", "Chess", "Game"),
        start_test_app("org.example.gimp", "GIMP", "Graphics"),
    ]);
    let games = StartFlyoutContent::new(&model, StartCategory::Games, "");
    let graphics = StartFlyoutContent::new(&model, StartCategory::Graphics, "");
    let mut note = StartFlyoutNote::default();
    note.mark_projected(games.clone());
    note.mark_shown(&games);
    assert!(
        !note.is_stale(&graphics),
        "no unmap/remap flash between categories"
    );
    assert_eq!(
        note.presentation(&graphics, Some(1), true),
        None,
        "the old document is not presented for the new identity"
    );
    note.mark_projected(graphics.clone());
    assert_eq!(note.presentation(&graphics, Some(1), true), Some(1));
}

#[test]
fn popup_roles_are_distinct() {
    let roles = [
        flamewm_ui_x11::SurfaceRole::PopupMenu,
        flamewm_ui_x11::SurfaceRole::DropdownMenu,
    ];
    assert_ne!(roles[0], roles[1]);
    let _ = flamewm_ui_x11::SurfaceRole::Dock;
}
