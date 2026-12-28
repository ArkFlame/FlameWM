use super::*;
use flamewm_api::{DesktopAppId, OutputId, Rect, WindowRef, WorkspaceRef};

fn click_window(id: u64, app: &str, state: WindowState, focused: bool) -> WindowSnapshot {
    WindowSnapshot {
        reference: WindowRef::new(id, 1),
        title: String::new(),
        app_id: DesktopAppId::new(app),
        outer_geometry: Rect::new(0, 0, 10, 10),
        restore_geometry: Rect::new(0, 0, 10, 10),
        state,
        sticky: false,
        focused,
        workspace: WorkspaceRef::new(0, 1),
        output: OutputId::new("A"),
        state_generation: 1,
        unresponsive: false,
        skip_taskbar: false,
        attention: false,
    }
}

#[test]
fn dock_click_minimizes_the_focused_window_then_restores_it() {
    let focused = click_window(1, "app", WindowState::Normal, true);
    let windows = [focused.clone()];
    let request = click_request("app", &windows, Some(focused.reference));
    let expected = ControlRequest::MinimizeWindow(WindowRef::new(1, 1));
    assert_eq!(request, expected);
    // Second click: the window is minimised, so nothing held focus at press.
    let mut minimized = focused;
    minimized.state = WindowState::Minimized;
    minimized.focused = false;
    let request = click_request("app", &[minimized], None);
    let expected = ControlRequest::RestoreWindow(WindowRef::new(1, 1));
    assert_eq!(request, expected);
}

#[test]
fn dock_click_minimizes_the_press_time_window_of_a_multi_window_app() {
    // The press focused window 2; by release the shell reports window 1 focused.
    let windows = [
        click_window(1, "app", WindowState::Normal, true),
        click_window(2, "app", WindowState::Normal, false),
    ];
    let request = click_request("app", &windows, Some(WindowRef::new(2, 1)));
    let expected = ControlRequest::MinimizeWindow(WindowRef::new(2, 1));
    assert_eq!(request, expected);
}

#[test]
fn dock_click_without_press_focus_never_minimizes_a_focused_window() {
    // Focus that appeared between press and release is not a minimise request.
    let windows = [click_window(1, "app", WindowState::Normal, true)];
    let request = click_request("app", &windows, None);
    let expected = ControlRequest::ActivateWindow(WindowRef::new(1, 1));
    assert_eq!(request, expected);
}

#[test]
fn dock_click_restores_a_minimized_window_before_activating_a_visible_one() {
    let windows = [
        click_window(1, "app", WindowState::Normal, false),
        click_window(2, "app", WindowState::Minimized, false),
    ];
    let request = click_request("app", &windows, None);
    let expected = ControlRequest::RestoreWindow(WindowRef::new(2, 1));
    assert_eq!(request, expected);
}

#[test]
fn dock_click_activates_an_unfocused_visible_window() {
    let windows = [click_window(1, "app", WindowState::Normal, false)];
    let request = click_request("app", &windows, None);
    let expected = ControlRequest::ActivateWindow(WindowRef::new(1, 1));
    assert_eq!(request, expected);
}

#[test]
fn dock_click_launches_when_no_window_matches() {
    let windows = [click_window(1, "other", WindowState::Normal, true)];
    let request = click_request("app", &windows, Some(WindowRef::new(1, 1)));
    let expected = ControlRequest::LaunchApplication {
        app: DesktopAppId::new("app"),
        options: ApplicationLaunchOptions::default(),
    };
    assert_eq!(request, expected);
}

#[test]
fn dock_click_matches_desktop_id_aliases_and_launches_hidden_windows() {
    let windows = [click_window(
        1,
        "Firefox.desktop",
        WindowState::Normal,
        false,
    )];
    assert_eq!(
        click_request("firefox", &windows, None),
        ControlRequest::ActivateWindow(WindowRef::new(1, 1))
    );
    let hidden = click_window(2, "app", WindowState::Hidden, false);
    assert_eq!(
        click_request("app", &[hidden], None),
        ControlRequest::LaunchApplication {
            app: DesktopAppId::new("app"),
            options: ApplicationLaunchOptions::default(),
        }
    );
}

#[test]
fn dock_click_never_merges_ambiguous_reverse_dns_aliases() {
    let windows = [
        click_window(1, "org.a.foo.desktop", WindowState::Normal, false),
        click_window(2, "org.b.foo.desktop", WindowState::Normal, false),
    ];
    assert_eq!(
        click_request("foo", &windows, None),
        ControlRequest::LaunchApplication {
            app: DesktopAppId::new("foo"),
            options: ApplicationLaunchOptions::default(),
        }
    );
}

#[test]
fn dock_defaults_are_32_px_without_auto_hide_and_rounded() {
    let defaults = dock_settings(None);
    assert_eq!(defaults.icon_size, 32.0);
    assert!(!defaults.auto_hide);
    assert!(!defaults.squared_corners);
    let mut snapshot = SettingsSnapshot::new(1);
    snapshot.values.insert(
        "dock.cornerStyle".into(),
        SettingValue::Text("squared".into()),
    );
    let squared = dock_settings(Some(&snapshot));
    assert!(squared.squared_corners);
    assert!(!squared.auto_hide, "a missing dock.autoHide is off");
    assert_eq!(squared.icon_size, 32.0);
}

fn with_dock(pairs: &[(&str, SettingValue)]) -> SettingsSnapshot {
    let mut snapshot = SettingsSnapshot::new(1);
    for (key, value) in pairs {
        snapshot.values.insert((*key).into(), value.clone());
    }
    snapshot
}

#[test]
fn reserve_space_defaults_off_and_reads_the_switch() {
    assert!(!dock_settings(None).reserve_space);
    assert!(!dock_settings(Some(&with_dock(&[]))).reserve_space);
    let on = with_dock(&[("dock.reserveSpace", SettingValue::Boolean(true))]);
    assert!(dock_settings(Some(&on)).reserve_space);
}

#[test]
fn only_unhidden_reserved_dock_reserves_its_bar_thickness() {
    // 32 px icon + 2*(6+3) padding/gap + 8 px margin at 1x = 58 px.
    assert_eq!(reserve_thickness(true, false, 50.0, 1.0), 58);
    assert_eq!(reserve_thickness(true, false, 50.0, 2.0), 116);
    assert_eq!(reserve_thickness(false, false, 50.0, 1.0), 0, "default off");
    assert_eq!(
        reserve_thickness(true, true, 50.0, 1.0),
        0,
        "auto-hide reserves nothing"
    );
    assert_eq!(reserve_thickness(false, true, 50.0, 1.0), 0);
}

#[test]
fn squared_style_is_radius_zero_and_rounded_is_half_the_bar() {
    assert_eq!(dock_corner_radius(62.0, 1.0, true), 0);
    assert_eq!(dock_corner_radius(62.0, 2.0, true), 0);
    assert_eq!(dock_corner_radius(62.0, 1.0, false), 31);
    assert_eq!(dock_corner_radius(62.0, 2.0, false), 62);
    assert_eq!(
        dock_bar_radius(62.0, 62.0, true),
        0.0,
        "CSS radius follows the style"
    );
    assert_eq!(dock_bar_radius(62.0, 40.0, false), 20.0);
}

#[test]
fn trash_slot_is_last_after_a_separator_and_follows_the_setting() {
    let mut settings = DockSettings {
        enabled: true,
        edge: Edge::Bottom,
        icon_size: 44.0,
        pinned: vec!["term".to_owned()],
        show_running: false,
        show_trash: true,
        hover_scale: false,
        auto_hide_covered: false,
        launch_bounce: false,
        auto_hide: false,
        squared_corners: false,
        reserve_space: false,
    };
    let layout = layout_for(&settings, &[], MAX_SLOTS);
    let ids: Vec<&str> = layout.entries.iter().map(|e| e.app_id.as_str()).collect();
    assert_eq!(ids, ["term", TRASH_SLOT_ID]);
    assert_eq!(layout.separator_after, None);
    assert_eq!(layout.trash_separator_after, Some(0));
    assert!(!layout.entries[1].pinned && !layout.entries[1].running);
    settings.show_trash = false;
    assert_eq!(layout_for(&settings, &[], MAX_SLOTS).entries.len(), 1);
}

fn dock_settings_with_pins(pinned: Vec<String>, show_trash: bool) -> DockSettings {
    DockSettings {
        enabled: true,
        edge: Edge::Bottom,
        icon_size: 44.0,
        pinned,
        show_running: false,
        show_trash,
        hover_scale: false,
        auto_hide_covered: false,
        launch_bounce: false,
        auto_hide: false,
        squared_corners: false,
        reserve_space: false,
    }
}

#[test]
fn full_dock_keeps_trash_as_the_last_slot() {
    // 23 pins (the UI limit) plus Trash fill all 24 slots.
    let pins: Vec<String> = (0..MAX_VISIBLE_PINS).map(|i| format!("app{i}")).collect();
    let layout = layout_for(&dock_settings_with_pins(pins, true), &[], MAX_SLOTS);
    assert_eq!(layout.entries.len(), MAX_SLOTS);
    assert_eq!(layout.entries.last().unwrap().app_id, TRASH_SLOT_ID);
    assert_eq!(layout.trash_separator_after, Some(MAX_SLOTS - 2));
}

#[test]
fn cut_pins_are_kept_as_hidden_pins() {
    // Capacity 10 with Trash leaves 9 room: 8 pins, the `+N` cell, then Trash.
    let pins: Vec<String> = (0..30).map(|i| format!("app{i}")).collect();
    let layout = layout_for(&dock_settings_with_pins(pins.clone(), true), &[], 10);
    assert_eq!(layout.entries.len(), 10);
    assert_eq!(layout.hidden_pins, pins[8..]);
    assert_eq!(layout.overflow, 22);
}

#[test]
fn overflowing_entries_end_in_a_count_cell_before_trash() {
    // 30 pins in a 24-slot dock with Trash: 22 pins, the `+N` cell, Trash. The cell counts the
    // 8 entries it replaces. (The loader keeps every stored pin up to `DOCK_PINNED_MAX`; this
    // checks the layout alone.)
    let stored: Vec<String> = (0..30).map(|i| format!("app{i}")).collect();
    let layout = layout_for(&dock_settings_with_pins(stored, true), &[], MAX_SLOTS);
    assert_eq!(layout.entries.len(), MAX_SLOTS);
    assert_eq!(layout.entries[MAX_SLOTS - 2].app_id, OVERFLOW_SLOT_ID);
    assert_eq!(
        layout.entries[MAX_SLOTS - 3].app_id,
        format!("app{}", MAX_SLOTS - 3)
    );
    assert_eq!(layout.entries.last().unwrap().app_id, TRASH_SLOT_ID);
    assert_eq!(layout.overflow, 30 - (MAX_SLOTS - 2));
    assert_eq!(layout.trash_separator_after, Some(MAX_SLOTS - 2));
    // Exactly the slots available, with Trash: no cell.
    let fits: Vec<String> = (0..MAX_SLOTS - 1).map(|i| format!("app{i}")).collect();
    let layout = layout_for(&dock_settings_with_pins(fits, true), &[], MAX_SLOTS);
    assert_eq!(layout.overflow, 0);
    assert!(layout.entries.iter().all(|e| e.app_id != OVERFLOW_SLOT_ID));
}

#[test]
fn removing_a_visible_pin_keeps_the_pins_hidden_behind_the_count_cell() {
    // 30 stored pins in a 24-slot dock with Trash: 22 show, 8 wait behind the `+N` cell. The
    // menu and drag writes start from the stored list, so the hidden pins must survive.
    let stored: Vec<String> = (0..30).map(|i| format!("app{i}")).collect();
    let snapshot = with_dock(&[("dock.pinned", SettingValue::Text(stored.join(",")))]);
    let mut settings = dock_settings(Some(&snapshot));
    settings.show_trash = true;
    assert_eq!(settings.pinned, stored);
    assert_eq!(layout_for(&settings, &[], MAX_SLOTS).overflow, 8);
    let mut ids = settings.pinned;
    assert!(flamewm_shell_core::dock::unpin_app(&mut ids, "app3"));
    assert_eq!(ids.len(), 29);
    let after = layout_for(
        &DockSettings {
            pinned: ids.clone(),
            ..settings
        },
        &[],
        MAX_SLOTS,
    );
    // 29 pins: 22 visible and the `+7` cell, and the last stored pin is still kept.
    assert_eq!(after.overflow, 7);
    assert_eq!(after.entries[MAX_SLOTS - 2].app_id, OVERFLOW_SLOT_ID);
    assert_eq!(ids.last().map(String::as_str), Some("app29"));
}

#[test]
fn layout_respects_a_smaller_capacity_and_drops_no_trash() {
    let pins = vec!["a".to_owned(), "b".to_owned(), "c".to_owned()];
    let layout = layout_for(&dock_settings_with_pins(pins.clone(), true), &[], 2);
    // One slot is left beside Trash, and it becomes the `+3` cell for the three pins.
    let ids: Vec<&str> = layout.entries.iter().map(|e| e.app_id.as_str()).collect();
    assert_eq!(ids, [OVERFLOW_SLOT_ID, TRASH_SLOT_ID]);
    assert_eq!(layout.overflow, 3);
    assert_eq!(layout.trash_separator_after, Some(0));
    // Zero capacity fits nothing, so Trash is not forced in either.
    let none = layout_for(&dock_settings_with_pins(pins, true), &[], 0);
    assert_eq!(none.entries.len(), 0);
}

#[test]
fn slot_capacity_fits_the_output_on_its_edge() {
    // 1920 px wide at 96 px icons: (1920 - 2*8 - 2*6) / (96 + 6) = 1892 / 102 = 18.5 -> 18.
    let bottom = slot_capacity((0, 0, 1920, 1080), Edge::Bottom, 1.0, 96.0, 0.0);
    assert_eq!(bottom, 18);
    let frame = dock_frame(&vec![true; bottom], None, None, 96.0, Edge::Bottom);
    assert!(frame.width <= 1920.0 - 2.0 * DOCK_MARGIN);
    // Vertical docks fit against the output height instead.
    assert_eq!(
        slot_capacity((0, 0, 1920, 1080), Edge::Left, 1.0, 96.0, 0.0),
        10
    );
    // A status strip takes room from the same length.
    assert!(slot_capacity((0, 0, 1920, 1080), Edge::Bottom, 1.0, 96.0, 400.0) < bottom);
    // Scale maps device px to CSS px: 2x scale halves the CSS length.
    assert_eq!(
        slot_capacity((0, 0, 1920, 1080), Edge::Bottom, 2.0, 96.0, 0.0),
        9
    );
    assert_eq!(
        slot_capacity((0, 0, 100, 100), Edge::Bottom, 1.0, 96.0, 0.0),
        0
    );
    assert_eq!(
        slot_capacity((0, 0, 100_000, 100), Edge::Bottom, 1.0, 24.0, 0.0),
        MAX_SLOTS
    );
}

#[test]
fn dock_bar_fits_its_output_after_capacity_fit() {
    // 24 slots at 96 px would be 2460 CSS px on a 1920 px output: the capacity cut keeps the
    // bar on screen, so the frame placed from it lies inside the output.
    let output = (0, 0, 1920, 1080);
    let count = slot_capacity(output, Edge::Bottom, 1.0, 96.0, 0.0);
    let frame = dock_frame(&vec![true; count], None, None, 96.0, Edge::Bottom);
    let (x, _, w, _) = place(&frame, output, 1.0, 0);
    assert!(
        x >= 0 && x + w as i32 <= 1920,
        "bar {x}..{} leaves the output",
        x + w as i32
    );
}

#[test]
fn place_pulls_an_oversized_bar_back_onto_its_output() {
    // Backstop only: a bar wider than the output cannot fit, but its start stays on screen.
    let frame = dock_frame(&[true; MAX_SLOTS], None, None, 96.0, Edge::Bottom);
    let (x, _, _, _) = place(&frame, (0, 0, 1920, 1080), 1.0, 0);
    assert_eq!(x, 0);
}

#[test]
fn window_is_exactly_the_bar_and_labels_sit_outside_it() {
    let frame = dock_frame(&[true, false], None, None, 44.0, Edge::Bottom);
    // slot = 44 + 2*3 = 50, main = 2*50 + 2*6 = 112, cross = 50 + 12 = 62.
    assert_eq!(frame.width, 112.0);
    assert_eq!(frame.height, 62.0);
    assert_eq!(frame.bar.y, 0.0);
    // Bottom label sits above the bar, outside the window, and clears the bar by the gap.
    let label = frame.labels[0];
    assert_eq!(label.y + label.h + LABEL_GAP, frame.bar.y);
    assert!(label.y < 0.0);
    let top = dock_frame(&[true], None, None, 44.0, Edge::Top);
    assert_eq!(top.labels[0].y, top.bar.y + top.bar.h + LABEL_GAP);
    assert_eq!(frame.slots[1].x, PAD + 50.0);
    assert!(frame.pills[0].primary.is_some() && frame.pills[1].primary.is_none());
}

#[test]
fn vertical_bar_runs_down_the_edge_without_labels() {
    let frame = dock_frame(&[false, false, false], None, None, 44.0, Edge::Left);
    assert_eq!(frame.width, 62.0);
    assert_eq!(frame.height, 3.0 * 50.0 + 12.0);
    assert_eq!(frame.slots[2].y, PAD + 100.0);
    assert!(frame.labels.iter().all(|l| l.w == 0.0));
}

#[test]
fn dock_css_takes_no_hardcoded_colour() {
    const CSS: &str = include_str!("../../../../ui/shell/flamewm.css");
    let selector = ".dock-bar {";
    let start = CSS
        .find(selector)
        .unwrap_or_else(|| panic!("{selector} rule"));
    let rule = &CSS[start..start + CSS[start..].find('}').expect("rule end")];
    assert!(
        !rule.contains('#'),
        "{selector} must not hardcode colour: {rule}"
    );
    assert!(
        !rule.contains("var(--dock-"),
        "{selector} must use shared tokens: {rule}"
    );
}

#[test]
fn dock_uses_the_outline_without_an_inner_highlight() {
    let template = include_str!("../../../../ui/shell/dock.html");
    let label = include_str!("../../../../ui/shell/dock-label.html");
    assert!(!template.contains("dock-highlight"));
    assert!(label.contains("text-shadow:"));
}

#[test]
#[allow(clippy::assert_is_empty)]
fn separator_sits_on_group_boundary_only() {
    let split = dock_frame(&[true, true, false], Some(1), None, 44.0, Edge::Bottom);
    let sep = split.separators.first().copied().expect("separator");
    assert!((sep.x - (PAD + 2.0 * 50.0 - 0.5)).abs() < 1e-3);
    assert!(dock_frame(&[true], None, None, 44.0, Edge::Bottom)
        .separators
        .is_empty());
    assert!(dock_frame(&[true], Some(0), None, 44.0, Edge::Bottom)
        .separators
        .is_empty());
}

#[test]
fn group_and_trash_separators_are_both_drawn() {
    // Same steps as `layout_for`: merge the pinned and running groups, then append Trash.
    let mut layout =
        flamewm_shell_core::dock::merge_dock(&["term".to_owned()], &["mail".to_owned()], true);
    layout.trash_separator_after = layout.entries.len().checked_sub(1);
    layout.entries.push(DockEntry {
        app_id: TRASH_SLOT_ID.to_owned(),
        pinned: false,
        running: false,
    });
    let ids: Vec<&str> = layout.entries.iter().map(|e| e.app_id.as_str()).collect();
    assert_eq!(ids, ["term", "mail", TRASH_SLOT_ID]);
    assert_eq!(layout.separator_after, Some(0));
    assert_eq!(layout.trash_separator_after, Some(1));
    let running: Vec<bool> = layout.entries.iter().map(|e| e.running).collect();
    let frame = dock_frame(
        &running,
        layout.separator_after,
        layout.trash_separator_after,
        44.0,
        Edge::Bottom,
    );
    assert_eq!(frame.separators.len(), 2);
    // Group boundary after slot 0, trash boundary after slot 1.
    assert!((frame.separators[0].x - (PAD + 50.0 - 0.5)).abs() < 1e-3);
    assert!((frame.separators[1].x - (PAD + 2.0 * 50.0 - 0.5)).abs() < 1e-3);
}

#[test]
fn slot_count_is_capped() {
    let running = vec![false; MAX_SLOTS + 5];
    assert_eq!(
        dock_frame(&running, None, None, 44.0, Edge::Bottom)
            .slots
            .len(),
        MAX_SLOTS
    );
}

#[test]
fn placement_floats_margin_from_its_edge() {
    let frame = dock_frame(&[true], None, None, 44.0, Edge::Bottom);
    let (x, y, w, h) = place(&frame, (0, 0, 1000, 800), 1.0, 44);
    assert_eq!((w, h), (62, 62));
    assert_eq!(x, (1000 - 62) / 2);
    assert_eq!(y, 800 - h as i32 - 44 - DOCK_MARGIN as i32);
    let vertical = dock_frame(&[true], None, None, 44.0, Edge::Right);
    let (vx, _, _, _) = place(&vertical, (0, 0, 1000, 800), 1.0, 0);
    assert_eq!(vx, 1000 - 62 - DOCK_MARGIN as i32);
    let top = dock_frame(&[true], None, None, 44.0, Edge::Top);
    assert_eq!(place(&top, (0, 0, 1000, 800), 1.0, 0).1, DOCK_MARGIN as i32);
    let left = dock_frame(&[true], None, None, 44.0, Edge::Left);
    assert_eq!(place(&left, (0, 0, 1000, 800), 2.0, 0).0, 16);
}

#[test]
fn slide_moves_the_dock_fully_past_its_edge() {
    let output = (0, 0, 1000, 800);
    let placed = (100, 700, 500, 90);
    let extent = slide_extent(placed, Edge::Bottom, output);
    assert_eq!(extent, 100);
    // Fully hidden: the top edge sits exactly on the screen bottom (800).
    assert_eq!(slide_rect(placed, Edge::Bottom, extent).1, 800);
    assert_eq!(slide_rect(placed, Edge::Bottom, 0), placed);
    // Above a taskbar inset the hidden point is still the screen edge, not the bar edge.
    let inset = (100, 656, 500, 90);
    assert_eq!(slide_extent(inset, Edge::Bottom, output), 144);
    assert_eq!(slide_rect(inset, Edge::Bottom, 144).1, 800);
    let right = (900, 300, 62, 200);
    let right_extent = slide_extent(right, Edge::Right, output);
    assert_eq!(right_extent, 100);
    assert_eq!(slide_rect(right, Edge::Right, right_extent).0, 1000);
    let top = (100, 8, 500, 90);
    assert_eq!(
        slide_rect(top, Edge::Top, slide_extent(top, Edge::Top, output)).1,
        -90
    );
    assert_eq!(slide_rect(right, Edge::Left, 10).0, 890);
}

#[test]
fn reveal_strip_hugs_the_edge_across_the_shown_extent() {
    let output = (0, 0, 1000, 800);
    assert_eq!(
        reveal_rect((100, 702, 500, 90), output, Edge::Bottom, 1.0),
        (100, 702, 500, 98)
    );
    assert_eq!(
        reveal_rect((0, 300, 62, 200), output, Edge::Left, 2.0),
        (0, 300, 62, 200)
    );
    assert_eq!(
        reveal_rect((938, 300, 62, 200), output, Edge::Right, 1.0),
        (938, 300, 62, 200)
    );
    assert_eq!(
        reveal_rect((100, 8, 500, 90), output, Edge::Top, 1.0),
        (100, 0, 500, 98)
    );
    // A shared taskbar is outside the reveal target.
    assert_eq!(
        reveal_rect((100, 652, 500, 90), output, Edge::Bottom, 1.0),
        (100, 652, 500, 98)
    );
}
