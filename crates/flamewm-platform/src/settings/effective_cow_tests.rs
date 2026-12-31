//! `effective_cow` must agree with `effective` and borrow exactly when no switch-group reset applies.

use std::borrow::Cow;

use super::{ProductSettings, default_settings};

#[test]
fn default_settings_borrow_because_no_reset_is_needed() {
    let settings = ProductSettings::default();
    assert!(matches!(settings.effective_cow(), Cow::Borrowed(_)));
    assert_eq!(*settings.effective_cow(), settings.effective());
}

#[test]
fn off_switch_over_a_non_default_member_resets_into_an_owned_copy() {
    let settings = ProductSettings {
        surface_custom: false,
        surface_opacity: 10,
        ..ProductSettings::default()
    };

    let effective = settings.effective_cow();
    assert!(matches!(effective, Cow::Owned(_)));
    assert_eq!(
        effective.surface_opacity,
        default_settings().surface_opacity
    );
    // The stored value is untouched; only the resolved copy takes the default.
    assert_eq!(settings.surface_opacity, 10);
    assert_eq!(*effective, settings.effective());
}

#[test]
fn on_switch_keeps_stored_members_and_stays_borrowed() {
    let settings = ProductSettings {
        surface_custom: true,
        surface_opacity: 10,
        ..ProductSettings::default()
    };

    let effective = settings.effective_cow();
    assert!(matches!(effective, Cow::Borrowed(_)));
    assert_eq!(effective.surface_opacity, 10);
    assert_eq!(*effective, settings.effective());
}

#[test]
fn owned_effective_is_idempotent_and_matches_the_borrowed_form() {
    let settings = ProductSettings {
        surface_opacity: 10,
        ..ProductSettings::default()
    };
    let once = settings.effective();
    assert_eq!(once.effective(), once);
    assert!(matches!(once.effective_cow(), Cow::Borrowed(_)));
}
