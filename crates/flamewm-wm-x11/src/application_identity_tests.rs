use super::{ApplicationCatalog, DesktopAppId, window_application_id};
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn wm_class_property_preserves_instance_and_class_order() {
    assert_eq!(
        wm_class_owned(b"firefox\0Firefox\0"),
        ("firefox".to_owned(), "Firefox".to_owned())
    );
}

#[test]
fn unmatched_identity_uses_normalized_class_then_instance_fallback() {
    let catalog = ApplicationCatalog::default();
    assert_eq!(
        window_application_id(&catalog, "  MyInstance  ", "  MyClass  "),
        DesktopAppId::new("myclass")
    );
    assert_eq!(
        window_application_id(&catalog, "  MyInstance  ", "  "),
        DesktopAppId::new("myinstance")
    );
    assert_eq!(
        window_application_id(&catalog, "", ""),
        DesktopAppId::new("unknown")
    );
}

#[test]
fn matched_window_identity_uses_canonical_desktop_entry_id() {
    let root = std::env::temp_dir().join(format!(
        "flamewm-window-identity-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).expect("create desktop fixture directory");
    std::fs::write(
        root.join("org.example.Editor.desktop"),
        "[Desktop Entry]\nType=Application\nName=Editor\nExec=editor\nStartupWMClass=EditorClass\n",
    )
    .expect("write desktop fixture");
    let catalog =
        ApplicationCatalog::from_dirs(std::slice::from_ref(&root)).expect("load desktop fixture");

    assert_eq!(
        window_application_id(&catalog, "editor-instance", "EditorClass"),
        DesktopAppId::new("org.example.Editor.desktop")
    );
    std::fs::remove_dir_all(root).expect("remove desktop fixture directory");
}

fn wm_class_owned(raw: &[u8]) -> (String, String) {
    let (instance, class) = crate::parse_wm_class(raw);
    (instance.into_owned(), class.into_owned())
}
