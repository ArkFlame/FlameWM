//! Freedesktop default file manager, backed by the shared application settings facade.
use flamewm_settings_core::xdg_applications::ApplicationSettings;

const MIME: &str = "inode/directory";
const EXPLORER: &str = "flamewm-explorer.desktop";
const DOLPHIN: [&str; 2] = ["org.kde.dolphin.desktop", "dolphin.desktop"];

fn label(id: Option<&str>) -> String {
    match id {
        Some(id) if DOLPHIN.contains(&id) => "Dolphin".into(),
        Some(EXPLORER) | None => "FlameWM Explorer".into(),
        Some(id) => id.into(),
    }
}

fn current_with(settings: &ApplicationSettings) -> Result<String, String> {
    settings
        .default_application(MIME)
        .map(|id| label(id.as_deref()))
        .map_err(|e| e.to_string())
}

/// One `mimeapps.list` read through the shared facade: the same precedence the rest of the
/// desktop uses, without spawning `xdg-mime`. Blocking file I/O: run it on a probe worker.
pub fn probe() -> Result<String, String> {
    ApplicationSettings::from_environment()
        .map_err(|e| e.to_string())
        .and_then(|settings| current_with(&settings))
}

/// Synchronous label for the user's explicit toggle path only. Refreshes use [`worker`].
pub fn current() -> String {
    probe().unwrap_or_else(|_| "FlameWM Explorer".into())
}

/// Applies one finished probe to the projected label. Returns `true` only when the label moved.
/// A missing or failed result leaves `label` as the last good value.
pub(crate) fn apply_probe(label: &mut String, result: Option<Result<String, String>>) -> bool {
    match result {
        Some(Ok(next)) if next != *label => {
            *label = next;
            true
        }
        _ => false,
    }
}

/// Background owner of the default-file-manager label. Results are `Result` so a failed read
/// keeps the caller's last-good label instead of replacing it with the fallback.
pub(crate) fn worker() -> crate::probe_worker::ProbeWorker<Result<String, String>> {
    crate::probe_worker::ProbeWorker::new("settings-file-manager", probe)
}

fn toggle_with(settings: &ApplicationSettings, current: &str) -> Result<String, String> {
    let available = |id: &str| {
        settings
            .data_dirs
            .iter()
            .any(|root| root.join("applications").join(id).is_file())
    };
    let target = if current == "FlameWM Explorer" {
        DOLPHIN
            .into_iter()
            .find(|id| available(id))
            .ok_or("Dolphin is not installed")?
    } else {
        EXPLORER
    };
    if !available(target) {
        return Err(format!(
            "{target} is not installed. Build and install the full FlameWM package first."
        ));
    }
    settings
        .set_default_application(MIME, target)
        .map_err(|e| e.to_string())?;
    current_with(settings)
}

pub fn toggle() -> Result<String, String> {
    let settings = ApplicationSettings::from_environment().map_err(|e| e.to_string())?;
    toggle_with(&settings, &current())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_uses_isolated_xdg_roots_and_preserves_other_defaults() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-file-manager-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let config = root.join("config");
        let data = root.join("data");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::create_dir_all(data.join("applications")).unwrap();
        std::fs::write(
            config.join("mimeapps.list"),
            "[Default Applications]\ntext/plain=editor.desktop;\n",
        )
        .unwrap();
        let settings = ApplicationSettings {
            config_dirs: vec![config.clone()],
            data_dirs: vec![data.clone()],
            desktops: vec![],
        };
        assert!(toggle_with(&settings, "FlameWM Explorer").is_err());
        for id in [EXPLORER, DOLPHIN[0]] {
            std::fs::write(data.join("applications").join(id), "").unwrap();
        }
        assert_eq!(
            toggle_with(&settings, "FlameWM Explorer").unwrap(),
            "Dolphin"
        );
        assert_eq!(
            toggle_with(&settings, "Dolphin").unwrap(),
            "FlameWM Explorer"
        );
        assert!(
            std::fs::read_to_string(config.join("mimeapps.list"))
                .unwrap()
                .contains("text/plain=editor.desktop;")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_failed_or_missing_probe_keeps_the_last_good_label() {
        let mut label = "Dolphin".to_owned();
        assert!(!apply_probe(&mut label, None));
        assert!(!apply_probe(
            &mut label,
            Some(Err("mimeapps.list: EIO".into()))
        ));
        assert_eq!(
            label, "Dolphin",
            "a transient failure must not empty or reset the label"
        );
        assert!(!apply_probe(&mut label, Some(Ok("Dolphin".into()))));
        assert!(apply_probe(&mut label, Some(Ok("FlameWM Explorer".into()))));
        assert_eq!(label, "FlameWM Explorer");
    }
}
