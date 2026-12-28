use super::*;

fn key_press(key: &str, modifiers: &[&str]) -> UiKeyEvent {
    UiKeyEvent {
        phase: UiKeyPhase::Press,
        modifiers: modifiers.iter().map(|m| (*m).to_owned()).collect(),
        key: key.into(),
        text: None,
    }
}

fn test_app() -> ExplorerApp {
    let (tx, _rx) = mpsc::channel();
    let (scan_tx, _scan_rx) = mpsc::channel();
    let (chooser_tx, _chooser_rx) = mpsc::channel();
    ExplorerApp::new(PathBuf::from("/tmp"), tx, scan_tx, chooser_tx)
}

#[test]
fn ctrl_q_requests_window_close_and_keeps_every_tab() {
    let mut app = test_app();
    app.model.new_tab();
    app.key_inner(&key_press("q", &["ctrl"]));
    assert!(app.close_requested);
    assert_eq!(
        app.model.tabs.len(),
        2,
        "Ctrl+Q closes the window as one request, not tab by tab"
    );
}

#[test]
fn ctrl_q_waits_while_a_file_operation_runs() {
    let mut app = test_app();
    app.busy = true;
    app.key_inner(&key_press("q", &["ctrl"]));
    assert!(
        !app.close_requested,
        "a running transfer must not be cancelled by Ctrl+Q"
    );
    assert_eq!(
        app.model.status,
        "Ctrl+Q waits: a file operation is running"
    );
}

#[test]
fn ctrl_w_on_the_last_tab_keeps_its_busy_message() {
    let mut app = test_app();
    app.busy = true;
    app.key_inner(&key_press("w", &["ctrl"]));
    assert!(!app.close_requested);
    assert_eq!(
        app.model.status,
        "Ctrl+W waits: a file operation is running"
    );
}

#[test]
fn ctrl_n_on_a_remote_tab_stays_in_this_window() {
    // A remote folder cannot be the argument of a new local process, so nothing is spawned here.
    let mut app = test_app();
    let remote_home = remote::to_path(
        &flamewm_remote_fs::Url::parse("sftp://ubuntu@play.arkflame.com/home/ubuntu").unwrap(),
    );
    app.model.tab_mut().visit(remote_home);
    app.key_inner(&key_press("n", &["ctrl"]));
    assert_eq!(app.model.status, "New window opens local folders only");
    assert_eq!(app.model.tabs.len(), 1);
    assert!(!app.close_requested);
}

fn listed_app(names: &[&str]) -> ExplorerApp {
    let mut app = test_app();
    app.model.tab_mut().set_entries(
        names
            .iter()
            .map(|name| {
                Entry::new(
                    PathBuf::from(format!("/tmp/{name}")),
                    (*name).to_string(),
                    false,
                    false,
                    0,
                    None,
                )
            })
            .collect(),
    );
    app
}

#[test]
fn ctrl_s_prompts_for_a_pattern_and_enter_selects_the_matching_rows() {
    let mut app = listed_app(&["a.png", "b.txt", "c.png"]);
    app.key_inner(&key_press("s", &["ctrl"]));
    assert!(matches!(app.edit, Some(EditMode::Select)));
    // Typed characters reach the field through the edit path; this sets the same text directly.
    app.field.set("*.png".into());
    app.key_inner(&key_press("return", &[]));
    assert!(app.edit.is_none(), "Enter ends the prompt");
    assert_eq!(app.model.tab().selected_paths.len(), 2);
    assert_eq!(app.model.status, "Selected 2 matching \"*.png\"");
}

#[test]
fn escape_ends_the_pattern_prompt_without_selecting() {
    let mut app = listed_app(&["a.png"]);
    app.key_inner(&key_press("s", &["ctrl"]));
    app.field.set("*".into());
    app.key_inner(&key_press("escape", &[]));
    assert!(app.edit.is_none());
    assert!(app.model.tab().selected_paths.is_empty());
}

#[test]
fn an_empty_pattern_selects_nothing_and_says_what_to_type() {
    let mut app = listed_app(&["a.png"]);
    app.begin_edit(EditMode::Select, "   ".into(), None);
    app.key_inner(&key_press("return", &[]));
    assert!(app.model.tab().selected_paths.is_empty());
    assert_eq!(app.model.status, "Type a pattern to select, such as *.png");
}
