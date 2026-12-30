use super::super::*;

impl ExplorerApp {
    /// Sets `path` as the desktop and lock-screen wallpaper through Flame Control, off the UI thread.
    pub(crate) fn set_as_wallpaper(&mut self, path: PathBuf) {
        use flamewm_integrations_linux::media_store::{MediaKind, import_for_setting};
        use flamewm_settings_core::{ControlTransport, SettingsClient};
        struct Bus(flamewm_control_dbus::ControlClient);
        impl ControlTransport for Bus {
            fn call(
                &mut self,
                r: flamewm_control_core::ControlRequest,
            ) -> Result<flamewm_control_core::ControlResponse, flamewm_control_core::ControlError>
            {
                self.0.call(&r)
            }
        }
        self.model.status = "Setting wallpaper…".into();
        aux_pool().submit(move || {
            let run = || -> Result<(), String> {
                let desktop = import_for_setting(MediaKind::DesktopWallpaper, &path)?;
                let lock = import_for_setting(MediaKind::LockWallpaper, &path)?;
                let bus = flamewm_control_dbus::ControlClient::connect(
                    flamewm_dbus_reactor::BusKind::Session,
                )
                .map_err(|e| e.to_string())?;
                let mut c = SettingsClient::new(Bus(bus));
                // A fresh client has no revision; load the live snapshot or the write is refused as stale.
                c.refresh_settings().map_err(|e| format!("{e:?}"))?;
                c.set_wallpaper(desktop).map_err(|e| format!("{e:?}"))?;
                for (k, v) in [
                    ("wallpaperMode", "custom".to_owned()),
                    ("lockBackgroundImage", lock),
                    ("lockBackgroundMode", "custom".to_owned()),
                ] {
                    c.apply_setting(k, flamewm_api::settings::SettingValue::Text(v))
                        .map_err(|e| format!("{e:?}"))?;
                }
                Ok(())
            };
            if let Err(e) = run() {
                eprintln!("flamewm-explorer: set as wallpaper failed: {e}");
            }
        });
    }

    /// Current preferences, as persisted. Every setting writes the whole file so none can drop another.
    pub(crate) fn current_prefs(&self) -> prefs::Prefs {
        prefs::Prefs {
            show_hidden: self.model.hidden,
            show_type: self.show_type,
            view_mode: self.view_mode,
            col_modified: self.widths.modified as u32,
            col_size: self.widths.size as u32,
            col_kind: self.widths.kind as u32,
            sort: self.column_sort,
        }
    }

    /// Persists this window's view. Only what this window changed since its last load or save replaces the stored
    /// value, so another open window's choices survive. The baseline advances only after a successful write.
    pub(crate) fn save_prefs(&mut self) {
        let mine = self.current_prefs();
        match prefs::save(&prefs::config_dir(), &mine, &self.saved_prefs) {
            Ok(()) => self.saved_prefs = mine,
            Err(error) => self.model.status = format!("Could not save Explorer settings: {error}"),
        }
    }

    /// Show or hide dot files, persisting the choice for the next Explorer window.
    pub(crate) fn toggle_hidden(&mut self) {
        self.model.hidden = !self.model.hidden;
        self.save_prefs();
        self.scan();
    }

    /// Shows or hides the Type column (menu option), persisting the choice.
    pub(crate) fn toggle_show_type(&mut self) {
        self.show_type = !self.show_type;
        self.save_prefs();
    }

    pub(crate) fn set_view_mode(&mut self, mode: prefs::ViewMode) {
        if self.view_mode != mode {
            self.view_mode = mode;
            self.save_prefs();
        }
    }

    pub(crate) fn request_open_with(&mut self, path: PathBuf) {
        self.context = None;
        self.context_on_entry = false;
        // The chooser owns `dialog_focus` from the request on, including while
        // loading: a footer slot left by a previous chooser must not make the
        // first Escape reset focus instead of dismissing the pending chooser.
        self.dialog_focus = super::input::CHOOSER_FOCUS_ROWS;
        self.chooser_request = self.chooser_request.wrapping_add(1);
        self.chooser_loading = true;
        self.chooser = None;
        let request = self.chooser_request;
        if self
            .chooser_tx
            .send(ChooserJob::Discover {
                request,
                path,
                icon_theme: self.icon_theme.clone(),
                generation: self.icon_theme_generation,
            })
            .is_err()
        {
            self.chooser_loading = false;
            self.model.status = "Open With service unavailable".into();
        }
    }

    /// Closing the dialog drops the chooser but never an accepted completion:
    /// an "Always open" transaction that already persisted its default has
    /// completed by the time the chooser closes, and its outcome is reported
    /// in the status line instead of being rolled back.
    pub(crate) fn dismiss_chooser(&mut self) {
        self.chooser_request = self.chooser_request.wrapping_add(1);
        self.chooser_loading = false;
        self.chooser = None;
        // Every close path (Escape, Cancel, footer action, completion) returns
        // focus to the invoking surface: the file rows. The row identity itself
        // needs no snapshot because selection is stored by path and re-anchored
        // by the listing (`flamewm_explorer::Tab`), never by row index.
        self.dialog_focus = super::input::CHOOSER_FOCUS_ROWS;
    }

    pub(crate) fn chooser_action(&mut self, action: &str) {
        match action {
            "cancel" => self.dismiss_chooser(),
            // `open` and `always` never reach here: input.rs routes them to the
            // worker transaction (`commit_chooser`), which owns revalidation,
            // the Always-open write and the single launch.
            "all" => {
                if let Some(chooser) = self.chooser.as_mut() {
                    chooser.show_every_app();
                    chooser.page = chooser.page.min(chooser.page_count().saturating_sub(1));
                }
            }
            "prev" => {
                if let Some(chooser) = self.chooser.as_mut() {
                    chooser.page = chooser.page.saturating_sub(1);
                }
            }
            "next" => {
                if let Some(chooser) = self.chooser.as_mut() {
                    chooser.page = (chooser.page + 1).min(chooser.page_count().saturating_sub(1));
                }
            }
            _ => {
                if let Some(slot) = action
                    .strip_prefix("choice.")
                    .and_then(|id| id.parse::<usize>().ok())
                    && let Some(chooser) = self.chooser.as_mut()
                {
                    chooser.select_visible(slot);
                }
            }
        }
    }

    /// Opens the configured terminal (`FlameWM` Terminal by default) in `directory`. Only `FlameWM` Terminal takes
    /// `--working-directory`; other emulators get the directory as their working directory and no command.
    pub(crate) fn spawn_terminal(&mut self, directory: PathBuf) {
        let program = flamewm_applications::terminal::terminal_program();
        let mut argv =
            flamewm_applications::terminal::terminal_command(&program, &[], Some(&directory));
        if argv.len() > 1 && matches!(argv.last(), Some(arg) if arg == "-e" || arg == "--") {
            argv.pop();
        }
        // An empty command list means no emulator resolved; report it instead of indexing argv[0].
        let Some(executable) = argv.first() else {
            self.model.status = "Terminal unavailable".into();
            return;
        };
        let mut command = Command::new(executable);
        command.args(&argv[1..]).current_dir(&directory);
        self.model.status = match flamewm_applications::spawn_reaped(&mut command) {
            Ok(_) => "Opened terminal".into(),
            Err(e) => format!("Terminal failed: {e}"),
        };
    }

    /// Opens another Explorer window on the active tab's folder (Dolphin's New Window). The new process
    /// takes a local directory argument only, so a remote tab reports that instead of spawning.
    pub(crate) fn open_new_window(&mut self) {
        let directory = self.model.tab().path().to_path_buf();
        if remote::is_remote(&directory) {
            self.model.status = "New window opens local folders only".into();
            return;
        }
        let Ok(executable) = std::env::current_exe() else {
            self.model.status = "New window unavailable".into();
            return;
        };
        let mut command = explorer_window_command(&executable, &directory);
        self.model.status = match flamewm_applications::spawn_reaped(&mut command) {
            Ok(_) => "Opened new window".into(),
            Err(e) => format!("New window failed: {e}"),
        };
    }

    pub(crate) fn spawn_ark(&mut self, args: &[&str], path: &Path) {
        let mut command = Command::new("ark");
        command.args(args).arg(path);
        match flamewm_applications::spawn_reaped(&mut command) {
            Ok(_) => self.model.status = "Opened Ark".into(),
            Err(e) => self.model.status = format!("Ark unavailable: {e}"),
        }
    }

    /// Runs an executable the user confirmed in the Run prompt. The program runs from its own folder,
    /// its startup badge is named after the file, and an early failed exit is reported under that name.
    pub(crate) fn run_executable(&mut self, path: &Path) {
        let mut command = Command::new(path);
        if let Some(folder) = path.parent() {
            command.current_dir(folder);
        }
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        match flamewm_applications::spawn_file_with_feedback(&mut command, &name) {
            Ok(()) => self.model.status = format!("Running {name}"),
            Err(e) => self.model.status = format!("Run failed: {}", e.message),
        }
    }

    /// "Extract here": runs the native extractor on a worker with no dialog; the UI hears the outcome
    /// through `WorkerResult::ExtractedHere`.
    /// Runs as a job like copy and move: the shared progress snapshot drives the task bar, Cancel and Escape
    /// stop it through the job token, and the outcome arrives as `WorkerResult::ExtractedHere`.
    pub(crate) fn start_extract_here(&mut self, archive: PathBuf) {
        if self.refuse_if_busy() {
            return;
        }
        let Some((tx, wake)) = self
            .events
            .as_ref()
            .and_then(|(tx, wake)| Some((tx.clone(), wake.try_clone().ok()?)))
        else {
            self.model.status = "Extract unavailable".into();
            return;
        };
        let name = archive
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.progress = None;
        self.activity = None;
        self.busy = true;
        self.model.status = format!("Extracting {name}…");
        let cancel = self.cancel.clone();
        let mut reporter = progress::Reporter::connected(
            JobId::next(),
            cancel.clone(),
            snapshot_sink_cancellable(&tx, &wake, &cancel),
        );
        let mut wake = wake;
        aux_pool().submit(move || {
            reporter.announce(JobState::Counting);
            let (mut bytes, mut entries, mut started) = (0u64, 0usize, false);
            let outcome = crate::archive::extract_here(
                &archive,
                &cancel,
                &mut |p: flamewm_archiver::Progress| {
                    if !started {
                        started = true;
                        reporter.set_totals(p.bytes_total, p.entries_total as u64);
                        reporter.announce(JobState::Running);
                    }
                    reporter.add_bytes(p.bytes_done.saturating_sub(bytes));
                    for _ in entries..p.entries_done {
                        reporter.finish_item();
                    }
                    bytes = p.bytes_done;
                    entries = p.entries_done;
                },
            );
            let state = match &outcome {
                Ok(_) => JobState::Completed,
                Err(error) if error == crate::archive::EXTRACT_CANCELLED => JobState::Cancelled,
                Err(_) => JobState::Failed,
            };
            reporter.finish(state);
            if tx.send(WorkerResult::ExtractedHere(outcome)).is_ok() {
                let _ = wake.write_all(&[1]);
            }
        });
    }

    /// Reports the finished extraction: status line, folder refresh on success, and a desktop
    /// notification for completion or failure. A cancel is only reported in the status line.
    pub(crate) fn extract_here_finished(&mut self, outcome: Result<PathBuf, String>) {
        self.finish_task_progress();
        self.busy = false;
        self.cancel = CancellationToken::new();
        self.progress = None;
        match outcome {
            Ok(dest) => {
                let name = dest
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                self.model.status = format!("Extracted to {name}");
                self.activity = Some(self.model.status.clone());
                self.scan();
                Self::notify_desktop("Extraction complete", &format!("Extracted to {name}"));
            }
            Err(error) if error == crate::archive::EXTRACT_CANCELLED => {
                self.model.status.clone_from(&error);
                self.activity = Some(error);
            }
            Err(error) => {
                Self::notify_desktop("Extraction failed", &error);
                self.model.status = format!("Extract failed: {error}");
                self.activity = Some(self.model.status.clone());
            }
        }
    }

    /// Desktop notification through the same `notify-send` path the file-operation jobs use.
    fn notify_desktop(title: &str, body: &str) {
        let mut command = Command::new("notify-send");
        command
            .arg("--app-name=FlameWM Explorer")
            .arg(title)
            .arg(body);
        if let Err(e) = flamewm_applications::spawn_reaped(&mut command) {
            eprintln!("flamewm-explorer: notification unavailable: {e}");
        }
    }

    pub(crate) fn compress_selected(&mut self) {
        let paths = self.selected_files();
        if paths.is_empty() {
            return;
        }
        // Same validation as every other archive call: refuses relative paths and option-like names.
        let dir = self.model.tab().path().to_path_buf();
        let archive = crate::archive::unique_archive_name(
            &dir,
            &crate::archive::default_archive_base(&paths),
            "zip",
        );
        let args = match crate::archive::compress_args(&archive, &paths) {
            Ok(args) => args,
            Err(e) => {
                self.model.status = e;
                return;
            }
        };
        let mut command = Command::new("ark");
        command.args(&args);
        match flamewm_applications::spawn_reaped(&mut command) {
            Ok(_) => self.model.status = format!("Compressing to {}", archive.display()),
            Err(e) => self.model.status = format!("Ark unavailable: {e}"),
        }
    }

    pub(crate) fn action_menu(&mut self, cmd: &str) {
        // The path/search field's menu runs text commands and keeps the edit open.
        if self.context_field && self.edit.is_some() {
            self.context = None;
            self.context_field = false;
            match cmd {
                "cut" => self.field_copy(true),
                "copy" => self.field_copy(false),
                "paste" => self.request_field_paste(),
                "selectall" => self.field.select_all(),
                _ => {}
            }
            return;
        }
        if remote::is_remote(self.model.tab().path()) && !REMOTE_ACTIONS.contains(&cmd) {
            self.model.status = "Not available in remote folders yet".into();
            self.context = None;
            return;
        }
        if self.busy
            && [
                "paste",
                "duplicate",
                "trash",
                "delete_permanent",
                "newfolder",
                "rename",
            ]
            .contains(&cmd)
        {
            self.model.status = "File operation already in progress".into();
            self.context = None;
            return;
        }
        let selected = self.selected();
        let paths = self.selected_files();
        if self.context_place.is_none()
            && self.context_on_entry
            && paths.len() > 1
            && [
                "open",
                "openwith",
                "properties",
                "extract",
                "extracthere",
            ]
            .contains(&cmd)
        {
            self.model.status = "Select one item for this action".into();
            self.context = None;
            return;
        }
        match cmd {
            "open" => {
                if let Some(index) = self.context_place {
                    self.activate_place(index);
                } else if let Some(path) = selected {
                    self.open(&path);
                }
            }
            "openwith" => {
                if let Some(path) = selected {
                    self.request_open_with(path);
                }
            }
            "convert" => {
                if let Some(path) = selected {
                    self.open_convert_picker(path);
                }
            }
            "setwallpaper" => {
                if let Some(path) = selected {
                    self.set_as_wallpaper(path);
                }
            }
            "copy" | "cut" => {
                if !paths.is_empty() {
                    self.model.status = format!(
                        "{} {} item(s)",
                        if cmd == "cut" { "Cut" } else { "Copied" },
                        paths.len()
                    );
                    self.model.clipboard = Some((paths.clone(), cmd == "cut"));
                    self.publish_system_clipboard(paths, cmd == "cut");
                }
            }
            "copy_path" => {
                if !paths.is_empty() {
                    let mut text = String::new();
                    for path in &paths {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(&path.to_string_lossy());
                    }
                    self.model.status = format!("Copied {} path(s)", paths.len());
                    aux_pool().submit(move || match Clipboard::connect() {
                        Ok(clipboard) => {
                            if let Err(error) = clipboard.set_text(&text) {
                                eprintln!("flamewm-explorer: path clipboard unavailable: {error}");
                            }
                        }
                        Err(error) => {
                            eprintln!("flamewm-explorer: system clipboard unavailable: {error}");
                        }
                    });
                }
            }
            "paste" => self.request_paste(),
            "duplicate" => self.start_duplicate(paths),
            "newfolder" => {
                if let Some(parent) = remote::url_of(self.model.tab().path()) {
                    self.send_remote(RemoteOp::NewFolder { parent }, "Creating folder…");
                } else {
                    let directory = self.model.tab().path().to_path_buf();
                    self.op_path =
                        Some((directory.clone(), flamewm_explorer::access::Operation::Open));
                    if self.tx.send(WorkerJob::Create { directory }).is_ok() {
                        self.busy = true;
                        self.model.status = "Creating folder…".into();
                    } else {
                        self.model.status = "File worker unavailable".into();
                    }
                }
            }
            "rename" => {
                if paths.len() > 1 {
                    self.begin_bulk_rename(paths);
                } else if let Some(path) = selected {
                    self.begin_inline_rename(path);
                }
            }
            "trash" => self.request_trash(paths),
            // The Move to Trash row while Shift is held: the same confirmation as Shift+Delete.
            "delete_permanent" => self.confirm_delete(),
            "terminal" => {
                let directory = self.target_directory();
                self.spawn_terminal(directory);
            }
            "compress" => self.compress_selected(),
            "extracthere" => {
                if let Some(path) = selected {
                    self.start_extract_here(path);
                }
            }
            "extract" => {
                if let Some(path) = selected.as_deref() {
                    // Ark opens a destination dialog; no implicit overwrites in Explorer.
                    self.spawn_ark(&["--batch", "--dialog"], path);
                }
            }
            "newtab" => {
                if self.model.tabs.len() < 5 {
                    // From the sidebar menu the new tab opens that place; from a file or background menu it repeats the folder.
                    let target = self.context_place_path().or_else(|| {
                        if self.context_on_entry {
                            self.selected_folder()
                        } else {
                            None
                        }
                    });
                    self.model.new_tab();
                    self.clear_search(); // search hits belong to the tab that ran it
                    self.scan();
                    if let Some(path) = target {
                        self.navigate(path);
                    }
                }
            }
            "bookmark" => {
                let path = self.target_directory();
                match add_bookmark(&path, &home_dir()) {
                    Ok(()) => {
                        self.reload_places_async();
                        self.model.status = "Added to Places".into();
                    }
                    Err(e) => self.model.status = format!("Bookmark failed: {e}"),
                }
            }
            "properties" => {
                if let Some(path) = self.properties_menu_target() {
                    self.open_properties(path);
                }
            }
            "opencontaining" => {
                if let Some(path) = selected {
                    self.open_containing(path);
                }
            }
            "restore" => {
                // The record sits in the Trash that holds the item (`<base>/files/<name>`): the home
                // Trash or a per-mount one.
                if let Some(path) = selected
                    && path
                        .parent()
                        .is_some_and(|files| self.is_trash_files(files))
                    && let Some(base) = path.parent().and_then(Path::parent).map(Path::to_path_buf)
                    && self
                        .tx
                        .send(WorkerJob::Restore { base, stored: path })
                        .is_ok()
                {
                    self.busy = true;
                    self.model.status = "Restoring…".into();
                }
            }
            "emptytrash" => {
                // The Trash to empty: the sidebar row whose menu is open, else the folder being viewed.
                let files = self
                    .context_place_path()
                    .unwrap_or_else(|| self.model.tab().path().to_path_buf());
                let base = files
                    .parent()
                    .filter(|_| self.is_trash_files(&files))
                    .map(Path::to_path_buf);
                if let Some(base) = base {
                    self.dialog = Some(Dialog::Confirm {
                        title: "Empty Trash?".into(),
                        lines: vec!["Permanently empty the Trash? This cannot be undone.".into()],
                        pending: Pending::EmptyTrash(base),
                    });
                } else {
                    self.model.status = "Trash unavailable".into();
                }
            }
            "placerename" => {
                if let Some(place) = self.context_place.and_then(|i| self.places.get(i)).cloned() {
                    let len = place.name.chars().count();
                    self.rename_target = Some(place.path.clone());
                    self.begin_edit(EditMode::PlaceName, place.name.clone(), Some((0, len)));
                }
            }
            "placeremove" => {
                if let Some(path) = self.context_place_path() {
                    self.mutate_bookmark(&path, |items, index| {
                        bookmarks::remove(items, index).is_some()
                    });
                }
            }
            "connect" => {
                self.begin_edit(EditMode::Path, "sftp://".into(), None);
                self.model.status="Type sftp://user@host/path, fish://user@host/path or ssh://user@host and press Enter".into();
            }
            "hidden" => self.toggle_hidden(),
            "showtype" => self.toggle_show_type(),
            "unmount" | "eject" => {
                if let Some(place) = self.context_place.and_then(|i| self.places.get(i)).cloned()
                    && let Some(device) = place.device
                {
                    self.device_action(
                        if cmd == "eject" { "eject" } else { "unmount" },
                        device,
                        place.name,
                    );
                }
            }
            _ => {}
        }
        self.context = None;
        self.context_place = None;
    }

    /// Properties describes the menu target, not a selection left over from
    /// another menu. The background represents the directory being viewed.
    pub(crate) fn properties_menu_target(&self) -> Option<PathBuf> {
        if self.context_place.is_some() {
            self.context_place_path()
        } else if self.context_on_entry {
            self.selected()
        } else {
            Some(self.model.tab().path().to_path_buf())
        }
    }

    pub(crate) fn open_properties(&mut self, path: PathBuf) {
        // Metadata and the symlink target are syscalls that can block on a stale network mount.
        // When the event channel exists the read runs on a worker and the dialog opens on arrival;
        // before that (startup, tests) it reads synchronously.
        // A newer request supersedes every read still in flight, including a sync one below.
        self.properties_request = self.properties_request.wrapping_add(1);
        let request = self.properties_request;
        if let Some((tx, wake)) = self.events.as_ref()
            && let Ok(mut wake) = wake.try_clone()
        {
            let tx = tx.clone();
            aux_pool().submit(move || {
                let result = read_for_dialog(&path);
                if tx.send(WorkerResult::Properties(request, result)).is_ok() {
                    let _ = wake.write_all(&[1]);
                }
            });
            return;
        }
        let result = read_for_dialog(&path);
        self.show_properties(result);
    }

    /// Opens the Properties dialog once its metadata is known; the directory flag comes from the
    /// same `stat` the worker already made, so no second `symlink_metadata` runs on the UI thread.
    pub(crate) fn show_properties(&mut self, result: Result<properties::Properties, String>) {
        let props = match result {
            Ok(props) => props,
            Err(error) => {
                self.model.status = format!("Properties: {error}");
                return;
            }
        };
        // Dropping the dialog cancels its size walk; a covered window parks it (see `set_display_scans_paused`).
        // The generation is bumped per dialog open and carried by the walk's
        // completion, so a result already queued by a previous walk for the
        // same path is dropped instead of shown transiently here.
        self.size_gen = self.size_gen.wrapping_add(1);
        let size_generation = self.size_gen;
        let cancel = ScanOwner::new(self.hidden.is_dropped());
        let is_dir = props.is_dir;
        let size = (!is_dir).then_some(props.size);
        if is_dir {
            // Recursive size runs on its own thread so the UI and file worker stay responsive.
            let events = self
                .events
                .as_ref()
                .and_then(|(tx, wake)| Some((tx.clone(), wake.try_clone().ok()?)));
            if let Some((tx, mut wake)) = events {
                let (flag, target) = (cancel.handle(), props.path.clone());
                aux_pool().submit(move || {
                    let bytes = properties::recursive_size(&target, &flag);
                    if tx
                        .send(WorkerResult::SizeReady {
                            generation: size_generation,
                            path: target,
                            bytes,
                        })
                        .is_ok()
                    {
                        let _ = wake.write_all(&[1]);
                    }
                });
            }
        }
        self.context = None;
        self.dialog = Some(Dialog::Properties {
            props,
            page: properties::PropertiesPage::General,
            size,
            size_generation,
            cancel,
        });
    }

    /// Applies a permission string entered in the Properties address field.
    pub(crate) fn apply_mode(&mut self, text: &str) {
        let Some(Dialog::Properties { props, .. }) = self.dialog.as_ref() else {
            return;
        };
        let path = props.path.clone();
        let result = properties::parse_mode(text)
            .and_then(|mode| properties::set_mode(&path, mode).map_err(|e| e.to_string()));
        match result {
            Ok(()) => {
                if let Some(Dialog::Properties { props, .. }) = self.dialog.as_mut()
                    && let Ok(fresh) = properties::read(&path)
                {
                    // The child count is not re-read on the UI thread; keep the one already shown.
                    *props = properties::Properties {
                        entries: props.entries,
                        storage: props.storage.clone(),
                        ..fresh
                    };
                }
                self.model.status = "Permissions changed".into();
                self.scan();
            }
            Err(error) => self.model.status = format!("Permissions not changed: {error}"),
        }
    }
}

/// Metadata for the Properties dialog, with a folder's child count. Runs on a worker where possible,
/// since both the stat and the listing can block on a stale network mount.
fn read_for_dialog(path: &Path) -> Result<properties::Properties, String> {
    properties::read(path)
        .map(properties::Properties::with_child_count)
        .map(properties::Properties::with_storage)
        .map_err(|e| e.to_string())
}

/// The command that starts a new Explorer process on `directory`. Split out so tests can check the
/// program and arguments without spawning a window.
fn explorer_window_command(executable: &Path, directory: &Path) -> Command {
    let mut command = Command::new(executable);
    command.arg(directory);
    command
}

#[cfg(test)]
mod new_window_tests {
    use std::ffi::OsStr;

    use super::explorer_window_command;
    use std::path::Path;

    #[test]
    fn new_window_starts_this_binary_on_the_directory() {
        let command = explorer_window_command(
            Path::new("/opt/flamewm/flamewm-explorer"),
            Path::new("/home/user/Projects"),
        );
        assert_eq!(
            command.get_program(),
            OsStr::new("/opt/flamewm/flamewm-explorer")
        );
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![OsStr::new("/home/user/Projects")]
        );
    }
}
