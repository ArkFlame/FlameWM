use super::*;

fn facts(title: &str, app_id: &str) -> ToplevelFacts {
    ToplevelFacts {
        title: title.to_owned(),
        app_id: app_id.to_owned(),
    }
}

#[test]
fn unlocked_facts_pass_through_unchanged() {
    assert_eq!(
        foreign_facts_visible(false, &facts("Firefox", "firefox")).into_owned(),
        facts("Firefox", "firefox")
    );
}

#[test]
fn locked_facts_are_blanked() {
    assert_eq!(
        foreign_facts_visible(true, &facts("Firefox", "firefox")).into_owned(),
        ToplevelFacts::default()
    );
}

#[test]
fn lock_then_unlock_produces_blank_then_real_delta() {
    let real = facts("term", "foot");
    let mut sent = foreign_facts_visible(false, &real).into_owned();
    let locked_shown = foreign_facts_visible(true, &real);
    assert!(!diff_toplevel_facts(&sent, &locked_shown).is_empty());
    sent = locked_shown.into_owned();
    let unlocked_shown = foreign_facts_visible(false, &real);
    let delta = diff_toplevel_facts(&sent, &unlocked_shown);
    assert!(delta.title && delta.app_id);
}
