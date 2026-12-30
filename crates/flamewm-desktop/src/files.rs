use super::*;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;

pub(crate) fn control_client() -> Result<ControlClient, String> {
    ControlClient::connect(BusKind::Session).map_err(|error| format!("{error:?}"))
}

/// Writes the flipped value; the settings signal applies it live.
pub(crate) fn toggle_desktop_icons(
    mutation_dispatcher: Option<&Arc<MutationDispatcher>>,
    state: &DesktopState,
) -> Result<(), String> {
    mutation_dispatcher
        .ok_or_else(|| "settings mutation dispatcher unavailable".to_owned())?
        .submit(ControlRequest::ApplySettings(SettingsTransaction {
            expected_revision: state.settings.revision,
            changes: vec![SettingsChange {
                key: SHOW_DESKTOP_ICONS.to_owned(),
                value: Some(SettingValue::Boolean(!setting_bool(
                    &state.settings,
                    SHOW_DESKTOP_ICONS,
                    true,
                ))),
            }],
            reset_section: None,
        }))
        .map(|_| ())
        .map_err(|error| error.message)
}

pub(crate) fn insert_workspace_after(
    mutation_dispatcher: Option<&Arc<MutationDispatcher>>,
    state: &DesktopState,
) -> Result<(), String> {
    let dispatcher = mutation_dispatcher
        .ok_or_else(|| "workspace mutation dispatcher unavailable".to_owned())?;
    let snapshot = state.workspace.snapshot();
    dispatcher
        .submit(ControlRequest::InsertWorkspaceAfter {
            index: snapshot.count.saturating_sub(1),
            expected_revision: snapshot.revision,
        })
        .map(|_| ())
        .map_err(|error| error.message)
}

/// Collision-safe shortcut: `.desktop` sources are copied with a ` link`
/// suffix, other sources become symlinks. The UI turn only resolves the
/// source and hands the copy/symlink to the off-turn worker; the worker's
/// completion sets the dirty flag, so the rescan runs on the reactor turn.
pub(crate) fn create_shortcut(state: &mut DesktopState) -> Result<(), String> {
    let Some(id) = selected_menu_id(state) else {
        return Ok(());
    };
    let Some(source) = state
        .model
        .items()
        .find(|item| item.id == id)
        .map(|item| item.path.clone())
    else {
        return Ok(());
    };
    state.selection.clear();
    state.trash.submit(TrashWork::CreateShortcut {
        source,
        directory: state.directory.clone(),
    })
}

/// Runs on the worker thread: picks the collision-free name, then copies or links. Pure path math plus
/// direct fs calls; no shell strings.
fn create_shortcut_entry(source: &Path, directory: &Path) -> Result<(), String> {
    let file_name = source
        .file_name()
        .map(|name| name.to_string_lossy())
        .ok_or_else(|| "shortcut source has no file name".to_owned())?;
    let destination = shortcut_destination(directory, &file_name);
    if source.extension().and_then(|value| value.to_str()) == Some("desktop") {
        copy_new(source, &destination)
            .map_err(|error| format!("copy {}: {error}", destination.display()))?;
        if flamewm_applications::desktop_file_is_trusted(source) {
            // An untrusted copy would be refused at launch, so a failed mark leaves no shortcut
            // behind: this call created the file (`create_new`), so removing it is safe.
            if let Err(error) = flamewm_applications::mark_desktop_file_trusted(&destination) {
                let _ = fs::remove_file(&destination);
                return Err(format!(
                    "mark {} executable: {error}",
                    destination.display()
                ));
            }
        }
        Ok(())
    } else {
        std::os::unix::fs::symlink(source, &destination)
            .map_err(|error| format!("symlink {}: {error}", destination.display()))
    }
}

/// Copies `source` to a path that must not exist yet (`create_new`), keeping the permission bits like
/// `fs::copy`. A file that appeared since the name was picked is never truncated; a failed copy removes
/// only the file this call created. A non-regular source (FIFO, device) is refused before reading.
fn copy_new(source: &Path, destination: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut input = flamewm_api::safe_config::open_regular_file(source)?;
    let mode = input.metadata()?.mode() & 0o777;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(destination)?;
    if let Err(error) = std::io::copy(&mut input, &mut output) {
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    Ok(())
}

/// Freedesktop Trash replaces irreversible deletion. The user's home is
/// authoritative for `XDG_DATA_HOME`, and the UID comes from its metadata.
pub(crate) fn move_entry_to_trash(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?);
    let uid = fs::metadata(&home)
        .map_err(|error| format!("stat HOME: {error}"))?
        .uid();
    let data_home = flamewm_api::paths::xdg_dir("XDG_DATA_HOME", ".local/share")
        .unwrap_or_else(|| home.join(".local/share"));
    Trash::move_to_trash(path, &home, &data_home, uid)
        .map(|_| ())
        .map_err(|error| format!("{error:?}"))
}

pub(crate) fn empty_home_trash() -> Result<(), String> {
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?);
    let data_home = flamewm_api::paths::xdg_dir("XDG_DATA_HOME", ".local/share")
        .unwrap_or_else(|| home.join(".local/share"));
    let location = TrashLocation {
        scope: TrashScope::Home,
        top_directory: None,
        base: data_home.join("Trash"),
    };
    Trash::empty(&location)
        .map(|_| ())
        .map_err(|error| format!("{error:?}"))?;
    Ok(())
}

/// One detached trash operation. Both variants are unbounded filesystem work on possibly remote
/// storage, so neither runs on the UI turn.
pub(crate) enum TrashWork {
    /// Move each entry to the freedesktop trash; every path reports its own outcome.
    MoveToTrash(Vec<PathBuf>),
    /// Empty the user's home trash.
    EmptyHome,
    /// Copy or link `source` into `directory` under a collision-free name. One outcome.
    CreateShortcut { source: PathBuf, directory: PathBuf },
}

/// Off-turn trash executor. A desktop turn only submits work; the worker thread publishes its
/// outcome through a wake descriptor, and the reactor callback reports failures and arms one
/// rescan. Jobs are independent, so a blocked network mount cannot stall a later move.
pub(crate) struct TrashJobs {
    results: TrashOutcomes,
    wake_read: UnixStream,
    wake_write: Arc<UnixStream>,
}

/// Outcomes finished since the last drain, published from worker threads.
type TrashOutcomes = Arc<Mutex<Vec<Result<(), String>>>>;

impl TrashJobs {
    pub(crate) fn new() -> Result<Self, String> {
        let (wake_read, wake_write) =
            UnixStream::pair().map_err(|error| format!("create trash wake pair: {error}"))?;
        wake_read
            .set_nonblocking(true)
            .map_err(|error| format!("configure trash wake reader: {error}"))?;
        wake_write
            .set_nonblocking(true)
            .map_err(|error| format!("configure trash wake writer: {error}"))?;
        Ok(Self {
            results: Arc::new(Mutex::new(Vec::new())),
            wake_read,
            wake_write: Arc::new(wake_write),
        })
    }

    /// Read end that becomes readable as soon as one job finishes.
    #[must_use]
    pub(crate) fn wake_fd(&self) -> RawFd {
        self.wake_read.as_raw_fd()
    }

    /// Starts one job off the UI turn. Only a spawn failure is reported here.
    pub(crate) fn submit(&self, work: TrashWork) -> Result<(), String> {
        let results = Arc::clone(&self.results);
        let wake = Arc::clone(&self.wake_write);
        std::thread::Builder::new()
            .name("flamewm-desktop-trash".to_owned())
            .spawn(move || {
                // A panicking job must still publish an Err, or the user gets no failure report.
                let finished = flamewm_session_core::diagnostics::guard(
                    "desktop-trash",
                    move || -> Vec<Result<(), String>> {
                        match work {
                            // `move_to_trash` and `empty_base` take the core order lock per item.
                            TrashWork::MoveToTrash(paths) => paths
                                .into_iter()
                                .map(|path| move_entry_to_trash(&path))
                                .collect(),
                            TrashWork::EmptyHome => vec![empty_home_trash()],
                            TrashWork::CreateShortcut { source, directory } => {
                                vec![create_shortcut_entry(&source, &directory)]
                            }
                        }
                    },
                )
                .unwrap_or_else(|record| {
                    vec![Err(format!("trash job panicked: {}", record.cause))]
                });
                results
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend(finished);
                // A full wake pipe still leaves the earlier byte pending, and the drain that byte
                // triggers reports every finished outcome, so a lost write cannot hide a result.
                // `&UnixStream` is itself a writer: write through the shared handle instead of
                // duplicating the fd on every job.
                let mut writer = &*wake;
                let _ = writer.write(&[1]);
            })
            .map(|_| ())
            .map_err(|error| format!("start trash worker: {error}"))
    }

    /// Drains the wake byte and every outcome finished since the last call.
    pub(crate) fn drain(&mut self) -> Vec<Result<(), String>> {
        let mut buffer = [0_u8; 64];
        loop {
            match self.wake_read.read(&mut buffer) {
                Ok(read) if read > 0 => {}
                Ok(_) => break,
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => {
                    flamewm_api::diag_eprintln!("desktop: trash wake drain failed: {error}");
                    break;
                }
            }
        }
        let mut finished = Vec::new();
        let mut held = self
            .results
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        finished.append(&mut held);
        finished
    }
}

pub(crate) fn blank_row_id(action: BlankDesktopAction) -> &'static str {
    match action {
        BlankDesktopAction::OpenTerminal => "menu-row-terminal",
        BlankDesktopAction::CreateNewFolder => "menu-row-folder",
        BlankDesktopAction::NewStickyNote => "menu-row-note",
        BlankDesktopAction::AddWidgets => "menu-row-widgets",
        BlankDesktopAction::AddVirtualDesktop => "menu-row-desktop",
        BlankDesktopAction::ToggleDesktopIcons => "menu-row-icons",
        BlankDesktopAction::DesktopAndWallpaper => "menu-row-settings",
    }
}

pub(crate) fn entry_row_id(action: EntryMenuAction) -> &'static str {
    match action {
        EntryMenuAction::EmptyTrash => "menu-row-empty-trash",
        EntryMenuAction::Rename => "menu-row-rename",
        EntryMenuAction::CreateShortcut => "menu-row-shortcut",
        EntryMenuAction::Convert => "menu-row-convert",
        EntryMenuAction::Properties => "menu-row-properties",
        EntryMenuAction::Delete => "menu-row-delete",
    }
}

/// `~/.config/user-dirs.dirs` is a few lines; a file over this size is ignored rather than read whole.
const USER_DIRS_MAX_BYTES: u64 = 64 * 1024;

/// Reads the XDG user-dirs file for startup, or `None` when it is missing, not a regular file, over
/// the cap, or not UTF-8. The open is `O_NONBLOCK` and the type check runs on the opened handle, so a
/// FIFO planted at the path returns at once instead of blocking the first frame. The read is bounded
/// too, so a file that grows after the open is still capped.
pub(crate) fn read_user_dirs(path: &Path) -> Option<String> {
    let file = flamewm_api::safe_config::open_regular_file(path).ok()?;
    let mut text = String::new();
    file.take(USER_DIRS_MAX_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= USER_DIRS_MAX_BYTES).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_user_dirs_refuses_a_fifo_without_blocking() {
        let dir = std::env::temp_dir().join(format!("flamewm-user-dirs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("user-dirs.dirs");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        let (sent, received) = std::sync::mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let _ = sent.send(read_user_dirs(&path));
        });
        let outcome = received
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("read_user_dirs returned without blocking");
        assert_eq!(outcome, None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_user_dirs_reads_a_regular_file_and_caps_its_size() {
        let dir = std::env::temp_dir().join(format!("flamewm-user-dirs-ok-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("user-dirs.dirs");
        fs::write(&file, "XDG_DESKTOP_DIR=\"$HOME/Desktop\"\n").unwrap();
        assert_eq!(
            read_user_dirs(&file).as_deref(),
            Some("XDG_DESKTOP_DIR=\"$HOME/Desktop\"\n")
        );
        fs::write(&file, vec![b'#'; USER_DIRS_MAX_BYTES as usize + 1]).unwrap();
        assert_eq!(read_user_dirs(&file), None, "an oversized file is ignored");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn desktop_shortcut_copy_keeps_the_trust_of_its_source() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = std::env::temp_dir().join(format!("flamewm-files-trust-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let desktop = dir.join("Desktop");
        fs::create_dir_all(&desktop).unwrap();
        // Root-owned files are trusted by ownership, so the untrusted case cannot hold for root.
        let root_owned = fs::metadata(&dir).unwrap().uid() == 0;
        // (source name, permission bits, whether the copy must be trusted)
        let cases = [
            ("trusted.desktop", 0o755, true),
            ("download.desktop", 0o644, false),
        ];
        for (name, mode, trusted) in cases {
            let source = dir.join(name);
            fs::write(&source, "[Desktop Entry]\n").unwrap();
            fs::set_permissions(&source, fs::Permissions::from_mode(mode)).unwrap();
            // Pick the name before the copy exists; afterwards the call returns the next free name.
            let copy = shortcut_destination(&desktop, name);
            create_shortcut_entry(&source, &desktop).unwrap();
            assert!(copy.is_file(), "{name}: copy at {}", copy.display());
            assert_eq!(
                flamewm_applications::desktop_file_is_trusted(&copy),
                trusted || root_owned,
                "{name}"
            );
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copy_new_refuses_a_fifo_source_without_blocking() {
        let dir = std::env::temp_dir().join(format!("flamewm-files-fifo-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("planted.desktop");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        let destination = dir.join("copy.desktop");
        let (sent, received) = std::sync::mpsc::channel();
        let (from, to) = (fifo.clone(), destination.clone());
        std::thread::spawn(move || {
            let _ = sent.send(copy_new(&from, &to).map_err(|error| error.kind()));
        });
        let outcome = received
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("copy_new returned without blocking");
        assert_eq!(outcome, Err(std::io::ErrorKind::InvalidData));
        assert!(!destination.exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
