use super::*;

#[must_use]
pub fn persisted_cursor_theme() -> Option<String> {
    persisted_settings().map(|settings| settings.cursor_theme)
}

/// Persisted `appearance` from the settings file at startup. `None` when the
/// file is missing or unparsable.
#[must_use]
pub fn persisted_appearance() -> Option<AppearanceMode> {
    persisted_settings().map(|settings| settings.appearance)
}

/// Read once per start: the cursor and appearance readers share one load, so the corrupt-file notice
/// is printed at most once and the quarantine runs once.
pub(super) fn persisted_settings() -> Option<flamewm_platform::settings::ProductSettings> {
    static PERSISTED: std::sync::OnceLock<Option<flamewm_platform::settings::ProductSettings>> =
        std::sync::OnceLock::new();
    PERSISTED.get_or_init(load_persisted_settings).clone()
}

fn load_persisted_settings() -> Option<flamewm_platform::settings::ProductSettings> {
    let (path, _) = settings_path();
    // No resolvable config root: nothing to read, defaults apply.
    if path.as_os_str().is_empty() {
        return None;
    }
    let epoch_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    // Same quarantine rules as the platform host: an unreadable or unparsable file is preserved as
    // `settings.corrupt-<epoch>` and reported once. The caller then sees `None`, as for a missing file.
    let loaded = flamewm_platform::settings::load_settings(&path, epoch_secs);
    if loaded.notice.is_some() || !path.is_file() {
        return None;
    }
    Some(loaded.settings.effective())
}

/// Single settings sync point: applies the WM-owned snapshot effects, then
/// notifies the optional observer with the same snapshot.
pub(super) fn publish_settings_snapshot(
    observer: &SharedSettingsObserver,
    snapshot: &SettingsSnapshot,
) {
    sync_snap_preview_opacity(snapshot);
    crate::live_settings::sync(snapshot);
    sync_window_decoration(snapshot);
    sync_idle_lock_timeout(snapshot);
    crate::sleep_lock::set_live(
        flamewm_api::settings::boolean_value(snapshot, "lockOnSleep").unwrap_or(false),
    );
    // Applied on the WM loop turn, and only when the committed value changed.
    crate::display_off::set_live(flamewm_api::settings::idle_display_off_minutes(snapshot));
    crate::idle_dim::set_live(flamewm_api::settings::idle_dim_minutes(snapshot));
    crate::pointer_input::set_live(snapshot);
    // The filter itself is applied on the WM loop turn; this only records the committed values.
    crate::blue_light::set_config(flamewm_api::blue_light::BlueLightConfig::from_snapshot(
        snapshot,
    ));
    crate::blue_light::set_invert(flamewm_api::blue_light::gamma_inverts(snapshot));
    crate::zoom::set_committed(crate::zoom::committed_from_snapshot(snapshot));
    crate::zoom::set_follow(crate::zoom::follow_from_snapshot(snapshot));
    // Realised on the WM loop turn (`output_scale::apply`) when the committed scales change.
    crate::output_scale::set_live(crate::output_scale::scales_from_snapshot(snapshot));
    if let Some(observer) = observer.borrow_mut().as_mut() {
        observer(snapshot);
    }
}

pub(super) fn sync_window_decoration(snapshot: &SettingsSnapshot) {
    crate::chrome::set_live_chrome_tokens(crate::chrome::chrome_tokens_from_settings(snapshot));
    crate::animation::set_live_settings(crate::animation::settings_from_snapshot(snapshot));
}

pub(super) fn sync_idle_lock_timeout(snapshot: &SettingsSnapshot) {
    // Missing or out-of-range values fall back to manual lock only (0).
    let minutes = match snapshot.values.get("lockTimeoutMinutes") {
        Some(SettingValue::Integer(minutes)) => u16::try_from(*minutes).unwrap_or(0),
        _ => 0,
    };
    idle::set_live_lock_timeout(minutes);
}

pub(super) fn sync_snap_preview_opacity(snapshot: &SettingsSnapshot) {
    if let Some(SettingValue::Percent(opacity)) =
        snapshot.values.get("WindowSnapPreviewFillOpacity")
    {
        crate::snap_preview::set_live_opacity(*opacity);
    }
}

/// Drain one `WmChangeSet` once per reactor turn: refresh only required
/// snapshots, emit one snapshot signal per changed domain plus legacy
/// revision-only compat. MANAGE/MINIMIZE/RESTORE/CLOSE -> Windows+Panels,
/// WORKSPACE SWITCH -> Workspaces+Panels. `work_area`-only turns emit nothing.
/// Resolves the product settings file; the rule lives in `flamewm_api::paths::settings_path`,
/// shared with the Wayland compositor.
pub(crate) fn settings_path() -> (PathBuf, &'static str) {
    flamewm_api::paths::settings_path()
}
