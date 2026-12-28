use super::*;
use crate::settings_jobs::JobFollow;
use flamewm_api::settings::SettingsChange;

impl<T: ControlTransport> SettingsApplication<T> {
    pub fn poll_background(&mut self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        let mut completion_errors: Vec<String> = self.poll_open_uri().err().into_iter().collect();
        if let Err(error) = self.poll_settings_refresh(document) {
            completion_errors.push(error);
        }
        // Jobs and authoritative writes still land while hidden; only the invisible node writes
        // move to the uncover frame.
        let jobs_changed = self.poll_theme_jobs();
        let fonts_changed = self.poll_font_scan();
        // A failed read keeps the last-good label; only a successful, different label is projected.
        let label_changed = file_manager::apply_probe(
            &mut self.file_manager_label,
            self.file_manager_probe
                .poll()
                .map(|outcome| outcome.unwrap_or_else(|reason| Err(reason.to_owned()))),
        );
        // A probe that produced no value still ends the "running" line, with its reason.
        let gpu_changed = match self.render_probe_worker.poll() {
            Some(outcome) => {
                self.render_probe =
                    Some(outcome.unwrap_or_else(|reason| format!("GPU check: {reason}")));
                true
            }
            None => false,
        };
        // Drag acknowledgements land here, woken by the same completion source as other jobs.
        let (drag_changed, drag_errors) = self.poll_drag_writes();
        completion_errors.extend(drag_errors);
        // A released brightness or scale ends its hold on the WM's publish or at the timeout.
        let holds_changed = self.expire_output_holds();
        // Control-worker replies adopt the state their jobs left, in queue order.
        let (job_changed, job_errors) = self.poll_settings_jobs();
        completion_errors.extend(job_errors);
        // Startup and Default Applications reads land here, woken by the same completion source.
        let xdg_changed = self.xdg_cache.get_mut().poll();
        if let Err(error) = self.poll_display_prompt() {
            completion_errors.push(error);
        }
        if !self.obscured {
            if job_changed {
                // A job reply can move the display pages, the shortcuts or the cursor theme. `settle`
                // projects them, as the reactive reads did before they moved to the worker, and
                // records the projected cache.
                if let Err(error) = self.settle(document) {
                    completion_errors.push(error);
                }
            } else if jobs_changed || fonts_changed || drag_changed || holds_changed || xdg_changed
            {
                match self.sync(document) {
                    Ok(()) => {
                        if drag_changed {
                            // A drag acknowledgement adopts a snapshot outside `settle`.
                            self.note_settled();
                        }
                    }
                    Err(error) => completion_errors.push(error),
                }
            } else {
                if label_changed
                    && let Err(error) =
                        document.text_ref("file-manager-value", &self.file_manager_label)
                {
                    completion_errors.push(error);
                }
                if gpu_changed && let Err(error) = self.sync_render_backend(document) {
                    completion_errors.push(error);
                }
            }
        }
        let result = self
            .wallpaper_chooser
            .as_mut()
            .and_then(file_chooser::WallpaperChooserWorker::poll);
        if let Some(result) = result {
            self.wallpaper_chooser = None;
            let mut wallpaper_changed = false;
            match result {
                Ok(Some(path)) => {
                    self.flush_drag_writes()?;
                    let applied = match import_for_setting(self.chooser_target.media_kind(), &path)
                    {
                        Ok(managed) => match self.chooser_target {
                            // The first write lands before the mode write, so a failed
                            // mode write is still a partial apply that must resync the UI.
                            ChooserTarget::Wallpaper => {
                                // One transaction: the image and its mode land together, and the
                                // old copy is released once the reply shows what names it.
                                let previous = self.text_setting("wallpaper").unwrap_or_default();
                                let changes = vec![
                                    SettingsChange {
                                        key: "wallpaper".to_owned(),
                                        value: Some(SettingValue::Text(managed.clone())),
                                    },
                                    SettingsChange {
                                        key: "wallpaperMode".to_owned(),
                                        value: Some(SettingValue::Text("custom".to_owned())),
                                    },
                                ];
                                let follow = JobFollow::ReleaseManaged {
                                    key: "wallpaper".to_owned(),
                                    previous,
                                    managed: managed.clone(),
                                };
                                self.submit_settings_changes(changes, follow)
                            }
                            ChooserTarget::LockBackground => self
                                .replace_managed_copy("lockBackgroundImage", managed)
                                .and_then(|()| {
                                    wallpaper_changed = true;
                                    self.apply_text("lockBackgroundMode", "custom".to_owned())
                                }),
                            ChooserTarget::Avatar => {
                                self.replace_managed_copy("avatarImage", managed)
                            }
                            ChooserTarget::StartIcon => {
                                self.replace_managed_copy("customStartIcon", managed)
                            }
                        },
                        Err(error) => Err(error),
                    };
                    match applied {
                        Ok(()) => wallpaper_changed = true,
                        Err(error) => completion_errors.push(error),
                    }
                }
                Ok(None) => {}
                Err(error) => completion_errors.push(error),
            }
            if wallpaper_changed && !self.obscured {
                self.settle(document)?;
            }
        }
        if completion_errors.is_empty() {
            Ok(())
        } else {
            Err(completion_errors.join("; "))
        }
    }
}
