//! Event-driven Linux host integration providers.
//!
//! This crate owns the native D-Bus adapters, while the reactor-neutral lifecycle and snapshot
//! rules remain in `flamewm-integrations-core`.

#[cfg(feature = "pulse-audio")]
extern crate pulse as libpulse_binding;

// This crate has no `tracing` dependency, so `tracing::warn!` call sites resolve here.
// The macro emits the same one-line diagnostic the rest of the crate already prints.
pub(crate) mod tracing {
    macro_rules! flame_warn {
        ($($arg:tt)*) => {
            eprintln!("flamewm: {}", format_args!($($arg)*))
        };
    }
    pub(crate) use flame_warn as warn;
}

pub mod absent_service;
pub mod agent_registration;
pub mod airplane;
pub mod audio_helper;
pub mod audio_protocol;
pub mod background;
pub mod backlight;
pub mod bluetooth;
pub mod bluetooth_agent;
pub mod bluetooth_power;
pub mod ddc_brightness;
mod desktop_notice;
pub mod device_watch;
pub mod icon_service;
pub mod icon_theme;
pub mod icons;
pub mod job_view;
pub mod launcher_entry;
pub mod media_store;
mod mount_notice;
pub mod mpris;
pub mod name_policy;
pub mod network_manager;
pub mod network_slot;
pub mod notification_history;
pub mod notifications;
pub mod output_brightness_store;
pub mod polkit_agent;
pub mod polkit_helper;
pub mod portal_file_chooser;
pub mod power;
pub mod power_profiles;
pub mod power_sysfs;
pub mod process_identity;
#[cfg(feature = "pulse-audio")]
pub mod pulse;
pub mod realtime;
pub mod removable_mounts;
pub mod resource_backend;
pub mod resource_capabilities;
pub mod resource_conflicts;
pub mod resource_facts;
pub mod resource_runner;
pub mod resource_supervisor;
pub mod resource_sweep_io;
pub mod resource_systemd;
pub mod resource_systemd_backend;
pub mod sender_pin;
#[cfg(feature = "pulse-audio")]
mod steam_audio;
#[cfg(feature = "pulse-audio")]
mod steam_publish;
pub mod themes;

pub use absent_service::AbsentRetry;
pub use icon_service::{
    IconJob, IconPriority, IconResult, IconService, IconSubmit, IconSubmitError,
};
pub use icon_theme::{DirListings, IconLookupIndex};
pub use icons::{IconKey, IconMetricsSnapshot, IconResolver};

pub use backlight::BacklightProvider;
pub use mpris::{MprisProvider, MprisProviderState};
pub use network_manager::{
    NetworkManagerProperties, NetworkManagerProvider, NetworkManagerProviderState,
};
pub use network_slot::NetworkManagerSlot;
pub use portal_file_chooser::PortalFileChooser;
pub use power::PowerProvider;
pub use power_profiles::{PowerProfile, PowerProfilesProvider, PowerProfilesSnapshot};
pub use power_sysfs::{SysfsPower, merge_power};

use bluetooth::BluetoothDeviceControl;
use flamewm_api::FlameResult;
use flamewm_api::system::{
    BrightnessAction, BrightnessSnapshot, MediaSnapshot, NetworkSnapshot, PowerSnapshot,
    SystemAction,
};
use flamewm_dbus_reactor::BusWatch;
use removable_mounts::RemovableMountWorker;

/// Which D-Bus source reported readiness to the desktop reactor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxIntegrationSource {
    NetworkManager,
    Mpris,
    Power,
    PowerProfiles,
    Bluetooth,
}

/// The single owner of Linux integration provider lifecycles.
pub struct LinuxIntegrationRuntime {
    airplane: airplane::AirplanePolicy,
    network_manager: NetworkManagerSlot,
    mpris: MprisProvider,
    power: PowerProvider,
    /// Sysfs battery source: first-class, needs no `UPower` or bus. Polled from the reactor.
    power_sysfs: SysfsPower,
    power_profiles: PowerProfilesProvider,
    bluetooth: BluetoothDeviceControl,
    brightness: BacklightProvider,
    removable_mounts: Option<RemovableMountWorker>,
    started: bool,
}

impl LinuxIntegrationRuntime {
    /// Connect both optional providers without creating a second event loop.
    pub fn connect() -> FlameResult<Self> {
        Ok(Self {
            airplane: airplane::AirplanePolicy,
            network_manager: NetworkManagerSlot::connect()?,
            mpris: MprisProvider::connect()?,
            power: PowerProvider::connect()?,
            power_sysfs: SysfsPower::new(power_sysfs::POWER_SUPPLY_ROOT),
            power_profiles: PowerProfilesProvider::connect()?,
            bluetooth: BluetoothDeviceControl::connect()?,
            brightness: BacklightProvider::connect(),
            removable_mounts: None,
            started: false,
        })
    }

    /// Subscribe to native owner/property events.
    ///
    /// Each fallible provider is attempted independently, in the original
    /// order: a failure is logged (error text only) and does not prevent
    /// later providers from starting. The failed provider keeps its own
    /// degraded state -- MPRIS arms its backoff reconnect inside its
    /// `start()`, and a `NetworkManager` that never reached `Started`
    /// publishes no live snapshot -- and a later `stop()`/`start()` cycle
    /// retries it. No single provider is essential to startup, so this
    /// returns `Ok` as long as at least one provider started; `Err` is
    /// reserved for the (currently unreachable) case where every provider
    /// failed, preserving the caller's retry-on-error contract.
    pub fn start(&mut self) -> FlameResult<()> {
        if self.started {
            return Ok(());
        }
        let started_any = true;
        let mut first_error = None;
        match self.network_manager.start() {
            Ok(()) => {}
            Err(error) => {
                tracing::warn!("NetworkManager start failed: {error}");
                first_error = Some(error);
            }
        }
        match self.mpris.start() {
            Ok(()) => {}
            Err(error) => {
                tracing::warn!("MPRIS start failed: {error}");
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        self.power.start();
        self.power_sysfs.poll(std::time::Instant::now());
        self.power_profiles.start();
        self.brightness.start();
        self.removable_mounts = Some(RemovableMountWorker::start());
        if started_any {
            self.started = true;
            return Ok(());
        }
        Err(first_error.unwrap_or_else(|| {
            flamewm_api::FlameError::unavailable("no Linux integration provider started")
        }))
    }

    /// Stop publication and invalidate provider-local generations.
    pub fn stop(&mut self) {
        self.removable_mounts = None;
        self.brightness.stop();
        self.power_profiles.stop();
        self.power.stop();
        self.mpris.stop();
        self.network_manager.stop();
        let _ = self.bluetooth.shutdown();
        self.started = false;
    }

    #[must_use]
    pub const fn is_started(&self) -> bool {
        self.started
    }

    #[must_use]
    pub fn network_manager(&self) -> Option<&NetworkManagerProvider> {
        self.network_manager.provider()
    }

    #[must_use]
    pub fn mpris(&self) -> &MprisProvider {
        &self.mpris
    }

    #[must_use]
    pub fn watch(&self, source: LinuxIntegrationSource) -> BusWatch {
        match source {
            LinuxIntegrationSource::NetworkManager => self.network_manager.watch(),
            LinuxIntegrationSource::Mpris => self.mpris.watch(),
            LinuxIntegrationSource::Power => self.power.watch(),
            LinuxIntegrationSource::PowerProfiles => self.power_profiles.watch(),
            LinuxIntegrationSource::Bluetooth => self.bluetooth.watch(),
        }
    }

    /// Drain one bounded reactor turn from the selected native source.
    pub fn on_ready(&mut self, source: LinuxIntegrationSource) -> FlameResult<usize> {
        match source {
            LinuxIntegrationSource::NetworkManager => {
                // Wake-driven turn: attempt the bounded NetworkManager reconnect
                // first (one attempt per armed interval while wanted and
                // `Unavailable`); a swap to `Connected` is then drained below
                // and its new watch picked up by the caller's refresh.
                self.network_manager.retry_if_due(std::time::Instant::now());
                self.network_manager.on_ready()
            }
            LinuxIntegrationSource::Mpris => self.mpris.on_ready(),
            LinuxIntegrationSource::Power => self.power.on_ready(),
            LinuxIntegrationSource::PowerProfiles => self.power_profiles.on_ready(),
            LinuxIntegrationSource::Bluetooth => self.bluetooth.on_ready(),
        }
    }

    /// Time until the next deadline the integrations need a turn for: a lazy reconnect (MPRIS,
    /// `NetworkManager`, `BlueZ`, `UPower`, `PowerProfiles`), or the timeout of a request whose reply
    /// may never come (`NetworkManager`, the Bluetooth object list). `None` when nothing is armed. The
    /// WM arms this as a reactor wake so an idle session picks up a bus that appears later, and
    /// expires a lost reply, with no polling.
    #[must_use]
    pub fn next_retry_in(&self, now: std::time::Instant) -> Option<std::time::Duration> {
        let network_deadline = self
            .network_manager
            .next_deadline(now)
            .map(|at| at.saturating_duration_since(now));
        let bluetooth_deadline = self
            .bluetooth
            .next_objects_deadline()
            .map(|at| at.saturating_duration_since(now));
        [
            self.mpris.next_retry_in(now),
            self.network_manager.next_retry_in(now),
            network_deadline,
            bluetooth_deadline,
            self.bluetooth.next_retry_in(now),
            self.power.next_deadline_in(now),
            self.power_profiles.next_deadline_in(now),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Reconcile event-coalesced provider state without polling.
    pub fn reconcile(&mut self) -> FlameResult<bool> {
        // The reactor wake armed by `next_retry_in` lands here on a timeout
        // turn with no fd event: attempt the bounded NetworkManager reconnect
        // when due (the slot re-arms 5 s on failure, so this stays one
        // attempt per interval). A swap to `Connected` changes the published
        // snapshot even if the provider reports no further change.
        let network_was_connected = self.network_manager.provider().is_some();
        self.network_manager.retry_if_due(std::time::Instant::now());
        let network_recovered = !network_was_connected && self.network_manager.provider().is_some();
        let network_changed = self.network_manager.reconcile()?;
        let media_changed = self.mpris.reconcile();
        // A dropped system-bus connection is retried here, and a lost reply is expired here: the
        // dormant fd never wakes the loop, and the deadline wake lands on a turn with no fd event.
        let now = std::time::Instant::now();
        self.bluetooth.retry_if_due(now);
        self.bluetooth.expire_objects(now);
        let profiles_recovered = self.power_profiles.tick(now);
        let power_recovered = self.power.tick(now);
        Ok(network_changed
            || network_recovered
            || media_changed
            || profiles_recovered
            || power_recovered)
    }

    #[must_use]
    pub fn network_snapshot(&self) -> NetworkSnapshot {
        self.network_manager.snapshot()
    }

    /// Network revision: equal values mean `network_snapshot()` would return the same content.
    #[must_use]
    pub fn network_revision(&self) -> u64 {
        self.network_manager.revision()
    }

    #[must_use]
    pub fn media_snapshot(&self) -> MediaSnapshot {
        self.mpris.snapshot()
    }

    /// Media revision: equal values mean `media_snapshot()` would return the same content.
    #[must_use]
    pub const fn media_revision(&self) -> u64 {
        self.mpris.revision()
    }

    /// Battery indicator snapshot: sysfs first, `UPower` when sysfs has no battery.
    #[must_use]
    pub fn power_snapshot(&self) -> PowerSnapshot {
        merge_power(self.power_sysfs.snapshot(), self.power.snapshot())
    }

    /// Lid switch state from the `UPower` daemon object. `None` means no read has landed: callers
    /// treat it as "not known to be closed" rather than guessing.
    #[must_use]
    pub const fn lid_closed(&self) -> Option<bool> {
        self.power.lid_closed()
    }

    /// Battery revision: sum of the two monotonic source revisions, so it moves whenever either
    /// source publishes a change. Equal values mean `power_snapshot()` would return the same content.
    #[must_use]
    pub fn power_revision(&self) -> u64 {
        self.power_sysfs
            .revision()
            .wrapping_add(self.power.revision())
    }

    /// Reads sysfs when its poll deadline has passed. Returns true when the battery changed.
    pub fn poll_power_sysfs(&mut self, now: std::time::Instant) -> bool {
        if !self.power_sysfs.is_due(now) {
            return false;
        }
        self.power_sysfs.poll(now)
    }

    /// Time until the next sysfs battery poll; the WM arms it as a reactor wake (no timer thread).
    #[must_use]
    pub fn next_power_poll_in(&self, now: std::time::Instant) -> Option<std::time::Duration> {
        self.power_sysfs.next_poll_in(now)
    }

    /// Reads sysfs now for a kernel `power_supply` uevent. A uevent can mean a battery was added
    /// or removed, so the cached battery listing is dropped first and re-listed by this poll.
    /// The periodic fallback must keep using [`Self::poll_power_sysfs`], which reuses the listing.
    pub fn refresh_power_sysfs_uevent(&mut self, now: std::time::Instant) -> bool {
        self.power_sysfs.invalidate_listing();
        self.power_sysfs.poll(now)
    }

    /// Disarms the periodic sysfs fallback while a kernel uevent source is live.
    pub fn set_power_event_driven(&mut self, event_driven: bool) {
        self.power_sysfs.set_event_driven(event_driven);
    }

    #[must_use]
    pub fn power_profiles_snapshot(&self) -> flamewm_api::system::PowerProfilesSnapshot {
        self.power_profiles.snapshot()
    }

    /// Power-profiles revision: equal values mean `power_profiles_snapshot()` would return the same content.
    #[must_use]
    pub const fn power_profiles_revision(&self) -> u64 {
        self.power_profiles.revision()
    }

    pub fn bluetooth_snapshot(&self) -> flamewm_api::system::BluetoothSnapshot {
        self.bluetooth.snapshot()
    }

    /// Bluetooth revision: equal values mean `bluetooth_snapshot()` would return the same content.
    #[must_use]
    pub fn bluetooth_revision(&self) -> u64 {
        self.bluetooth.revision()
    }

    /// A kernel `rfkill` uevent arrived: re-reads the Bluetooth switch. The revision moves only on a change.
    pub fn refresh_bluetooth_rfkill(&self) {
        self.bluetooth.refresh_rfkill();
    }

    /// Reads the panel backlight on demand; the generation only moves when the observed
    /// percent changes, so a stale-key fence is stable between turns.
    pub fn brightness_snapshot(&mut self) -> BrightnessSnapshot {
        self.brightness.snapshot()
    }

    /// Routes one brightness action to the panel device. Queued: the logind call is sent without
    /// waiting, and the reactor drains its reply through [`Self::drain_brightness`], so the compositor
    /// thread never blocks on logind (up to its 2 s timeout).
    pub fn set_brightness(&mut self, action: BrightnessAction) -> FlameResult<()> {
        self.brightness
            .set_percent_queued(action.percent, action.generation)
    }

    /// System-bus fd carrying queued `SetBrightness` replies. Handed out once, and only while a write
    /// is queued, so the reactor watches it a single time and never reads unrelated bus traffic.
    /// `None` when nothing is queued, there is no bus, or it was already handed out.
    #[must_use]
    pub fn brightness_reply_fd(&self) -> Option<std::os::fd::RawFd> {
        if self.brightness.wake_armed() || !self.brightness.has_pending() {
            return None;
        }
        let fd = self.brightness.bus_fd()?;
        self.brightness.mark_wake_armed();
        Some(fd)
    }

    /// False once the reply bus is gone; the reactor then drops the reply watch.
    #[must_use]
    pub fn brightness_bus_connected(&self) -> bool {
        self.brightness.bus_fd().is_some()
    }

    /// True while a queued `SetBrightness` write is unanswered: the device still reports the level
    /// from before it, so a backlight read must wait for the write to complete.
    #[must_use]
    pub fn brightness_write_pending(&self) -> bool {
        self.brightness.has_pending()
    }

    /// Deadline of the oldest queued brightness write, when no deadline timer is armed yet. Claims
    /// the single timer: the caller must arm it, or call [`Self::release_brightness_timer`].
    #[must_use]
    pub fn claim_brightness_deadline(&self) -> Option<std::time::Instant> {
        let deadline = self.brightness.earliest_deadline()?;
        self.brightness.claim_timer().then_some(deadline)
    }

    /// Releases the deadline timer claim once its timer has fired or could not be armed.
    pub fn release_brightness_timer(&self) {
        self.brightness.release_timer();
    }

    /// Reads the queued brightness replies and expires overdue ones. Returns `true` when a queued
    /// write finished, so the caller re-reads the panel level for publication.
    pub fn drain_brightness(&mut self) -> bool {
        self.brightness.drain_reply();
        self.brightness.take_completed()
    }

    /// One CPU sample while the battery menu is open. Returns true when the published value changed.
    pub fn sample_power_cpu(&mut self) -> bool {
        self.power.sample_cpu()
    }

    /// Whether the battery-menu CPU sampler is enabled. The window manager arms its sample deadline
    /// only when this is true, so a shell-side menu flag without this owner samples nothing.
    #[must_use]
    pub fn power_cpu_sampling(&self) -> bool {
        self.power.battery_menu_open()
    }

    /// Route every optional integration command to its native state owner.
    pub fn perform_action(
        &mut self,
        action: SystemAction,
        network: &NetworkSnapshot,
        media: &MediaSnapshot,
    ) -> FlameResult<()> {
        match action {
            SystemAction::SetAirplaneMode(enabled) => self.airplane.apply(
                enabled,
                network,
                &self.bluetooth.snapshot(),
                |wifi| {
                    self.network_manager
                        .perform_action(SystemAction::SetWifiEnabled(wifi), network)
                },
                |powered| self.bluetooth.set_powered_transient(powered),
            ),
            SystemAction::SetWifiEnabled(_)
            | SystemAction::ConnectKnown { .. }
            | SystemAction::ConnectWifi { .. }
            | SystemAction::JoinHiddenWifi { .. }
            | SystemAction::SubmitNetworkSecret { .. }
            | SystemAction::CancelNetworkSecret { .. }
            | SystemAction::Disconnect
            | SystemAction::Scan
            | SystemAction::VpnConnection(_)
            | SystemAction::ForgetWifiProfile { .. }
            | SystemAction::SetWifiProfileAutoconnect { .. } => {
                self.network_manager.perform_action(action, network)
            }
            SystemAction::Play { .. }
            | SystemAction::Pause { .. }
            | SystemAction::PlayPause { .. }
            | SystemAction::Next { .. }
            | SystemAction::Previous { .. } => self.mpris.perform_action(action, media),
            SystemAction::BatteryMenuOpened => {
                self.power.set_battery_menu_open(true);
                self.power_profiles.refresh();
                Ok(())
            }
            SystemAction::SetPowerProfile(profile) => self.power_profiles.set_active(profile),
            SystemAction::BluetoothDevice(action) => self.bluetooth.perform_action(&action),
            SystemAction::SetBluetoothPowered { powered } => self.bluetooth.set_powered(powered),
            SystemAction::SetBluetoothDiscovering { discovering } => {
                self.bluetooth.set_discovering(discovering).map(|_| ())
            }
            SystemAction::BatteryMenuClosed => {
                self.power.set_battery_menu_open(false);
                Ok(())
            }
            SystemAction::SetBrightness(action) => self.set_brightness(action),
            SystemAction::SetVolume(_)
            | SystemAction::SetMute(_)
            | SystemAction::SetDefaultOutput(_)
            | SystemAction::SetDefaultInput(_)
            | SystemAction::SetOutputBrightness(_) => Err(flamewm_api::FlameError::new(
                flamewm_api::ErrorCode::Unsupported,
                "system action is not a D-Bus integration action",
            )),
        }
    }
}
