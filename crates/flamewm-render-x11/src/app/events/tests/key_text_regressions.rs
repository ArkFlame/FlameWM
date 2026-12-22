use super::*;

fn payload(state: u32, symbol: u64, input_text: Option<&str>) -> String {
    let mut out = String::new();
    typed_key_payload(state, symbol, input_text, &mut out);
    out
}

#[test]
fn input_method_text_wins_over_keysym_for_legacy_and_composed_keys() {
    // Greek alpha (0x7e1) takes the input method's text when there is one.
    assert_eq!(printable_text(0x7e1, Some("α")), Some("α".to_string()));
    assert_eq!(payload(0, 0x7e1, Some("α")), "\u{1f}Keysym(0x7e1)\u{1f}α");
    // A composed character (dead acute then e) arrives as the method's text for the `e` press.
    assert_eq!(printable_text(0x65, Some("é")), Some("é".to_string()));
    // Without the method's text the keysym's own character is still typed.
    assert_eq!(printable_text(0x65, None), Some("e".to_string()));
    assert_eq!(printable_text(0xfe51, None), None);
}

#[test]
fn legacy_greek_and_cyrillic_keysyms_type_without_an_input_method() {
    // Greek_alpha (0x7e1, U+03B1) and Cyrillic_a (0x6c1, U+0430), with no input method text.
    assert_eq!(printable_text(0x7e1, None), Some("\u{3b1}".to_string()));
    assert_eq!(printable_text(0x6c1, None), Some("\u{430}".to_string()));
    // The name stays the hex keysym, as for every other non-Latin keysym (shortcut capture).
    assert_eq!(payload(0, 0x6c1, None), "\u{1f}Keysym(0x6c1)\u{1f}\u{430}");
    // Capitals and the Ukrainian letter come from the same table (Cyrillic_IE_ukrainian 0x6a4).
    assert_eq!(printable_text(0x6e1, None), Some("\u{410}".to_string()));
    assert_eq!(printable_text(0x7c1, None), Some("\u{391}".to_string()));
    assert_eq!(printable_text(0x6a4, None), Some("\u{454}".to_string()));
    // Empty slots and the ends of each range have no character.
    assert_eq!(printable_text(0x6a0, None), None);
    assert_eq!(printable_text(0x7e0, None), None);
    assert_eq!(printable_text(0x7fa, None), None);
    assert_eq!(printable_text(0x7a0, None), None);
    // Latin-1 keysyms still go through the Latin range, not the legacy tables.
    assert_eq!(printable_text(0xe9, None), Some("é".to_string()));
}

#[test]
fn control_text_from_the_input_method_is_not_typed_text() {
    assert_eq!(printable_text(XK_RETURN, Some("\r")), None);
    assert_eq!(payload(0, XK_RETURN, Some("\r")), "\u{1f}Return\u{1f}");
    assert_eq!(keyboard_text(XK_RETURN, Some("\r")), Some("\n".to_string()));
}

#[test]
fn keypad_enter_submits_like_return() {
    // The keypad Enter keysym reports "\r" from the input method, which is filtered as control text,
    // so it must map to "\n" explicitly for the polkit card and every keyboard.input field.
    assert_eq!(
        keyboard_text(XK_KP_ENTER, Some("\r")),
        Some("\n".to_string())
    );
    assert_eq!(keyboard_text(XK_KP_ENTER, None), Some("\n".to_string()));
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
    assert_eq!(payload(CONTROL_MASK, 'a' as u64, None), "Ctrl\u{1f}a\u{1f}");
    assert_eq!(
        payload(CONTROL_MASK | SHIFT_MASK, 'A' as u64, None),
        "Ctrl+Shift\u{1f}A\u{1f}"
    );
}

#[test]
fn plain_and_altgr_keys_carry_their_text() {
    assert_eq!(payload(0, 'q' as u64, None), "\u{1f}q\u{1f}q");
    assert_eq!(payload(MOD5_MASK, '@' as u64, None), "\u{1f}@\u{1f}@");
    assert_eq!(payload(MOD1_MASK, 'q' as u64, None), "Alt\u{1f}q\u{1f}q");
    assert_eq!(payload(MOD1_MASK, '.' as u64, None), "Alt\u{1f}.\u{1f}.");
    assert_eq!(
        payload(MOD1_MASK, XK_BACK_SPACE, None),
        "Alt\u{1f}BackSpace\u{1f}"
    );
}
