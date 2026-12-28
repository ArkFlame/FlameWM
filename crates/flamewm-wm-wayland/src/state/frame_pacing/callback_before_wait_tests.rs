use super::{callback_before_wait_due, callback_before_wait_flag_from_env};

#[test]
fn only_the_exact_value_zero_disables_the_flag() {
    assert!(callback_before_wait_flag_from_env(Some("1")));
    assert!(callback_before_wait_flag_from_env(None));
    assert!(!callback_before_wait_flag_from_env(Some("0")));
    assert!(callback_before_wait_flag_from_env(Some("true")));
    assert!(callback_before_wait_flag_from_env(Some("")));
}

#[test]
fn disabled_flag_never_answers_early() {
    assert!(!callback_before_wait_due(false, true, false, true));
}

#[test]
fn answers_only_when_the_wait_would_block_and_a_callback_is_owed() {
    assert!(callback_before_wait_due(true, true, false, true));
    assert!(!callback_before_wait_due(true, false, false, true));
    assert!(!callback_before_wait_due(true, true, false, false));
}

#[test]
fn a_sequence_already_answered_is_not_answered_again() {
    assert!(!callback_before_wait_due(true, true, true, true));
}
