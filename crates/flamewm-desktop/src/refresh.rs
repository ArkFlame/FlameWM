use super::menu_popup::with_popup_document;
use super::*;
use flamewm_control_core::ControlError;
use std::borrow::Cow;

pub(crate) fn rescan_desktop(state: &mut DesktopState) -> Result<(), String> {
    rescan_desktop_changed(state).map(|_| ())
}

/// Rescan that reports whether the listing (items, names, kinds, cells) differs from the previous
/// one. `false` means the model is byte-equal to before, so nothing downstream needs projecting.
pub(crate) fn rescan_desktop_changed(state: &mut DesktopState) -> Result<bool, String> {
    state
        .model
        .rescan_with_grids(
            &state.directory,
            &state.default_output,
            &state.output_grids,
            state.grid,
        )
        .map_err(|error| format!("{error:?}"))
}

pub(crate) fn selected_menu_id(state: &DesktopState) -> Option<String> {
    state
        .menu
        .as_ref()
        .and_then(|menu| menu.selected_id.clone())
}

pub(crate) fn update_gauges(state: &DesktopState) {
    model_gauge().set((state.model.items().count() as u64).saturating_mul(256));
    launcher_gauge().set((state.launchers.len() as u64).saturating_mul(320));
    icon_gauge().set(state.icons.memory_estimate_bytes() as u64);
}

/// Bound for the reads that run before the first frame. A slow bus degrades to the defaults, and
/// live signals correct them, instead of stalling the first frame behind the 10 s call timeout.
const STARTUP_QUERY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

/// One control connection shared by the startup reads. Opening it once instead of per query keeps
/// the first frame from paying three connection setups; a failed connect degrades each read.
pub(crate) fn startup_control_client() -> Result<ControlClient, String> {
    control_client()
}

#[cfg(test)]
pub(crate) fn query_workspaces() -> WorkspaceSnapshot {
    query_workspaces_on(&startup_control_client())
}

/// One startup read over the shared control connection. Only the response `decode` accepts yields
/// a value; a failed connect, a failed call or any other response logs once and yields
/// `fallback()`. The bounded timeout keeps a slow bus from stalling the first frame.
fn startup_read<T>(
    client: &Result<ControlClient, String>,
    what: &str,
    request: &ControlRequest,
    decode: impl FnOnce(ControlResponse) -> Result<T, ControlResponse>,
    fallback: impl FnOnce() -> T,
) -> T {
    let client = match client {
        Ok(client) => client,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "desktop: startup {what} subscription degraded: {error}; using defaults"
            );
            return fallback();
        }
    };
    match client.call_with_timeout(request, STARTUP_QUERY_TIMEOUT) {
        Ok(response) => decode(response).unwrap_or_else(|other| {
            flamewm_api::diag_eprintln!(
                "desktop: startup {what} returned {other:?}; using defaults"
            );
            fallback()
        }),
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "desktop: startup {what} failed: {}; using defaults",
                error.message
            );
            fallback()
        }
    }
}

#[allow(clippy::result_large_err)] // the error is the unexpected response itself
pub(crate) fn query_workspaces_on(client: &Result<ControlClient, String>) -> WorkspaceSnapshot {
    startup_read(
        client,
        "workspaces",
        &ControlRequest::GetWorkspaces,
        |response| match response {
            ControlResponse::Workspaces(snapshot) => Ok(snapshot),
            other => Err(other),
        },
        || WorkspaceSnapshot {
            revision: 0,
            count: 1,
            active_index: 0,
            last_index: None,
            occupancy: Vec::new(),
            names: Vec::new(),
        },
    )
}

/// Startup read of the shell's cached forecast. Live changes arrive as `WeatherFeedChanged`;
/// an unreachable host leaves the widget in its "No data" state.
#[allow(clippy::result_large_err)]
pub(crate) fn query_weather_feed_on(
    client: &Result<ControlClient, String>,
) -> flamewm_api::weather::WeatherFeedSnapshot {
    startup_read(
        client,
        "weather feed",
        &ControlRequest::GetWeatherFeed,
        |response| match response {
            ControlResponse::WeatherFeed(snapshot) => Ok(snapshot),
            other => Err(other),
        },
        flamewm_api::weather::WeatherFeedSnapshot::default,
    )
}

#[allow(clippy::result_large_err)]
pub(crate) fn query_settings_on(client: &Result<ControlClient, String>) -> SettingsSnapshot {
    startup_read(
        client,
        "settings",
        &ControlRequest::GetSettings,
        |response| match response {
            ControlResponse::Settings(snapshot) => Ok(snapshot),
            other => Err(other),
        },
        || SettingsSnapshot::new(0),
    )
}

pub(crate) fn monitor_rects(geometries: &[(OutputId, Rect)]) -> Vec<Rect> {
    geometries.iter().map(|(_, rect)| *rect).collect()
}

/// Logs a best-effort subscription or registration that failed; the desktop keeps running without it.
pub(crate) fn warn_degraded<T, E: std::fmt::Display>(subscription: &str, result: Result<T, E>) {
    if let Err(error) = result {
        super::log_limit::emit(
            "degraded subscription",
            format_args!("desktop: degraded {subscription} subscription: {error}"),
        );
    }
}

/// Publishes the wallpaper mean as the in-memory `wallpaperMeanRgb` derived setting. The mean is
/// computed only when the loader generation changes, and a publish is sent only when the value
/// differs from the last one accepted. Without a control queue the mean is simply not published.
pub(crate) fn publish_wallpaper_mean(state: &mut DesktopState) {
    let generation = state.wallpaper_loader.state().generation;
    if state.wallpaper_mean_generation == Some(generation) {
        return;
    }
    // Mark the generation only once a dispatcher exists, so a mean computed before the control
    // queue is up is still published on a later frame instead of being dropped for good.
    let Some(dispatcher) = state.mutations.as_ref() else {
        return;
    };
    state.wallpaper_mean_generation = Some(generation);
    let rgb = wallpaper_mean::presentation_mean(&state.wallpaper_loader.state().presentation);
    if state.published_wallpaper_mean == Some(rgb) {
        return;
    }
    let request = ControlRequest::ApplySettings(flamewm_api::settings::SettingsTransaction {
        expected_revision: 0,
        changes: vec![flamewm_api::settings::SettingsChange {
            key: "wallpaperMeanRgb".to_owned(),
            value: Some(flamewm_api::settings::SettingValue::Integer(i64::from(rgb))),
        }],
        reset_section: None,
    });
    if dispatcher.submit(request).is_ok() {
        state.published_wallpaper_mean = Some(rgb);
    } else {
        // Queue full or closed: retry on the next frame rather than leaving the backdrop unpublished.
        state.wallpaper_mean_generation = None;
    }
}

/// A rejected worker mutation must not consume the generation: clear both marks so the next frame
/// re-enqueues the mean instead of leaving the backdrop tint stale.
pub(crate) fn note_wallpaper_mean_result(
    published: &mut Option<u32>,
    generation: &mut Option<u64>,
    outcome: &Result<ControlResponse, ControlError>,
) {
    if outcome.is_err() {
        *published = None;
        *generation = None;
    }
}

/// Resolves wallpaper settings and requests a root canvas fitted independently per output unless
/// the user opts into the legacy shared canvas.
pub(crate) fn request_wallpaper(
    loader: &mut wallpaper_loader::WallpaperLoader,
    snapshot: &SettingsSnapshot,
    monitors: &[Rect],
) -> Result<u64, wallpaper_loader::LoaderClosed> {
    let source = wallpaper_loader::source_for_settings(
        setting_text(snapshot, "wallpaperMode"),
        setting_text(snapshot, "wallpaper"),
        setting_text(snapshot, "wallpaperColor"),
    );
    match source {
        wallpaper_loader::WallpaperSource::Solid(rgb) => loader.request_solid(rgb),
        wallpaper_loader::WallpaperSource::Image(path) => {
            let share = setting_bool(snapshot, "shareWallpaper", false);
            loader.request_layout(
                path,
                wallpaper_fit::parse(setting_text(snapshot, "wallpaperFit")),
                monitors,
                share,
            )
        }
    }
}

/// Re-projects every item under a new icon theme generation. The rebuild runs on the icon
/// worker; the pending flag is polled on each UI tick until that generation is installed.
/// Results queued for the previous generation never match a re-projected slot key.
pub(crate) fn refresh_icon_theme(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    // A theme the watch rebuilt on disk is parked until polled. Install it on this live turn: a
    // later Desktop directory event is not guaranteed, so the icons could stay on the old theme.
    if state.icons.install_watched_theme() {
        return sync_document(document, state);
    }
    if !state.icon_theme_pending || !state.icons.apply_icon_theme(&state.icon_theme) {
        return Ok(());
    }
    state.icon_theme_pending = false;
    sync_document(document, state)
}

/// Re-projects the weather widgets when the shell publishes a new feed.
pub(crate) fn refresh_weather_projection(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    if !state.weather_visual_dirty {
        return Ok(());
    }
    state.weather_visual_dirty = false;
    widgets::sync_widgets(document, state)
}

/// Per-turn refresh of every projection; the first failure stops the pass, never the desktop.
pub(crate) fn refresh_all(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    refresh_settings_projection(document, state)?;
    refresh_weather_projection(document, state)?;
    refresh_icon_theme(document, state)?;
    refresh_workspace_projection(document, state)?;
    refresh_if_changed(document, state)?;
    refresh_launcher_results(document, state)?;
    apply_pending_icon_results(document, state)?;
    // A live drag ghost that painted the fallback icon upgrades as soon as its drained raster
    // lands; without a slot sync the miss would otherwise keep the fallback until release.
    if state
        .drag_ghost
        .as_ref()
        .is_some_and(|ghost| ghost.visible && !ghost.icon_resolved)
    {
        sync_drag_ghost(document, state)?;
    }
    sync_conversion_preview(document, state)?;
    sticky::poll_persist(document, state)
}

pub(crate) fn refresh_settings_projection(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    if !state.settings_visual_dirty {
        return Ok(());
    }
    // A fully covered desktop paints nothing: keep the dirty flag armed so the uncover flush runs
    // this projection once, instead of re-tinting and re-applying the theme while nobody can see it.
    if widgets::is_obscured(state) {
        return Ok(());
    }
    loop {
        match state.wallpaper_loader.poll() {
            wallpaper_loader::PollOutcome::Idle => break,
            wallpaper_loader::PollOutcome::Failed { generation } => {
                if let Some(diagnostic) = &state.wallpaper_loader.state().diagnostic {
                    flamewm_api::diag_eprintln!(
                        "desktop: wallpaper generation {generation} failed for {}: {}",
                        diagnostic.path.display(),
                        diagnostic.message
                    );
                }
            }
            wallpaper_loader::PollOutcome::Applied { .. }
            | wallpaper_loader::PollOutcome::Stale { .. }
            | wallpaper_loader::PollOutcome::Unchanged { .. } => {}
        }
    }
    publish_wallpaper_mean(state);
    if icon_theme_changed(&state.icon_theme, &state.settings) {
        state.icon_theme = resolved_icon_theme(&state.settings);
        state.icon_theme_pending = true;
    }
    // SettingsSnapshotChanged is the live authority for stickyNotesEnabled and
    // DesktopEntryScalePercent; wallpaper stays on the bounded loader path.
    state.sticky.notes_enabled = setting_bool(&state.settings, "stickyNotesEnabled", true);
    let hide_icons = !setting_bool(&state.settings, SHOW_DESKTOP_ICONS, true);
    if state.model.set_hidden(hide_icons) {
        // Invisible icons must not stay selected (keyboard actions act on the selection).
        state.selection = SelectionModel::default();
        sync_document(document, state)?;
    }
    let entry_scale = desktop_entry_scale(&state.settings);
    let entry_scale_changed = entry_scale != state.entry_scale_percent;
    if entry_scale_changed {
        state.entry_scale_percent = entry_scale;
        state.grid = GridConfig::compute_with_entry_scale(
            state.grid.work_area,
            state.grid.scale_percent,
            entry_scale,
        );
        for grid in state.output_grids.values_mut() {
            *grid = GridConfig::compute_with_entry_scale(
                grid.work_area,
                grid.scale_percent,
                entry_scale,
            );
        }
    }
    projection::project_global_font_defaults(document, &state.settings)?;
    projection::project_background(document, &state.wallpaper_loader.state().presentation)?;
    if let Err(error) = project_accent_tokens(document, &state.settings) {
        // Optional visual tokens must never terminate the desktop at startup.
        super::log_limit::emit(
            "accent tokens not projected",
            format_args!("desktop: accent tokens not projected: {error}"),
        );
    }
    sync_selection_visuals(document, state)?;
    sticky::sync_sticky(document, state)?;
    for id in projection::MENU_SURFACE_IDS {
        projection::project_menu_surface(document, id, &state.settings)?;
    }
    // The open sticky menu lives in the popup window: re-show it so its fill and corners follow.
    if matches!(
        state.menu.as_ref().map(|menu| menu.kind),
        Some(MenuKind::Sticky)
    ) {
        sync_menu(document, state)?;
    }
    // Inheriting widget cards read the same global surface fill and blur as the menus above.
    widgets::sync_widgets(document, state)?;
    // Redraw the active radial hover with the current accent after live theme
    // changes; clearing the stamp forces regeneration of the one segment only.
    if let Some(sector) = state.wheel_hover.take() {
        with_popup_document(state, |popup, state| {
            update_wheel_hover(popup, state, Some(sector))
        })?;
    }
    sync_cursor_theme(state);
    flamewm_ui_x11::apply_render_acceleration(&state.settings);
    if entry_scale_changed {
        sync_document(document, state)?;
    }
    state.settings_visual_dirty = false;
    Ok(())
}

const CURSOR_RETRY_INITIAL: std::time::Duration = std::time::Duration::from_secs(5);
const CURSOR_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(300);

/// A failed cursor theme reload: the theme that failed, its message, and the backoff window.
#[derive(Debug, Clone)]
pub(crate) struct CursorThemeFailure {
    theme: String,
    message: String,
    retry_at: std::time::Instant,
    delay: std::time::Duration,
}

/// `XCURSOR_PATH` cannot change after exec, so it is read once for the process instead of on
/// every settings sync.
fn cursor_search_path() -> &'static str {
    static SEARCH_PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SEARCH_PATH.get_or_init(|| std::env::var("XCURSOR_PATH").unwrap_or_default())
}

/// `None` while the failed theme is inside its backoff window; otherwise the delay to apply if
/// this attempt fails again (doubling per consecutive failure of the same theme, capped).
fn cursor_retry_delay(
    failure: Option<&CursorThemeFailure>,
    theme: &str,
    now: std::time::Instant,
) -> Option<std::time::Duration> {
    match failure {
        Some(failure) if failure.theme == theme => {
            if now < failure.retry_at {
                return None;
            }
            Some((failure.delay * 2).min(CURSOR_RETRY_MAX))
        }
        _ => Some(CURSOR_RETRY_INITIAL),
    }
}

/// Logs a failure once per distinct (theme, message); repeats of the same failure stay silent.
fn cursor_failure_is_new(failure: Option<&CursorThemeFailure>, theme: &str, message: &str) -> bool {
    !matches!(failure, Some(f) if f.theme == theme && f.message == message)
}

/// Reloads the live cursor owners when the resolved `cursorTheme` changed. A failed reload
/// keeps the previous theme (rollback), is retried with exponential backoff, and logs once per
/// distinct failure.
pub(crate) fn sync_cursor_theme(state: &mut DesktopState) {
    sync_cursor_theme_at(state, std::time::Instant::now());
}

fn sync_cursor_theme_at(state: &mut DesktopState, now: std::time::Instant) {
    if !state.settings.values.contains_key("cursorTheme") {
        return;
    }
    let search_path = cursor_search_path();
    let requested = setting_text(&state.settings, "cursorTheme");
    let Some(theme) = flamewm_session_core::cursor_theme_reload(
        state.applied_cursor_theme.as_deref(),
        requested,
        search_path,
    ) else {
        state.cursor_theme_failure = None;
        return;
    };
    let Some(delay) = cursor_retry_delay(state.cursor_theme_failure.as_ref(), &theme, now) else {
        return;
    };
    let errors = flamewm_ui_x11::apply_cursor_theme(&theme);
    if errors.is_empty() {
        state.applied_cursor_theme = Some(theme);
        state.cursor_theme_failure = None;
        return;
    }
    let message = errors.join("; ");
    if cursor_failure_is_new(state.cursor_theme_failure.as_ref(), &theme, &message) {
        flamewm_api::diag_eprintln!("desktop: cursor theme reload failed: {message}");
    }
    state.cursor_theme_failure = Some(CursorThemeFailure {
        theme,
        message,
        retry_at: now + delay,
        delay,
    });
}

/// Paths of the selected items that deletion may remove (the trash pseudo-item never is).
pub(crate) fn selected_deletable_paths(state: &DesktopState) -> Vec<PathBuf> {
    state
        .model
        .items()
        .filter(|item| {
            state.selection.selected().contains(&item.id)
                && item.kind != DesktopItemKind::TrashPseudo
        })
        .map(|item| item.path.clone())
        .collect()
}

pub(crate) fn state_path(name: &str) -> Result<PathBuf, String> {
    let base =
        flamewm_api::paths::xdg_dir("XDG_STATE_HOME", ".local/state").ok_or("HOME is not set")?;
    Ok(base.join(name))
}

pub(crate) fn refresh_if_changed(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    // One rescan per burst: reactor drains inotify, reduce consumes flag once.
    if !state.dirty.swap(false, Ordering::Acquire) {
        return Ok(());
    }
    inotify_rescan_counter().increment();
    let _span = rescan_point().start();
    // A failed rescan or sync keeps the burst pending: the flag is restored so the next turn
    // retries instead of showing the pre-event listing until an unrelated event arrives.
    let listing_changed = match rescan_desktop_changed(state) {
        Ok(changed) => changed,
        Err(error) => {
            state.dirty.store(true, Ordering::Release);
            return Err(error);
        }
    };
    let launchers_changed = refresh_launchers(state);
    // A burst that leaves the listing and every launcher's projected fields equal (an attribute
    // touch, a write to a plain file, a rewrite of an identical .desktop file) has nothing to
    // project or repaint. The model and caches are already current, so skip the sync.
    if listing_changed || launchers_changed || state.listing_projection_stale {
        state.listing_projection_stale = true;
        if let Err(error) = sync_document(document, state) {
            state.dirty.store(true, Ordering::Release);
            return Err(error);
        }
        state.listing_projection_stale = false;
    }
    update_gauges(state);
    Ok(())
}

/// A workspace transition must never carry a menu (including the delete
/// confirmation or a conversion wheel) onto a different desktop. This is a
/// presentation-only transaction; it does not rescan the filesystem.
pub(crate) fn clear_workspace_menu_state(
    menu: &mut Option<MenuState>,
    pending_delete: &mut Option<Vec<PathBuf>>,
) {
    *menu = None;
    *pending_delete = None;
}

pub(crate) fn dismiss_workspace_menus(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    clear_workspace_menu_state(&mut state.menu, &mut state.pending_delete);
    state.pending_open_batch = None;
    // A double-click held for a launcher's first read belongs to the desktop it was made on.
    state.deferred_opens.clear();
    hide_menus(document, state)?;
    hide_confirm(document, &mut state.menu_rects)
}

pub(crate) fn refresh_workspace_projection(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    if !state.workspace_visual_dirty {
        return Ok(());
    }
    let _project = workspace_project_point().start();
    // Context menus are transient to the workspace where they were opened.
    // Do not reproject a stale desktop/file/sticky menu on the newly active one.
    dismiss_workspace_menus(document, state)?;
    sticky::sync_sticky(document, state)?;
    // A wallpaper file rewritten in place keeps its path, so no settings change reaches the loader.
    // A repeat request costs one stat on the worker: it decodes only when the file identity moved,
    // and a changed frame arms the settings projection through the loader's wake.
    let monitors = monitor_rects(&state.output_geometries);
    if let Err(error) = request_wallpaper(&mut state.wallpaper_loader, &state.settings, &monitors) {
        flamewm_api::diag_eprintln!(
            "desktop: wallpaper check on workspace change failed: {error:?}"
        );
    }
    state.workspace_visual_dirty = false;
    state.workspace_present_pending = true;
    Ok(())
}

/// Launcher metadata cache keyed by path, refreshed after every rescan.
/// The Icon= value wins; per-kind defaults apply otherwise. Parsing stays in
/// the applications owner; this cache only records the outcome.
///
/// This pass does no file IO. It plans a read on the launcher worker (`launcher_jobs`) for each
/// launcher the directory watch named, plus any new or unreadable one. An entry that is neither is
/// kept as it is. An entry with a read in flight keeps its last label, icon and validity until the
/// read lands, so nothing flickers. A stuck mount therefore stalls only the labels, never the turn.
///
/// Returns `true` when a launcher left the cache. Projected fields of a read in flight change only
/// when that read lands (`refresh_launcher_results`), which runs its own sync.
pub(crate) fn refresh_launchers(state: &mut DesktopState) -> bool {
    let changed = state.changed.take();
    let mut previous = std::mem::take(&mut state.launchers);
    let mut next = BTreeMap::new();
    let mut listed = BTreeSet::new();
    for item in state.model.items() {
        if item.kind != DesktopItemKind::DesktopLauncher {
            continue;
        }
        let touched = changed.as_ref().is_none_or(|names| {
            item.path
                .file_name()
                .is_some_and(|name| names.contains(name))
        });
        let held = previous.remove(&item.path);
        let pending = state.launcher_pending.contains_key(&item.path);
        let reusable = held
            .as_ref()
            .is_some_and(|held| held.stamp.modified.is_some());
        if launcher_read_due(touched, pending, reusable) {
            state.launcher_generation = state.launcher_generation.wrapping_add(1);
            let generation = state.launcher_generation;
            state.launcher_pending.insert(item.path.clone(), generation);
            state
                .launcher_jobs
                .request(item.path.clone(), generation, held.clone());
        }
        if let Some(held) = held {
            next.insert(item.path.clone(), held);
        }
        listed.insert(item.path.clone());
    }
    state
        .launcher_pending
        .retain(|path, _| listed.contains(path));
    let left_cache = !previous.is_empty();
    state.launchers = next;
    sync_link_recheck(state);
    left_cache
}

/// How often the targets of symlinked launchers are restatted.
pub(crate) const LINKED_LAUNCHER_RECHECK: Duration = Duration::from_secs(2);

/// Keeps the symlink recheck armed while a cached launcher is read through a link, and clears it
/// otherwise. An armed deadline keeps its time, so frequent folder changes cannot postpone it.
pub(crate) fn sync_link_recheck(state: &mut DesktopState) {
    let linked = state.launchers.values().any(|meta| meta.stamp.linked);
    state.launcher_link_recheck = match (linked, state.launcher_link_recheck) {
        (false, _) => None,
        (true, Some(due)) => Some(due),
        (true, None) => Some(Instant::now() + LINKED_LAUNCHER_RECHECK),
    };
}

/// Once the symlink recheck is due, names the linked launchers as changed and wakes the next refresh.
/// The launcher worker then restats each target and keeps the cached entry unless its stamp moved.
pub(crate) fn recheck_linked_launchers(state: &mut DesktopState, now: Instant) {
    let Some(due) = state.launcher_link_recheck else {
        return;
    };
    if now < due {
        return;
    }
    let names = linked_launcher_names(&state.launchers, &state.launcher_pending);
    if !names.is_empty() {
        for name in &names {
            state.changed.note(name);
        }
        state.dirty.store(true, Ordering::Release);
    }
    state.launcher_link_recheck = Some(now + LINKED_LAUNCHER_RECHECK);
}

/// Applies the reads the launcher worker finished, then runs a double-click that was waiting for
/// its first read. Runs on the flush turn, so the worker's wake only has to wake the loop.
pub(crate) fn refresh_launcher_results(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let results = state.launcher_jobs.take_results();
    if !results.is_empty() {
        let listed: BTreeSet<&Path> = state
            .model
            .items()
            .filter(|item| item.kind == DesktopItemKind::DesktopLauncher)
            .map(|item| item.path.as_path())
            .collect();
        let projected_changed = apply_launcher_results(
            &mut state.launchers,
            &mut state.launcher_pending,
            results,
            |path| listed.contains(path),
        );
        state.listing_projection_stale |= projected_changed;
        sync_link_recheck(state);
    }
    run_deferred_opens(state);
    if state.listing_projection_stale {
        sync_document(document, state)?;
        state.listing_projection_stale = false;
    }
    Ok(())
}

/// Runs the double-clicks that waited for launchers' first reads, oldest first, as each read lands.
/// Every held click gets the same checks as a direct double-click, so an invalid entry is reported
/// as before. A click whose launcher left the desktop, or whose wait passed
/// `DEFERRED_OPEN_MAX_WAIT`, is reported and dropped, so a stuck mount that recovers later never
/// opens an old click. Clicks whose read is still in flight keep their order. The ready ones start
/// together on one worker.
fn run_deferred_opens(state: &mut DesktopState) {
    if state.deferred_opens.is_empty() {
        return;
    }
    let now = Instant::now();
    let held = std::mem::take(&mut state.deferred_opens);
    let mut ready = Vec::with_capacity(held.len());
    for (path, since) in held {
        let listed = state
            .model
            .items()
            .any(|item| item.kind == DesktopItemKind::DesktopLauncher && item.path == path);
        if !listed {
            report_open_failure(format!(
                "launcher left the desktop before it opened: {}",
                path.display()
            ));
            continue;
        }
        if deferred_open_expired(since, now) {
            report_open_failure(format!("launcher was still being read: {}", path.display()));
            continue;
        }
        if state.launcher_pending.contains_key(&path) {
            state.deferred_opens.push_back((path, since));
            continue;
        }
        if let Err(error) = check_open_ready(state, DesktopItemKind::DesktopLauncher, &path) {
            report_open_failure(error);
            continue;
        }
        ready.push((DesktopItemKind::DesktopLauncher, path));
    }
    if let Err(error) = spawn_open_worker(ready) {
        report_open_failure(error);
    }
}

/// Names the desktop directory watch reported since the last rescan, plus an overflow flag that
/// forces a full re-check. A launcher a burst never named reuses its cached stamp without a stat,
/// so rescans on slow or network mounts never walk every `.desktop` file.
#[derive(Default)]
pub(crate) struct ChangedPaths {
    inner: std::sync::Mutex<Changed>,
}

#[derive(Default)]
struct Changed {
    names: BTreeSet<std::ffi::OsString>,
    /// At least one event was dropped, so every entry must be re-checked.
    overflow: bool,
}

impl ChangedPaths {
    /// Distinct names recorded before the set is abandoned for a full re-check. A watcher burst
    /// larger than this costs as much as rescanning every launcher, so the bounded set is dropped
    /// and `overflow` forces the same complete pass instead of growing without limit.
    const NAMES_CAP: usize = 1024;

    pub(crate) fn note(&self, name: &std::ffi::OsStr) {
        let mut changed = self.lock();
        if changed.overflow {
            return;
        }
        if changed.names.len() >= Self::NAMES_CAP {
            changed.names.clear();
            changed.overflow = true;
            return;
        }
        changed.names.insert(name.to_os_string());
    }

    pub(crate) fn note_overflow(&self) {
        self.lock().overflow = true;
    }

    /// Consumes the recorded names; `None` means "unknown, re-check every entry". An empty set is a
    /// real answer (the watch named nothing), so it must not fall back to a stat of every launcher.
    fn take(&self) -> Option<BTreeSet<std::ffi::OsString>> {
        let mut changed = self.lock();
        let names = std::mem::take(&mut changed.names);
        let overflowed = std::mem::take(&mut changed.overflow);
        (!overflowed).then_some(names)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Changed> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub(crate) fn desktop_item_label<'a>(
    state: &'a DesktopState,
    item: &'a flamewm_desktop_core::model::DesktopItem,
) -> &'a str {
    if item.kind == DesktopItemKind::DesktopLauncher
        && let Some(label) = state
            .launchers
            .get(&item.path)
            .filter(|entry| !entry.name.trim().is_empty())
            .map(|entry| entry.name.as_str())
    {
        return label;
    }
    &item.display_name
}

pub(crate) fn launcher_icon<'a>(
    state: &'a DesktopState,
    kind: DesktopItemKind,
    path: &Path,
) -> Option<Cow<'a, str>> {
    state
        .launchers
        .get(path)
        .filter(|meta| meta.valid && !meta.icon.trim().is_empty())
        .map(|meta| Cow::Borrowed(meta.icon.as_str()))
        .or_else(|| {
            (kind == DesktopItemKind::File).then(|| Cow::Borrowed(projection::file_icon_name(path)))
        })
}

/// Gate for a closed-state `visible(false)` write. The write is due only when the previous closed
/// sync did not already hide the element; opening the element clears the flag so the next close
/// writes again.
pub(crate) fn hidden_write_due(last_hidden: bool) -> bool {
    !last_hidden
}

pub(crate) fn sync_document(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let _span = sync_point().start();
    render_sync_counter().increment();
    // One theme-watch check per sync; the per-row projection inside `project_slots` used to
    // repeat this throttled check once per tile.
    let _ = state.icons.refresh_theme();
    apply_ready_icons(document, state)?;
    project_slots(document, state)?;
    // Model or grid may have changed under an open rubber gesture: re-freeze item rects and
    // drop selections of removed items before syncing visuals (removed slots are already cleared).
    // The snapshot is retaken only when its layout key (grids, default output, item set) changed.
    if state.selection_start.is_some() {
        let layout_changed = !state
            .rubber_layout_key
            .as_ref()
            .is_some_and(|key| key.matches(state));
        if layout_changed {
            state.rubber_items = rubber_snapshot(state);
            state.rubber_layout_key = Some(RubberLayoutKey::capture(state));
            drop_missing_selected(&mut state.selection, &state.rubber_items);
        }
    } else {
        state.rubber_layout_key = None;
    }
    sync_selection_visuals(document, state)?;
    sync_menu(document, state)?;
    sync_rename_editor(document, state)?;
    sync_drag_ghost(document, state)?;
    sticky::sync_sticky(document, state)?;
    widgets::sync_widgets(document, state)?;
    update_gauges(state);
    Ok(())
}

#[cfg(test)]
mod hidden_write_gate_tests {
    use super::hidden_write_due;

    #[test]
    fn first_closed_sync_always_writes_hidden() {
        assert!(hidden_write_due(false));
    }

    #[test]
    fn repeated_closed_sync_skips_hidden_write() {
        assert!(!hidden_write_due(true));
    }
}

#[cfg(test)]
mod cursor_retry_tests {
    use super::*;

    fn failure(theme: &str, message: &str, now: std::time::Instant) -> CursorThemeFailure {
        CursorThemeFailure {
            theme: theme.to_owned(),
            message: message.to_owned(),
            retry_at: now + CURSOR_RETRY_INITIAL,
            delay: CURSOR_RETRY_INITIAL,
        }
    }

    #[test]
    fn failed_theme_is_not_retried_inside_its_backoff_window() {
        let now = std::time::Instant::now();
        let f = failure("broken", "x", now);
        assert_eq!(cursor_retry_delay(Some(&f), "broken", now), None);
        assert_eq!(
            cursor_retry_delay(Some(&f), "broken", f.retry_at),
            Some(CURSOR_RETRY_INITIAL * 2)
        );
    }

    #[test]
    fn a_different_theme_is_attempted_immediately() {
        let now = std::time::Instant::now();
        let f = failure("broken", "x", now);
        assert_eq!(
            cursor_retry_delay(Some(&f), "other", now),
            Some(CURSOR_RETRY_INITIAL)
        );
        assert_eq!(
            cursor_retry_delay(None, "broken", now),
            Some(CURSOR_RETRY_INITIAL)
        );
    }

    #[test]
    fn backoff_doubles_and_is_capped() {
        let now = std::time::Instant::now();
        let mut f = failure("broken", "x", now);
        f.delay = CURSOR_RETRY_MAX;
        assert_eq!(
            cursor_retry_delay(Some(&f), "broken", now + CURSOR_RETRY_MAX),
            Some(CURSOR_RETRY_MAX)
        );
    }

    #[test]
    fn same_failure_logs_once_and_new_failure_logs_again() {
        let now = std::time::Instant::now();
        let f = failure("broken", "reload broken failed", now);
        assert!(!cursor_failure_is_new(
            Some(&f),
            "broken",
            "reload broken failed"
        ));
        assert!(cursor_failure_is_new(Some(&f), "broken", "other error"));
        assert!(cursor_failure_is_new(
            Some(&f),
            "other",
            "reload broken failed"
        ));
        assert!(cursor_failure_is_new(
            None,
            "broken",
            "reload broken failed"
        ));
    }
}

#[cfg(test)]
mod wallpaper_mean_result_tests {
    use super::*;
    use flamewm_api::error::FlameError;

    #[test]
    fn rejected_result_clears_flags_and_ok_keeps_retry_unblocked() {
        let mut published = Some(0x0012_3456);
        let mut generation = Some(9);
        let stale: ControlError = FlameError::stale("stale revision").into();
        note_wallpaper_mean_result(&mut published, &mut generation, &Err(stale));
        assert_eq!((published, generation), (None, None));
        note_wallpaper_mean_result(&mut published, &mut generation, &Ok(ControlResponse::Unit));
        assert_eq!((published, generation), (None, None));
    }
}

#[cfg(test)]
mod changed_paths_tests {
    use super::ChangedPaths;
    use std::ffi::OsStr;

    #[test]
    fn empty_watch_burst_is_known_and_not_a_full_recheck() {
        let changed = ChangedPaths::default();
        assert_eq!(changed.take().map(|names| names.len()), Some(0));
    }

    #[test]
    fn named_entries_are_taken_once() {
        let changed = ChangedPaths::default();
        changed.note(OsStr::new("a.desktop"));
        let names = changed.take().expect("named burst is known");
        assert!(names.contains(OsStr::new("a.desktop")));
        assert_eq!(changed.take().map(|names| names.len()), Some(0));
    }

    #[test]
    fn overflow_forces_a_full_recheck_once() {
        let changed = ChangedPaths::default();
        changed.note_overflow();
        assert!(changed.take().is_none());
        assert_eq!(changed.take().map(|names| names.len()), Some(0));
    }
}
