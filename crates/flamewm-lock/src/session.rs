//! Typed settings snapshot and user identity for the lock screen.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use flamewm_api::settings::SettingValue;
use flamewm_api::{Rect, display::DisplaySnapshot};
use flamewm_control_core::{ControlRequest, ControlResponse};
use flamewm_control_dbus::ControlClient;
use flamewm_dbus_reactor::BusKind;

use crate::settings::LockSettings;

/// Longest the lock waits for one optional service (settings, displays) before it shows with
/// defaults. The keyboard grab is already held, so this delays decoration, never input.
pub const SERVICE_BUDGET: Duration = Duration::from_millis(500);

/// Most abandoned query threads allowed to stay blocked at once. A wedged service would otherwise
/// add one blocked thread per query; past this bound [`within`] refuses to spawn and answers `None`
/// straight away, so the caller falls back to defaults instead of growing the thread count.
const MAX_ABANDONED_WORKERS: usize = 4;

/// Abandoned workers still blocked. Each one decrements it when it finally returns.
static ABANDONED_WORKERS: AtomicUsize = AtomicUsize::new(0);
/// Worker lifecycle shared with the caller: the worker sets `DONE` when its query returns, the
/// caller sets `ABANDONED` when the budget ends first. Whichever side comes second settles the count.
const RUNNING: u8 = 0;
const DONE: u8 = 1;
const ABANDONED: u8 = 2;

/// Marks the worker `DONE` when it exits, including by panic, and settles the abandoned count
/// when the caller had already given up on it.
struct Settle(Arc<AtomicU8>);

impl Drop for Settle {
    fn drop(&mut self) {
        if self.0.swap(DONE, Ordering::AcqRel) == ABANDONED {
            ABANDONED_WORKERS.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// Runs `query` on its own thread and returns its answer within `budget`, or `None`. The worker
/// receives the caller's deadline so its own D-Bus calls cannot outlast the caller's wait; a
/// query still blocked when the deadline passes (usually in `connect`) is abandoned, because
/// libdbus cannot interrupt a blocked connect. Abandoned workers are capped at
/// [`MAX_ABANDONED_WORKERS`]; beyond that no new worker is started.
pub(crate) fn within<T: Send + 'static>(
    budget: Duration,
    query: impl FnOnce(Instant) -> Option<T> + Send + 'static,
) -> Option<T> {
    if ABANDONED_WORKERS.load(Ordering::Acquire) >= MAX_ABANDONED_WORKERS {
        return None;
    }
    let deadline = Instant::now() + budget;
    let (sender, receiver) = mpsc::channel();
    let state = Arc::new(AtomicU8::new(RUNNING));
    let worker_state = Arc::clone(&state);
    let worker = thread::Builder::new()
        .name("flamewm-lock-query".to_string())
        .spawn(move || {
            let _settle = Settle(worker_state);
            let _ = sender.send(query(deadline));
        })
        .ok()?;
    match receiver.recv_timeout(remaining(deadline).unwrap_or(Duration::ZERO)) {
        // The worker has answered (or panicked), so reaping it now cannot block.
        Ok(answer) => {
            let _ = worker.join();
            answer
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            let _ = worker.join();
            None
        }
        // Budget spent. If the worker finished at the boundary, reap it; otherwise it is still
        // blocked (usually in `connect`) and detaching is the only option that keeps the caller's
        // wait bounded. Its `Settle` guard decrements the count when it eventually returns.
        Err(mpsc::RecvTimeoutError::Timeout) => {
            if state.swap(ABANDONED, Ordering::AcqRel) == RUNNING {
                ABANDONED_WORKERS.fetch_add(1, Ordering::AcqRel);
            } else {
                let _ = worker.join();
            }
            None
        }
    }
}

/// Time left before `deadline`, or `None` when the budget is spent. Workers derive their own
/// D-Bus timeouts from it so an inner wait can never exceed the outer one.
fn remaining(deadline: Instant) -> Option<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    (left > Duration::ZERO).then_some(left)
}

/// Loads lock settings from the control plane, waiting at most [`SERVICE_BUDGET`]. Any failure
/// or timeout yields defaults so the lock screen still works without the settings service.
pub fn load_settings() -> LockSettings {
    within(SERVICE_BUDGET, fetch_snapshot)
        .as_ref()
        .map(lock_settings_from_snapshot)
        .unwrap_or_default()
}

pub(crate) fn lock_settings_from_snapshot(
    snapshot: &flamewm_api::settings::SettingsSnapshot,
) -> LockSettings {
    let values: HashMap<String, String> = snapshot
        .values
        .iter()
        .map(|(key, value)| (key.clone(), value_text(value)))
        .collect();
    LockSettings::from_lookup(|key| values.get(key).map(String::as_str))
}

fn fetch_snapshot(deadline: Instant) -> Option<flamewm_api::settings::SettingsSnapshot> {
    // Skip the connect when the caller has already stopped waiting.
    remaining(deadline)?;
    let client = match ControlClient::connect(BusKind::Session) {
        Ok(client) => client,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-lock: settings service unavailable, using defaults: {error:?}"
            );
            return None;
        }
    };
    // `connect` may have consumed most of the budget; never wait longer than what is left.
    let timeout = remaining(deadline)?;
    let response = match client.call_with_timeout(&ControlRequest::GetSettings, timeout) {
        Ok(response) => response,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-lock: settings request failed, using defaults: {error:?}"
            );
            return None;
        }
    };
    match response {
        ControlResponse::Settings(snapshot) => Some(snapshot),
        _ => None,
    }
}

/// The saved UI scale (issue #501): the lock lays out in css pixels at this scale, as the shell
/// does. 1.0 when the display service does not answer.
#[must_use]
pub fn output_ui_scale() -> f32 {
    within(SERVICE_BUDGET, fetch_displays)
        .and_then(|displays| {
            let output = displays
                .outputs
                .iter()
                .find(|output| output.connected && output.primary)
                .or_else(|| displays.outputs.iter().find(|output| output.connected))?;
            Some(f32::from(output.shell_scale_percent) / 100.0)
        })
        .filter(|scale| (0.5..=4.0).contains(scale))
        .unwrap_or(1.0)
}

/// Returns connected output rectangles clipped to the X root. A full-root fallback keeps
/// lock coverage when the display service is unavailable or has no usable outputs.
pub fn lock_output_rects(root: Rect) -> Vec<Rect> {
    output_rects_from_snapshot(within(SERVICE_BUDGET, fetch_displays).as_ref(), root)
}

fn output_rects_from_snapshot(snapshot: Option<&DisplaySnapshot>, root: Rect) -> Vec<Rect> {
    if !root.is_valid() {
        return Vec::new();
    }
    let mut rects = snapshot
        .into_iter()
        .flat_map(|snapshot| &snapshot.outputs)
        .filter(|output| output.connected && output.geometry.is_valid())
        .filter_map(|output| output.geometry.intersection(root))
        .collect::<Vec<_>>();
    rects.sort_by_key(|rect| (rect.y, rect.x, rect.height, rect.width));
    rects.dedup();
    if rects.is_empty() { vec![root] } else { rects }
}

/// Per-output lock rectangles for a display snapshot.
///
/// `run.rs` is the only caller today, and it is gated behind the `x11` feature, but this is
/// geometry a presenter of any backend needs: a Wayland lock surface is created per output
/// too. Keeping it available without the feature is what lets a non-X11 presenter reuse it.
#[allow(dead_code)]
pub(crate) fn lock_output_rects_from_snapshot(snapshot: &DisplaySnapshot, root: Rect) -> Vec<Rect> {
    output_rects_from_snapshot(Some(snapshot), root)
}

/// One `GetDisplays` request on a fresh session connection. Bounded by the caller's deadline.
pub(crate) fn fetch_displays(deadline: Instant) -> Option<DisplaySnapshot> {
    // Skip the connect when the caller has already stopped waiting.
    remaining(deadline)?;
    let client = match ControlClient::connect(BusKind::Session) {
        Ok(client) => client,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-lock: display service unavailable, using full root: {error:?}"
            );
            return None;
        }
    };
    // `connect` may have consumed most of the budget; never wait longer than what is left.
    let timeout = remaining(deadline)?;
    let response = match client.call_with_timeout(&ControlRequest::GetDisplays, timeout) {
        Ok(response) => response,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-lock: display request failed, using full root: {error:?}"
            );
            return None;
        }
    };
    match response {
        ControlResponse::Displays(snapshot) => Some(snapshot),
        _ => None,
    }
}

fn value_text(value: &SettingValue) -> String {
    match value {
        SettingValue::Boolean(flag) => flag.to_string(),
        SettingValue::Integer(number) => number.to_string(),
        SettingValue::Percent(percent) => percent.to_string(),
        SettingValue::Rgb(rgb) => format!("#{rgb:06x}"),
        SettingValue::Text(text) => text.clone(),
    }
}

/// Name of the account owning `uid` in passwd-formatted `text` (`name:x:uid:gid:...`).
fn name_for_uid(passwd: &str, uid: u32) -> Option<String> {
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let _password = fields.next()?;
        let id: u32 = fields.next()?.parse().ok()?;
        (id == uid && !name.is_empty()).then(|| name.to_string())
    })
}

/// Real uid of this process from `/proc/self/status` (`Uid:\t<real>\t<effective>...`).
fn real_uid(status: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())
}

/// The account being unlocked. The process's real uid is authoritative (the environment is caller
/// controlled); `USER`/`LOGNAME` are used only when the uid cannot be resolved.
#[must_use]
pub fn username() -> Option<String> {
    let from_uid = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| real_uid(&status))
        .and_then(|uid| {
            std::fs::read_to_string("/etc/passwd")
                .ok()
                .and_then(|passwd| name_for_uid(&passwd, uid))
        });
    from_uid.or_else(|| {
        ["USER", "LOGNAME"]
            .iter()
            .filter_map(std::env::var_os)
            .filter_map(|value| value.into_string().ok())
            .map(|value| value.trim().to_string())
            .find(|value| !value.is_empty())
    })
}

#[cfg(test)]
mod username_tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use super::{name_for_uid, real_uid, remaining, within};
    use flamewm_api::{
        Rect,
        display::{DisplaySnapshot, OutputSnapshot},
    };

    fn output(geometry: Rect, connected: bool) -> OutputSnapshot {
        OutputSnapshot {
            id: flamewm_api::OutputId::new("test-output"),
            connector: "test".to_string(),
            edid_identity: String::new(),
            connected,
            primary: false,
            geometry,
            current_mode: flamewm_api::ModeId(1),
            modes: Vec::new(),
            shell_scale_percent: 100,

            rotation: flamewm_api::display::Rotation::Normal,
        }
    }

    #[test]
    fn resolves_the_account_from_uid_not_from_the_environment() {
        let passwd =
            "root:x:0:0:root:/root:/bin/bash\nlinsaftw:x:1000:1000::/home/linsaftw:/bin/zsh\n";
        assert_eq!(name_for_uid(passwd, 1000).as_deref(), Some("linsaftw"));
        assert_eq!(name_for_uid(passwd, 0).as_deref(), Some("root"));
        assert_eq!(name_for_uid(passwd, 4242), None);
        assert_eq!(name_for_uid("broken line\n::x\n", 0), None);
    }

    #[test]
    fn parses_the_real_uid_line() {
        assert_eq!(
            real_uid("Name:\tx\nUid:\t1000\t1001\t1000\t1000\n"),
            Some(1000)
        );
        assert_eq!(real_uid("Name:\tx\n"), None);
    }

    #[test]
    fn monitor_rectangles_are_clipped_and_disconnected_outputs_are_ignored() {
        let root = Rect::new(0, 0, 1920, 1080);
        let snapshot = DisplaySnapshot {
            generation: 1,
            outputs: vec![
                output(Rect::new(-100, 0, 1100, 900), true),
                output(Rect::new(1000, 0, 1000, 1080), true),
                output(Rect::new(0, 0, 1920, 1080), false),
            ],
            pending: None,
        };
        assert_eq!(
            super::output_rects_from_snapshot(Some(&snapshot), root),
            vec![Rect::new(0, 0, 1000, 900), Rect::new(1000, 0, 920, 1080),]
        );
    }

    #[test]
    fn no_display_snapshot_falls_back_to_full_root_coverage() {
        assert_eq!(
            super::output_rects_from_snapshot(None, Rect::new(0, 0, 1920, 1080)),
            vec![Rect::new(0, 0, 1920, 1080)]
        );
    }

    #[test]
    fn within_returns_a_fast_answer() {
        assert_eq!(within(Duration::from_secs(5), |_| Some(7)), Some(7));
    }

    #[test]
    fn within_gives_the_worker_the_caller_deadline() {
        let budget = Duration::from_secs(5);
        let left = within(budget, remaining).expect("deadline is still ahead");
        assert!(left <= budget);
        assert!(left > Duration::ZERO);
    }

    #[test]
    fn within_stops_waiting_when_the_budget_elapses() {
        let budget = Duration::from_millis(50);
        let started = Instant::now();
        let answer = within(budget, |_| {
            thread::sleep(Duration::from_millis(400));
            Some(1)
        });
        assert_eq!(answer, None);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn abandoned_queries_are_capped_and_reclaimed() {
        use super::{ABANDONED_WORKERS, MAX_ABANDONED_WORKERS};
        use std::sync::atomic::Ordering;
        use std::sync::{Arc, Mutex, mpsc};

        // Every blocked query waits on one gate; the test opens it at the end.
        let (release, gate) = mpsc::channel::<()>();
        let gate = Arc::new(Mutex::new(gate));
        let mut blocked = 0_usize;
        while ABANDONED_WORKERS.load(Ordering::Acquire) < MAX_ABANDONED_WORKERS && blocked < 64 {
            let gate = Arc::clone(&gate);
            let answer = within(Duration::from_millis(5), move |_| {
                let _ = gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .recv();
                Some(())
            });
            assert_eq!(answer, None);
            blocked += 1;
        }
        assert!(ABANDONED_WORKERS.load(Ordering::Acquire) >= MAX_ABANDONED_WORKERS);

        let started = Instant::now();
        assert_eq!(within(Duration::from_secs(5), |_| Some(1)), None);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "a refused query must not wait for its budget"
        );

        for _ in 0..blocked {
            release.send(()).expect("gate is open");
        }
        let mut reclaimed = false;
        for _ in 0..400 {
            if ABANDONED_WORKERS.load(Ordering::Acquire) < MAX_ABANDONED_WORKERS {
                reclaimed = true;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(reclaimed, "released workers must give their slots back");
    }

    #[test]
    fn remaining_is_none_once_the_deadline_passes() {
        let now = Instant::now();
        assert_eq!(remaining(now), None);
        assert!(remaining(now + Duration::from_millis(10)).is_some());
    }
}
