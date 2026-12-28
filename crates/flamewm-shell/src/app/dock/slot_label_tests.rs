use super::{dock_slot_label, set_slot_labels, TRASH_SLOT_ID};

#[test]
fn trash_is_named_trash_regardless_of_app_entry() {
    assert_eq!(dock_slot_label(Some("Files"), TRASH_SLOT_ID, true), "Trash");
    assert_eq!(dock_slot_label(None, TRASH_SLOT_ID, true), "Trash");
}

#[test]
fn app_name_wins_and_is_trimmed() {
    assert_eq!(dock_slot_label(Some("  Mail "), "mail", false), "Mail");
}

#[test]
fn missing_app_falls_back_to_humanised_desktop_id() {
    assert_eq!(
        dock_slot_label(None, "org.example.terminal", false),
        "Terminal"
    );
    assert_eq!(dock_slot_label(Some(""), "web", false), "Web");
}

#[test]
fn empty_name_and_id_fall_back_to_application() {
    assert_eq!(dock_slot_label(Some("  "), "", false), "Application");
    assert_eq!(dock_slot_label(None, "org.example.", false), "Application");
}

#[test]
fn duplicate_names_are_kept_verbatim_per_slot() {
    let labels = vec![
        dock_slot_label(Some("Notes"), "a.notes", false),
        dock_slot_label(Some("Notes"), "b.notes", false),
    ];
    assert_eq!(labels, ["Notes", "Notes"]);
}

#[test]
fn slot_labels_land_on_dock_slot_ids_in_order() {
    let labels = vec!["Terminal".to_owned(), "Trash".to_owned()];
    let mut writes = Vec::new();
    set_slot_labels(&labels, |id, label| {
        writes.push((id.to_owned(), label.to_owned()));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        writes,
        [
            ("dock-slot-1".to_owned(), "Terminal".to_owned()),
            ("dock-slot-2".to_owned(), "Trash".to_owned()),
        ]
    );
}
