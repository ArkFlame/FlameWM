use std::cell::RefCell;
use std::rc::Rc;

use flamewm_control_wire::ControlSignal;
use flamewm_settings_core::ControlTransport;
use flamewm_ui_x11::{
    UiControllerEvent, UiDocumentAccess, UiWakeDrain, UiWindowRole,
    run_with_controller_events_role_and_two_readable_fds,
};

use crate::SettingsApplication;
use crate::control::{
    KnownRevisions, SettingsScope, SettingsSignals, SettingsWake, reproject_scope,
};
use crate::file_chooser::WallpaperChooserWake;
use crate::view;

#[path = "launch.rs"]
pub mod launch;
pub use launch::SettingsLaunchOptions;

/// Runs the separate, WM-managed display confirmation window.
pub fn run_display_confirmation(deadline_ms: u64) -> Result<bool, String> {
    crate::display_prompt_window::run_display_confirmation(deadline_ms)
}

pub fn run(options: SettingsLaunchOptions) -> Result<(), String> {
    let mut application = SettingsApplication::new(crate::fixture_transport::connect()?);
    application.client_mut().set_page(options.page);
    application.start_drag_writer();
    application.start_settings_worker();
    application.appearance_tab = options.appearance_tab;
    let mut document = view::document_with_backdrop(application.client().settings())?;

    // The bus signal connection is a reactor source. Its drain only queues items; the window loop
    // applies them in `on_wake` with document access. Nothing refreshes without a bus wake.
    let signals = SettingsSignals::connect_session().map_err(|error| error.to_string())?;
    let signal_fd = signals.raw_fd();
    let signals = Rc::new(signals);
    let mut wallpaper_wake = WallpaperChooserWake::new()?;
    let wallpaper_fd = wallpaper_wake.raw_fd();
    let wakes = Rc::new(RefCell::new(Vec::<SettingsWake>::new()));
    let drain = {
        let signals = Rc::clone(&signals);
        let wakes = Rc::clone(&wakes);
        move || match signals.drain(|signal| wakes.borrow_mut().push(SettingsWake::Signal(signal)))
        {
            Ok(_) => UiWakeDrain::Keep,
            Err(error) => {
                wakes
                    .borrow_mut()
                    .push(SettingsWake::Lost(error.to_string()));
                UiWakeDrain::Retire
            }
        }
    };

    // Started after the completion wake is registered, so a fast scan result is never missed.
    application.start_theme_scan();
    // The startup reads answer through that same wake, so they are queued after it too.
    if let Err(message) = application.refresh(&mut document) {
        application.report_error(&mut document, message);
    }
    let application = Rc::new(RefCell::new(application));
    let event_application = Rc::clone(&application);
    let capture_application = Rc::clone(&application);
    let wake_application = Rc::clone(&application);
    let wake_queue = Rc::clone(&wakes);
    // Sections whose bus signal arrived while hidden. Their reads run once, on the next event or
    // the uncover turn, so a hidden window spends no control round trip per signal.
    let deferred = Rc::new(RefCell::new(Vec::<SettingsScope>::new()));
    let event_deferred = Rc::clone(&deferred);
    let wake_deferred = Rc::clone(&deferred);
    run_with_controller_events_role_and_two_readable_fds(
        // Focus yields to a text field or recorder. A busy application answers "captured".
        document.with_keyboard_capture(move || {
            capture_application
                .try_borrow()
                .map_or(true, |application| application.keyboard_captured())
        }),
        {
            let (width, height) = options
                .window_size
                .unwrap_or((view::SETTINGS_DEFAULT_WIDTH, view::SETTINGS_DEFAULT_HEIGHT));
            super::normal_window_config(width, height)
        },
        UiWindowRole::Normal,
        signal_fd,
        drain,
        Some((
            wallpaper_fd,
            Box::new(move || {
                wallpaper_wake.drain();
                UiWakeDrain::Keep
            }),
        )),
        move |event, document| {
            let mut application = event_application.borrow_mut();
            // Request failures are shown inline and never end the window loop.
            if let Err(message) = application.poll_background(document) {
                application.report_error(document, message);
            }
            // Actions and keys see authoritative state, as they always did. The uncover event
            // flushes while still obscured, so the settle below projects fresh data. A hidden
            // window defers every other event's flush to that one catch-up read.
            let uncover = matches!(event, UiControllerEvent::Visibility { obscured: false });
            if (uncover || !application.is_obscured())
                && let Err(message) =
                    application.flush_deferred_scopes(&mut event_deferred.borrow_mut(), document)
            {
                application.report_error(document, message);
            }
            let result = match event {
                UiControllerEvent::Action(action) => application.handle_action(action, document),
                UiControllerEvent::Key(key) => application.handle_key_event(key, document),
                UiControllerEvent::Resized { .. } => Ok(()),
                UiControllerEvent::Drag(_) => Ok(()),
                UiControllerEvent::FocusLost => application.abandon_hotkey_capture(document),
                UiControllerEvent::FocusGained => Ok(()),
                UiControllerEvent::Visibility { obscured } => {
                    // Document writes were deferred while the window was hidden. The uncover turn
                    // repaints them once from the authoritative snapshots.
                    if application.set_obscured(*obscured) {
                        application.settle(document)?;
                    }
                    Ok(())
                }
            };
            if let Err(message) = result {
                application.report_error(document, message);
            }
            Ok(())
        },
        move |document| {
            {
                let mut application = wake_application.borrow_mut();
                if let Err(message) = application.poll_background(document) {
                    application.report_error(document, message);
                }
            }
            let pending = std::mem::take(&mut *wake_queue.borrow_mut());
            if pending.is_empty() {
                return Ok(());
            }
            let mut application = wake_application.borrow_mut();
            let mut deferred = wake_deferred.borrow_mut();
            if !application.is_obscured()
                && let Err(message) = application.flush_deferred_scopes(&mut deferred, document)
            {
                application.report_error(document, message);
            }
            for wake in pending {
                if let Err(message) = apply_wake(&mut *application, document, &mut deferred, wake) {
                    application.report_error(document, message);
                }
            }
            Ok(())
        },
    )
}

/// Applies one queued bus wake to the Settings client, reprojecting only the stale section.
fn apply_wake<T: ControlTransport>(
    application: &mut SettingsApplication<T>,
    document: &mut impl UiDocumentAccess,
    deferred: &mut Vec<SettingsScope>,
    wake: SettingsWake,
) -> Result<(), String> {
    match wake {
        SettingsWake::Lost(message) => Err(format!("settings live updates stopped: {message}")),
        SettingsWake::Signal(signal) => {
            match reproject_scope(&signal, known_revisions(application)) {
                // A hidden window defers the read. Settings stays immediate: its read is already
                // off the reactor thread, and its uncover adoption must not project stale data.
                Some(scope) if scope != SettingsScope::Settings && application.is_obscured() => {
                    defer_scope(deferred, scope);
                    Ok(())
                }
                // The settings signal carries the complete snapshot, so adopt it and settle
                // once instead of spending a GetSettings round trip to read the same data back.
                Some(SettingsScope::Settings) => match signal {
                    ControlSignal::SettingsSnapshotChanged { snapshot } => {
                        application.adopt_settings_signal(snapshot, document)
                    }
                    _ => application.reproject(SettingsScope::Settings, document),
                },
                Some(scope) => application.reproject(scope, document),
                None => Ok(()),
            }
        }
    }
}

/// Queues one section for the uncover read. A section already queued needs no second read.
fn defer_scope(deferred: &mut Vec<SettingsScope>, scope: SettingsScope) {
    if !deferred.contains(&scope) {
        deferred.push(scope);
    }
}

impl<T: ControlTransport> SettingsApplication<T> {
    /// Queues the authoritative reads deferred while hidden. Each section is read once however
    /// many signals arrived. The replies are adopted, and the document settles, in
    /// `poll_background`, which keeps a hidden window from projecting.
    pub(crate) fn flush_deferred_scopes(
        &mut self,
        deferred: &mut Vec<SettingsScope>,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        if deferred.is_empty() {
            return Ok(());
        }
        let mut errors = Vec::new();
        for scope in std::mem::take(&mut *deferred) {
            let result = match scope {
                SettingsScope::Settings => self.request_settings_refresh(document),
                other => self.request_section(other),
            };
            if let Err(message) = result {
                errors.push(message);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

fn known_revisions<T: ControlTransport>(application: &SettingsApplication<T>) -> KnownRevisions {
    let client = application.client();
    KnownRevisions {
        settings: client.settings().map(|snapshot| snapshot.revision),
        displays_generation: client.displays().map(|snapshot| snapshot.generation),
        shortcuts: client.shortcuts().map(|snapshot| snapshot.revision),
        panels: client.panels().map(|snapshot| snapshot.revision),
    }
}

impl<T: ControlTransport> SettingsApplication<T> {
    /// Queues the authoritative read of the section a bus signal named. Every section read runs on
    /// the control worker; its reply is adopted, and the document projected once, in
    /// `poll_background`. A hidden window projects on uncover.
    pub(crate) fn reproject(
        &mut self,
        scope: SettingsScope,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        match scope {
            SettingsScope::Settings => self.request_settings_refresh(document),
            other => self.request_section(other),
        }
    }
}

/// A Panels wake whose refreshed snapshot equals the one already projected needs no document
/// settle. Window churn bumps the panels revision without changing what the Taskbar page shows,
/// and each settle rebuilds the whole document on the reactor thread.
pub(crate) fn panels_refresh_changed<T: PartialEq>(
    scope: SettingsScope,
    before: Option<&T>,
    after: Option<&T>,
) -> bool {
    !matches!(scope, SettingsScope::Panels) || before != after
}

#[cfg(test)]
mod tests {
    use super::panels_refresh_changed;
    use crate::control::SettingsScope;

    #[test]
    fn unchanged_panels_snapshot_skips_the_settle() {
        assert!(!panels_refresh_changed(
            SettingsScope::Panels,
            Some(&1),
            Some(&1)
        ));
    }

    #[test]
    fn changed_panels_snapshot_settles() {
        assert!(panels_refresh_changed(
            SettingsScope::Panels,
            Some(&1),
            Some(&2)
        ));
    }

    #[test]
    fn hidden_signals_queue_each_section_once() {
        let mut deferred = Vec::new();
        super::defer_scope(&mut deferred, SettingsScope::Panels);
        super::defer_scope(&mut deferred, SettingsScope::Panels);
        super::defer_scope(&mut deferred, SettingsScope::Displays);
        assert_eq!(
            deferred,
            vec![SettingsScope::Panels, SettingsScope::Displays]
        );
    }

    #[test]
    fn other_scopes_always_settle() {
        assert!(panels_refresh_changed(
            SettingsScope::Settings,
            Some(&1),
            Some(&1)
        ));
    }

    #[test]
    fn live_updates_enter_through_the_reactor_seam_and_reproject_one_section() {
        let production = include_str!("runtime.rs")
            .split("\n#[cfg(test)]")
            .next()
            .expect("runtime production source");
        assert!(
            production.contains("run_with_controller_events_role_and_two_readable_fds"),
            "bus signals must wake the window through the reactor seam"
        );
        assert!(
            production.contains("application.reproject(scope"),
            "a bus wake must reproject only the stale section"
        );
        assert!(
            !production.contains("refresh_all"),
            "a bus wake must not refresh every section"
        );
    }

    #[test]
    fn launch_page_is_selected_before_first_refresh() {
        let production = include_str!("runtime.rs")
            .split("\n#[cfg(test)]")
            .next()
            .expect("runtime production source");
        let page_selection = production
            .find("set_page")
            .expect("runtime must apply the requested page");
        let refresh = production
            .find("application.refresh")
            .expect("runtime must refresh the application");
        assert!(
            page_selection < refresh,
            "requested page must be selected before refresh to avoid an Appearance first frame"
        );
    }

    #[test]
    fn background_completion_is_polled_from_reactor_wake_without_input() {
        let production = include_str!("runtime.rs")
            .split("\n#[cfg(test)]")
            .next()
            .expect("runtime production source");
        assert!(production.contains("WallpaperChooserWake::new()"));
        let wake = production
            .find("move |document| {")
            .expect("reactor wake callback");
        let poll = production[wake..]
            .find("application.poll_background(document)")
            .expect("background result is polled from reactor wake");
        assert!(poll < production[wake..].find("if pending.is_empty()").unwrap());
    }

    #[test]
    fn navigation_projection_moves_the_compiled_selection_marker() {
        let application = crate::APP_SOURCE;
        assert!(
            application.contains("nav-selection"),
            "settings synchronization must own the compiled navigation marker"
        );
        assert!(
            application.contains("position("),
            "settings synchronization must move the navigation marker"
        );
    }
}
