use super::*;

/// Quick-control host state behind the reactor callbacks: one reactor
/// owns the X11 surface FD, the nonblocking parent command FD, and tick
/// timers. No per-popup thread, no async runtime.
pub(crate) struct HostState {
    pub(crate) surfaces: HelperSurfaces,
    pub(crate) snapshot: QuickControlSnapshot,
    pub(crate) dispatcher: Option<Arc<flamewm_control_dbus::MutationDispatcher>>,
    /// Coalesced live system update to project on the next UI turn.
    pub(crate) system_reprojection_pending: bool,
    /// Only a keyboard focus ring moved (Wi-Fi Tab/Up/Down, power Tab): the next UI turn repaints the
    /// open popup's outlines instead of the whole popup. A pending full reprojection already covers it.
    pub(crate) focus_pending_flag: bool,
    /// Parsed parent commands awaiting the tick drain.
    pub(crate) queue: VecDeque<Command>,
    /// Set on parent EOF or SHUTDOWN; the tick stops the loop cleanly.
    pub(crate) shutdown: bool,
    /// Applied live cursor theme for this thread's helper windows.
    pub(crate) cursor_theme: crate::cursor_theme::CursorThemeSync,
    /// Lazily built icon resolver for playback-stream app icons in the audio popup.
    pub(crate) audio_icons: crate::projection::AudioIcons,
    /// A one-shot wake is pending that reprojects the open audio popup once its icon build lands.
    pub(crate) audio_icon_retry_armed: bool,
    pub(crate) latest_sequence: u64,
    pub(crate) active_sequence: Option<u64>,
    /// Local date the pending calendar midnight wake was armed for. `None` when no wake is
    /// pending. A close keeps the wake (the reactor cannot cancel it), so this survives until
    /// the wake fires and clears it.
    pub(crate) calendar_day: Option<(i32, u8, u8)>,
    /// Generation of the armed calendar midnight timer. A failed registration bumps it, so a
    /// stale one-shot callback is a no-op instead of acting on a different wake.
    pub(crate) calendar_midnight: u64,
}
