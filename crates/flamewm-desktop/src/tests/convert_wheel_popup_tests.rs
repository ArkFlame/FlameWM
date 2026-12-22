use super::*;
use flamewm_ui_x11::test_support::RecordingUiDoc;

const POPUP_HTML: &str = include_str!("../../../../ui/desktop/menu-popup.html");

const WHEEL_SIZE: i32 = 328;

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

fn wheel_rect(anchor: Point) -> Rect {
    clamp_menu_anchor(
        work_area(),
        Rect::new(anchor.x, anchor.y, WHEEL_SIZE, WHEEL_SIZE),
        (WHEEL_SIZE, WHEEL_SIZE),
    )
}

fn wheel_ids() -> Vec<String> {
    let mut ids = vec![
        "desktop-convert-wheel".to_owned(),
        "convert-wheel-hub-text".to_owned(),
        "convert-wheel-highlight".to_owned(),
    ];
    ids.extend((0..8).map(|slot| format!("convert-slot-{slot}")));
    ids
}

#[test]
fn wheel_nodes_are_authored_in_the_popup_and_absent_from_the_desktop() {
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
    for id in wheel_ids() {
        assert!(
            desktop.visible(&id, false).is_err(),
            "{id} must not be a desktop document node"
        );
        assert!(popup.visible(&id, false).is_ok(), "popup has {id}");
    }
}

#[test]
fn every_wheel_slot_is_authored_with_a_routed_action() {
    for slot in 0..8 {
        let id = format!("convert-slot-{slot}");
        let routed = format!("convert.slot.{slot}");
        assert!(
            is_menu_action(&routed),
            "{routed} is routed by handle_menu_action"
        );
        let authored = format!("id=\"{id}\" class=\"convert-wheel-option");
        assert!(
            POPUP_HTML.contains(&authored),
            "menu-popup.html authors {id}"
        );
        assert!(
            POPUP_HTML.contains(&format!("data-action=\"{routed}\"")),
            "menu-popup.html authors {routed}"
        );
    }
}

#[test]
fn wheel_opens_at_the_pointer_and_clamps_inside_the_output() {
    let area = work_area();
    let inside = wheel_rect(Point::new(300, 200));
    assert_eq!(
        (inside.x, inside.y),
        (300, 200),
        "centred on the click, not moved"
    );
    assert_eq!((inside.width, inside.height), (WHEEL_SIZE, WHEEL_SIZE));
    let corner = wheel_rect(Point::new(1915, 1075));
    assert!(corner.x >= area.x && corner.right() <= area.right());
    assert!(corner.y >= area.y && corner.bottom() <= area.bottom());
    let outside = wheel_rect(Point::new(-40, -40));
    assert!(outside.x >= area.x && outside.y >= area.y);
}

#[test]
fn wheel_window_scales_with_its_document_and_stays_inside_the_output() {
    let area = work_area();
    for (percent, size) in [(100, 328), (125, 410), (150, 492), (200, 656)] {
        assert_eq!(scale_menu_px(WHEEL_SIZE, percent), size);
    }
    let corner = clamp_menu_anchor(area, Rect::new(1915, 1075, 656, 656), (656, 656));
    assert_eq!((corner.width, corner.height), (656, 656));
    assert!(corner.right() <= area.right() && corner.bottom() <= area.bottom());
}

#[test]
fn switching_to_another_popup_menu_hides_the_wheel_root() {
    let mut doc = RecordingUiDoc::default();
    hide_other_popup_roots(&mut doc, "sticky-menu").expect("hide others");
    assert_eq!(doc.visible.get("desktop-convert-wheel"), Some(&false));
}

#[test]
fn native_popup_shape_follows_each_visible_menu_when_switching_to_and_from_wheel() {
    let doc = flamewm_ui_x11::decode_document(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/flamewm-desktop-menu.rwr"
    )))
    .expect("decode compiled menu popup");
    let (mut runtime, ..) = doc.into_parts();
    for root in [
        "desktop-menu",
        "desktop-entry-menu",
        "desktop-convert-wheel",
        "widget-menu",
        "sticky-menu",
        "desktop-menu",
    ] {
        {
            let mut view = flamewm_ui_x11::UiDocumentView::from_runtime(&mut runtime, None);
            hide_other_popup_roots(&mut view, root).expect("select popup surface");
            view.visible(root, true).expect("show selected menu");
            if root == "desktop-convert-wheel" {
                view.corner_radius(root, 164.0).expect("round wheel");
            }
        }
        assert_eq!(
            runtime.surface_root_index(),
            runtime.node_by_id(root).unwrap()
        );
    }
}

#[test]
fn outside_press_dismisses_the_wheel_and_inside_press_keeps_it() {
    let rect = wheel_rect(Point::new(300, 200));
    let mut rects = vec![rect];
    let mut pending = None;
    let mut menu = Some(MenuState {
        kind: MenuKind::ConvertWheel,
        anchor: Point::new(300, 200),
        output: OutputId::new("default"),
        selected_id: Some("note.txt".into()),
    });
    let mut doc = RecordingUiDoc::default();
    // Inside the wheel's square: the press belongs to the wheel (hub, sectors) and keeps it open.
    close_menus_on_outside_press(
        &press(rect.x as f32 + 10.0, rect.y as f32 + 10.0),
        &mut doc,
        &mut rects,
        &mut menu,
        &mut pending,
        &mut None,
    )
    .expect("inside press");
    assert!(menu.is_some());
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
    assert!(!doc.visible.contains_key("desktop-convert-wheel"));
}
