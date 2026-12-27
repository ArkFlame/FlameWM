//! Startup Applications additions on top of `xdg_applications`: a per-entry start delay, adding an
//! installed application, and adding a custom command. Every write goes to the user autostart
//! folder, so system entries are overridden rather than edited.

use std::io;

use crate::xdg_applications::{
    ApplicationSettings, atomic_write, invalid, lock_for_update, locked_base_text, read_capped,
    set_value, value,
};

/// Start delay in seconds, as GNOME-style autostart launchers read it.
pub const DELAY_KEY: &str = "X-GNOME-Autostart-Delay";
/// Read-only fallback for entries that declare the `FlameWM` spelling.
const FALLBACK_DELAY_KEY: &str = "X-FlameWM-Delay";

/// An installed application that has no autostart entry yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupCandidate {
    pub id: String,
    pub name: String,
}

/// Start delay in seconds from the entry text; `0` when absent or not a whole number.
#[must_use]
pub fn startup_delay(text: &str) -> u32 {
    [DELAY_KEY, FALLBACK_DELAY_KEY]
        .into_iter()
        .find_map(|key| value(text, "Desktop Entry", key))
        .and_then(|seconds| seconds.trim().parse().ok())
        .unwrap_or(0)
}

fn not_found(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, message)
}

fn catalog_error(error: flamewm_api::FlameError) -> io::Error {
    io::Error::other(error.to_string())
}

impl ApplicationSettings {
    /// Installed, visible applications with no autostart entry, sorted by name then ID.
    pub fn startup_candidates(&self) -> io::Result<Vec<StartupCandidate>> {
        let entries = self.startup_entries()?;
        self.startup_candidates_with(&entries)
    }

    /// [`Self::startup_candidates`] for entries the caller already read, so one repaint lists
    /// the autostart directory once instead of once per projection.
    pub fn startup_candidates_with(
        &self,
        entries: &[crate::xdg_applications::StartupEntry],
    ) -> io::Result<Vec<StartupCandidate>> {
        let existing: std::collections::BTreeSet<&str> =
            entries.iter().map(|entry| entry.id.as_str()).collect();
        let catalog = self.installed_applications().map_err(catalog_error)?;
        let mut candidates: Vec<(String, StartupCandidate)> = catalog
            .entries()
            .iter()
            .filter(|entry| {
                !entry.application.name.is_empty() && !existing.contains(entry.id.as_str())
            })
            .map(|entry| {
                let candidate = StartupCandidate {
                    id: entry.id.as_str().to_owned(),
                    name: entry.application.name.clone(),
                };
                (candidate.name.to_lowercase(), candidate)
            })
            .collect();
        // The sort key is folded once per candidate instead of twice per comparison.
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));
        Ok(candidates
            .into_iter()
            .map(|(_, candidate)| candidate)
            .collect())
    }

    /// Copies an installed application's desktop entry into the user autostart folder.
    pub fn add_installed_startup(&self, id: &str) -> io::Result<()> {
        let catalog = self.installed_applications().map_err(catalog_error)?;
        let entry = catalog
            .entries()
            .iter()
            .find(|entry| entry.id.as_str() == id)
            .ok_or_else(|| not_found("application is not installed"))?;
        // Capped read: a huge .desktop in a system dir is refused rather than copied whole.
        let text = read_capped(&entry.path)?;
        self.add_startup(id, &text)
    }

    /// Adds a one-line command as an autostart entry named after its program; returns the ID.
    pub fn add_command_startup(&self, command: &str) -> io::Result<String> {
        let command = command.trim();
        if command.chars().any(char::is_control) {
            return Err(invalid("command must be one line"));
        }
        let Some(program) = command.split_whitespace().next() else {
            return Err(invalid("command is empty"));
        };
        // An unbalanced quote or trailing backslash would only fail later, at login; refuse it now.
        // The stored value doubles every backslash, so the launcher's string decode gives back
        // exactly `command`: checking `command` checks the text that will run.
        if flamewm_applications::tokenize_exec(command).is_err() {
            return Err(invalid(
                "command has an unbalanced quote or trailing backslash",
            ));
        }
        let name = program.rsplit('/').next().unwrap_or(program);
        let slug: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let slug = slug.trim_matches('-');
        if slug.is_empty() {
            return Err(invalid("command has no program name"));
        }
        let id = format!("{slug}.desktop");
        // The user may quote words themselves (`sh -c "echo hi"`), so the text is kept as typed.
        // Two escapes keep it exact through the launcher's decode: a backslash is doubled (the
        // decode would otherwise turn `\n` into a newline or `\\` into `\`), and a literal `%` is
        // doubled, because the launcher reads a lone one as a field code.
        let exec = command.replace('\\', r"\\").replace('%', "%%");
        let name = name.replace('\\', r"\\");
        let text = format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\n");
        self.add_startup(&id, &text)?;
        Ok(id)
    }

    /// Sets the start delay on the user's copy of an autostart entry; `0` removes the wait.
    pub fn set_startup_delay(&self, id: &str, seconds: u32) -> io::Result<()> {
        let entry = self
            .startup_entries()?
            .into_iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| not_found("autostart entry not found"))?;
        // Parsed-delay equality is a semantic no-op, not the writer's byte-identity skip:
        // `entry.text` may come from a system directory (skipping avoids creating a user
        // override), `set_value` would normalize the key spelling, duplicate keys and spacing
        // even when the effective delay matches, and this returns before `config_home()` can
        // fail. The writer keeps owning the byte-level skip for the text actually written.
        if startup_delay(&entry.text) == seconds {
            return Ok(());
        }
        let path = self.config_home()?.join("autostart").join(id);
        // Re-read under the lock: a concurrent edit to the user's copy is kept, and the delay is
        // not overwritten with a stale snapshot.
        let _lock = lock_for_update(&path)?;
        let base = locked_base_text(&path, &entry.text)?;
        if startup_delay(&base) == seconds {
            return Ok(());
        }
        let text =
            set_value(&base, "Desktop Entry", DELAY_KEY, &seconds.to_string()).map_err(invalid)?;
        atomic_write(&path, &text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    /// Isolated XDG roots with a user config, a system autostart, and an installed-app folder.
    fn roots(tag: &str) -> (PathBuf, ApplicationSettings) {
        let root = std::env::temp_dir().join(format!(
            "flamewm-xdg-startup-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let config = root.join("config");
        let system = root.join("system");
        let data = root.join("data");
        for dir in [
            config.join("autostart"),
            system.join("autostart"),
            data.join("applications"),
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        let settings = ApplicationSettings {
            config_dirs: vec![config, system],
            data_dirs: vec![data],
            desktops: vec![],
        };
        (root, settings)
    }

    fn install(settings: &ApplicationSettings, file: &str, body: &str) {
        fs::write(settings.data_dirs[0].join("applications").join(file), body).unwrap();
    }

    #[test]
    fn delay_is_read_from_gnome_key_then_flamewm_fallback() {
        assert_eq!(startup_delay("[Desktop Entry]\nExec=a\n"), 0);
        assert_eq!(
            startup_delay("[Desktop Entry]\nX-GNOME-Autostart-Delay=15\n"),
            15
        );
        assert_eq!(startup_delay("[Desktop Entry]\nX-FlameWM-Delay=30\n"), 30);
        assert_eq!(
            startup_delay("[Desktop Entry]\nX-GNOME-Autostart-Delay=5\nX-FlameWM-Delay=30\n"),
            5
        );
        assert_eq!(
            startup_delay("[Desktop Entry]\nX-GNOME-Autostart-Delay=soon\n"),
            0
        );
    }

    #[test]
    fn set_delay_writes_a_user_override_and_leaves_the_system_entry() {
        let (root, settings) = roots("delay");
        let system = settings.config_dirs[1].join("autostart/alpha.desktop");
        let original = "[Desktop Entry]\nType=Application\nName=Alpha\nExec=alpha\n";
        fs::write(&system, original).unwrap();

        settings.set_startup_delay("alpha.desktop", 15).unwrap();
        let user =
            fs::read_to_string(settings.config_dirs[0].join("autostart/alpha.desktop")).unwrap();
        assert!(user.contains("X-GNOME-Autostart-Delay=15"), "{user}");
        assert!(user.contains("Exec=alpha"));
        assert_eq!(fs::read_to_string(&system).unwrap(), original);
        assert_eq!(startup_delay(&user), 15);

        settings.set_startup_delay("alpha.desktop", 0).unwrap();
        let reset =
            fs::read_to_string(settings.config_dirs[0].join("autostart/alpha.desktop")).unwrap();
        assert_eq!(startup_delay(&reset), 0);
        assert!(settings.set_startup_delay("missing.desktop", 5).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn set_delay_to_the_current_value_does_not_rewrite_the_entry() {
        let (root, settings) = roots("delay-noop");
        let user_path = settings.config_dirs[0].join("autostart/beta.desktop");
        // Deliberately unnormalized spacing: a real rewrite would reflow it through set_value.
        let original =
            "[Desktop Entry]\nType=Application\nName=Beta\nExec=beta\nX-GNOME-Autostart-Delay=7\n";
        fs::write(&user_path, original).unwrap();

        settings.set_startup_delay("beta.desktop", 7).unwrap();
        assert_eq!(fs::read_to_string(&user_path).unwrap(), original);

        settings.set_startup_delay("beta.desktop", 8).unwrap();
        let text = fs::read_to_string(&user_path).unwrap();
        assert_eq!(startup_delay(&text), 8);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn candidates_skip_hidden_no_display_and_already_autostarted_apps() {
        let (root, settings) = roots("candidates");
        install(
            &settings,
            "firefox.desktop",
            "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox\n",
        );
        install(
            &settings,
            "terminal.desktop",
            "[Desktop Entry]\nType=Application\nName=Terminal\nExec=term\n",
        );
        install(
            &settings,
            "hidden.desktop",
            "[Desktop Entry]\nType=Application\nName=Hidden\nHidden=true\nExec=h\n",
        );
        install(
            &settings,
            "viewer.desktop",
            "[Desktop Entry]\nType=Application\nName=Viewer\nNoDisplay=true\nExec=v\n",
        );
        fs::write(
            settings.config_dirs[0].join("autostart/terminal.desktop"),
            "[Desktop Entry]\nType=Application\nName=Terminal\nExec=term\n",
        )
        .unwrap();

        let candidates = settings.startup_candidates().unwrap();
        assert_eq!(
            candidates,
            vec![StartupCandidate {
                id: "firefox.desktop".into(),
                name: "Firefox".into()
            }]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn add_refuses_to_replace_a_user_entry_that_cannot_be_read() {
        let (root, settings) = roots("unreadable-user");
        let entry = "[Desktop Entry]\nType=Application\nName=Tool\nExec=tool\n";
        let path = settings.config_dirs[0].join("autostart/tool.desktop");
        // Over the config cap, so `startup_entries` cannot list it, yet the file exists.
        let oversized =
            "x".repeat(usize::try_from(flamewm_api::safe_config::MAX_CONFIG_BYTES).unwrap() + 1);
        fs::write(&path, &oversized).unwrap();
        let error = settings.add_startup("tool.desktop", entry).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&path).unwrap(), oversized);

        // Not UTF-8 is unreadable for the same reason and must also survive.
        let binary = settings.config_dirs[0].join("autostart/binary.desktop");
        fs::write(&binary, [0xff_u8, 0xfe, 0x00]).unwrap();
        let error = settings.add_startup("binary.desktop", entry).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&binary).unwrap(), [0xff_u8, 0xfe, 0x00]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn adding_an_installed_app_copies_its_entry_once() {
        let (root, settings) = roots("add-installed");
        install(
            &settings,
            "firefox.desktop",
            "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox\n",
        );
        install(
            &settings,
            "hidden.desktop",
            "[Desktop Entry]\nType=Application\nName=Hidden\nHidden=true\nExec=h\n",
        );

        settings.add_installed_startup("firefox.desktop").unwrap();
        let copied =
            fs::read_to_string(settings.config_dirs[0].join("autostart/firefox.desktop")).unwrap();
        assert!(copied.contains("Exec=firefox"));
        assert_eq!(
            settings
                .add_installed_startup("firefox.desktop")
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            settings
                .add_installed_startup("hidden.desktop")
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound,
            "hidden entries are not installable"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn custom_command_becomes_a_named_entry_and_rejects_bad_input() {
        let (root, settings) = roots("command");
        let id = settings
            .add_command_startup("  /usr/bin/Notify-Daemon --quiet ")
            .unwrap();
        assert_eq!(id, "notify-daemon.desktop");
        let text = fs::read_to_string(settings.config_dirs[0].join("autostart").join(&id)).unwrap();
        assert!(text.contains("Name=Notify-Daemon"));
        assert!(text.contains("Exec=/usr/bin/Notify-Daemon --quiet"));
        assert_eq!(startup_delay(&text), 0);

        assert!(
            settings.add_command_startup("   ").is_err(),
            "empty command"
        );
        assert!(
            settings.add_command_startup("true\nrm -rf /").is_err(),
            "one line only"
        );
        assert!(
            settings.add_command_startup("!!!").is_err(),
            "no usable program name"
        );
        assert_eq!(
            settings
                .add_command_startup("notify-daemon")
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn literal_percent_in_a_command_is_doubled_and_user_quoting_is_kept() {
        let (root, settings) = roots("exec-percent");
        let id = settings.add_command_startup("echo 50%").unwrap();
        let text = fs::read_to_string(settings.config_dirs[0].join("autostart").join(&id)).unwrap();
        let exec = value(&text, "Desktop Entry", "Exec").unwrap();
        assert_eq!(exec, "echo 50%%");
        assert_eq!(
            flamewm_applications::tokenize_exec(exec).unwrap(),
            vec!["echo".to_owned(), "50%%".to_owned()]
        );
        let id = settings.add_command_startup("sh -c \"echo hi\"").unwrap();
        let text = fs::read_to_string(settings.config_dirs[0].join("autostart").join(&id)).unwrap();
        let exec = value(&text, "Desktop Entry", "Exec").unwrap();
        assert_eq!(
            flamewm_applications::tokenize_exec(exec).unwrap(),
            vec!["sh".to_owned(), "-c".to_owned(), "echo hi".to_owned()]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn command_backslashes_are_stored_escaped_so_the_launcher_reads_what_was_typed() {
        let (root, settings) = roots("command-backslash");
        // Typed `\\` is one literal backslash to the shell. Stored as `\\\\`, the launcher's
        // string decode yields `\\`, which tokenizes to the same single backslash.
        let id = settings
            .add_command_startup(r#"sh -c "echo a\\b""#)
            .unwrap();
        let text = fs::read_to_string(settings.config_dirs[0].join("autostart").join(&id)).unwrap();
        let exec = value(&text, "Desktop Entry", "Exec").unwrap();
        assert_eq!(exec, r#"sh -c "echo a\\\\b""#);
        assert_eq!(
            flamewm_applications::tokenize_exec(r#"sh -c "echo a\\b""#).unwrap(),
            vec!["sh".to_owned(), "-c".to_owned(), r"echo a\b".to_owned()]
        );

        // A typed `\n` must stay two characters, not become a newline that splits the command.
        let id = settings.add_command_startup(r"printf a\nb").unwrap();
        let text = fs::read_to_string(settings.config_dirs[0].join("autostart").join(&id)).unwrap();
        assert_eq!(
            value(&text, "Desktop Entry", "Exec").unwrap(),
            r"printf a\\nb"
        );

        // A trailing `\\` is a complete escape, so it is valid; a lone trailing `\` is not.
        assert!(settings.add_command_startup(r"cat a\\").is_ok());
        assert!(settings.add_command_startup(r"cat b\").is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
