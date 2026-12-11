//! Desktop CRTC/root-framebuffer state and the temporary-mode hold for fullscreen games
//! (G17 per-output baseline and owner, G18 framebuffer ordering).
//!
//! Model. The desktop baseline is kept per output, keyed by the stable RandR connector name
//! (not the CRTC or output id, which renumber on hotplug). A temporary mode is held only while
//! an *owner* exists: the focused, visible (current workspace or sticky, not minimized)
//! fullscreen client, with the output it covers. Fullscreen windows behind an active window,
//! on another workspace, or minimized never hold anything.
//!
//! Policy for each RandR change observed while the owner is evaluated:
//! - user mode requests (recorded by the X11 display port) win over saved topology: adopted;
//! - outputs that vanished from the connected set (unplug) are forgotten, not restored;
//! - outputs that newly appear (hotplug) are adopted;
//! - with no owner, a change on an output that is not held is a settings change: adopted;
//! - with an owner, any other change is attributed to the owner and held, because an
//!   unattributed mode change during a game is more likely the game than the user;
//! - the owner leaving (focus loss, minimize, workspace switch, exit, destroy) restores the
//!   held outputs and the root extent, retrying a bounded number of times. After
//!   [`MAX_RESTORE_ATTEMPTS`] the live state is adopted as the desktop and the outcome is
//!   logged, so panels stop fighting a mode that cannot be restored.
//!
//! The pure state machine below has no X calls. The WM glue reads RandR only when a topology
//! change is pending or a hold needs its owner transition evaluated; never per loop turn.

use super::*;
use std::collections::BTreeSet;

/// Restore attempts before the live state is adopted as the desktop.
pub(crate) const MAX_RESTORE_ATTEMPTS: u8 = 3;
/// Consecutive failed RandR reads before a pending topology change is dropped.
const MAX_READ_RETRIES: u8 = 3;

/// One active CRTC, keyed by its stable connector `name`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CrtcMode {
    /// RandR output name of the CRTC's first output (`DP-1`, `eDP-1`, ...).
    pub name: String,
    pub crtc: u32,
    pub x: i16,
    pub y: i16,
    pub mode: u32,
    pub rotation: u16,
    pub outputs: Vec<u32>,
}

/// The fullscreen client that currently owns a temporary mode, and the output it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OwnerEvidence {
    pub window: u32,
    pub output: String,
}

/// Live RandR state read on a topology change or an owner transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveState {
    pub crtcs: Vec<CrtcMode>,
    /// Names of outputs whose connector reports connected (unplugged outputs are absent).
    pub connected: Vec<String>,
    pub size: (u16, u16),
}

/// Input to [`DesktopModeTracker::observe`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Observation<'a> {
    pub live: &'a [CrtcMode],
    pub size: (u16, u16),
    pub connected: &'a [String],
    pub owner: Option<&'a OwnerEvidence>,
}

/// CRTCs and root extent to re-apply, in the order `restore_crtcs` requires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RestorePlan {
    pub crtcs: Vec<CrtcMode>,
    pub size: (u16, u16),
}

/// What the WM must do after observing the live state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ModeAction {
    /// Live state is the desktop, or a change was adopted as the new desktop: relayout as usual.
    Track,
    /// A fullscreen owner's temporary mode is in effect: keep panels and windows at the desktop geometry.
    Hold,
    /// The owner left: re-apply the held outputs and the root extent.
    Restore(RestorePlan),
    /// Restore budget spent: the live state was adopted as the desktop (logged by the caller).
    GiveUp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Hold {
    owner: OwnerEvidence,
    /// Outputs changed by the owner. Only these are restored; other outputs are never touched.
    outputs: BTreeSet<String>,
    attempts: u8,
}

#[derive(Debug, Default)]
pub(crate) struct DesktopModeTracker {
    desktop: Vec<CrtcMode>,
    desktop_size: Option<(u16, u16)>,
    /// Bumped whenever the saved desktop is replaced (settings, hotplug, give-up adoption).
    generation: u64,
    hold: Option<Hold>,
    /// Outputs the user asked to change through the display port; adopted on the next observe.
    user_outputs: BTreeSet<String>,
    /// Self-issued RandR requests whose notifications are still expected. Diagnostic: the
    /// restore path waits for each reply, so the notifications carry no new state.
    expected_echoes: u32,
    read_failures: u8,
    seeded: bool,
}

impl DesktopModeTracker {
    /// True until the desktop baseline has been recorded.
    pub(crate) fn needs_seed(&self) -> bool {
        !self.seeded
    }

    /// Marks the baseline as recorded without a live read (RandR unavailable at startup).
    pub(crate) fn seed_without_baseline(&mut self) {
        self.seeded = true;
    }

    /// True while a temporary mode is held (the desktop must not follow it).
    pub(crate) fn is_borrowed(&self) -> bool {
        self.hold.is_some()
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    #[cfg(test)]
    pub(crate) fn expected_echoes(&self) -> u32 {
        self.expected_echoes
    }

    /// Records outputs the user changed. They are adopted, never restored, on the next observe.
    pub(crate) fn note_user_outputs(&mut self, outputs: impl IntoIterator<Item = String>) {
        self.user_outputs.extend(outputs);
    }

    /// True when the owner transition needs a RandR read even without a pending topology change:
    /// a hold exists whose owner is no longer the current owner.
    pub(crate) fn needs_observation(&self, owner: Option<&OwnerEvidence>) -> bool {
        match (&self.hold, owner) {
            (None, _) => false,
            (Some(hold), Some(current)) => hold.owner != *current,
            (Some(_), None) => true,
        }
    }

    /// Counts a failed read. Returns true while the read may be retried on the next turn.
    pub(crate) fn read_failed(&mut self) -> bool {
        self.read_failures = self.read_failures.saturating_add(1);
        if self.read_failures <= MAX_READ_RETRIES {
            return true;
        }
        self.read_failures = 0;
        false
    }

    /// Pure decision: classifies every per-output change and returns what the WM must do.
    pub(crate) fn observe(&mut self, obs: Observation<'_>) -> ModeAction {
        self.read_failures = 0;
        if !self.seeded {
            self.seeded = true;
            self.adopt_live(obs.live, obs.size);
            return ModeAction::Track;
        }
        let mut adopt: BTreeSet<String> = BTreeSet::new();
        // Unplugged outputs leave the desktop.
        for entry in &self.desktop {
            if !obs.connected.iter().any(|name| name == &entry.name) {
                adopt.insert(entry.name.clone());
            }
        }
        // User requests and hotplug (new connectors) are adopted outright.
        adopt.extend(std::mem::take(&mut self.user_outputs));
        for name in changed_names(&self.desktop, obs.live) {
            let known = self.desktop.iter().any(|entry| entry.name == name);
            if !known {
                adopt.insert(name);
                continue;
            }
            let held = self
                .hold
                .as_ref()
                .is_some_and(|hold| hold.outputs.contains(&name));
            // Without an owner, only held outputs are game changes; anything else is a settings change.
            if obs.owner.is_none() && !held {
                adopt.insert(name);
            }
        }
        let size_changed = self.desktop_size != Some(obs.size);
        // Root extent belongs to the owner while any owner or hold is in effect.
        let root_owned_by_game = size_changed && (obs.owner.is_some() || self.hold.is_some());
        if size_changed && !root_owned_by_game {
            self.desktop_size = Some(obs.size);
        }
        if !adopt.is_empty() {
            for name in &adopt {
                self.desktop.retain(|entry| &entry.name != name);
                if let Some(live) = obs.live.iter().find(|entry| &entry.name == name) {
                    self.desktop.push(live.clone());
                }
                if let Some(hold) = self.hold.as_mut() {
                    hold.outputs.remove(name);
                }
            }
            self.desktop.sort_by(|a, b| a.name.cmp(&b.name));
            self.generation = self.generation.saturating_add(1);
        }
        let pending = changed_names(&self.desktop, obs.live);
        let root_pending = Some(obs.size) != self.desktop_size;
        if pending.is_empty() && !root_pending {
            // The live state is the saved desktop (restored, or the owner never changed it).
            self.hold = None;
            self.expected_echoes = 0;
            return ModeAction::Track;
        }
        match obs.owner {
            Some(owner) => {
                let hold = self.hold.get_or_insert_with(|| Hold {
                    owner: owner.clone(),
                    outputs: BTreeSet::new(),
                    attempts: 0,
                });
                hold.owner = owner.clone();
                hold.outputs.extend(pending);
                ModeAction::Hold
            }
            None => {
                let Some(mut hold) = self.hold.take() else {
                    // Unreachable in practice: an unowned change without a hold was adopted above.
                    self.adopt_live(obs.live, obs.size);
                    return ModeAction::Track;
                };
                hold.outputs.extend(pending);
                if hold.attempts >= MAX_RESTORE_ATTEMPTS {
                    self.adopt_live(obs.live, obs.size);
                    return ModeAction::GiveUp;
                }
                hold.attempts += 1;
                let crtcs: Vec<CrtcMode> = self
                    .desktop
                    .iter()
                    .filter(|entry| hold.outputs.contains(&entry.name))
                    .cloned()
                    .collect();
                let size = self.desktop_size.unwrap_or(obs.size);
                // One CRTC set per output, plus the root size requests on either side.
                self.expected_echoes = self
                    .expected_echoes
                    .saturating_add(u32::try_from(crtcs.len()).unwrap_or(u32::MAX) + 2);
                self.hold = Some(hold);
                ModeAction::Restore(RestorePlan { crtcs, size })
            }
        }
    }

    fn adopt_live(&mut self, live: &[CrtcMode], size: (u16, u16)) {
        self.desktop = live.to_vec();
        self.desktop.sort_by(|a, b| a.name.cmp(&b.name));
        self.desktop_size = Some(size);
        self.hold = None;
        self.generation = self.generation.saturating_add(1);
    }
}

/// Connector names whose active CRTC state differs between the saved desktop and the live state.
fn changed_names(desktop: &[CrtcMode], live: &[CrtcMode]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for entry in desktop {
        if !live.contains(entry) {
            names.insert(entry.name.clone());
        }
    }
    for entry in live {
        if !desktop.contains(entry) {
            names.insert(entry.name.clone());
        }
    }
    names
}

impl<C: Connection> Wm<'_, C> {
    /// The focused, visible fullscreen client, with the output it covers. In-memory only.
    fn desktop_mode_owner(&self) -> Option<OwnerEvidence> {
        let window = self.active?;
        let client = self.clients.get(&window)?;
        if !client.is_fullscreen() || client.minimized {
            return None;
        }
        if !client.sticky && client.workspace != self.current_workspace {
            return None;
        }
        let output = self
            .output_for_rect(client.outer)?
            .output
            .as_str()
            .to_owned();
        Some(OwnerEvidence { window, output })
    }

    /// Outputs the user changed through the display port since the last turn.
    pub(crate) fn note_user_mode_outputs(&mut self, outputs: Vec<String>) {
        if outputs.is_empty() {
            return;
        }
        self.desktop_mode.note_user_outputs(outputs);
        self.display_topology_dirty.mark();
    }

    /// Runs once per loop turn. Returns true while the desktop must not follow a temporary mode.
    /// RandR is read only when a topology change is pending or the hold's owner changed.
    pub(crate) fn observe_desktop_mode(&mut self) -> bool {
        if self.desktop_mode.needs_seed() {
            // Seeding is not a topology change: record whatever is live now as the desktop.
            match self.read_live_state() {
                Ok(live) => {
                    let owner = self.desktop_mode_owner();
                    self.desktop_mode.observe(Observation {
                        live: &live.crtcs,
                        size: live.size,
                        connected: &live.connected,
                        owner: owner.as_ref(),
                    });
                }
                Err(_) => self.desktop_mode.seed_without_baseline(),
            }
            return false;
        }
        let owner = self.desktop_mode_owner();
        if !self.display_topology_dirty.is_pending()
            && !self.desktop_mode.needs_observation(owner.as_ref())
        {
            return self.desktop_mode.is_borrowed();
        }
        let live = match self.read_live_state() {
            Ok(live) => live,
            Err(_) => {
                // Hold the desktop, and retry a bounded number of turns before dropping the change.
                if self.desktop_mode.read_failed() {
                    self.display_topology_dirty.mark();
                }
                return true;
            }
        };
        let action = self.desktop_mode.observe(Observation {
            live: &live.crtcs,
            size: live.size,
            connected: &live.connected,
            owner: owner.as_ref(),
        });
        match action {
            ModeAction::Track => false,
            ModeAction::Hold => true,
            ModeAction::GiveUp => {
                eprintln!(
                    "flamewm: desktop mode restore gave up after {MAX_RESTORE_ATTEMPTS} attempts; live mode adopted as desktop (generation {})",
                    self.desktop_mode.generation()
                );
                false
            }
            ModeAction::Restore(plan) => {
                match self.restore_crtcs(&plan.crtcs, plan.size) {
                    Ok(true) => {}
                    Ok(false) => eprintln!("flamewm: desktop mode restore rejected by XRandR"),
                    Err(error) => eprintln!("flamewm: desktop mode restore failed: {error}"),
                }
                // Our own requests echo as notifications; refresh on the next turn too.
                self.display_topology_dirty.mark();
                true
            }
        }
    }

    /// Called when a managed client leaves or changes focus: the owner is re-evaluated.
    pub(crate) fn note_client_gone_for_desktop_mode(&mut self) {
        if self.desktop_mode.is_borrowed() {
            self.display_topology_dirty.mark();
        }
    }

    fn read_live_state(&self) -> Result<LiveState, ReplyError> {
        let root = self.screen().root;
        let resources = self
            .conn
            .randr_get_screen_resources_current(root)?
            .reply()?;
        let output_cookies = resources
            .outputs
            .iter()
            .map(|&output| {
                self.conn
                    .randr_get_output_info(output, resources.config_timestamp)
            })
            .collect::<Result<Vec<_>, _>>()?;
        // Sent before any reply is read so outputs, CRTCs and the root geometry share one round trip.
        let crtc_cookies = resources
            .crtcs
            .iter()
            .map(|&crtc| {
                self.conn
                    .randr_get_crtc_info(crtc, resources.config_timestamp)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let geometry_cookie = self.conn.get_geometry(root)?;
        let mut outputs: Vec<(u32, String, bool)> = Vec::with_capacity(output_cookies.len());
        for (&output, cookie) in resources.outputs.iter().zip(output_cookies) {
            let info = cookie.reply()?;
            outputs.push((
                output,
                String::from_utf8_lossy(&info.name).into_owned(),
                u8::from(info.connection) == u8::from(randr::Connection::CONNECTED),
            ));
        }
        let mut live = Vec::new();
        for (&crtc, cookie) in resources.crtcs.iter().zip(crtc_cookies) {
            let info = cookie.reply()?;
            if info.mode == 0 {
                continue;
            }
            let name = info
                .outputs
                .first()
                .and_then(|id| outputs.iter().find(|(output, _, _)| output == id))
                .map_or_else(|| format!("crtc-{crtc}"), |(_, name, _)| name.clone());
            live.push(CrtcMode {
                name,
                crtc,
                x: info.x,
                y: info.y,
                mode: info.mode,
                rotation: u16::from(info.rotation),
                outputs: info.outputs,
            });
        }
        let connected = outputs
            .iter()
            .filter(|(_, _, connected)| *connected)
            .map(|(_, name, _)| name.clone())
            .collect();
        let geometry = geometry_cookie.reply()?;
        Ok(LiveState {
            crtcs: live,
            connected,
            size: (geometry.width, geometry.height),
        })
    }

    /// Restore both the root framebuffer and CRTC mode/placement. A game may change only the
    /// framebuffer size; `RRSetCrtcConfig` alone will not undo that and panels stay shrunken.
    fn restore_crtcs(&self, desktop: &[CrtcMode], size: (u16, u16)) -> Result<bool, ReplyError> {
        let root = self.screen().root;
        let geometry = self.conn.get_geometry(root)?.reply()?;
        let current_size = (geometry.width, geometry.height);
        let mm_width = u32::from(self.screen().width_in_millimeters);
        let mm_height = u32::from(self.screen().height_in_millimeters);
        // Grow the root first, then move CRTCs; shrink the root only after every CRTC is placed.
        let intermediate = (size.0.max(current_size.0), size.1.max(current_size.1));
        if intermediate != current_size {
            self.conn
                .randr_set_screen_size(root, intermediate.0, intermediate.1, mm_width, mm_height)?
                .check()?;
        }
        for crtc in desktop {
            // Each mode set can change RandR's config timestamp. Refresh before the next CRTC.
            let resources = self
                .conn
                .randr_get_screen_resources_current(root)?
                .reply()?;
            let reply = self
                .conn
                .randr_set_crtc_config(
                    crtc.crtc,
                    CURRENT_TIME,
                    resources.config_timestamp,
                    crtc.x,
                    crtc.y,
                    crtc.mode,
                    randr::Rotation::from(crtc.rotation),
                    &crtc.outputs,
                )?
                .reply()?;
            if u8::from(reply.status) != u8::from(randr::SetConfig::SUCCESS) {
                return Ok(false);
            }
        }
        if intermediate != size {
            self.conn
                .randr_set_screen_size(root, size.0, size.1, mm_width, mm_height)?
                .check()?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crtc(mode: u32) -> CrtcMode {
        crtc_on("DP-1", 1, mode)
    }

    fn crtc_on(name: &str, id: u32, mode: u32) -> CrtcMode {
        CrtcMode {
            name: name.to_owned(),
            crtc: id,
            x: 0,
            y: 0,
            mode,
            rotation: 1,
            outputs: vec![id + 6],
        }
    }

    fn owner(window: u32, output: &str) -> OwnerEvidence {
        OwnerEvidence {
            window,
            output: output.to_owned(),
        }
    }

    fn connected(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn obs<'a>(
        live: &'a [CrtcMode],
        size: (u16, u16),
        connected: &'a [String],
        owner: Option<&'a OwnerEvidence>,
    ) -> Observation<'a> {
        Observation {
            live,
            size,
            connected,
            owner,
        }
    }

    const FULL: (u16, u16) = (1920, 1080);
    const LOW: (u16, u16) = (1280, 720);

    /// Seeds a tracker with one connected output at mode 10.
    fn seeded() -> DesktopModeTracker {
        let mut tracker = DesktopModeTracker::default();
        let names = connected(&["DP-1"]);
        assert_eq!(
            tracker.observe(obs(&[crtc(10)], FULL, &names, None)),
            ModeAction::Track
        );
        tracker
    }

    #[test]
    fn first_observation_records_desktop_and_tracks() {
        let mut tracker = DesktopModeTracker::default();
        let names = connected(&["DP-1"]);
        assert_eq!(
            tracker.observe(obs(&[crtc(10)], FULL, &names, None)),
            ModeAction::Track
        );
        assert!(!tracker.is_borrowed());
        assert!(!tracker.needs_seed());
    }

    #[test]
    fn mode_change_without_owner_is_adopted_as_desktop() {
        let mut tracker = seeded();
        let names = connected(&["DP-1"]);
        assert_eq!(
            tracker.observe(obs(&[crtc(11)], FULL, &names, None)),
            ModeAction::Track
        );
        assert!(!tracker.is_borrowed());
        assert_eq!(
            tracker.observe(obs(&[crtc(10)], FULL, &names, None)),
            ModeAction::Track
        );
        assert!(!tracker.is_borrowed());
    }

    #[test]
    fn owner_mode_change_is_held_and_not_adopted() {
        let mut tracker = seeded();
        let names = connected(&["DP-1"]);
        let game = owner(7, "DP-1");
        assert_eq!(
            tracker.observe(obs(&[crtc(20)], FULL, &names, Some(&game))),
            ModeAction::Hold
        );
        assert!(tracker.is_borrowed());
        assert_eq!(
            tracker.observe(obs(&[crtc(20)], FULL, &names, Some(&game))),
            ModeAction::Hold
        );
    }

    #[test]
    fn owner_leaving_restores_recorded_desktop_and_stays_borrowed_until_seen() {
        let mut tracker = seeded();
        let names = connected(&["DP-1"]);
        let game = owner(7, "DP-1");
        tracker.observe(obs(&[crtc(20)], FULL, &names, Some(&game)));
        assert_eq!(
            tracker.observe(obs(&[crtc(20)], FULL, &names, None)),
            ModeAction::Restore(RestorePlan {
                crtcs: vec![crtc(10)],
                size: FULL,
            })
        );
        assert!(
            tracker.is_borrowed(),
            "stays borrowed until the restore is seen"
        );
        assert_eq!(
            tracker.observe(obs(&[crtc(10)], FULL, &names, None)),
            ModeAction::Track
        );
        assert!(!tracker.is_borrowed());
    }

    #[test]
    fn root_shrink_restores_even_when_crtc_mode_is_unchanged() {
        let mut tracker = seeded();
        let names = connected(&["DP-1"]);
        let game = owner(7, "DP-1");
        assert_eq!(
            tracker.observe(obs(&[crtc(10)], LOW, &names, Some(&game))),
            ModeAction::Hold
        );
        assert_eq!(
            tracker.observe(obs(&[crtc(10)], LOW, &names, None)),
            ModeAction::Restore(RestorePlan {
                crtcs: Vec::new(),
                size: FULL,
            })
        );
        assert_eq!(
            tracker.observe(obs(&[crtc(10)], FULL, &names, None)),
            ModeAction::Track
        );
    }

    #[test]
    fn failed_restore_is_retried_then_live_state_is_adopted() {
        let mut tracker = seeded();
        let names = connected(&["DP-1"]);
        let game = owner(7, "DP-1");
        tracker.observe(obs(&[crtc(20)], FULL, &names, Some(&game)));
        for _ in 0..MAX_RESTORE_ATTEMPTS {
            assert!(matches!(
                tracker.observe(obs(&[crtc(20)], FULL, &names, None)),
                ModeAction::Restore(_)
            ));
        }
        assert_eq!(
            tracker.observe(obs(&[crtc(20)], FULL, &names, None)),
            ModeAction::GiveUp
        );
        assert!(!tracker.is_borrowed());
        assert_eq!(
            tracker.observe(obs(&[crtc(20)], FULL, &names, None)),
            ModeAction::Track
        );
    }

    #[test]
    fn game_that_restored_its_own_mode_needs_no_action() {
        let mut tracker = seeded();
        let names = connected(&["DP-1"]);
        let game = owner(7, "DP-1");
        tracker.observe(obs(&[crtc(20)], FULL, &names, Some(&game)));
        assert_eq!(
            tracker.observe(obs(&[crtc(10)], FULL, &names, Some(&game))),
            ModeAction::Track
        );
        assert!(!tracker.is_borrowed());
    }

    #[test]
    fn user_change_during_game_wins_over_saved_topology() {
        let mut tracker = seeded();
        let names = connected(&["DP-1"]);
        let game = owner(7, "DP-1");
        tracker.observe(obs(&[crtc(20)], FULL, &names, Some(&game)));
        // The user picks mode 30 in settings while the game holds mode 20.
        tracker.note_user_outputs(["DP-1".to_owned()]);
        assert_eq!(
            tracker.observe(obs(&[crtc(30)], FULL, &names, Some(&game))),
            ModeAction::Track
        );
        assert!(!tracker.is_borrowed());
        // Focus returns to the desktop: nothing is restored over the user's mode.
        assert_eq!(
            tracker.observe(obs(&[crtc(30)], FULL, &names, None)),
            ModeAction::Track
        );
    }

    #[test]
    fn unplugged_output_is_forgotten_not_restored() {
        let mut tracker = DesktopModeTracker::default();
        let both = connected(&["DP-1", "HDMI-1"]);
        tracker.observe(obs(
            &[crtc_on("DP-1", 1, 10), crtc_on("HDMI-1", 2, 40)],
            FULL,
            &both,
            None,
        ));
        let game = owner(7, "DP-1");
        tracker.observe(obs(
            &[crtc_on("DP-1", 1, 20), crtc_on("HDMI-1", 2, 40)],
            FULL,
            &both,
            Some(&game),
        ));
        // HDMI-1 is unplugged while the game runs.
        let dp_only = connected(&["DP-1"]);
        assert_eq!(
            tracker.observe(obs(&[crtc_on("DP-1", 1, 20)], FULL, &dp_only, Some(&game))),
            ModeAction::Hold
        );
        assert_eq!(
            tracker.observe(obs(&[crtc_on("DP-1", 1, 20)], FULL, &dp_only, None)),
            ModeAction::Restore(RestorePlan {
                crtcs: vec![crtc_on("DP-1", 1, 10)],
                size: FULL,
            })
        );
    }

    #[test]
    fn unrelated_output_is_not_restored_when_owner_leaves() {
        let mut tracker = DesktopModeTracker::default();
        let both = connected(&["DP-1", "HDMI-1"]);
        tracker.observe(obs(
            &[crtc_on("DP-1", 1, 10), crtc_on("HDMI-1", 2, 40)],
            FULL,
            &both,
            None,
        ));
        let game = owner(7, "DP-1");
        tracker.observe(obs(
            &[crtc_on("DP-1", 1, 20), crtc_on("HDMI-1", 2, 40)],
            FULL,
            &both,
            Some(&game),
        ));
        let action = tracker.observe(obs(
            &[crtc_on("DP-1", 1, 20), crtc_on("HDMI-1", 2, 40)],
            FULL,
            &both,
            None,
        ));
        assert_eq!(
            action,
            ModeAction::Restore(RestorePlan {
                crtcs: vec![crtc_on("DP-1", 1, 10)],
                size: FULL,
            }),
            "only the owner's output is restored"
        );
    }

    #[test]
    fn hotplugged_output_is_adopted_even_during_a_game() {
        let mut tracker = seeded();
        let names = connected(&["DP-1", "HDMI-1"]);
        let game = owner(7, "DP-1");
        assert_eq!(
            tracker.observe(obs(
                &[crtc(10), crtc_on("HDMI-1", 2, 40)],
                FULL,
                &names,
                Some(&game)
            )),
            ModeAction::Track
        );
        assert!(!tracker.is_borrowed());
    }

    #[test]
    fn owner_transition_needs_observation_without_topology_change() {
        let mut tracker = seeded();
        let names = connected(&["DP-1"]);
        let game = owner(7, "DP-1");
        assert!(!tracker.needs_observation(Some(&game)));
        tracker.observe(obs(&[crtc(20)], FULL, &names, Some(&game)));
        assert!(!tracker.needs_observation(Some(&game)));
        assert!(tracker.needs_observation(None));
        assert!(tracker.needs_observation(Some(&owner(8, "DP-1"))));
    }

    #[test]
    fn expected_echoes_track_our_restore_requests_and_clear_on_match() {
        let mut tracker = seeded();
        let names = connected(&["DP-1"]);
        let game = owner(7, "DP-1");
        tracker.observe(obs(&[crtc(20)], FULL, &names, Some(&game)));
        tracker.observe(obs(&[crtc(20)], FULL, &names, None));
        assert!(tracker.expected_echoes() > 0);
        tracker.observe(obs(&[crtc(10)], FULL, &names, None));
        assert_eq!(tracker.expected_echoes(), 0);
    }

    #[test]
    fn read_failures_retry_a_bounded_number_of_turns() {
        let mut tracker = seeded();
        let mut retries = 0;
        while tracker.read_failed() {
            retries += 1;
        }
        assert_eq!(retries, usize::from(MAX_READ_RETRIES));
    }
}
