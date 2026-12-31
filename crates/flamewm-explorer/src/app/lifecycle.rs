use super::super::*;
use super::scroll::spawn_hidden_grace;
use flamewm_explorer::{places, places_quick};

impl ExplorerApp {
    /// Reads the Mouse double-click window from the snapshot; the same reader the desktop and finder use.
    pub(crate) fn apply_double_click(&mut self, snapshot: &SettingsSnapshot) {
        self.double_click =
            Duration::from_millis(flamewm_api::pointer_controls::double_click_ms(snapshot));
    }

    /// Applies the snapshot's icon theme, resolved from `iconTheme` and `appearance` exactly as the
    /// shell and desktop do, so a dark appearance loads the dark Breeze set. The generation advances
    /// only when the effective theme name changes, so unrelated settings never purge caches or
    /// rebuild the mime worker's icon index; an open chooser is purged immediately.
    pub(crate) fn apply_icon_theme(&mut self, snapshot: &SettingsSnapshot) -> bool {
        let theme = Some(flamewm_integrations_linux::icons::resolve_icon_theme(
            flamewm_api::settings::text_value(snapshot, "iconTheme").unwrap_or_default(),
            flamewm_api::settings::text_value(snapshot, "appearance").unwrap_or_default(),
        ));
        // Folder thumbnails follow the accent too, so this runs before the theme-only early return.
        if thumbs::set_folder_style(
            theme.as_deref(),
            flamewm_ui_core::accent::accent(snapshot).0,
        ) {
            if let Some(queue) = &self.thumb_queue {
                queue.clear();
            }
            self.thumbs.borrow_mut().clear();
            super::projection::forget_written_rows();
        }
        if theme == self.icon_theme {
            return false;
        }
        self.icon_theme = theme;
        self.icon_theme_generation = self.icon_theme_generation.wrapping_add(1);
        if let Some(chooser) = self.chooser.as_ref() {
            chooser.set_icon_theme_generation(self.icon_theme_generation);
        }
        // The worker also needs the new theme when discovery is still in flight:
        // its queued Discover carries the generation captured before this change.
        if self.chooser.is_some() || self.chooser_loading {
            let _ = self.chooser_tx.send(ChooserJob::Theme {
                generation: self.icon_theme_generation,
                icon_theme: self.icon_theme.clone(),
            });
        }
        true
    }

    pub(crate) fn new(
        initial: PathBuf,
        tx: Sender<WorkerJob>,
        scan_tx: Sender<WorkerJob>,
        chooser_tx: Sender<ChooserJob>,
    ) -> Self {
        let home = home_dir();
        let trash_base = std::env::var_os("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| home_dir_opt().map(|home| home.join(".local/share")))
            .map(|data| data.join("Trash"));
        let mut app = Self {
            model: Explorer::new(initial),
            tx,
            scan_tx,
            pending_navigation: None,
            pending_directory_dirty: false,
            pending_directory_names: None,
            chooser_tx,
            chooser: None,
            convert_picker: None,
            thumbs: RefCell::new(Thumbnails::default()),
            thumb_queue: None,
            thumb_bound: RefCell::new([None; ROW_SLOTS]),
            grid_thumb_bound: RefCell::new([None; ROW_SLOTS]),
            hidden: thumbs::HiddenCache::default(),
            hidden_timer: None,
            chooser_loading: false,
            chooser_request: 0,
            places: Vec::new(),
            context: None,
            edit: None,
            field: flamewm_explorer::TextField::default(),
            rename_target: None,
            bulk_rename: None,
            pending_selection: None,
            removal_paths: Vec::new(),
            op_path: None,
            theme: ExplorerTheme::default(),
            icon_theme: None,
            icon_theme_generation: 0,
            window: (WINDOW_WIDTH as f32, WINDOW_HEIGHT as f32),
            last_click: None,
            double_click: Duration::from_millis(u64::from(
                flamewm_api::settings::DEFAULT_DOUBLE_CLICK_MS,
            )),
            progress: None,
            job_view: None,
            job_view_tried: false,
            job_path: None,
            job_notice: Default::default(),
            context_on_entry: false,
            rubber: None,
            activity: None,
            busy: false,
            row_drag: None,
            drop_folder: None,
            file_drag_out: None,
            ark_extracts: Vec::new(),
            drop_zones: Vec::new(),
            spring: Default::default(),
            cancel: CancellationToken::new(),
            menu_overflow: false,
            view_menu_open: false,
            context_scroll: 0,
            glide: RowGlide::default(),
            scroll_origin: 0,
            scroll_ticking: false,
            scroll_timer: None,
            list_dirty: false,
            close_requested: false,
            resize_gate: ResizeGate::default(),
            resize_flush_scheduled: false,
            rubber_gate: flamewm_desktop_core::rubber_gate::RubberGate::default(),
            rubber_deferred: false,
            rubber_flush_scheduled: false,
            widths: Widths::default(),
            show_type: false,
            view_mode: prefs::ViewMode::default(),
            col_drag: None,
            scroll_drag: None,
            column_sort: ColumnSort::default(),
            saved_prefs: prefs::Prefs::default(),
            typed: String::new(),
            typed_at: None,
            dialog: None,
            dialog_focus: 0,
            dialog_press: None,
            ark: archive::find_ark().is_some(),
            search: None,
            search_id: 0,
            search_text: String::new(),
            search_running: false,
            search_paths: None,
            watch: None,
            watched: None,
            device_watch: None,
            context_place: None,
            context_field: false,
            menu_shift: Default::default(),
            field_drag: false,
            field_click: None,
            trash_base,
            places_gen: 0,
            unmounted: Vec::new(),
            space: RefCell::new(view::SpaceCache::default()),
            events: None,
            system_spent: None,
            remote: RemoteFs::new(RemoteConfig::default()),
            remote_cancel: None,
            remote_download: None,
            remote_download_gen: 0,
            host_key_probe_gen: 0,
            size_gen: 0,
            properties_request: 0,
            remote_recent: prefs::load_recent(&prefs::config_dir()),
            deferred_transfer: None,
        };
        // Quick sidebar only: no mount table or GVFS listing before the first frame.
        app.places = build_places_quick(&home, &[], app.trash_base.as_ref());
        app
    }

    /// Built-in and bookmark places, plus the Trash folder just before mounted devices.
    pub(crate) fn reload_places(&mut self) {
        self.places = build_places(&home_dir(), &self.unmounted, self.trash_base.as_ref());
    }

    /// Rebuilds the sidebar on a worker: `/proc/self/mountinfo`, the GTK bookmark file, the
    /// `is_dir` stat of every mount point and the GVFS share listing are filesystem reads that can
    /// block on a slow or stale network mount. The UI only stores the finished list, and a result
    /// from an older request is dropped by its generation. Startup (no event channel yet) builds
    /// synchronously so the first projection already has its places.
    pub(crate) fn reload_places_async(&mut self) {
        if self.events.is_none() {
            self.reload_places();
            return;
        }
        self.places_gen += 1;
        let generation = self.places_gen;
        let home = home_dir();
        let trash_base = self.trash_base.clone();
        let unmounted = self.unmounted.clone();
        // No worker could be started (the wake pipe refused a clone): build the list in place instead.
        if !self.spawn_background(move || WorkerResult::Places {
            generation,
            list: build_places(&home, &unmounted, trash_base.as_ref()),
        }) {
            self.reload_places();
        }
    }

    /// Runs `job` on the shared background lanes and wakes the UI with its result. Used for lsblk,
    /// udisks2 and sidebar rebuilds, which can block: the thread is reused, so a request no longer
    /// pays for a spawn (and a resize burst no longer creates one thread per deferred flush).
    /// Returns false when no worker was started (no event loop, or the wake pipe refused a clone);
    /// `job` is then dropped unrun, so callers that must still do the work run it themselves.
    pub(crate) fn spawn_background(
        &self,
        job: impl FnOnce() -> WorkerResult + Send + 'static,
    ) -> bool {
        let Some((tx, wake)) = self.events.as_ref() else {
            return false;
        };
        let (tx, Ok(mut wake)) = (tx.clone(), wake.try_clone()) else {
            return false;
        };
        aux_pool().submit(move || {
            if tx.send(job()).is_ok() {
                let _ = wake.write_all(&[1]);
            }
        });
        true
    }

    /// Focus loss can drop the button release, so an open rubber-band drag is cancelled here.
    pub(crate) fn focus_lost(&mut self) {
        if self.rubber.take().is_some() {
            self.model.tab_mut().band_cancel();
        }
        // The Shift release may have happened while another window had focus: count Shift as up.
        if self.menu_shift.focus_lost() {
            super::projection::note_state_change();
        }
    }
    /// Relists once for every directory change deferred by a cover, a running job, an open dialog or a
    /// navigation. Called on uncover, after every UI event and after every worker wake, so a deferral
    /// ends as soon as its blocker clears (a dialog closed, a failed batch that completed nothing).
    /// Pure repaint work stays skipped while covered: a covered window keeps its change pending.
    pub(crate) fn relist_deferred_if_idle(&mut self) {
        if self.hidden.is_hidden() || !self.pending_directory_dirty {
            return;
        }
        let idle = self.pending_navigation.is_none() && !self.busy && self.dialog.is_none();
        if idle {
            self.request_listing();
        }
    }

    /// Window visibility. A covered window keeps its decoded rows through one short grace (a quick
    /// alt-tab back stays warm), then drops the cache and abandons queued decodes. One long-lived
    /// grace thread serves every hidden period. The shared `GraceClock` keeps at most one request
    /// outstanding and measures the grace from the first covered moment, so repeated covers do not
    /// queue sleeps and an uncover cancels the pending drop.
    pub(crate) fn visibility(&mut self, obscured: bool) {
        let now = Instant::now();
        self.hidden.set_hidden(obscured, now);
        if !obscured {
            self.hidden.grace_uncover();
            // Uncover resumes any display scan that the grace parked. A parked walk keeps its progress.
            self.set_display_scans_paused(false);
            self.relist_deferred_if_idle();
            return;
        }
        if self.hidden_timer.is_none() {
            let events = self
                .events
                .as_ref()
                .and_then(|(tx, wake)| Some((tx.clone(), wake.try_clone().ok()?)));
            self.hidden_timer = Some(spawn_hidden_grace(self.hidden.grace_clock(), move || {
                if let Some((tx, wake)) = &events
                    && tx.send(WorkerResult::HiddenCacheDue).is_ok()
                    && let Ok(mut wake) = wake.try_clone()
                {
                    let _ = wake.write_all(&[1]);
                }
                true
            }));
        }
        if self.hidden.grace_cover(now)
            && let Some(timer) = self.hidden_timer.as_ref()
        {
            let _ = timer.send(());
        }
    }

    /// Parks or resumes the display-only scans: the filename search walk and the Properties folder size.
    /// Called with `true` only after the hidden-cache grace (see `HiddenCacheDue`), so a quick alt-tab
    /// never parks them. File operations (copy, move, delete, extract, remote) are not touched here.
    pub(crate) fn set_display_scans_paused(&mut self, paused: bool) {
        if let Some(search) = self.search.as_mut() {
            search.set_paused(paused);
        }
        if let Some(Dialog::Properties { cancel, .. }) = self.dialog.as_ref() {
            cancel.set_paused(paused);
        }
    }

    /// Lists unmounted devices on a worker. Remounting remembered drives is the session's job, not the explorer's.
    pub(crate) fn refresh_devices(&self) {
        self.spawn_background(move || WorkerResult::Devices(bookmarks::unmounted_devices()));
    }

    /// Window close: cancel whatever is running and make sure no staging output
    /// survives the process. The worker owns the filesystem work and observes the
    /// cancel per chunk, so waiting on the staging registry is the proof that the
    /// cancelled transfer left nothing behind.
    pub(crate) fn close(&mut self) {
        self.finish_task_progress();
        if self.busy {
            self.cancel.cancel();
            self.model.status = "Cancelling…".into();
            let idle = jobs::await_staging_idle(Duration::from_secs(5));
            if !idle {
                eprintln!(
                    "flamewm-explorer: transfer did not stop within 5s; removing staging output"
                );
            }
        }
        let swept = jobs::cleanup_staging();
        if swept > 0 {
            eprintln!("flamewm-explorer: removed {swept} partial transfer entr(y/ies)");
        }
    }

    /// Starts the live device signal: udev block events and mount-table changes reload the sidebar.
    pub(crate) fn watch_devices(&mut self) {
        self.device_watch = self.events.as_ref().and_then(|(tx, wake)| {
            let (tx, wake) = (tx.clone(), wake.try_clone().ok()?);
            DeviceWatch::spawn(move || {
                if tx.send(WorkerResult::DevicesChanged).is_ok() {
                    let _ = (&wake).write_all(&[1]);
                }
            })
            .ok()
        });
    }
}

/// Sidebar list shared by the synchronous startup build and the background rebuild.
fn build_places(
    home: &Path,
    unmounted: &[bookmarks::BlockDevice],
    trash_base: Option<&PathBuf>,
) -> Vec<Place> {
    with_trash(places(home, unmounted), trash_base)
}

/// The first-frame sidebar: `build_places` without the mount table and GVFS shares (see `places_quick`).
fn build_places_quick(
    home: &Path,
    unmounted: &[bookmarks::BlockDevice],
    trash_base: Option<&PathBuf>,
) -> Vec<Place> {
    with_trash(places_quick(home, unmounted), trash_base)
}

fn with_trash(mut list: Vec<Place>, trash_base: Option<&PathBuf>) -> Vec<Place> {
    let Some(trash_base) = trash_base else {
        return list;
    };
    // Trash sits at the end of the Places group, as in the mock.
    let trash = Place {
        name: "Trash".into(),
        path: trash_base.join("files"),
        removable: false,
        group: PlaceGroup::Places,
        icon: "trash",
        device: None,
    };
    let at = list
        .iter()
        .rposition(|p| p.group == PlaceGroup::Places)
        .map_or(0, |i| i + 1);
    list.insert(at, trash);
    list
}
