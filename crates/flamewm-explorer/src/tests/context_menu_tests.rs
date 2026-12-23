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
fn secondary_release_on_a_menu_row_does_not_activate_it() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    app.event(&secondary(
        "explorer.menu.properties",
        UiActionPhase::Release,
    ));
    assert!(app.dialog.is_none());
    assert!(app.context.is_none());
}

#[test]
fn background_menu_clears_sidebar_target_and_properties_uses_current_directory() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    app.model
        .tab_mut()
        .select_one(PathBuf::from("/tmp/old-selection"));
    app.context_place = Some(123);
    app.context_field = true;
    app.menu_overflow = true;
    app.event(&secondary("explorer.surface", UiActionPhase::Release));
    assert_eq!(app.context_place, None);
    assert!(!app.context_on_entry);
    assert!(!app.context_field);
    assert!(!app.menu_overflow);
    assert_eq!(app.properties_menu_target(), Some(PathBuf::from("/tmp")));
    assert!(app.menu_item_enabled("properties", None, false, false, false));
    assert!(!app.menu_item_enabled("open", None, false, false, false));
}

#[test]
fn background_properties_allows_multiple_selected_rows() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    app.model
        .tab_mut()
        .select_one(PathBuf::from("/tmp/old-selection"));
    app.model
        .tab_mut()
        .selected_paths
        .insert(PathBuf::from("/tmp/other-selection"));
    app.event(&secondary("explorer.surface", UiActionPhase::Release));
    app.action_menu("properties");
    let Some(Dialog::Properties { props, .. }) = app.dialog.as_ref() else {
        panic!("background Properties must ignore the multi-selection guard");
    };
    assert_eq!(props.path, PathBuf::from("/tmp"));
}

#[test]
fn overflow_menu_does_not_offer_properties() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    app.menu_overflow = true;
    assert!(!app.menu_item_enabled("properties", None, false, false, false));
}

#[test]
fn entry_properties_uses_the_selected_entry() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    let path = PathBuf::from("/tmp");
    app.model.tab_mut().select_one(path.clone());
    app.context_on_entry = true;
    assert_eq!(app.properties_menu_target(), Some(path.clone()));
    assert!(app.menu_item_enabled("properties", Some(&path), false, false, false));
    assert!(!app.menu_item_enabled("properties", Some(&path), true, false, false));
    app.action_menu("properties");
    let Some(Dialog::Properties { props, .. }) = app.dialog.as_ref() else {
        panic!("item Properties must open the dialog");
    };
    assert_eq!(props.path, path);
}

#[test]
fn keyboard_context_without_selection_opens_background_menu() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    app.context_place = Some(0);
    app.context_field = true;
    app.menu_overflow = true;
    app.key_inner(&key("F10", &["shift"]));
    assert!(app.context.is_some());
    assert!(!app.context_on_entry);
    assert!(app.context_place.is_none());
    assert!(!app.context_field);
    assert!(!app.menu_overflow);
    assert_eq!(app.properties_menu_target(), Some(PathBuf::from("/tmp")));
}

#[test]
fn keyboard_context_with_visible_selection_opens_item_menu() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    let path = PathBuf::from("/tmp/keyboard-item");
    app.model.tab_mut().set_entries(vec![Entry::new(
        path.clone(),
        "keyboard-item".into(),
        false,
        false,
        0,
        None,
    )]);
    app.model.tab_mut().select_one(path);
    app.key_inner(&key("F10", &["shift"]));
    assert!(app.context.is_some());
    assert!(app.context_on_entry);
    assert!(app.context_place.is_none());
}

#[test]
fn properties_dialog_pages_show_labelled_metadata_and_octal_mode() {
    let (mut app, _rx, _scan_rx, _chooser_rx) = app();
    app.open_properties(PathBuf::from("/tmp"));
    let Some(Dialog::Properties { props, .. }) = app.dialog.as_ref() else {
        panic!("Properties dialog must open");
    };
    let (title, lines, buttons) = ExplorerApp::dialog_model(app.dialog.as_ref().unwrap());
    assert_eq!(title, "Properties");
    assert!(lines.iter().any(|line| line == "Type: Folder"));
    assert!(lines.iter().all(|line| !line.starts_with("Permissions:")));
    assert_eq!(buttons, [None, None, None, Some("Close")]);
    let expected = format!(
        "Permissions: {} ({:04o})",
        properties::mode_string(props.mode),
        props.mode
    );
    app.event(&action_release("explorer.properties.permissions"));
    let (_, lines, buttons) = ExplorerApp::dialog_model(app.dialog.as_ref().unwrap());
    assert!(lines.contains(&expected));
    assert_eq!(buttons[0], Some("Edit Permissions"));
    app.event(&action_release("explorer.properties.details"));
    let (_, lines, _) = ExplorerApp::dialog_model(app.dialog.as_ref().unwrap());
    assert!(lines.iter().any(|line| line.starts_with("Filesystem:")));
    app.key_inner(&key("tab", &["ctrl"]));
    let Some(Dialog::Properties { page, .. }) = app.dialog.as_ref() else {
        panic!("Properties dialog must stay open");
    };
    assert_eq!(*page, properties::PropertiesPage::General);
}

fn action_release(action: &str) -> UiActionEvent {
    UiActionEvent {
        action: action.into(),
        phase: UiActionPhase::Release,
        inside: true,
        button: 1,
        modifiers: 0,
        x: 40.0,
        y: 60.0,
        text: None,
    }
}

fn key(name: &str, modifiers: &[&str]) -> UiKeyEvent {
    UiKeyEvent {
        phase: UiKeyPhase::Press,
        modifiers: modifiers.iter().map(|m| (*m).into()).collect(),
        key: name.into(),
        text: None,
    }
}
