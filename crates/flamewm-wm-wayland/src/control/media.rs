//! Media keys, audio and network drains, and the `NetworkManager` action router.

use super::*;
use flamewm_api::system::BrightnessSnapshot;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use std::time::Instant;

/// While queued writes are unanswered the device still reports the old level, so the next key must
/// step from the newest queued target instead of re-reading that stale observation.
fn step_base(observed: BrightnessSnapshot, queued: Option<u8>) -> BrightnessSnapshot {
    match queued {
        Some(percent) => BrightnessSnapshot {
            percent,
            ..observed
        },
        None => observed,
    }
}

/// Routes one network action to the `NetworkManager` slot. An absent or unreachable provider answers
/// with its own `Unavailable` error; no device is ever fabricated for the shell.
pub(super) fn network_action(
    network: &RefCell<NetworkManagerSlot>,
    action: SystemAction,
    snapshot: &SystemSnapshot,
) -> FlameResult<()> {
    network
        .borrow_mut()
        .perform_action(action, &snapshot.network)
}

/// Publishes the audio service as unavailable so the shell shows the absence, not an empty list.
pub(super) fn mark_audio_unavailable(host: &mut PlatformHost<WaylandDesktop>) {
    host.system_mut().update_audio(AudioSnapshot {
        availability: ServiceAvailability::Unavailable,
        ..AudioSnapshot::default()
    });
}

impl Service {
    /// Alt+Super+D: flips `dock.autoHide` through the same settings path as the X11 flush.
    pub fn toggle_dock_auto_hide(&self) {
        if let Err(error) = self.host.borrow_mut().toggle_dock_auto_hide() {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: dock auto-hide toggle was not applied: {error:?}"
            );
        }
    }

    /// One panel-brightness media key: align the host fence with the device, queue the step on the
    /// reactor-driven system bus, and let the reply drain publish the level the panel reached.
    pub fn media_brightness_key(&self, up: bool) {
        let observed = self.backlight.borrow_mut().snapshot();
        // The action handler's `set_percent` fences against this observation, so it need not
        // re-read sysfs on the libinput path.
        self.backlight
            .borrow()
            .set_observed_generation(observed.generation);
        let queued = self.backlight.borrow().queued_target();
        let base = step_base(observed, queued);
        self.host.borrow_mut().system_mut().update_brightness(base);
        let key = if up {
            MediaBrightnessKey::Up
        } else {
            MediaBrightnessKey::Down
        };
        // The media key arrives on the input path. A blocking logind call there stalled libinput,
        // Wayland and paint for the whole reply timeout, so the action handler queues the call.
        self.backlight.borrow().set_queued(true);
        let applied = self.host.borrow_mut().media_brightness_key(key);
        self.backlight.borrow().set_queued(false);
        self.backlight.borrow().clear_observed_generation();
        if let Err(error) = applied {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: brightness key {key:?} was not applied: {error:?}"
            );
            // The pre-key refresh may still have observed a real level change.
            self.publish_system();
            return;
        }
        // The stepped level the platform recorded, so the OSD moves with this press. Unchanged
        // revisions return early, so a press at the end of the range costs nothing.
        self.publish_system();
        // A call that could not be queued fell back to sysfs in turn; its final state is ready now.
        if self.backlight.borrow().take_completed() {
            self.publish_brightness();
        }
    }

    /// Applies the final device level after a queued brightness write completes. Called from the
    /// system-bus fd wake and from the bounded timeout, never from the input path.
    pub fn drain_backlight(&self) {
        self.backlight.borrow_mut().drain_reply();
        if self.backlight.borrow().take_completed() {
            self.publish_brightness();
        }
    }

    /// Re-reads instead of assuming the write landed: a device that clamps or refuses the step is
    /// reported honestly, and the OSD only moves when the level really changed.
    fn publish_brightness(&self) {
        let observed = self.backlight.borrow_mut().snapshot();
        self.host
            .borrow_mut()
            .system_mut()
            .update_brightness(observed);
        self.publish_system();
    }

    /// Backlight owner shared with the system action handler, exposed so the input path can arm the
    /// reactor wake without borrowing the service's private fields.
    pub fn backlight(&self) -> Rc<RefCell<BacklightProvider>> {
        Rc::clone(&self.backlight)
    }

    /// One volume media key, capped by the shared "raise maximum volume" setting.
    pub fn media_audio_key(&self, key: MediaAudioKey) {
        let cap = volume_cap(self.host.borrow().settings_snapshot_ref());
        if let Err(error) = self.host.borrow_mut().media_audio_key(key, cap) {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: audio key {key:?} was not applied: {error:?}"
            );
        }
    }

    /// Applies audio snapshots queued by the helper's reader thread and announces a real change.
    pub(super) fn drain_audio(&self) {
        let updates = {
            let mut pending = self
                .audio_updates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *pending)
        };
        if updates.is_empty() {
            return;
        }
        let changed = {
            let mut host = self.host.borrow_mut();
            let mut changed = false;
            for update in updates {
                changed |= host.system_mut().update_audio(update);
            }
            changed
        };
        if changed {
            self.publish_system();
        }
    }

    /// Dispatches `NetworkManager` bus traffic and publishes its snapshot when it changed. Runs from
    /// the provider's own fd readiness, and once at install for the initial reconcile.
    pub(super) fn drain_network(&self) {
        // The key is read after the dispatch, so replies consumed here are reflected. The snapshot is
        // rebuilt only when the key moved: a quiet reactor turn clones nothing.
        let key = {
            let mut network = self.network.borrow_mut();
            if let Err(error) = network.on_ready() {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: NetworkManager dispatch failed: {error}"
                );
            }
            if let Err(error) = network.reconcile() {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: NetworkManager reconcile failed: {error}"
                );
            }
            (network.revision(), network.provider().is_some())
        };
        if self.network_published_key.get() == Some(key) {
            return;
        }
        let snapshot = self.network.borrow().snapshot();
        self.network_published_key.set(Some(key));
        if self.host.borrow_mut().system_mut().update_network(snapshot) {
            self.publish_system();
        }
    }

    /// Arms one calloop timer for the earliest deadline among `NetworkManager` request expiry, the
    /// Bluetooth object-list expiry, the Bluetooth reconnect and the `UPower` request or reconnect. A
    /// lost reply sends no bus or fd event, and an absent bus has no fd to wake on, so without this the
    /// sweep waits for an unrelated wake. The timer is re-armed only when its instant moves. Its callback
    /// clears the record before draining, so the drains never leave a stale token behind; each drain's
    /// sweep clears its own expired entry, and the callback re-arms for whichever deadline is still pending.
    pub(super) fn arm_expiry_wake(&self, state: &State) {
        let now = Instant::now();
        let target = [
            self.network.borrow().next_deadline(now),
            self.bluetooth.borrow().next_objects_deadline(),
            self.bluetooth.borrow().next_reconnect_at(),
            self.power.borrow().next_deadline(),
        ]
        .into_iter()
        .flatten()
        .min();
        let armed = self.expiry_wake.get();
        if armed.map(|(at, _)| at) == target {
            return;
        }
        if let Some((_, token)) = armed {
            state.loop_handle.remove(token);
        }
        self.expiry_wake.set(None);
        let Some(at) = target else {
            return;
        };
        let inserted = state
            .loop_handle
            .insert_source(Timer::from_deadline(at), |_, (), state| {
                if let Some(service) = state.control.clone() {
                    service.expiry_wake.set(None);
                    service.drain_network();
                    service.drain_bluetooth();
                    service.drain_power_bus();
                    // Re-arm for the deadline still pending, so this timer does not hide a later one.
                    service.arm_expiry_wake(state);
                }
                TimeoutAction::Drop
            });
        match inserted {
            Ok(token) => self.expiry_wake.set(Some((at, token))),
            Err(error) => flamewm_api::diag_eprintln!(
                "flamewm-wayland: request expiry wake could not be armed: {error}"
            ),
        }
    }

    /// Reads the sysfs battery when its poll is due and publishes the indicator snapshot on change.
    pub(super) fn drain_power(&self) {
        self.drain_power_read(false);
    }

    /// Reads sysfs for a kernel `power_supply` uevent. A uevent can mean a battery was added or
    /// removed, so the cached listing is dropped first; this is the same sequence as
    /// `LinuxIntegrationRuntime::refresh_power_sysfs_uevent`, which the X11 runtime calls. The
    /// timer and startup reads keep `drain_power`, which reuses the listing.
    pub(super) fn drain_power_uevent(&self) {
        self.drain_power_read(true);
    }

    fn drain_power_read(&self, relist: bool) {
        {
            let mut sysfs = self.power_sysfs.borrow_mut();
            if relist {
                sysfs.invalidate_listing();
            }
            sysfs.poll(std::time::Instant::now());
        }
        self.publish_power();
    }

    /// Dispatches `UPower` bus traffic (replies, `PropertiesChanged`, a lost reply's timeout, a due
    /// reconnect), then publishes the merged battery when the content changed. Runs from the bus watch,
    /// the expiry timer, and once at install.
    pub(super) fn drain_power_bus(&self) {
        {
            let mut power = self.power.borrow_mut();
            if let Err(error) = power.on_ready() {
                flamewm_api::diag_eprintln!("flamewm-wayland: UPower dispatch failed: {error}");
            }
            power.tick(Instant::now());
        }
        self.publish_power();
    }

    /// Publishes the battery indicator: sysfs first, `UPower` when sysfs has no battery. This is the
    /// merge the X11 runtime publishes. The key sums both monotonic revisions, so either source moves it.
    fn publish_power(&self) {
        let revision = self
            .power_sysfs
            .borrow()
            .revision()
            .wrapping_add(self.power.borrow().revision());
        if self.power_published_revision.get() == Some(revision) {
            return;
        }
        let snapshot = merge_power(
            self.power_sysfs.borrow().snapshot(),
            self.power.borrow().snapshot(),
        );
        self.power_published_revision.set(Some(revision));
        if self.host.borrow_mut().system_mut().update_power(snapshot) {
            self.publish_system();
        }
    }

    /// Last lid state from `UPower`: `Some(true)` while the lid is shut, `None` until a read or signal
    /// lands. Callers treat `None` as "not known to be closed". No Wayland policy reads it yet, so its
    /// availability is the whole contract.
    #[allow(dead_code, reason = "no Wayland reader for lid state yet")]
    pub(super) fn lid_closed(&self) -> Option<bool> {
        self.power.borrow().lid_closed()
    }

    /// Kernel `rfkill` uevent: re-reads the Bluetooth switch, then publishes the snapshot if the block
    /// changed. The revision moves only on a change, so `drain_bluetooth` skips the republish otherwise.
    pub(super) fn drain_rfkill_uevent(&self) {
        self.bluetooth.borrow().refresh_rfkill();
        self.drain_bluetooth();
    }

    /// Dispatches `BlueZ` replies and signals, then publishes the Bluetooth snapshot when it changed.
    /// Same drain order as the X11 runtime: reply consumption, then snapshot.
    pub(super) fn drain_bluetooth(&self) {
        // A dropped bus is reconnected here once its backoff is due. The reconnect deadline wakes this
        // path through `arm_expiry_wake`, so an absent bus costs no timer until its next attempt.
        self.bluetooth.borrow_mut().retry_if_due(Instant::now());
        // An overdue `GetManagedObjects` is expired and asked again here, as the X11 runtime's timer does.
        // `on_ready` expires it too, but only clears it: without this re-request, the deadline is gone
        // and the expiry timer is cancelled, so the object list stays stale until unrelated traffic.
        self.bluetooth.borrow().expire_objects(Instant::now());
        // Revision is read after the dispatch so replies consumed here are reflected; an equal
        // revision to the last publish means `snapshot()` would return the same content.
        let revision = {
            let bluetooth = self.bluetooth.borrow();
            if let Err(error) = bluetooth.on_ready() {
                flamewm_api::diag_eprintln!("flamewm-wayland: bluetooth dispatch failed: {error}");
            }
            bluetooth.revision()
        };
        if self.bluetooth_published_revision.get() == Some(revision) {
            return;
        }
        let snapshot = self.bluetooth.borrow().snapshot();
        self.bluetooth_published_revision.set(Some(revision));
        if self
            .host
            .borrow_mut()
            .system_mut()
            .update_bluetooth(snapshot)
        {
            self.publish_system();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_queued_target_becomes_the_next_step_base() {
        let observed = BrightnessSnapshot {
            percent: 50,
            ..BrightnessSnapshot::default()
        };
        assert_eq!(step_base(observed, None).percent, 50);
        assert_eq!(step_base(observed, Some(65)).percent, 65);
    }
}
