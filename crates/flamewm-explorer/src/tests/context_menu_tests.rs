use super::*;

// The X11 runtime dispatches Press only for the primary button; buttons 2 and 3 arrive as Release.
fn secondary(action: &str, phase: UiActionPhase) -> UiActionEvent {
    UiActionEvent {
        action: action.into(),
        phase,
        inside: true,
        button: 3,
        modifiers: 0,
        x: 40.0,
        y: 60.0,
        text: None,
    }
}

fn app() -> (
    ExplorerApp,
    mpsc::Receiver<WorkerJob>,
    mpsc::Receiver<WorkerJob>,
    mpsc::Receiver<ChooserJob>,
) {
    let (tx, rx) = mpsc::channel();
    let (scan_tx, scan_rx) = mpsc::channel();
    let (chooser_tx, chooser_rx) = mpsc::channel();
    (
        ExplorerApp::new(PathBuf::from("/tmp"), tx, scan_tx, chooser_tx),
        rx,
        scan_rx,
        chooser_rx,
    )
}

#[test]
fn secondary_press_alone_does_not_open_a_menu() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    app.event(&secondary("explorer.address", UiActionPhase::Press));
    assert!(app.context.is_none());
    assert!(!app.context_field);
}

#[test]
fn secondary_release_on_the_path_field_opens_the_text_menu() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    app.event(&secondary("explorer.address", UiActionPhase::Release));
    assert!(app.context.is_some());
    assert!(app.context_field);
}

#[test]
fn secondary_release_on_blank_surface_opens_the_background_menu() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    app.event(&secondary("explorer.surface", UiActionPhase::Release));
    assert!(app.context.is_some());
    assert!(!app.context_on_entry);
}

#[test]
fn secondary_release_does_not_activate_the_target_it_lands_on() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    app.event(&secondary("explorer.tab.new", UiActionPhase::Release));
    assert_eq!(app.model.tabs.len(), 1);
}

#[test]
fn background_menu_clears_sidebar_target_and_properties_uses_current_directory() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    app.model.tab_mut().select_one(PathBuf::from("/tmp/old-selection"));
    app.context_place = Some(123);
    app.event(&secondary("explorer.surface", UiActionPhase::Release));
    assert_eq!(app.context_place, None);
    assert!(!app.context_on_entry);
    assert_eq!(app.properties_menu_target(), Some(PathBuf::from("/tmp")));
    assert!(app.menu_item_enabled("properties", None, false, false, false));
}

#[test]
fn entry_properties_uses_the_selected_entry() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    let path = PathBuf::from("/tmp/folder");
    app.model.tab_mut().select_one(path.clone());
    app.context_on_entry = true;
    assert_eq!(app.properties_menu_target(), Some(path));
    assert!(!app.menu_item_enabled("properties", None, false, false, false));
    assert!(!app.menu_item_enabled("properties", app.selected().as_deref(), true, false, false));
}

#[test]
fn keyboard_context_without_selection_opens_background_menu() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    app.key_inner(&UiKeyEvent {
        phase: UiKeyPhase::Press,
        modifiers: vec!["shift".into()],
        key: "f10".into(),
        text: None,
    });
    assert!(app.context.is_some());
    assert!(!app.context_on_entry);
    assert_eq!(app.properties_menu_target(), Some(PathBuf::from("/tmp")));
}
