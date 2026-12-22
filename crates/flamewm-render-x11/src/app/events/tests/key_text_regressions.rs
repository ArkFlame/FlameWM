use super::*;

fn payload(state: u32, symbol: u64) -> String {
    let mut out = String::new();
    typed_key_payload(state, symbol, None, &mut out);
    out
}

#[test]
fn input_method_text_wins_over_keysym_for_legacy_and_composed_keys() {
    // Greek alpha (0x7e1) has no keysym-to-character path, so only the input method can type it.
    assert_eq!(printable_text(0x7e1, Some("α")), Some("α".to_string()));
    assert_eq!(
        payload_with_text(0, 0x7e1, Some("α")),
        "\u{1f}Keysym(0x7e1)\u{1f}α"
    );
    // A composed character (dead acute then e) arrives as the method's text for the `e` press.
    assert_eq!(printable_text(0x65, Some("é")), Some("é".to_string()));
    // Without the method's text the keysym's own character is still typed.
    assert_eq!(printable_text(0x65, None), Some("e".to_string()));
    assert_eq!(printable_text(0xfe51, None), None);
}

#[test]
fn control_text_from_the_input_method_is_not_typed_text() {
    assert_eq!(printable_text(XK_RETURN, Some("\r")), None);
    assert_eq!(payload_with_text(0, XK_RETURN, Some("\r")), "\u{1f}Return\u{1f}");
    assert_eq!(keyboard_text(XK_RETURN, Some("\r")), Some("\n".to_string()));
}

fn payload_with_text(state: u32, symbol: u64, input_text: Option<&str>) -> String {
    let mut out = String::new();
    typed_key_payload(state, symbol, input_text, &mut out);
    out
}

#[test]
fn plain_altgr_and_alt_keys_carry_text_while_ctrl_and_super_do_not() {
    assert!(inserts_text(0));
    assert!(inserts_text(SHIFT_MASK));
    assert!(inserts_text(LOCK_MASK));
    assert!(inserts_text(MOD5_MASK));
    assert!(inserts_text(MOD5_MASK | MOD1_MASK));
    assert!(inserts_text(MOD1_MASK));
    assert!(inserts_text(MOD1_MASK | SHIFT_MASK));
    assert!(!inserts_text(CONTROL_MASK));
    assert!(!inserts_text(CONTROL_MASK | MOD5_MASK));
    assert!(!inserts_text(MOD4_MASK));
}

#[test]
fn ctrl_a_is_key_a_with_ctrl_and_no_text() {
    assert_eq!(payload(CONTROL_MASK, 'a' as u64), "Ctrl\u{1f}a\u{1f}");
    assert_eq!(
        payload(CONTROL_MASK | SHIFT_MASK, 'A' as u64),
        "Ctrl+Shift\u{1f}A\u{1f}"
    );
}

#[test]
fn plain_and_altgr_keys_carry_their_text() {
    assert_eq!(payload(0, 'q' as u64), "\u{1f}q\u{1f}q");
    assert_eq!(payload(MOD5_MASK, '@' as u64), "\u{1f}@\u{1f}@");
    assert_eq!(payload(MOD1_MASK, 'q' as u64), "Alt\u{1f}q\u{1f}q");
    assert_eq!(payload(MOD1_MASK, '.' as u64), "Alt\u{1f}.\u{1f}.");
    assert_eq!(
        payload(MOD1_MASK, XK_BACK_SPACE),
        "Alt\u{1f}BackSpace\u{1f}"
    );
}
