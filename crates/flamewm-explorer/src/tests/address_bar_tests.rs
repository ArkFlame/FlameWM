use super::*;

fn press(action: &str) -> UiActionEvent {
    UiActionEvent {
        action: action.into(),
        phase: UiActionPhase::Press,
        inside: false,
        button: 1,
        modifiers: 0,
        x: 0.0,
        y: 0.0,
        text: None,
    }
}

fn key(name: &str) -> UiKeyEvent {
    UiKeyEvent {
        phase: UiKeyPhase::Press,
        modifiers: Vec::new(),
        key: name.into(),
        text: None,
    }
}

fn app_at(
    dir: &Path,
) -> (
    ExplorerApp,
    mpsc::Receiver<WorkerJob>,
    mpsc::Receiver<WorkerJob>,
    mpsc::Receiver<ChooserJob>,
) {
    let (tx, rx) = mpsc::channel();
    let (scan_tx, scan_rx) = mpsc::channel();
    let (chooser_tx, chooser_rx) = mpsc::channel();
    (
        ExplorerApp::new(dir.to_path_buf(), tx, scan_tx, chooser_tx),
        rx,
        scan_rx,
        chooser_rx,
    )
}

#[test]
fn crumb_separators_sit_between_segments_but_not_after_the_root() {
    let crumbs = vec![
        ("/".to_owned(), PathBuf::from("/")),
        ("home".to_owned(), PathBuf::from("/home")),
        ("x".to_owned(), PathBuf::from("/home/x")),
    ];
    let shown: Vec<bool> = (0..4)
        .map(|slot| super::app::projection::crumb_separator_shown(Some(&crumbs), slot))
        .collect();
    assert_eq!(shown, vec![false, false, true, false]);
    assert!(!super::app::projection::crumb_separator_shown(None, 2));
}

#[test]
fn clicking_the_empty_bar_enters_edit_with_the_whole_path_selected() {
    let dir = std::env::temp_dir();
    let (mut app, _rx, _scan_rx, _chooser_rx) = app_at(&dir);
    app.event(&UiActionEvent {
        phase: UiActionPhase::Release,
        inside: true,
        ..press("explorer.address")
    });
    assert!(matches!(app.edit, Some(EditMode::Path)));
    assert_eq!(app.field.text, dir.to_string_lossy());
    assert_eq!(
        app.field.selection,
        Some((0, dir.to_string_lossy().chars().count()))
    );
    assert!(app.field.has_selection());
}

#[test]
fn ctrl_l_and_f6_open_the_same_selected_path_edit() {
    for name in ["f6"] {
        let dir = std::env::temp_dir();
        let (mut app, _rx, _scan_rx, _chooser_rx) = app_at(&dir);
        app.key_inner(&key(name));
        assert!(app.field.has_selection(), "{name} must select the path");
    }
    let dir = std::env::temp_dir();
    let (mut app, _rx, _scan_rx, _chooser_rx) = app_at(&dir);
    app.key_inner(&UiKeyEvent {
        phase: UiKeyPhase::Press,
        modifiers: vec!["ctrl".into()],
        key: "l".into(),
        text: None,
    });
    assert!(app.field.has_selection());
}

#[test]
fn enter_on_a_missing_path_reports_an_error_and_keeps_the_folder() {
    let dir = std::env::temp_dir();
    let (mut app, _rx, _scan_rx, _chooser_rx) = app_at(&dir);
    app.commit_edit(EditMode::Path, "/definitely/not/here-flamewm");
    assert!(
        app.model.status.starts_with("No such folder"),
        "{}",
        app.model.status
    );
    assert!(app.pending_navigation.is_none());
}

#[test]
fn enter_on_a_file_opens_its_folder_and_selects_it() {
    let dir = std::env::temp_dir().join(format!("flamewm-address-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("note.txt");
    fs::write(&file, b"x").unwrap();
    let (mut app, _rx, _scan_rx, _chooser_rx) = app_at(&dir);
    app.commit_edit(EditMode::Path, &file.to_string_lossy());
    assert!(app.pending_navigation.is_some());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn escape_restores_the_breadcrumbs_without_navigating() {
    let dir = std::env::temp_dir();
    let (mut app, _rx, _scan_rx, _chooser_rx) = app_at(&dir);
    app.begin_path_edit();
    app.key_inner(&key("escape"));
    assert!(app.edit.is_none());
    assert_eq!(app.model.tab().path(), dir.as_path());
}
