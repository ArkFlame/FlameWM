//! XDG autostart execution owned by the session wrapper.

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use flamewm_api::paths::XdgDirs;
use flamewm_applications::terminal;
use flamewm_session_core::{tokenize_exec, unescape_string_value};

use super::session_env::apply_session_environment;

const DELAY_KEY: &str = "X-GNOME-Autostart-Delay";
const FALLBACK_DELAY_KEY: &str = "X-FlameWM-Delay";
/// Longest start delay honoured, in seconds. A larger value is clamped so one entry cannot stay
/// parked for the whole session.
const MAX_DELAY_SECS: u64 = 600;

#[derive(Debug, Default)]
struct Entry {
    exec: Option<String>,
    name: Option<String>,
    icon: Option<String>,
    /// Path of the desktop file, for `%k`; set by the caller, which knows where it was read from.
    location: Option<String>,
    hidden: bool,
    /// `Terminal=true`: the argv runs inside the terminal emulator FlameWM resolves for menu launches.
    terminal: bool,
    enabled: bool,
    only_show_in: Vec<String>,
    not_show_in: Vec<String>,
    try_exec: Option<String>,
    /// `Path=`: the working directory the program starts in, as menu launches apply it.
    path: Option<String>,
    delay: u64,
}

fn parse_entry(text: &str) -> Option<Entry> {
    let mut entry = Entry {
        enabled: true,
        ..Entry::default()
    };
    let mut desktop_group = false;
    // Kept apart so the GNOME key wins whenever present, whatever the line order (as the settings reader does).
    let mut gnome_delay: Option<u64> = None;
    let mut fallback_delay: Option<u64> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            desktop_group = line == "[Desktop Entry]";
            continue;
        }
        if !desktop_group || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            // Exec and Name are string values: escapes are decoded before Exec quoting applies.
            "Exec" => entry.exec = Some(unescape_string_value(value)),
            "Name" => entry.name = Some(unescape_string_value(value)),
            "Icon" => entry.icon = Some(unescape_string_value(value)),
            "Hidden" => entry.hidden = value.eq_ignore_ascii_case("true"),
            "Terminal" => entry.terminal = value.eq_ignore_ascii_case("true"),
            "X-GNOME-Autostart-enabled" => entry.enabled = !value.eq_ignore_ascii_case("false"),
            "OnlyShowIn" => entry.only_show_in = list_value(value),
            "NotShowIn" => entry.not_show_in = list_value(value),
            "TryExec" => entry.try_exec = Some(value.to_owned()),
            // A string value like Exec and Name: escapes are decoded first.
            "Path" => entry.path = Some(unescape_string_value(value)),
            DELAY_KEY => gnome_delay = Some(value.parse().unwrap_or(0)),
            FALLBACK_DELAY_KEY => fallback_delay = Some(value.parse().unwrap_or(0)),
            _ => {}
        }
    }
    entry.delay = gnome_delay.or(fallback_delay).unwrap_or(0);
    entry.exec.as_ref()?;
    Some(entry)
}

fn list_value(value: &str) -> Vec<String> {
    value
        .split(';')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

fn command_words(exec: &str, entry: &Entry) -> Option<Vec<String>> {
    let words = tokenize_exec(exec).ok()?;
    let mut out = Vec::new();
    for word in &words {
        // %i is a whole argument: `--icon` and the Icon value, or nothing without an Icon.
        if word.as_str() == "%i" {
            if let Some(icon) = entry.icon.as_deref().filter(|icon| !icon.is_empty()) {
                out.push("--icon".to_owned());
                out.push(icon.to_owned());
            }
            continue;
        }
        let mut value = String::new();
        let mut chars = word.chars();
        while let Some(ch) = chars.next() {
            if ch != '%' {
                value.push(ch);
                continue;
            }
            match chars.next()? {
                '%' => value.push('%'),
                'c' => value.push_str(entry.name.as_deref().unwrap_or("")),
                'k' => value.push_str(entry.location.as_deref().unwrap_or("")),
                // %f %u %F %U have no file or URI to take at login. %i inside a larger word has no
                // two-argument form, so it is dropped with them.
                // Deprecated codes (%d %D %n %N %v %m) are removed, not rejected, per the Desktop Entry spec.
                'f' | 'u' | 'F' | 'U' | 'i' | 'd' | 'D' | 'n' | 'N' | 'v' | 'm' => {}
                _ => return None,
            }
        }
        if !value.is_empty() || word.is_empty() {
            out.push(value);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The `Command` for one expanded `Exec` argv: the first word is the program, the rest its
/// arguments. An empty argv gives `None`; it never panics.
fn launch_command(args: &[String]) -> Option<Command> {
    let (program, rest) = args.split_first()?;
    let mut command = Command::new(program);
    command
        .args(rest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Some(command)
}

/// The start delay actually used: the requested one, clamped to [`MAX_DELAY_SECS`].
fn capped_delay(requested: u64) -> u64 {
    requested.min(MAX_DELAY_SECS)
}

fn executable_exists(program: &str) -> bool {
    let path = Path::new(program);
    if path.components().count() > 1 {
        return flamewm_api::paths::is_executable_file(path);
    }
    env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
        .any(|dir| flamewm_api::paths::is_executable_file(&dir.join(program)))
}

fn eligible(entry: &Entry, desktops: &[String]) -> bool {
    !entry.hidden
        && entry.enabled
        && (entry.only_show_in.is_empty()
            || entry.only_show_in.iter().any(|item| {
                desktops
                    .iter()
                    .any(|desktop| item.eq_ignore_ascii_case(desktop))
            }))
        && !entry.not_show_in.iter().any(|item| {
            desktops
                .iter()
                .any(|desktop| item.eq_ignore_ascii_case(desktop))
        })
        && entry.try_exec.as_deref().is_none_or(executable_exists)
}

/// Autostart directories in XDG precedence order: `$XDG_CONFIG_HOME` first, then each
/// `$XDG_CONFIG_DIRS` entry. Resolved by the same `XdgDirs` rules as the settings page, so the
/// launcher and Startup Applications agree on which entries exist.
fn autostart_roots(home: &Path, environment: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let xdg = XdgDirs::from_lookup(|key| {
        if key == "HOME" {
            return Some(home.as_os_str().to_owned());
        }
        environment
            .get(key)
            .map(OsString::from)
            .or_else(|| env::var_os(key))
    });
    xdg.config_dir()
        .into_iter()
        .chain(xdg.config_dirs().iter().map(PathBuf::as_path))
        .map(|root| root.join("autostart"))
        .collect()
}

// Keyed by the raw file name: two distinct non-UTF-8 names must not collapse into one entry.
// The first root in precedence order that holds a name wins, so a user copy masks a system one.
fn entries(roots: &[PathBuf]) -> BTreeMap<OsString, PathBuf> {
    let mut result = BTreeMap::new();
    // Lowest precedence first, so each higher-precedence file of the same name replaces it.
    for dir in roots.iter().rev() {
        let Ok(files) = fs::read_dir(dir) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "desktop")
                && path.metadata().is_ok_and(|meta| meta.is_file())
                && let Some(id) = path.file_name()
            {
                result.insert(id.to_os_string(), path);
            }
        }
    }
    result
}

/// Launches the XDG autostart entries with the Desktop role's session environment (`environment`),
/// so they see the same XDG overlays, keyring variables and appearance values as the session's own children.
///
/// Returns the threads of the delayed launches. A caller that exits after `run` must join them, or
/// a delayed entry never starts; a caller that lives for the session may drop them.
pub(crate) fn run(
    home: &Path,
    environment: &BTreeMap<String, String>,
) -> Vec<thread::JoinHandle<()>> {
    let mut delayed = Vec::new();
    if env::var("FLAMEWM_NO_AUTOSTART").as_deref() == Ok("1") {
        return delayed;
    }
    let roots = autostart_roots(home, environment);
    // OnlyShowIn/NotShowIn match the identity the children receive (FlameWM), as the former
    // `dex --environment FlameWM` did; the inherited XDG_CURRENT_DESKTOP of the launching display manager
    // must not decide which entries run.
    let desktops = environment
        .get("XDG_CURRENT_DESKTOP")
        .map_or("FlameWM", String::as_str)
        .split(':')
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let environment = Arc::new(environment.clone());
    for (key, path) in entries(&roots) {
        let id = key.to_string_lossy().into_owned();
        let text = match flamewm_api::safe_config::read_text(&path) {
            Ok(text) => text,
            Err(failure) => {
                let reason = flamewm_api::safe_config::failure_reason(failure);
                flamewm_api::diag_eprintln!("autostart {id}: cannot read: {reason}");
                continue;
            }
        };
        let Some(mut entry) = parse_entry(&text) else {
            flamewm_api::diag_eprintln!("autostart {id}: missing or invalid Exec");
            continue;
        };
        entry.location = Some(path.to_string_lossy().into_owned());
        if !eligible(&entry, &desktops) {
            flamewm_api::diag_eprintln!("autostart {id}: skipped by entry eligibility");
            continue;
        }
        let delay = capped_delay(entry.delay);
        if delay != entry.delay {
            flamewm_api::diag_eprintln!(
                "autostart {id}: delay {}s capped at {MAX_DELAY_SECS}s",
                entry.delay
            );
        }
        let thread_id = id.clone();
        let environment = Arc::clone(&environment);
        let launch = move || {
            if delay > 0 {
                thread::sleep(Duration::from_secs(delay));
            }
            let Some(words) = command_words(entry.exec.as_deref().unwrap_or_default(), &entry)
            else {
                flamewm_api::diag_eprintln!("autostart {id}: invalid Exec");
                return;
            };
            // Terminal=true runs the argv inside the terminal that menu launches use.
            let argv = if entry.terminal {
                match terminal::wrap_terminal_entry(&words) {
                    Ok(argv) => argv,
                    Err(error) => {
                        flamewm_api::diag_eprintln!("autostart {id}: Terminal=true: {error}");
                        return;
                    }
                }
            } else {
                words
            };
            let Some(mut command) = launch_command(&argv) else {
                flamewm_api::diag_eprintln!("autostart {id}: invalid Exec");
                return;
            };
            if let Some(dir) = entry.path.as_deref().filter(|dir| !dir.is_empty()) {
                command.current_dir(dir);
            }
            apply_session_environment(&mut command, &environment);
            flamewm_session_core::apply_app_identity(&mut command);
            match command.spawn() {
                Ok(mut child) => {
                    // Reap on a detached thread: autostart apps run for the whole session.
                    let _ = thread::Builder::new()
                        .name("autostart-reaper".into())
                        .spawn(move || {
                            let _ = child.wait();
                        });
                }
                Err(error) => flamewm_api::diag_eprintln!("autostart {id}: launch failed: {error}"),
            }
        };
        if delay > 0 {
            match thread::Builder::new()
                .name(format!("autostart-{thread_id}"))
                .spawn(launch)
            {
                Ok(handle) => delayed.push(handle),
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "autostart {thread_id}: could not schedule delayed launch: {error}"
                    );
                }
            }
        } else {
            launch();
        }
    }
    delayed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_flags_and_desktop_matching() {
        let entry =
            parse_entry("[Desktop Entry]\nExec=app\nHidden=true\nOnlyShowIn=FlameWM;\n").unwrap();
        assert!(!eligible(&entry, &["FlameWM".into()]));
        let entry = parse_entry("[Desktop Entry]\nExec=app\nOnlyShowIn=Other;\n").unwrap();
        assert!(!eligible(&entry, &["FlameWM".into()]));
        let entry = parse_entry("[Desktop Entry]\nExec=app\nNotShowIn=FlameWM;\n").unwrap();
        assert!(!eligible(&entry, &["FlameWM".into()]));
    }

    #[test]
    fn path_key_is_the_start_directory() {
        let entry = parse_entry("[Desktop Entry]\nExec=app\nPath=/srv/files\n").unwrap();
        assert_eq!(entry.path.as_deref(), Some("/srv/files"));
        assert_eq!(
            parse_entry("[Desktop Entry]\nExec=app\n").unwrap().path,
            None
        );
    }

    #[test]
    fn terminal_key_is_set_only_for_true() {
        let is_terminal = |text: &str| parse_entry(text).unwrap().terminal;
        assert!(is_terminal("[Desktop Entry]\nExec=htop\nTerminal=true\n"));
        assert!(is_terminal("[Desktop Entry]\nExec=htop\nTerminal= TRUE \n"));
        assert!(!is_terminal("[Desktop Entry]\nExec=htop\nTerminal=false\n"));
        assert!(!is_terminal("[Desktop Entry]\nExec=htop\n"));
    }

    #[test]
    fn gnome_delay_key_wins_over_flamewm_fallback_in_any_order() {
        let delay = |text: &str| parse_entry(text).unwrap().delay;
        assert_eq!(
            delay("[Desktop Entry]\nExec=app\nX-GNOME-Autostart-Delay=5\nX-FlameWM-Delay=30\n"),
            5
        );
        assert_eq!(
            delay("[Desktop Entry]\nExec=app\nX-FlameWM-Delay=30\nX-GNOME-Autostart-Delay=0\n"),
            0
        );
        assert_eq!(delay("[Desktop Entry]\nExec=app\nX-FlameWM-Delay=30\n"), 30);
        assert_eq!(
            delay("[Desktop Entry]\nExec=app\nX-GNOME-Autostart-Delay=soon\nX-FlameWM-Delay=30\n"),
            0
        );
    }

    #[test]
    fn double_quoted_backslash_is_literal_before_ordinary_characters() {
        assert_eq!(
            tokenize_exec(r#"sh -c "echo \d""#).unwrap(),
            vec!["sh", "-c", r"echo \d"]
        );
        assert_eq!(
            tokenize_exec(r#""a\"b\\c\$d\`""#).unwrap(),
            vec![r#"a"b\c$d`"#]
        );
        assert_eq!(tokenize_exec(r"a\ b").unwrap(), vec!["a b"]);
    }

    #[test]
    fn exec_string_escapes_are_decoded_before_exec_quoting() {
        // File text `Exec=sh -c "echo a\\\\b"`: the string value decodes to `"echo a\\b"`,
        // then double-quote rules leave one backslash.
        let entry = parse_entry(concat!(
            "[Desktop Entry]\n",
            r#"Exec=sh -c "echo a\\\\b""#,
            "\nName=A\\sB\n"
        ))
        .unwrap();
        assert_eq!(
            command_words(entry.exec.as_deref().unwrap(), &entry).unwrap(),
            ["sh", "-c", r"echo a\b"]
        );
        assert_eq!(entry.name.as_deref(), Some("A B"));
    }

    #[test]
    fn try_exec_requires_a_path_match() {
        let entry =
            parse_entry("[Desktop Entry]\nExec=app\nTryExec=definitely-no-flamewm-binary\n")
                .unwrap();
        assert!(!eligible(&entry, &["FlameWM".into()]));
    }

    #[test]
    fn user_entry_masks_system_entry_of_the_same_name() {
        let base = std::env::temp_dir().join(format!(
            "flamewm-autostart-precedence-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let (system, user) = (base.join("system"), base.join("user"));
        fs::create_dir_all(&system).expect("create system fixture");
        fs::create_dir_all(&user).expect("create user fixture");
        fs::write(system.join("app.desktop"), "[Desktop Entry]\nExec=system\n")
            .expect("write system entry");
        fs::write(
            user.join("app.desktop"),
            "[Desktop Entry]\nExec=user\nHidden=true\n",
        )
        .expect("write user entry");
        let found = entries(&[user.clone(), system.clone()]);
        let path = found
            .get(&OsString::from("app.desktop"))
            .expect("entry is found");
        assert_eq!(path, &user.join("app.desktop"));
        let text = fs::read_to_string(path).expect("read entry");
        let entry = parse_entry(&text).expect("entry parses");
        assert!(!eligible(&entry, &["FlameWM".into()]));
        fs::remove_dir_all(&base).expect("remove fixture");
    }

    #[test]
    fn field_codes_and_quoted_words() {
        let entry = parse_entry(
            "[Desktop Entry]\nExec=\"/path with spaces/app\" --name=%c %% %f\nName=Hello\n",
        )
        .unwrap();
        assert_eq!(
            command_words(entry.exec.as_deref().unwrap(), &entry).unwrap(),
            ["/path with spaces/app", "--name=Hello", "%"]
        );
    }

    #[test]
    fn deprecated_field_codes_are_dropped_not_rejected() {
        let entry = parse_entry("[Desktop Entry]\nExec=app %D %N --flag %m %v\n").unwrap();
        assert_eq!(
            command_words(entry.exec.as_deref().unwrap(), &entry).unwrap(),
            ["app", "--flag"]
        );
    }

    #[test]
    fn autostart_roots_follow_xdg_config_dirs_and_reject_relative_home() {
        let environment = BTreeMap::from([
            ("XDG_CONFIG_HOME".to_owned(), "relative/config".to_owned()),
            ("XDG_CONFIG_DIRS".to_owned(), "/opt/a:/opt/b".to_owned()),
        ]);
        assert_eq!(
            autostart_roots(Path::new("/home/user"), &environment),
            [
                PathBuf::from("/home/user/.config/autostart"),
                PathBuf::from("/opt/a/autostart"),
                PathBuf::from("/opt/b/autostart"),
            ]
        );
    }

    #[test]
    fn deprecated_field_codes_are_removed_not_invalid() {
        let entry =
            parse_entry("[Desktop Entry]\nExec=app %D %N --m=%m %d %n %v\nName=Hello\n").unwrap();
        assert_eq!(
            command_words(entry.exec.as_deref().unwrap(), &entry).unwrap(),
            ["app", "--m="]
        );
        let unknown = parse_entry("[Desktop Entry]\nExec=app %z\n").unwrap();
        assert!(command_words(unknown.exec.as_deref().unwrap(), &unknown).is_none());
    }

    #[test]
    fn icon_and_location_field_codes_expand_per_the_spec() {
        // %i is `--icon` plus the decoded Icon value; %k is the desktop file's own path.
        let mut entry =
            parse_entry("[Desktop Entry]\nExec=app %i -- %k %%i\nIcon=flame\\sicon\n").unwrap();
        assert_eq!(
            command_words(entry.exec.as_deref().unwrap(), &entry).unwrap(),
            ["app", "--icon", "flame icon", "--", "%i"]
        );
        entry.location = Some("/home/u/.config/autostart/app.desktop".to_owned());
        assert_eq!(
            command_words(entry.exec.as_deref().unwrap(), &entry).unwrap(),
            [
                "app",
                "--icon",
                "flame icon",
                "--",
                "/home/u/.config/autostart/app.desktop",
                "%i",
            ]
        );
    }

    #[test]
    fn icon_code_without_an_icon_and_location_with_spaces() {
        let no_icon = parse_entry("[Desktop Entry]\nExec=app %i x\n").unwrap();
        assert_eq!(
            command_words(no_icon.exec.as_deref().unwrap(), &no_icon).unwrap(),
            ["app", "x"]
        );
        let mut spaced = parse_entry("[Desktop Entry]\nExec=app %k\n").unwrap();
        spaced.location = Some("/opt/my apps/app.desktop".to_owned());
        assert_eq!(
            command_words(spaced.exec.as_deref().unwrap(), &spaced).unwrap(),
            ["app", "/opt/my apps/app.desktop"]
        );
    }

    #[test]
    fn icon_only_exec_without_an_icon_gives_no_command_and_no_panic() {
        // `%i` with no Icon expands to nothing, so the argv is empty: no program, no spawn.
        let entry = parse_entry("[Desktop Entry]\nExec=%i\n").unwrap();
        assert!(
            command_words(entry.exec.as_deref().unwrap(), &entry)
                .and_then(|args| launch_command(&args))
                .is_none()
        );
        assert!(launch_command(&[]).is_none());
    }

    #[test]
    fn icon_only_exec_with_an_icon_expands_to_the_icon_flag() {
        let entry = parse_entry("[Desktop Entry]\nExec=%i\nIcon=flame\n").unwrap();
        assert_eq!(
            command_words(entry.exec.as_deref().unwrap(), &entry).unwrap(),
            ["--icon", "flame"]
        );
    }

    #[test]
    fn launch_command_takes_the_first_word_as_the_program() {
        let args: Vec<String> = vec!["app".into(), "--flag".into(), "x y".into()];
        let command = launch_command(&args).expect("argv has a program");
        assert_eq!(command.get_program(), "app");
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["--flag", "x y"]);
    }

    #[test]
    fn start_delay_is_clamped_to_the_cap() {
        assert_eq!(capped_delay(u64::MAX), MAX_DELAY_SECS);
        assert_eq!(capped_delay(MAX_DELAY_SECS), MAX_DELAY_SECS);
        assert_eq!(capped_delay(5), 5);
        assert_eq!(capped_delay(0), 0);
    }

    #[test]
    fn entries_skip_non_regular_desktop_files() {
        let root = std::env::temp_dir().join(format!("flamewm-autostart-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create fixture directory");
        fs::write(root.join("real.desktop"), "[Desktop Entry]\nExec=app\n").expect("write entry");
        fs::create_dir(root.join("dir.desktop")).expect("create directory entry");
        let fifo = root.join("fifo.desktop");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("run mkfifo");
        assert!(status.success());
        let found = entries(std::slice::from_ref(&root));
        assert!(found.contains_key(&OsString::from("real.desktop")));
        assert!(!found.contains_key(&OsString::from("dir.desktop")));
        assert!(!found.contains_key(&OsString::from("fifo.desktop")));
        fs::remove_dir_all(&root).expect("remove fixture");
    }
}
