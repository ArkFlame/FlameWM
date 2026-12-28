use super::*;

#[test]
fn typing_replaces_a_selection_and_keeps_the_rest() {
    let mut field = TextField::default();
    field.set_selected("report.pdf".into(), rename_selection("report.pdf", false));
    field.insert("final");
    assert_eq!(field.text, "final.pdf");
    assert_eq!(field.caret, 5);
    assert!(!field.has_selection());
}

#[test]
fn select_all_then_type_replaces_everything() {
    let mut field = TextField::default();
    field.set("/home/u/docs".into());
    field.select_all();
    assert!(field.has_selection());
    field.insert("/tmp");
    assert_eq!(field.text, "/tmp");
    assert_eq!(field.display(), "/tmp|");
}

#[test]
fn backspace_and_delete_work_on_chars_not_bytes() {
    let mut field = TextField::default();
    field.set("aé日b".into());
    field.move_caret(2);
    field.backspace();
    assert_eq!(field.text, "a日b");
    assert_eq!(field.caret, 1);
    field.delete();
    assert_eq!(field.text, "ab");
    field.backspace();
    field.backspace();
    assert_eq!(field.text, "b");
    assert_eq!(field.caret, 0);
}

#[test]
fn caret_moves_clamp_and_display_marks_position() {
    let mut field = TextField::default();
    field.set("abc".into());
    field.move_caret(1);
    field.insert("X");
    assert_eq!(field.display(), "aX|bc");
    field.move_caret(usize::MAX);
    assert_eq!(field.caret, 4);
}

#[test]
fn rename_selection_picks_stem_for_files_only() {
    assert_eq!(rename_selection("archive.tar.gz", false), (0, 11));
    assert_eq!(rename_selection("notes", false), (0, 5));
    assert_eq!(rename_selection(".bashrc", false), (0, 7));
    assert_eq!(rename_selection("photos.2024", true), (0, 11));
    assert_eq!(rename_selection("é.txt", false), (0, 1));
}

#[test]
fn shift_extension_cut_and_words() {
    let mut f = TextField::default();
    f.set("hello big world".into());
    f.move_caret(5);
    f.extend_to(9);
    assert_eq!(f.selected_text().as_deref(), Some(" big"));
    f.extend_to(2);
    assert_eq!(f.selected_text().as_deref(), Some("llo"));
    assert_eq!(f.word_left(15), 10);
    assert_eq!(f.word_right(0), 5);
    assert_eq!(f.cut_selection().as_deref(), Some("llo"));
    assert_eq!(f.text, "he big world");
    let (a, b, c) = f.parts();
    assert_eq!(
        (a.as_str(), b.as_str(), c.as_str()),
        ("he|", "", " big world")
    );
}

#[test]
fn ctrl_backspace_and_ctrl_delete_remove_whole_words() {
    let mut f = TextField::default();
    f.set("hello big world".into());
    f.backspace_word();
    assert_eq!(f.text, "hello big ");
    assert_eq!(f.caret, 10);
    f.move_caret(6);
    f.delete_word();
    assert_eq!(f.text, "hello  ");
    assert_eq!(f.caret, 6);
}

#[test]
fn ctrl_word_edits_replace_a_selection_and_stop_at_the_ends() {
    let mut f = TextField::default();
    f.set("one two".into());
    f.set_selected("one two".into(), (0, 3));
    f.delete_word();
    assert_eq!(f.text, " two");
    assert_eq!(f.caret, 0);
    f.move_caret(0);
    f.backspace_word();
    assert_eq!(f.text, " two");
    f.move_caret(usize::MAX);
    f.delete_word();
    assert_eq!(f.text, " two");
    assert_eq!(f.caret, 4);
}

#[test]
fn bare_caret_selection_does_not_swallow_the_next_edit() {
    let mut f = TextField::default();
    f.set_selected("abc".into(), (2, 2));
    f.backspace();
    assert_eq!(f.text, "ac");
    assert_eq!(f.caret, 1);
    assert!(!f.has_selection());
}
