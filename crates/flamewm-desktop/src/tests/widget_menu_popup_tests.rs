use super::*;
use flamewm_ui_x11::test_support::RecordingUiDoc;

const POPUP_HTML: &str = include_str!("../../../../ui/desktop/menu-popup.html");

const ROWS: [(&str, &str); 5] = [
    ("widget-row-configure", "widget.menu.configure"),
    ("widget-row-edit", "widget.menu.edit"),
    ("widget-row-lock", "widget.menu.lock"),
    ("widget-row-gallery", "widget.menu.gallery"),
    ("widget-row-remove", "widget.menu.remove"),
];

fn work_area() -> Rect {
    Rect::new(0, 0, 1920, 1080)
}

fn press(x: f32, y: f32) -> RawPress {
    RawPress {
        x,
        y,
        button: 1,
        time_ms: 0,
    }
}

#[test]
fn widget_menu_is_authored_in_the_popup_and_absent_from_the_desktop() {
    let mut desktop = flamewm_ui_x11::decode_document(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/flamewm-desktop.rwr"
    )))
    .expect("decode compiled desktop document");
    let mut popup = flamewm_ui_x11::decode_document(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/flamewm-desktop-menu.rwr"
    )))
    .expect("decode compiled menu popup");
    assert!(desktop.visible("widget-menu", false).is_err());
    assert!(popup.visible("widget-menu", false).is_ok());
    for (id, _) in ROWS {
        assert!(
            desktop.visible(id, false).is_err(),
            "{id} is not a desktop node"
        );
        assert!(popup.visible(id, false).is_ok(), "popup has {id}");
    }
}

#[test]
fn every_widget_row_is_routed_to_its_action() {
    for (id, action) in ROWS {
        assert!(
            POPUP_HTML.contains(&format!("id=\"{id}\"")),
            "menu-popup.html authors {id}"
        );
        assert!(
            POPUP_HTML.contains(&format!("data-action=\"{action}\"")),
            "menu-popup.html authors {action}"
        );
    }
}

#[test]
fn widget_menu_stays_on_screen_when_opened_near_the_edge() {
    let area = work_area();
    let placed = clamp_menu_anchor(area, Rect::new(1915, 1075, 200, 180), (200, 180));
    assert!(placed.x >= area.x && placed.right() <= area.right());
    assert!(placed.y >= area.y && placed.bottom() <= area.bottom());
}

#[test]
fn switching_to_another_popup_menu_hides_the_widget_menu_root() {
    let mut doc = RecordingUiDoc::default();
    hide_other_popup_roots(&mut doc, "desktop-menu").expect("hide others");
    assert_eq!(doc.visible.get("widget-menu"), Some(&false));
}

#[test]
fn outside_press_dismisses_the_widget_menu() {
    let rect = Rect::new(300, 200, 200, 180);
    let mut rects = vec![rect];
    let mut pending = None;
    let mut menu = Some(MenuState {
        kind: MenuKind::Widget,
        anchor: Point::new(300, 200),
        output: OutputId::new("default"),
        selected_id: None,
    });
    let mut doc = RecordingUiDoc::default();
    close_menus_on_outside_press(
        &press(rect.x as f32 + 10.0, rect.y as f32 + 10.0),
        &mut doc,
        &mut rects,
        &mut menu,
        &mut pending,
        &mut None,
    )
    .expect("inside press");
    assert!(menu.is_some(), "a press inside the menu keeps it open");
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
}
