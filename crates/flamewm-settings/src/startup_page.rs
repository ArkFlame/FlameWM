//! Startup Applications page: XDG autostart rows through the shared application settings facade.
//!
//! The page has a fixed number of slots, so the markup stays static. Rows are projected from
//! the caller's memoized [`crate::xdg_cache::StartupView`]; every write path clears that cache and
//! a moved XDG stamp reloads it, so a user change is shown on the next repaint.
use flamewm_settings_core::xdg_applications::{ApplicationSettings, StartupEntry, value};
use flamewm_settings_core::xdg_startup::startup_delay;

/// Visible rows on the Startup page; `ui/settings.html` declares this many slots.
pub const SLOTS: usize = 8;

/// Note for entries past the last slot; `None` when all `total` entries have a row.
pub fn overflow_note(total: usize) -> Option<String> {
    match total.saturating_sub(SLOTS) {
        0 => None,
        1 => Some(format!(
            "1 more startup entry is configured but not listed here: the page shows the first {SLOTS}."
        )),
        more => Some(format!(
            "{more} more startup entries are configured but not listed here: the page shows the first {SLOTS}."
        )),
    }
}

/// Display name from `Name=`, falling back to the desktop ID without its suffix.
pub fn display_name(entry: &StartupEntry) -> String {
    value(&entry.text, "Desktop Entry", "Name")
        .filter(|name| !name.is_empty())
        .map_or_else(
            || entry.id.trim_end_matches(".desktop").to_owned(),
            str::to_owned,
        )
}

/// Startup entries from an already opened facade; the Startup page projection builds these once
/// per XDG stamp and reuses them for rows and candidates.
pub fn rows_with(settings: &ApplicationSettings) -> Result<Vec<StartupEntry>, String> {
    settings
        .startup_entries()
        .map_err(|error| error.to_string())
}

/// Flip the entry with the displayed desktop ID `id`, validated against the live list.
pub fn toggle_id(id: &str) -> Result<(), String> {
    let settings = ApplicationSettings::from_environment().map_err(|e| e.to_string())?;
    toggle_id_with(&settings, id)
}

/// Remove the entry with the displayed desktop ID `id`; system entries are masked.
pub fn remove_id(id: &str) -> Result<(), String> {
    let settings = ApplicationSettings::from_environment().map_err(|e| e.to_string())?;
    remove_id_with(&settings, id)
}

#[cfg(test)]
fn entry_at(settings: &ApplicationSettings, slot: usize) -> Result<StartupEntry, String> {
    settings
        .startup_entries()
        .map_err(|error| error.to_string())?
        .into_iter()
        .nth(slot)
        .ok_or_else(|| "that startup row no longer exists".to_owned())
}

/// The entry the user saw, found by desktop ID in the live startup list.
fn entry_by_id(settings: &ApplicationSettings, id: &str) -> Result<StartupEntry, String> {
    settings
        .startup_entries()
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| format!("startup entry '{id}' is no longer installed"))
}

#[cfg(test)]
fn toggle_with(settings: &ApplicationSettings, slot: usize) -> Result<(), String> {
    let entry = entry_at(settings, slot)?;
    settings
        .set_startup_enabled(&entry.id, !entry.enabled)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
fn remove_with(settings: &ApplicationSettings, slot: usize) -> Result<(), String> {
    let entry = entry_at(settings, slot)?;
    settings
        .remove_startup(&entry.id)
        .map_err(|error| error.to_string())
}

fn toggle_id_with(settings: &ApplicationSettings, id: &str) -> Result<(), String> {
    let entry = entry_by_id(settings, id)?;
    settings
        .set_startup_enabled(&entry.id, !entry.enabled)
        .map_err(|error| error.to_string())
}

fn remove_id_with(settings: &ApplicationSettings, id: &str) -> Result<(), String> {
    let entry = entry_by_id(settings, id)?;
    settings
        .remove_startup(&entry.id)
        .map_err(|error| error.to_string())
}

/// Per-entry start delays in seconds, in the order the row button cycles through them.
pub const DELAYS: [u32; 6] = [0, 5, 10, 15, 30, 60];

/// The next delay after `current`; an off-list value moves to the next larger preset, and the
/// largest preset wraps to none.
pub fn next_delay(current: u32) -> u32 {
    DELAYS
        .iter()
        .copied()
        .find(|delay| *delay > current)
        .unwrap_or(0)
}

/// Row-button text for a delay in seconds.
pub fn delay_label(seconds: u32) -> String {
    if seconds == 0 {
        "No delay".to_owned()
    } else {
        format!("{seconds} s delay")
    }
}

/// Row-button text for an entry's current start delay.
pub fn delay_text(entry: &StartupEntry) -> String {
    delay_label(startup_delay(&entry.text))
}

/// Advances the delay of the displayed desktop ID `id` to the next preset.
pub fn cycle_delay_id(id: &str) -> Result<(), String> {
    let settings = ApplicationSettings::from_environment().map_err(|e| e.to_string())?;
    cycle_delay_id_with(&settings, id)
}

/// Adds the candidate at `index`, wrapping it into the current list.
pub fn add_candidate(index: usize) -> Result<(), String> {
    let settings = ApplicationSettings::from_environment().map_err(|e| e.to_string())?;
    add_candidate_with(&settings, index)
}

/// Adds a one-line custom command as an autostart entry.
pub fn add_command(command: &str) -> Result<(), String> {
    let settings = ApplicationSettings::from_environment().map_err(|e| e.to_string())?;
    settings
        .add_command_startup(command)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
fn cycle_delay_with(settings: &ApplicationSettings, slot: usize) -> Result<(), String> {
    let entry = entry_at(settings, slot)?;
    let next = next_delay(startup_delay(&entry.text));
    settings
        .set_startup_delay(&entry.id, next)
        .map_err(|error| error.to_string())
}

fn cycle_delay_id_with(settings: &ApplicationSettings, id: &str) -> Result<(), String> {
    let entry = entry_by_id(settings, id)?;
    let next = next_delay(startup_delay(&entry.text));
    settings
        .set_startup_delay(&entry.id, next)
        .map_err(|error| error.to_string())
}

fn add_candidate_with(settings: &ApplicationSettings, index: usize) -> Result<(), String> {
    let candidates = settings.startup_candidates().map_err(|e| e.to_string())?;
    if candidates.is_empty() {
        return Err("every installed application already starts at sign-in".to_owned());
    }
    let pick = &candidates[index % candidates.len()];
    settings
        .add_installed_startup(&pick.id)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn delay_presets_cycle_and_wrap() {
        assert_eq!(next_delay(0), 5);
        assert_eq!(next_delay(5), 10);
        assert_eq!(next_delay(7), 10, "off-list values move up");
        assert_eq!(next_delay(60), 0, "the largest preset wraps to none");
        assert_eq!(delay_label(0), "No delay");
        assert_eq!(delay_label(15), "15 s delay");
    }

    #[test]
    fn overflow_note_counts_only_the_entries_past_the_last_slot() {
        assert_eq!(overflow_note(0), None);
        assert_eq!(overflow_note(SLOTS), None, "every entry fits");
        let one = overflow_note(SLOTS + 1).unwrap();
        assert!(one.starts_with("1 more startup entry is"), "{one}");
        let three = overflow_note(SLOTS + 3).unwrap();
        assert!(three.starts_with("3 more startup entries are"), "{three}");
        assert!(three.contains("first 8"), "{three}");
    }

    #[test]
    fn cycle_delay_writes_the_next_preset_to_the_user_copy() {
        let (root, settings) = roots("cycle");
        std::fs::write(
            settings.config_dirs[1].join("autostart/alpha.desktop"),
            "[Desktop Entry]\nType=Application\nName=Alpha\nExec=alpha\n",
        )
        .unwrap();

        cycle_delay_with(&settings, 0).unwrap();
        let user = std::fs::read_to_string(settings.config_dirs[0].join("autostart/alpha.desktop"))
            .unwrap();
        assert_eq!(startup_delay(&user), 5);
        cycle_delay_with(&settings, 0).unwrap();
        let again = settings.startup_entries().unwrap();
        assert_eq!(startup_delay(&again[0].text), 10);
        assert!(cycle_delay_with(&settings, 4).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn add_candidate_wraps_the_index_and_reports_when_nothing_is_left() {
        let (root, settings) = roots("pick");
        std::fs::create_dir_all(settings.data_dirs[0].join("applications")).unwrap();
        std::fs::write(
            settings.data_dirs[0].join("applications/firefox.desktop"),
            "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox\n",
        )
        .unwrap();

        add_candidate_with(&settings, 7).unwrap();
        assert!(
            settings.config_dirs[0]
                .join("autostart/firefox.desktop")
                .exists()
        );
        assert!(
            add_candidate_with(&settings, 0).is_err(),
            "nothing left to add"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Isolated XDG roots under a unique temp directory; the caller removes it.
    fn roots(tag: &str) -> (PathBuf, ApplicationSettings) {
        let root = std::env::temp_dir().join(format!(
            "flamewm-startup-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let config = root.join("config");
        let system = root.join("system");
        std::fs::create_dir_all(config.join("autostart")).unwrap();
        std::fs::create_dir_all(system.join("autostart")).unwrap();
        let settings = ApplicationSettings {
            config_dirs: vec![config, system],
            data_dirs: vec![root.join("data")],
            desktops: vec![],
        };
        (root, settings)
    }

    #[test]
    fn toggle_and_remove_act_on_the_listed_row_and_mask_system_entries() {
        let (root, settings) = roots("toggle");
        let system = settings.config_dirs[1].join("autostart");
        std::fs::write(
            system.join("alpha.desktop"),
            "[Desktop Entry]\nType=Application\nName=Alpha\nExec=alpha\n",
        )
        .unwrap();
        std::fs::write(
            settings.config_dirs[0].join("autostart/beta.desktop"),
            "[Desktop Entry]\nType=Application\nName=Beta\nExec=beta\nHidden=true\n",
        )
        .unwrap();

        let before = settings.startup_entries().unwrap();
        assert_eq!(before.len(), 2);
        assert_eq!(display_name(&before[0]), "Alpha");
        assert!(before[0].enabled);
        assert!(!before[1].enabled, "Hidden=true must read as disabled");

        // Disabling the system entry writes a user override and leaves the system file alone.
        toggle_with(&settings, 0).unwrap();
        let after = settings.startup_entries().unwrap();
        assert!(!after[0].enabled);
        assert!(
            std::fs::read_to_string(system.join("alpha.desktop"))
                .unwrap()
                .contains("Exec=alpha")
        );

        // Hidden belongs to the host desktop and is never written here, so enabling a Hidden user
        // entry touches only FlameWM's show-in lists: the entry stays disabled and the rest of the
        // file is kept.
        toggle_with(&settings, 1).unwrap();
        let beta = settings.startup_entries().unwrap()[1].clone();
        assert!(!beta.enabled);
        assert!(beta.text.contains("Hidden=true"));
        assert!(beta.text.contains("Exec=beta"));

        // Removing the system entry masks it; removing the user entry deletes its file.
        remove_with(&settings, 0).unwrap();
        assert!(!settings.startup_entries().unwrap()[0].enabled);
        remove_with(&settings, 1).unwrap();
        assert!(
            !settings.config_dirs[0]
                .join("autostart/beta.desktop")
                .exists()
        );

        assert!(toggle_with(&settings, 9).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn id_actions_survive_reorder_and_deletion_between_render_and_click() {
        let (root, settings) = roots("identity");
        let autostart = settings.config_dirs[0].join("autostart");
        std::fs::write(
            autostart.join("alpha.desktop"),
            "[Desktop Entry]\nType=Application\nName=Alpha\nExec=alpha\n",
        )
        .unwrap();
        std::fs::write(
            autostart.join("beta.desktop"),
            "[Desktop Entry]\nType=Application\nName=Beta\nExec=beta\n",
        )
        .unwrap();
        let displayed = settings.startup_entries().unwrap();
        let alpha = displayed[0].id.clone();
        let beta = displayed[1].id.clone();
        assert_eq!(displayed[0].id, "alpha.desktop");
        assert_eq!(displayed[1].id, "beta.desktop");

        // An external entry sorts before the rendered rows, so index 0 now names another entry.
        std::fs::write(
            autostart.join("aaa.desktop"),
            "[Desktop Entry]\nType=Application\nName=Aaa\nExec=aaa\n",
        )
        .unwrap();
        assert_eq!(settings.startup_entries().unwrap()[0].id, "aaa.desktop");

        // The carried ID toggles the entry the user saw, not the row now at that slot.
        toggle_id_with(&settings, &beta).unwrap();
        let live = settings.startup_entries().unwrap();
        assert!(!live.iter().find(|entry| entry.id == beta).unwrap().enabled);
        assert!(live.iter().find(|entry| entry.id == alpha).unwrap().enabled);
        assert!(
            live.iter()
                .find(|entry| entry.id == "aaa.desktop")
                .unwrap()
                .enabled
        );

        // A carried ID whose entry vanished is an error, never a retarget onto a neighbour.
        std::fs::remove_file(autostart.join("alpha.desktop")).unwrap();
        assert!(toggle_id_with(&settings, &alpha).is_err());
        assert!(
            settings
                .startup_entries()
                .unwrap()
                .iter()
                .any(|entry| entry.id == beta)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn display_name_falls_back_to_the_desktop_id() {
        let entry = StartupEntry {
            id: "gamma.desktop".into(),
            text: "[Desktop Entry]\nType=Application\nName=\n".into(),
            enabled: true,
        };
        assert_eq!(display_name(&entry), "gamma");
    }
}
