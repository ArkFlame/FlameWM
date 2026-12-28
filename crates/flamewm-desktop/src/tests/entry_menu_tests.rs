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
fn menu_document_and_window_agree_at_100_125_and_150_in_both_sharp_modes() {
    // `output` is the output's scale. `device` is the XWayland device scale: the output's own scale
    // in sharp mode (the default) or 1.0 with FLAMEWM_XWAYLAND_SHARP=0.
    let (css_w, css_h) = (205, 165);
    for output in [100u16, 125, 150] {
        let k = f64::from(output) / 100.0;
        for device in [1.0, k] {
            let doc = f64::from(menu_document_scale(device, 100));
            // The X window is logical px × device; the document is css px × doc. Both are device px.
            for (css, window) in [
                (css_w, scale_menu_px(css_w, 100)),
                (css_h, scale_menu_px(css_h, 100)),
            ] {
                let window_px = f64::from(window) * device;
                let drawn_px = f64::from(css) * doc;
                assert!(
                    (window_px - drawn_px).abs() <= 0.5,
                    "output {output}% device {device}: window {window_px} vs drawn {drawn_px}"
                );
                // Through the compositor (device px -> output px is `output / device`), the drawn
                // menu is css px at the output scale, the same as the rest of the desktop.
                let on_output = drawn_px * k / device;
                assert!(
                    (on_output - f64::from(css) * k).abs() < 1e-9,
                    "output {output}% device {device}: drawn {on_output} on output"
                );
            }
        }
    }
}

#[test]
fn menu_document_scale_follows_the_entry_preference_not_the_output() {
    // Sharp 125%: device 1.25, entry 100 -> 1.25 (the old output-scaled value).
    assert_eq!(menu_document_scale(1.25, 100), 1.25);
    // Entry 125 at 125% sharp -> 1.5625 document px per css px; the window is css 125% wide.
    assert_eq!(menu_document_scale(1.25, 125), 1.5625);
    assert_eq!(scale_menu_px(205, 125), 256);
    // SHARP=0: the device is 1.0, so the document is css × entry only.
    assert_eq!(menu_document_scale(1.0, 100), 1.0);
}

#[test]
fn convert_wheel_window_and_document_agree_at_entry_and_device_scales() {
    let css = convert_wheel::WHEEL_SIZE as i32;
    for device in [1.0, 1.25, 1.5] {
        for entry in [100u16, 125, 150] {
            // X window = logical px x device; the drawn wheel = css px x document scale.
            let window_px = f64::from(scale_menu_px(css, entry)) * device;
            let drawn_px = f64::from(css) * f64::from(menu_document_scale(device, entry));
            assert!(
                (window_px - drawn_px).abs() <= 0.5,
                "device {device} entry {entry}: window {window_px} vs drawn {drawn_px}"
            );
        }
    }
    // A pointer at the wheel's centre (logical) lands on the document centre (css) at any entry.
    for entry in [100u16, 125, 150] {
        let centre = scale_menu_px(css, entry) as f32 / 2.0;
        let local = wheel_css_px(centre, entry);
        assert!(
            (local - css as f32 / 2.0).abs() < 0.5,
            "entry {entry}: centre at {local}"
        );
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

/// The entry menu's rect is logical (`move_resize`, `menu_rects`) while its anchor and work area
/// are device px. At 125% a device anchor must map to the same logical point, not be scaled twice.
#[test]
fn entry_menu_at_125_places_logical_rect_under_device_anchor() {
    let device = 1.25;
    let area = Rect::new(0, 0, 1920, 1080);
    let anchor = Point::new(1500, 600);
    let plan = crate::entry::menus::plan_entry_menu_at(device, area, anchor, false, false, 100);
    assert_eq!(plan.rect.x, 1200);
    assert_eq!(plan.rect.y, 480);
    assert_eq!(plan.rect.width, plan.logical.width);
    assert_eq!(plan.rect.height, plan.logical.height);
    assert!(plan.rect.right() <= 1536 && plan.rect.bottom() <= 864);
}

/// Second monitor at a nonzero device origin (x 1920), primary at 125%: a right-click at device
/// x 2400 is logical x 1920 on the second monitor's logical rect (1536..3072), clamped inside it.
#[test]
fn entry_menu_on_second_monitor_at_nonzero_origin_stays_on_that_monitor() {
    let device = 1.25;
    let second_px = Rect::new(1920, 0, 1920, 1080);
    let anchor = Point::new(2400, 540);
    let plan =
        crate::entry::menus::plan_entry_menu_at(device, second_px, anchor, false, false, 100);
    let second_logical = Rect::new(1536, 0, 1536, 864);
    assert_eq!(plan.rect.x, 1920);
    assert_eq!(plan.rect.y, 432);
    assert!(second_logical.contains(Point::new(plan.rect.x, plan.rect.y)));
    assert!(plan.rect.right() <= second_logical.right());
}

/// Unit scale keeps the device anchor as the logical anchor.
#[test]
fn entry_menu_at_unit_scale_keeps_anchor() {
    let area = Rect::new(0, 0, 1920, 1080);
    let plan =
        crate::entry::menus::plan_entry_menu_at(1.0, area, Point::new(300, 200), false, false, 100);
    assert_eq!((plan.rect.x, plan.rect.y), (300, 200));
}
