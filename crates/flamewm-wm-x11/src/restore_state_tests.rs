use super::RESTORE_REMOVED_STATES;

#[test]
fn restore_unminimizes_without_clearing_maximize() {
    assert_eq!(RESTORE_REMOVED_STATES, ["_NET_WM_STATE_HIDDEN"]);
    assert!(!RESTORE_REMOVED_STATES.contains(&"_NET_WM_STATE_MAXIMIZED_VERT"));
    assert!(!RESTORE_REMOVED_STATES.contains(&"_NET_WM_STATE_MAXIMIZED_HORZ"));
}
