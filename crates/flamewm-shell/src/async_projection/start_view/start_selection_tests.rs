use flamewm_shell_core::selection::ListSelection;

#[test]
fn selection_clamps_to_visible_rows() {
    let mut state = ListSelection::default();
    state.step(1, 3);
    assert_eq!(state.highlighted(), Some(0));
    state.step(1, 3);
    state.step(1, 3);
    state.step(1, 3);
    assert_eq!(state.highlighted(), Some(2));
    state.step(-1, 0);
    assert_eq!(state.highlighted(), None, "empty list clears the highlight");
}
