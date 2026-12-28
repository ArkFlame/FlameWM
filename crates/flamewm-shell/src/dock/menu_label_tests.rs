use super::*;

#[test]
fn menu_labels_are_distinct_and_non_empty() {
    let labels = [
        menu_label(DockMenuAction::KeepInDock),
        menu_label(DockMenuAction::RemoveFromDock),
        menu_label(DockMenuAction::Open),
        menu_label(DockMenuAction::CloseWindows),
    ];
    for (i, label) in labels.iter().enumerate() {
        assert_ne!(label.len(), 0);
        assert!(!labels[..i].contains(label), "duplicate label {label}");
    }
}

#[test]
fn pill_corner_radius_is_half_bar_in_device_px() {
    assert_eq!(pill_corner_radius(62.0, 1.0), 31);
    assert_eq!(pill_corner_radius(62.0, 2.0), 62);
    assert_eq!(pill_corner_radius(0.0, 1.0), 0);
}
