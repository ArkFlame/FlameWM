use super::*;
use flamewm_desktop_core::selection::SelectionModel;
use flamewm_ui_x11::test_support::RecordingUiDoc;

const POPUP_HTML: &str = include_str!("../../../../ui/desktop/menu-popup.html");

fn press(x: f32, y: f32) -> RawPress {
    RawPress {
        x,
        y,
        button: 1,
        time_ms: 0,
    }
}

fn work_area() -> Rect {
    Rect::new(0, 0, 1920, 1080)
}

/// The `data-action` each entry row must author in `menu-popup.html`; `handle_menu_action` routes
/// these strings once a popup row is released.
fn routed_action(action: EntryMenuAction) -> &'static str {
    match action {
        EntryMenuAction::EmptyTrash => "entry.empty-trash",
        EntryMenuAction::Rename => "entry.rename",
        EntryMenuAction::CreateShortcut => "entry.shortcut",
        EntryMenuAction::Convert => "entry.convert",
        EntryMenuAction::Properties => "entry.properties",
        EntryMenuAction::Delete => "entry.delete",
    }
}

#[test]
fn entry_menu_rows_follow_file_convertibility_and_trash() {
    let file = plan_entry_menu(work_area(), Point::new(300, 300), false, true, 100);
    assert_eq!(
        file.rows,
        [
            EntryMenuAction::Rename,
            EntryMenuAction::CreateShortcut,
            EntryMenuAction::Convert,
            EntryMenuAction::Properties,
            EntryMenuAction::Delete,
        ]
    );
    let plain = plan_entry_menu(work_area(), Point::new(300, 300), false, false, 100);
    assert_eq!(
        plain.rows,
        [
            EntryMenuAction::Rename,
            EntryMenuAction::CreateShortcut,
            EntryMenuAction::Properties,
            EntryMenuAction::Delete,
        ]
    );
    let trash = plan_entry_menu(work_area(), Point::new(300, 300), true, false, 100);
    assert_eq!(trash.rows, [EntryMenuAction::EmptyTrash]);
}

#[test]
fn entry_menu_opens_at_anchor_and_clamps_inside_the_output() {
    let area = work_area();
    // Inside the output: the menu opens at the pointer.
    let inside = plan_entry_menu(area, Point::new(300, 200), false, false, 100).rect;
    assert_eq!((inside.x, inside.y), (300, 200));
    // Near the bottom-right corner: the rect is pulled back so it stays fully on the output.
    let corner = plan_entry_menu(area, Point::new(1915, 1075), true, true, 100).rect;
    assert!(corner.x >= area.x && corner.right() <= area.right());
    assert!(corner.y >= area.y && corner.bottom() <= area.bottom());
    // Past the output on the left and top: clamped to the origin edge.
    let outside = plan_entry_menu(area, Point::new(-40, -40), false, false, 100).rect;
    assert!(outside.x >= area.x && outside.y >= area.y);
}

#[test]
fn entry_menu_window_scales_with_its_logical_rows() {
    let area = work_area();
    let anchor = Point::new(area.right() - 1, area.bottom() - 1);
    let base = plan_entry_menu(area, anchor, false, true, 100);
    for (percent, width, height) in [
        (100, 205, 165),
        (125, 256, 206),
        (150, 308, 248),
        (200, 410, 330),
    ] {
        let plan = plan_entry_menu(area, anchor, false, true, percent);
        assert_eq!(plan.logical, base.logical);
        assert_eq!((plan.rect.width, plan.rect.height), (width, height));
        assert_eq!(plan.rect.right(), area.right());
        assert_eq!(plan.rect.bottom(), area.bottom());
    }
}

#[test]
fn every_entry_row_has_a_popup_node_and_a_routed_action() {
    for action in [
        EntryMenuAction::EmptyTrash,
        EntryMenuAction::Rename,
        EntryMenuAction::CreateShortcut,
        EntryMenuAction::Convert,
        EntryMenuAction::Properties,
        EntryMenuAction::Delete,
    ] {
        let id = entry_row_id(action);
        let routed = routed_action(action);
        assert!(ENTRY_ROW_IDS.contains(&id), "{id} is an entry row");
        assert!(
            is_menu_action(routed),
            "{routed} is routed by handle_menu_action"
        );
        let authored = format!("id=\"{id}\" class=\"menu-row\" data-action=\"{routed}\"");
        assert!(
            POPUP_HTML.contains(&authored),
            "menu-popup.html must author {authored}"
        );
    }
    assert_eq!(ENTRY_ROW_IDS.len(), 6);
}

#[test]
fn entry_menu_is_absent_from_the_compiled_desktop_document() {
    let mut document = flamewm_ui_x11::decode_document(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/flamewm-desktop.rwr"
    )))
    .expect("decode compiled desktop document");
    assert!(
        document.visible("desktop-entry-menu", false).is_err(),
        "the entry menu must live in the popup window, not the desktop document"
    );
    for id in ENTRY_ROW_IDS {
        assert!(
            document.visible(id, false).is_err(),
            "{id} must not be a desktop document node"
        );
    }
}

#[test]
fn entry_menu_popup_document_has_the_entry_root_and_rows() {
    let mut document = flamewm_ui_x11::decode_document(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/flamewm-desktop-menu.rwr"
    )))
    .expect("decode compiled menu popup");
    assert!(document.visible("desktop-entry-menu", false).is_ok());
    for id in ENTRY_ROW_IDS {
        assert!(document.visible(id, false).is_ok(), "popup has {id}");
    }
}

#[test]
fn outside_press_dismisses_the_entry_menu_and_inside_press_keeps_it() {
    let plan = plan_entry_menu(work_area(), Point::new(300, 200), false, true, 100);
    let mut rects = vec![plan.rect];
    let mut pending = None;
    let mut menu = Some(MenuState {
        kind: MenuKind::Entry,
        anchor: Point::new(300, 200),
        output: OutputId::new("default"),
        selected_id: Some("note.txt".into()),
    });

    // Inside the popup rect: the press belongs to the menu and nothing closes.
    let mut doc = RecordingUiDoc::default();
    close_menus_on_outside_press(
        &press(plan.rect.x as f32 + 1.0, plan.rect.y as f32 + 1.0),
        &mut doc,
        &mut rects,
        &mut menu,
        &mut pending,
        &mut None,
    )
    .expect("inside press");
    assert!(menu.is_some());
    assert_eq!(rects, vec![plan.rect]);

    // Outside: semantic owner dropped, rects cleared, and the desktop document never gets an
    // entry-menu write (the popup is hidden by `hide_menu_parts`, which needs a live popup).
    close_menus_on_outside_press(
        &press(1800.0, 1000.0),
        &mut doc,
        &mut rects,
        &mut menu,
        &mut pending,
        &mut None,
    )
    .expect("outside press");
    assert!(menu.is_none());
    assert_eq!(rects, Vec::<Rect>::new());
    assert!(!doc.visible.contains_key("desktop-entry-menu"));
}

#[test]
fn right_click_keeps_a_selected_group_and_selects_an_unselected_entry_alone() {
    let mut selection = SelectionModel::default();
    selection.select("a.txt");
    selection.select("b.txt");

    // Secondary on an already selected entry keeps the whole group.
    apply_secondary_selection(&mut selection, "b.txt");
    let group: Vec<&str> = selection.selected().iter().map(String::as_str).collect();
    assert_eq!(group, ["a.txt", "b.txt"]);

    // Secondary on an unselected entry replaces the selection with that entry alone.
    apply_secondary_selection(&mut selection, "c.txt");
    let alone: Vec<&str> = selection.selected().iter().map(String::as_str).collect();
    assert_eq!(alone, ["c.txt"]);
}
