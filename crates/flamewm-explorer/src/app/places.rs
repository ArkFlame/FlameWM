use super::super::*;

impl ExplorerApp {
    pub(crate) fn context_place_path(&self) -> Option<PathBuf> {
        self.context_place
            .and_then(|i| self.places.get(i))
            .map(|p| p.path.clone())
    }

    pub(crate) fn is_bookmark(&self, index: usize) -> bool {
        self.places.get(index).is_some_and(|p| {
            p.group == PlaceGroup::Pinned && !p.removable && !self.is_trash_files(&p.path)
        })
    }

    /// True when `path` is a Trash `files` folder: the home Trash, or a per-mount Trash row of the sidebar.
    /// Compared without building a `PathBuf`, since the projection asks on every full pass.
    pub(crate) fn is_trash_files(&self, path: &Path) -> bool {
        let home = path.parent() == self.trash_base.as_deref()
            && path
                .file_name()
                .is_some_and(|name| name.to_str() == Some("files"));
        home || self
            .places
            .iter()
            .any(|place| place.icon == "trash" && place.path == path)
    }

    /// Edits the GTK bookmarks file atomically; the sidebar is rebuilt from the saved file.
    pub(crate) fn mutate_bookmark(
        &mut self,
        path: &Path,
        edit: impl FnOnce(&mut Vec<bookmarks::Bookmark>, usize) -> bool,
    ) {
        let Some(config) = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| home_dir_opt().map(|home| home.join(".config")))
        else {
            self.model.status = "Bookmark not saved: no config directory".into();
            return;
        };
        let file = bookmarks::bookmarks_file(&config);
        let mut items = bookmarks::load_bookmarks(&file);
        let Some(index) = items.iter().position(|b| b.path == path) else {
            self.model.status = "Bookmark not found".into();
            return;
        };
        if !edit(&mut items, index) {
            return;
        }
        match bookmarks::save_bookmarks(&file, &items) {
            Ok(()) => {
                self.reload_places_async();
                self.model.status = "Places updated".into();
            }
            Err(error) => self.model.status = format!("Places not saved: {error}"),
        }
    }

    /// Mount, unmount or eject a removable device through udisks2 on a worker thread; the outcome is shown in the status strip.
    /// An eject here is a direct user action, so it carries the explicit confirmation the eject gate requires
    /// (`places::eject_device_in`); the drive is still refused while another of its partitions is mounted.
    pub(crate) fn device_action(&mut self, verb: &'static str, device: String, label: String) {
        // A running copy/move resolves its destination paths per file: unmounting underneath it
        // would redirect the remaining writes onto the bare mountpoint on the root filesystem.
        if verb != "mount" && self.refuse_if_busy() {
            return;
        }
        self.model.status = format!(
            "{} {label}…",
            match verb {
                "mount" => "Mounting",
                "unmount" => "Unmounting",
                _ => "Ejecting",
            }
        );
        self.spawn_background(move || {
            // Read the UUID while the device is still present: an eject removes its by-uuid link.
            let uuid = bookmarks::uuid_of(&device);
            // A user unmount or eject is an explicit choice: no automatic remount until the device
            // is replugged or the next login.
            if verb != "mount"
                && let Some(uuid) = uuid.as_deref()
                && let Err(error) =
                    flamewm_integrations_linux::removable_mounts::suppress(uuid, true)
            {
                return WorkerResult::DeviceDone(Err(format!(
                    "Could not record unmount intent for {label}: {error}"
                )));
            }
            // Writes must reach the drive before it is unmounted or powered off: a failed flush refuses the action.
            let flushed = if verb == "mount" {
                Ok(())
            } else {
                bookmarks::flush_mounted(&device)
            };
            let done = match flushed {
                Err(error) => Err(error),
                Ok(()) if verb == "eject" => bookmarks::eject_device_confirmed(&device),
                Ok(()) => bookmarks::udisks_action(verb, &device),
            };
            if let Some(uuid) = uuid.as_deref() {
                let mounted = verb == "mount" && done.is_ok();
                let refused_while_mounted =
                    verb != "mount" && done.is_err() && bookmarks::filesystem_mounted(&device);
                if mounted {
                    bookmarks::set_remembered(uuid, true);
                }
                if (mounted || refused_while_mounted)
                    && let Err(error) =
                        flamewm_integrations_linux::removable_mounts::suppress(uuid, false)
                {
                    eprintln!("removable-mounts: clearing suppression failed: {error}");
                }
            }
            WorkerResult::DeviceDone(match done {
                Ok(_) => Ok(format!(
                    "{} {label}",
                    match verb {
                        "mount" => "Mounted",
                        "unmount" => "Unmounted",
                        _ => "Ejected",
                    }
                )),
                Err(error) => Err(format!("{verb} {label} failed: {error}")),
            })
        });
    }

    /// Opens a place, or mounts a removable device that is present but not mounted.
    pub(crate) fn activate_place(&mut self, index: usize) {
        let Some(place) = self.places.get(index).cloned() else {
            return;
        };
        if place.mounted() {
            self.navigate(place.path);
        } else if let Some(device) = place.device {
            self.device_action("mount", device, place.name);
        }
    }

    /// Free/total bytes of the filesystem behind `path` from the last off-thread sample. A missing
    /// or stale sample queues exactly one worker `statvfs`; the projection never touches the disk
    /// itself, so a stale network mount cannot block a frame.
    pub(crate) fn space_for(&self, path: &Path) -> Option<(u64, u64)> {
        let now = Instant::now();
        let (value, request) = {
            let mut cache = self.space.borrow_mut();
            let value = cache.get(path);
            let request = if self.events.is_some() {
                cache.request(path, now)
            } else {
                None
            };
            (value, request)
        };
        if let Some(request) = request {
            self.spawn_background(move || WorkerResult::Space {
                path: request.clone(),
                value: view::fs_space(&request),
            });
        }
        value
    }

    /// Sidebar button at the right of a device row: eject when mounted, mount when not.
    pub(crate) fn place_button(&mut self, index: usize) {
        let Some(place) = self.places.get(index).cloned() else {
            return;
        };
        let Some(device) = place.device.clone() else {
            return;
        };
        if place.mounted() {
            self.device_action("eject", device, place.name);
        } else {
            self.device_action("mount", device, place.name);
        }
    }
}
