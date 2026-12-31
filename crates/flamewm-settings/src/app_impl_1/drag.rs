use super::*;
use crate::output_hold::OutputHold;
use crate::settings_jobs::JobFollow;
use flamewm_settings_core::SettingsJob;

impl<T: ControlTransport> SettingsApplication<T> {
    /// Drag preview is display-local and never persists until the pointer releases,
    /// including release outside the original slider bounds.
    /// Drags the selected external output's brightness. Motion previews on the track, and release
    /// submits one absolute level. A panel, or no selection, has no target, so a press does nothing.
    pub(crate) fn handle_display_brightness_drag(
        &mut self,
        event: &UiActionEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if event.button != 1 {
            return Ok(());
        }
        match event.phase {
            UiActionPhase::Press => {
                let Some(connector) = self.selected_brightness_connector() else {
                    return Ok(());
                };
                self.brightness_drag = Some(connector);
            }
            UiActionPhase::Motion | UiActionPhase::Release => {
                let Some(connector) = self.brightness_drag.clone() else {
                    return Ok(());
                };
                let Some(text) = event.text.as_deref() else {
                    if event.phase == UiActionPhase::Release {
                        self.brightness_drag = None;
                        return self.settle(document);
                    }
                    return Ok(());
                };
                let percent = match display_brightness_from_slider(text) {
                    Ok(percent) => percent,
                    Err(error) if event.phase == UiActionPhase::Release => {
                        self.brightness_drag = None;
                        return self.settle_slider_release(Err(error), document);
                    }
                    Err(error) => return Err(error),
                };
                if event.phase == UiActionPhase::Release {
                    self.brightness_drag = None;
                    // Read before the write: a synchronous write moves the cache at once.
                    let baseline = self.client.output_brightness_percent(&connector);
                    let write = self.submit_job(
                        SettingsJob::SetOutputBrightness {
                            connector: connector.clone(),
                            percent,
                        },
                        JobFollow::None,
                    );
                    if write.is_ok() {
                        self.brightness_hold = Some(OutputHold::new(
                            connector,
                            baseline,
                            percent,
                            Instant::now(),
                        ));
                    }
                    return self.settle_slider_release(write, document);
                }
                self.sync_display_brightness(document, Some(percent))?;
            }
            UiActionPhase::Hover => {}
        }
        Ok(())
    }

    pub(crate) fn handle_display_scale_drag(
        &mut self,
        event: &UiActionEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if event.button != 1 {
            return Ok(());
        }
        match event.phase {
            UiActionPhase::Press => {
                let (id, generation, value) = self.scale_selection()?;
                self.scale_drag = Some((id, generation, value));
                self.scale_slider_focused = true;
            }
            UiActionPhase::Motion | UiActionPhase::Release => {
                let Some((id, generation, _)) = self.scale_drag.clone() else {
                    return Ok(());
                };
                let Some(text) = event.text.as_deref() else {
                    if event.phase == UiActionPhase::Release {
                        self.scale_drag = None;
                        return self.settle(document);
                    }
                    return Ok(());
                };
                let percent = match display_scale_from_slider(text) {
                    Ok(percent) => percent,
                    Err(error) if event.phase == UiActionPhase::Release => {
                        self.scale_drag = None;
                        return self.settle_slider_release(Err(error), document);
                    }
                    Err(error) => return Err(error),
                };
                if event.phase == UiActionPhase::Release {
                    self.scale_drag = None;
                    let write = match self.scale_selection() {
                        Ok((current_id, current_generation, current_scale))
                            if current_id == id && current_generation == generation =>
                        {
                            if percent == current_scale {
                                Ok(())
                            } else {
                                let write = self.submit_job(
                                    SettingsJob::SetShellScale {
                                        output: id.clone(),
                                        percent,
                                    },
                                    JobFollow::None,
                                );
                                if write.is_ok() {
                                    self.scale_hold = Some(OutputHold::new(
                                        id.clone(),
                                        Some(current_scale),
                                        percent,
                                        Instant::now(),
                                    ));
                                }
                                write
                            }
                        }
                        Ok(_) => Err("display topology changed during scale adjustment".to_owned()),
                        Err(error) => Err(error),
                    };
                    return self.settle_slider_release(write, document);
                }
                self.scale_drag = Some((id, generation, percent));
                self.sync_display_scale(document, Some(percent))?;
            }
            UiActionPhase::Hover => {}
        }
        Ok(())
    }

    pub(crate) fn scale_selection(&self) -> Result<(OutputId, u64, u16), String> {
        let snapshot = self
            .client
            .displays()
            .ok_or("display snapshot unavailable")?;
        let output = self.selected_display().ok_or("no selected display")?;
        Ok((
            output.id.clone(),
            snapshot.generation,
            output.shell_scale_percent,
        ))
    }

    /// Drag of a stepped integer slider (`INTEGER_SLIDERS`). Values follow each motion; writes are
    /// coalesced except taskbar size, which previews locally and commits only on release.
    pub(crate) fn handle_integer_slider_drag(
        &mut self,
        slider: &'static IntegerSlider,
        event: &UiActionEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if !matches!(event.phase, UiActionPhase::Motion | UiActionPhase::Release) {
            return Ok(());
        }
        if self.setting_value(slider.key).is_none() {
            return self.refuse_unread_drag(event.phase, document);
        }
        let Some(text) = event.text.as_deref() else {
            return Ok(());
        };
        let value = match integer_slider_from_text(text, slider) {
            Ok(value) => value,
            Err(error) if event.phase == UiActionPhase::Release => {
                self.drag_preview = None;
                return self.settle_slider_release(Err(error), document);
            }
            Err(error) => return Err(error),
        };
        let changed = self.desired_number(slider.key) != Some(value);
        if event.phase == UiActionPhase::Motion {
            self.error = None;
            self.drag_preview = Some((slider.key, value));
            if slider.key != "taskbarHeight" && changed && self.drag_write_due(slider.key) {
                self.write_drag_value(slider.key, SettingValue::Integer(value))?;
            }
            return project_slider(
                document,
                slider.slug,
                slider.minimum,
                slider.maximum,
                slider.unit,
                value,
            );
        }
        self.drag_preview = None;
        let sent = self.drag_write.take().is_some();
        let write = if slider.key == "taskbarHeight" {
            self.submit_job(
                SettingsJob::SetTaskbarHeight(
                    u16::try_from(value).map_err(|_| "taskbar size out of range")?,
                ),
                JobFollow::None,
            )
        } else if drag_release_writes(changed, sent) {
            self.release_drag_write(slider.key, value, SettingValue::Integer(value))
        } else {
            Ok(())
        };
        self.settle_slider_release(write, document)
    }

    /// The native range drag reports the pointer as `text` (0..=100) on every
    /// Motion and on the final Release, even when the pointer left the track.
    pub(crate) fn handle_animation_speed_drag(
        &mut self,
        event: &UiActionEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if !matches!(event.phase, UiActionPhase::Motion | UiActionPhase::Release) {
            return Ok(());
        }
        if self.setting_value("animationSpeed").is_none() {
            return self.refuse_unread_drag(event.phase, document);
        }
        let Some(text) = event.text.as_deref() else {
            return Ok(());
        };
        let speed = match animation_speed_from_slider(text) {
            Ok(speed) => speed,
            Err(error) if event.phase == UiActionPhase::Release => {
                self.drag_preview = None;
                return self.settle_slider_release(Err(error), document);
            }
            Err(error) => return Err(error),
        };
        let changed = self.desired_number("animationSpeed") != Some(speed);
        if event.phase == UiActionPhase::Motion {
            // The pill, fill and thumb follow every pointer sample from the preview; the
            // authoritative write is coalesced, so a drag sends one transaction per interval
            // instead of one blocking round trip per sample.
            self.error = None;
            self.drag_preview = Some(("animationSpeed", speed));
            if changed && self.drag_write_due("animationSpeed") {
                self.write_drag_value("animationSpeed", SettingValue::Integer(speed))?;
            }
            return self.sync_animation_speed(document);
        }
        self.drag_preview = None;
        let sent = self.drag_write.take().is_some();
        let write = if drag_release_writes(changed, sent) {
            self.release_drag_write("animationSpeed", speed, SettingValue::Integer(speed))
        } else {
            Ok(())
        };
        self.settle_slider_release(write, document)
    }

    /// Live drag for settings sliders: the native track reports 0..=100 on Motion and Release.
    /// The taskbar opacity slider is inert while the taskbar inherits its material.
    pub(crate) fn handle_glass_slider_drag(
        &mut self,
        slider: &GlassSlider,
        event: &UiActionEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if !matches!(event.phase, UiActionPhase::Motion | UiActionPhase::Release) {
            return Ok(());
        }
        if self.setting_value(slider.key).is_none() {
            return self.refuse_unread_drag(event.phase, document);
        }
        let Some(text) = event.text.as_deref() else {
            return Ok(());
        };
        if slider.key == "taskbarOpacityPercent" && self.taskbar_inherits() {
            // The row is hidden while the taskbar inherits its material: never write, and do not
            // leave a preview or throttle marker behind if the mode changed mid-drag.
            if event.phase == UiActionPhase::Release {
                self.drag_preview = None;
                self.drag_write = None;
            }
            return Ok(());
        }
        let value = match glass_slider_value(text, slider) {
            Ok(value) => value,
            Err(error) if event.phase == UiActionPhase::Release => {
                self.drag_preview = None;
                return self.settle_slider_release(Err(error), document);
            }
            Err(error) => return Err(error),
        };
        let changed = self.desired_number(slider.key) != Some(value);
        if event.phase == UiActionPhase::Motion {
            // The slider redraws from the preview on every sample; the blocking
            // control write is coalesced so a drag is not one round trip per pointer sample.
            self.error = None;
            self.drag_preview = Some((slider.key, value));
            if changed && self.drag_write_due(slider.key) {
                let percent =
                    u8::try_from(value).map_err(|_| "settings slider value out of range")?;
                self.write_drag_value(slider.key, SettingValue::Percent(percent))?;
            }
            return self.sync_glass_slider(document, slider, value);
        }
        self.drag_preview = None;
        let sent = self.drag_write.take().is_some();
        let write = if drag_release_writes(changed, sent) {
            match u8::try_from(value) {
                Ok(percent) => {
                    self.release_drag_write(slider.key, value, SettingValue::Percent(percent))
                }
                Err(_) => Err("settings slider value out of range".to_owned()),
            }
        } else {
            Ok(())
        };
        self.settle_slider_release(write, document)
    }

    /// A slider whose value is unread is inert: a drag makes no preview and no write. A release
    /// still ends the gesture, so its throttle marker and the page settle.
    fn refuse_unread_drag(
        &mut self,
        phase: UiActionPhase,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        self.drag_preview = None;
        if phase != UiActionPhase::Release {
            return Ok(());
        }
        self.drag_write = None;
        self.settle_slider_release(Ok(()), document)
    }

    /// A live drag sends at most one authoritative write per interval; the release path is never
    /// throttled, so the final value is always written.
    fn drag_write_due(&mut self, key: &'static str) -> bool {
        let now = monotonic_now_ms();
        if !drag_write_is_due(self.drag_write, key, now) {
            return false;
        }
        self.drag_write = Some((key, now));
        true
    }

    /// Starts the off-thread drag writer. Fixture runs keep every write on the synchronous path,
    /// and so does a writer that fails to start.
    pub(crate) fn start_drag_writer(&mut self) {
        if std::env::var_os(crate::fixture_transport::FIXTURE_ENV).is_some() {
            return;
        }
        self.drag_writer = crate::control::DragWriter::start().ok();
    }

    /// Sends one live drag write to the writer thread. Without a writer it is applied
    /// synchronously. Returns `true` when the write is queued and its acknowledgement will land.
    pub(crate) fn write_drag_value(
        &mut self,
        key: &'static str,
        value: SettingValue,
    ) -> Result<bool, String> {
        // A discrete write still queued on the control worker lands first: this sample follows it on
        // the worker's queue instead of racing it on the writer's own connection.
        // A deferred discrete write also goes first: this sample queues behind it, never ahead.
        let writer = self
            .drag_writer
            .as_ref()
            .filter(|_| self.queued_settings.is_empty() && self.deferred_writes.is_empty());
        let Some(writer) = writer else {
            self.submit_job(
                SettingsJob::SetSetting {
                    key: key.to_owned(),
                    value,
                },
                JobFollow::None,
            )?;
            return Ok(false);
        };
        queue_latest(&mut self.drag_pending, key, value.clone());
        if writer.send(key, value) {
            return Ok(true);
        }
        self.fall_back_to_sync_drag_writes()?;
        Ok(false)
    }

    /// The final value of a drag. A queued write keeps `shown` on screen until it is acknowledged,
    /// so the slider does not snap back to the cache for the round trip.
    fn release_drag_write(
        &mut self,
        key: &'static str,
        shown: i64,
        value: SettingValue,
    ) -> Result<(), String> {
        if self.write_drag_value(key, value)? {
            self.drag_preview = Some((key, shown));
        }
        Ok(())
    }

    /// Re-projects after a slider release, even when its write was refused: a drag preview must
    /// never outlive a failed commit. The write error wins over a projection error, so the
    /// refusal is what the user sees.
    pub(super) fn settle_slider_release(
        &mut self,
        write: Result<(), String>,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        let settled = self.settle(document);
        write.and(settled)
    }

    /// Applies every writer reply that has landed. Returns whether the document needs a settle,
    /// plus the errors to show.
    pub(crate) fn poll_drag_writes(&mut self) -> (bool, Vec<String>) {
        let mut changed = false;
        let mut errors = Vec::new();
        while let Some(writer) = self.drag_writer.as_ref() {
            match writer.try_recv() {
                Ok(reply) => self.absorb_drag_reply(reply, &mut changed, &mut errors),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    changed = true;
                    if let Err(error) = self.fall_back_to_sync_drag_writes() {
                        errors.push(error);
                    }
                    break;
                }
            }
        }
        // A writer that stays silent past the flush window is dropped, so the writes waiting on it
        // are not held forever. Checked here, on each poll: the UI thread never blocks on it.
        let silent = self
            .drag_flush_started
            .is_some_and(|since| since.elapsed() >= crate::control::DRAG_FLUSH_TIMEOUT);
        if silent && self.drag_writer.is_some() && !self.drag_pending.is_empty() {
            changed = true;
            if let Err(error) = self.fall_back_to_sync_drag_writes() {
                errors.push(error);
            }
        }
        errors.extend(self.release_deferred_writes());
        (changed, errors)
    }

    /// Never waits on the writer. Replies that have already landed are absorbed now, so the
    /// acknowledgements a following write depends on are applied. A write still in flight is not
    /// waited for: a discrete write submitted after this call is deferred by `submit_job` until the
    /// writer acknowledges, and released by `poll_drag_writes`. This keeps the UI thread free while
    /// a writer is slow or silent, and keeps each write behind the drag writes queued before it.
    /// Refused writes land in `self.error`; they never abort the unrelated caller.
    pub(crate) fn flush_drag_writes(&mut self) -> Result<(), String> {
        let (_, errors) = self.poll_drag_writes();
        if let Some(error) = errors.into_iter().next() {
            self.error = Some(error);
        }
        Ok(())
    }

    fn absorb_drag_reply(
        &mut self,
        reply: crate::control::DragWriteReply,
        changed: &mut bool,
        errors: &mut Vec<String>,
    ) {
        use crate::control::DragWriteReply;
        use flamewm_settings_core::DragWriteOutcome;
        if matches!(reply, DragWriteReply::Idle) {
            return;
        }
        *changed = true;
        match reply {
            DragWriteReply::Idle => {}
            DragWriteReply::Unavailable(_) => {
                // The writer never connected or stopped: finish its queue synchronously.
                if let Err(error) = self.fall_back_to_sync_drag_writes() {
                    errors.push(error);
                }
            }
            DragWriteReply::Outcome(DragWriteOutcome::Applied {
                key,
                value,
                snapshot,
            }) => {
                self.settle_drag_pending(&key, &value);
                self.client.adopt_settings(snapshot);
            }
            DragWriteReply::Outcome(DragWriteOutcome::Failed { key, value, error }) => {
                self.settle_drag_pending(&key, &value);
                // The refused value may have left the cache behind the server: resync it on the
                // control worker, never on this thread. The write error is the one the user
                // needs; a resync that cannot be queued is reported with it.
                match self.submit_job(SettingsJob::RefreshSettings, JobFollow::None) {
                    Ok(()) => errors.push(error),
                    Err(resync) => errors.push(format!("{error} (resync failed: {resync})")),
                }
            }
        }
    }

    /// Forgets an acknowledged value unless a newer one was queued behind it. The preview is
    /// released once nothing is queued and the drag has ended.
    fn settle_drag_pending(&mut self, key: &str, value: &SettingValue) {
        remove_acknowledged(&mut self.drag_pending, key, value);
        if self.drag_pending.is_empty() && self.drag_write.is_none() {
            self.drag_preview = None;
        }
    }

    /// Stops the writer and applies every unacknowledged value synchronously, in arrival order.
    /// The authoritative revision is read first, because the writer may have landed writes the
    /// cache has not seen.
    fn fall_back_to_sync_drag_writes(&mut self) -> Result<(), String> {
        static LOGGED: std::sync::Once = std::sync::Once::new();
        LOGGED.call_once(|| {
            eprintln!("flamewm-settings: drag writer unavailable; drag writes run synchronously");
        });
        self.drag_writer = None;
        let pending = std::mem::take(&mut self.drag_pending);
        if self.drag_write.is_none() {
            self.drag_preview = None;
        }
        if pending.is_empty() {
            return Ok(());
        }
        // Queued on the control worker like every other write, so these cannot overtake a write
        // already queued there, and the worker's cache sees them.
        if self.settings_worker.is_none() {
            // Without a worker the writes run here, and the batch re-reads once first, as it did
            // before the worker existed.
            self.client.refresh_settings().map_err(control_error)?;
        }
        let mut first_error = None;
        // These are older than any write deferred behind them, so they go straight to the worker,
        // then the deferred writes follow in their original order.
        for (key, value) in pending {
            let job = SettingsJob::SetSetting { key, value };
            if let Err(error) = self.submit_job_now(job, JobFollow::None) {
                first_error.get_or_insert(error);
            }
        }
        for error in self.release_deferred_writes() {
            first_error.get_or_insert(error);
        }
        first_error.map_or(Ok(()), Err)
    }

    /// The value a live drag currently shows, before its coalesced write lands.
    pub(crate) fn drag_value(&self, key: &str) -> Option<i64> {
        self.drag_preview
            .as_ref()
            .filter(|(preview_key, _)| *preview_key == key)
            .map(|(_, value)| *value)
    }

    /// The latest value this client intends for `key`: an unacknowledged queued write wins over
    /// the cache, so dragging back to the cached value still supersedes the queued one.
    fn desired_number(&self, key: &str) -> Option<i64> {
        self.drag_pending
            .iter()
            .rev()
            .find_map(|(queued, value)| match value {
                SettingValue::Percent(percent) if queued.as_str() == key => {
                    Some(i64::from(*percent))
                }
                SettingValue::Integer(integer) if queued.as_str() == key => Some(*integer),
                _ => None,
            })
            .or_else(|| self.number_setting(key))
    }
}

/// Whether a live Motion sample may send its coalesced write now. `last` is the key and time of
/// the previous write in this drag. Another key, or no earlier write, is always due.
fn drag_write_is_due(last: Option<(&str, u64)>, key: &str, now: u64) -> bool {
    match last {
        Some((last_key, last_ms)) if last_key == key => {
            now.wrapping_sub(last_ms) >= SLIDER_WRITE_INTERVAL_MS
        }
        _ => true,
    }
}

/// Whether a drag Release writes. A throttled Motion sample changes no cache, so a drag that
/// already sent a write must still send its final value: the cached snapshot may match the
/// final value while the authoritative setting holds an earlier sample.
fn drag_release_writes(changed: bool, sent_during_drag: bool) -> bool {
    changed || sent_during_drag
}

#[cfg(test)]
mod drag_write_tests;
