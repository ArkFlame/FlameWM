//! Runtime host for the assistant window: settings lookups, state paths, the worker message bus,
//! the wake pipe and the window backdrop.
//!
//! `lib.rs` keeps the public entry points and the assistant state machine behind this facade, the
//! same pattern as `.vendor/smithay-master/src/desktop/wayland/popup/mod.rs`.

use super::*;
use std::io::{Read as _, Write as _};
use std::sync::atomic::{AtomicBool, Ordering};

/// Bounded backoff for a transient chat failure. A turn waits at most the sum of these delays,
/// and a cancelled turn waits for none of them. No timer runs while the window is idle.
const CHAT_RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(500), Duration::from_millis(1_000)];

/// Messages from worker threads to the window.
#[derive(Clone)]
pub(crate) enum Msg {
    /// Model ids of the running Hermes proxy, or `None` when it is not running.
    Proxy(Option<Vec<String>>),
    /// A line for the notice, such as a fallback from the proxy to ARK AI.
    Notice(String),
    /// One step of the working animation.
    Tick,
    /// The user's message was appended to the store, or the store refused it. The writer thread
    /// sends this, so the turn starts only after the message is durable.
    Stored(String, Result<u64, AssistantError>),
    /// The writer retried a reply the store had refused, before the send's own message. Sent only
    /// when a retry ran; a refusal ends the send, so `Stored` does not follow it.
    Retried(Unsaved, Result<u64, AssistantError>),
    /// One streamed text piece of the running reply.
    Delta(String),
    /// The reply finished with its full text, or ended with the reason it did not.
    /// The label names the endpoint that answered, for error text.
    TurnDone(Result<String, AssistantError>, &'static str),
    /// Clears text streamed by a failed attempt before a retry starts.
    ResetPending,
    /// Voice setup progress: percent and the step it is on.
    VoiceProgress(u8, String),
    /// The voice setup finished, with the TTS model directory or the reason it failed.
    VoiceSetup(Result<PathBuf, AssistantError>),
    /// Samples of a stopped capture. Stopping waits on the capture process, so it runs off the window thread.
    Captured(Vec<i16>),
    /// A transcript, or the reason none was produced.
    Heard(Result<String, AssistantError>),
    /// Speech finished, was stopped, or failed.
    Spoke(Result<(), AssistantError>),
    /// The user clicked the speaking OSD.
    OsdClick,
}

/// A reply the store refused. It stays in memory until a save of it succeeds.
#[derive(Clone)]
pub(crate) struct Unsaved {
    pub(crate) role: Role,
    pub(crate) text: String,
    pub(crate) state: MsgState,
}

/// Sends a message to the window and pokes its wake pipe.
#[derive(Clone)]
pub(crate) struct Bus {
    pub(crate) tx: Sender<Msg>,
    pub(crate) wake: Arc<UnixStream>,
}

impl Bus {
    pub(crate) fn send(&self, msg: Msg) {
        if self.tx.send(msg).is_ok() {
            // A full pipe already holds a wake byte, so a dropped write loses nothing.
            let _ = (&*self.wake).write(&[1]);
        }
    }
}

pub(crate) fn flag(theme: &SettingsSnapshot, key: &str) -> bool {
    matches!(theme.values.get(key), Some(SettingValue::Boolean(true)))
}

/// The `assistant.apiKey` setting, or the public default when it is missing or blank. A stored
/// value that is not a valid key is kept, so the request reports why it fails.
pub(crate) fn api_key_setting(theme: &SettingsSnapshot) -> String {
    match theme.values.get("assistant.apiKey") {
        Some(SettingValue::Text(key)) => key_or_default(Some(key)),
        _ => key_or_default(None),
    }
}

pub(crate) fn fallback_models() -> Vec<String> {
    FALLBACK_MODELS.iter().map(|id| (*id).to_owned()).collect()
}

/// `$XDG_STATE_HOME/flamewm/assistant`, falling back to `~/.local/state`.
pub(crate) fn state_dir() -> Option<PathBuf> {
    // The XDG value is used alone when set, so a session that sets it but has no HOME still finds its
    // state directory. HOME is needed only for the fallback.
    let base = match env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        Some(base) => base,
        None => env::home_dir()?.join(".local/state"),
    };
    Some(base.join("flamewm").join("assistant"))
}

pub(crate) fn window_backdrop(
    snapshot: &SettingsSnapshot,
) -> flamewm_ui_x11::backdrop::WindowBackdrop {
    let blur = match snapshot.values.get("surfaceBlurPercent") {
        Some(SettingValue::Percent(value)) => (*value).min(100),
        _ => 80,
    };
    let opacity = match snapshot.values.get("surfaceOpacity") {
        Some(SettingValue::Percent(value)) => (*value).min(100),
        _ => 50,
    };
    flamewm_ui_x11::backdrop::WindowBackdrop {
        wallpaper: flamewm_ui_x11::backdrop::desktop_source(
            snapshot,
            &flamewm_api::paths::workspace_packaged_root(),
        ),
        opacity_percent: opacity,
        blur_percent: blur,
    }
}

/// Runs the proxy probe on its own thread. Cancelling `cancel` ends the probe early, so a stopped
/// turn waits only as long as the probe takes to notice. Returns `None` when the probe fails or the
/// turn is cancelled first.
fn probe_proxy_off_thread(cancel: &CancelToken) -> Option<Vec<String>> {
    let (tx, rx) = mpsc::channel();
    let probe_cancel = cancel.clone();
    thread::spawn(move || {
        let _ = tx.send(proxy_models(&probe_cancel));
    });
    // Blocks until the probe thread reports. The probe honours `cancel` and its own
    // PROBE_LIMIT, so this wait is bounded without a 50 Hz poll.
    let found = rx.recv().ok().flatten();
    if cancel.is_cancelled() { None } else { found }
}

/// Probes the Hermes proxy on a detached thread and sends the result to the window. The window
/// never waits for it: the menu gains or loses the Hermes group when the reply lands. `inflight`
/// keeps one probe running at a time, so repeated menu opens do not stack threads.
pub(crate) fn probe_proxy_in_background(bus: &Bus, inflight: &Arc<AtomicBool>) {
    if inflight.swap(true, Ordering::AcqRel) {
        return;
    }
    let (bus, inflight) = (bus.clone(), Arc::clone(inflight));
    thread::spawn(move || {
        let _clear = ClearInflight(inflight);
        bus.send(Msg::Proxy(proxy_models(&CancelToken::new())));
    });
}

/// Clears the probe's in-flight flag when the probe thread ends, including by panic. Without it a
/// panicking probe would leave the flag set and stop every later probe.
struct ClearInflight(Arc<AtomicBool>);

impl Drop for ClearInflight {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// One streamed reply. A selected Hermes proxy is probed first (300 ms limit, cancellable); when it
/// is gone the turn falls back to ARK AI with a notice. Each text piece and the final result go back
/// to the window.
pub(crate) fn turn_job(
    bus: &Bus,
    selected: &Selection,
    ark_key: &str,
    turns: &[Turn],
    cancel: &CancelToken,
) {
    let proxy_up = if selected.provider == Provider::HermesProxy {
        let found = probe_proxy_off_thread(cancel);
        let up = found.is_some();
        bus.send(Msg::Proxy(found));
        up
    } else {
        true
    };
    let (used, notice) = resolve(selected, proxy_up);
    if let Some(notice) = notice {
        bus.send(Msg::Notice(notice));
    }
    let ep = endpoint(used.provider, ark_key);
    let label = ep.label;
    let attempt = || {
        OpenAiClient::new(ep.clone()).and_then(|client| {
            client.chat(&used.model, turns, cancel, &mut |delta| {
                bus.send(Msg::Delta(delta.to_owned()));
            })
        })
    };
    let mut result = attempt();
    for delay in CHAT_RETRY_DELAYS {
        if !result
            .as_ref()
            .err()
            .is_some_and(AssistantError::is_retryable)
            || cancel.is_cancelled()
        {
            break;
        }
        bus.send(Msg::ResetPending);
        bus.send(Msg::Notice(format!(
            "Connection problem, retrying in {:.1}s...",
            delay.as_secs_f64()
        )));
        cancellable_sleep(delay, cancel);
        if cancel.is_cancelled() {
            result = Err(AssistantError::Cancelled);
            break;
        }
        result = attempt();
    }
    bus.send(Msg::TurnDone(result, label));
}

/// Sleeps for `delay`, or returns as soon as `cancel` is set, so Stop does not wait out a retry.
fn cancellable_sleep(delay: Duration, cancel: &CancelToken) {
    let (tx, rx) = mpsc::channel::<()>();
    // Cancelled before registration calls the wake at once, so the receive returns at once too.
    let _wake = cancel.on_cancel(move || {
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(delay);
}

/// Drains the wake pipe. It carries only "something changed" bytes, so the data is discarded.
pub(crate) fn drain(reader: &mut UnixStream) -> UiWakeDrain {
    let mut buffer = [0_u8; 64];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return UiWakeDrain::Retire,
            Ok(_) => (),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                return UiWakeDrain::Keep;
            }
            Err(_) => return UiWakeDrain::Retire,
        }
    }
}

pub(crate) fn nonblocking_pair() -> Result<(UnixStream, UnixStream), String> {
    let (reader, writer) = UnixStream::pair().map_err(|error| error.to_string())?;
    reader
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    writer
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    Ok((reader, writer))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT_API_KEY_FOR_TESTS: &str = flamewm_assistant_core::DEFAULT_API_KEY;

    #[test]
    fn cancelled_proxy_probe_yields_nothing_without_polling() {
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(probe_proxy_off_thread(&cancel), None);
    }

    fn test_bus() -> (Bus, mpsc::Receiver<Msg>) {
        let (tx, rx) = mpsc::channel();
        let (_reader, writer) = nonblocking_pair().expect("wake pipe");
        (
            Bus {
                tx,
                wake: Arc::new(writer),
            },
            rx,
        )
    }

    #[test]
    fn background_probe_is_skipped_while_one_is_in_flight() {
        let (bus, rx) = test_bus();
        let inflight = Arc::new(AtomicBool::new(true));
        probe_proxy_in_background(&bus, &inflight);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn background_probe_reports_and_clears_its_flag() {
        let (bus, rx) = test_bus();
        let inflight = Arc::new(AtomicBool::new(false));
        probe_proxy_in_background(&bus, &inflight);
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(Msg::Proxy(_))
        ));
        // The flag clears just after the send, so a second probe can start.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while inflight.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            thread::yield_now();
        }
        assert!(!inflight.load(Ordering::Acquire));
        probe_proxy_in_background(&bus, &inflight);
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(Msg::Proxy(_))
        ));
    }

    #[test]
    fn api_key_comes_from_settings_or_the_public_default() {
        let mut theme = SettingsSnapshot::new(1);
        assert_eq!(api_key_setting(&theme), DEFAULT_API_KEY_FOR_TESTS);
        theme
            .values
            .insert("assistant.apiKey".into(), SettingValue::Text("   ".into()));
        assert_eq!(api_key_setting(&theme), DEFAULT_API_KEY_FOR_TESTS);
        theme.values.insert(
            "assistant.apiKey".into(),
            SettingValue::Text("ark_mine".into()),
        );
        assert_eq!(api_key_setting(&theme), "ark_mine");
        // A retired Hermes URL setting is never read as a key.
        let mut legacy = SettingsSnapshot::new(1);
        legacy.values.insert(
            "assistant.hermesUrl".into(),
            SettingValue::Text("http://127.0.0.1:8642".into()),
        );
        assert_eq!(api_key_setting(&legacy), DEFAULT_API_KEY_FOR_TESTS);
    }

    #[test]
    fn speech_flags_default_off() {
        let mut theme = SettingsSnapshot::new(1);
        assert!(!flag(&theme, "assistant.speechToText"));
        theme
            .values
            .insert("assistant.speechToText".into(), SettingValue::Boolean(true));
        assert!(flag(&theme, "assistant.speechToText"));
        assert!(!flag(&theme, "assistant.textToSpeech"));
    }

    #[test]
    fn fallback_list_is_lite_flash_pro() {
        assert_eq!(fallback_models(), vec!["lite", "flash", "pro"]);
    }
}
