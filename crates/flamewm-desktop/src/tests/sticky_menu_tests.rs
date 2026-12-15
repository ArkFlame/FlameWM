use super::*;
use flamewm_desktop_core::presentation::{parts_menu_rect, sticky_menu_parts};
use flamewm_ui_x11::test_support::RecordingUiDoc;

const POPUP_HTML: &str = include_str!("../../../../ui/desktop/menu-popup.html");

/// Each sticky row, its authored `data-action`, and the route `handle_menu_action` answers to.
const ROWS: [(&str, &str); 6] = [
    ("sticky-row-yellow", "sticky.menu.yellow"),
    ("sticky-row-pink", "sticky.menu.pink"),
    ("sticky-row-blue", "sticky.menu.blue"),
    ("sticky-row-green", "sticky.menu.green"),
    ("sticky-row-bold", "sticky.menu.bold"),
    ("sticky-row-delete", "sticky.menu.delete"),
];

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

fn sticky_rect(anchor: Point) -> Rect {
    parts_menu_rect(work_area(), anchor, &sticky_menu_parts())
}

#[test]
fn sticky_rows_are_authored_in_the_popup_and_routed_by_the_menu_handler() {
    assert_eq!(STICKY_ROW_IDS.len(), ROWS.len());
    for (id, routed) in ROWS {
        assert!(STICKY_ROW_IDS.contains(&id), "{id} is a sticky row");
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
    assert!(
        POPUP_HTML.contains("id=\"sticky-menu\" class=\"sticky-menu context-menu\""),
        "menu-popup.html must author the sticky-menu root"
    );
}

#[test]
fn sticky_menu_is_absent_from_the_compiled_desktop_document() {
    let mut document = flamewm_ui_x11::decode_document(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/flamewm-desktop.rwr"
    )))
    .expect("decode compiled desktop document");
    assert!(
        document.visible("sticky-menu", false).is_err(),
        "the sticky menu must live in the popup window, not the desktop document"
    );
    for id in STICKY_ROW_IDS {
        assert!(
            document.visible(id, false).is_err(),
            "{id} must not be a desktop document node"
        );
    }
}

#[test]
fn sticky_menu_popup_document_has_the_root_and_rows() {
    let mut document = flamewm_ui_x11::decode_document(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/flamewm-desktop-menu.rwr"
    )))
    .expect("decode compiled menu popup");
    assert!(document.visible("sticky-menu", false).is_ok());
    for id in STICKY_ROW_IDS {
        assert!(document.visible(id, false).is_ok(), "popup has {id}");
    }
}

#[test]
fn sticky_menu_opens_at_anchor_and_clamps_inside_the_output() {
    let area = work_area();
    let inside = sticky_rect(Point::new(300, 200));
    assert_eq!((inside.x, inside.y), (300, 200), "opens at the pointer");
    let corner = sticky_rect(Point::new(1915, 1075));
    assert!(corner.x >= area.x && corner.right() <= area.right());
    assert!(corner.y >= area.y && corner.bottom() <= area.bottom());
    let outside = sticky_rect(Point::new(-40, -40));
    assert!(outside.x >= area.x && outside.y >= area.y);
}

#[test]
fn switching_popup_menu_kinds_hides_the_other_roots_only() {
    let mut doc = RecordingUiDoc::default();
    hide_other_popup_roots(&mut doc, "sticky-menu").expect("hide others");
    assert_eq!(doc.visible.get("desktop-menu"), Some(&false));
    assert_eq!(doc.visible.get("desktop-entry-menu"), Some(&false));
    assert!(
        !doc.visible.contains_key("sticky-menu"),
        "the kept root is shown by the caller, not hidden here"
    );
}

#[test]
fn outside_press_dismisses_the_sticky_menu_and_inside_press_keeps_it() {
    let rect = sticky_rect(Point::new(300, 200));
    let mut rects = vec![rect];
    let mut pending = None;
    let mut menu = Some(MenuState {
        kind: MenuKind::Sticky,
        anchor: Point::new(300, 200),
        output: OutputId::new("default"),
        selected_id: Some("note-1".into()),
    });

    let mut doc = RecordingUiDoc::default();
    close_menus_on_outside_press(
        &press(rect.x as f32 + 1.0, rect.y as f32 + 1.0),
        &mut doc,
        &mut rects,
        &mut menu,
        &mut pending,
        &mut None,
    )
    .expect("inside press");
    assert!(menu.is_some(), "a press inside the popup keeps the menu");
    assert_eq!(rects, vec![rect]);

    close_menus_on_outside_press(
        &press(1800.0, 1000.0),
        &mut doc,
        &mut rects,
        &mut menu,
        &mut pending,
        &mut None,
    )
    .expect("outside press");
    assert!(menu.is_none(), "a press outside dismisses the menu");
    assert_eq!(rects, Vec::<Rect>::new());
    assert!(!doc.visible.contains_key("sticky-menu"));
}
