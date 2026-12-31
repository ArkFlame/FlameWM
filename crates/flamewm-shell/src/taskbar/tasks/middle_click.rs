//! Middle-click on a task button. The action is the `taskbarMiddleClickAction` setting; the
//! default, as in KDE Plasma's task manager, opens a new instance of the task's application. The
//! requests are built here so the rule is testable without a compositor; the caller decides
//! whether the press target is still current and supplies the window state it resolved.

use flamewm_api::applications::ApplicationLaunchOptions;
use flamewm_api::{DesktopAppId, WindowRef};
use flamewm_control_core::ControlRequest;
use flamewm_platform::settings::MiddleClickAction;

/// The requests a middle-click on a task of `app_id` sends under `action`. `window` is the task's
/// live window (`None` for a pinned launcher that is not running), and `minimized` is its state.
/// A window-bound action without a window sends nothing; the launch and `None` cases ignore both.
#[must_use]
pub fn middle_click_requests(
    action: MiddleClickAction,
    app_id: &DesktopAppId,
    window: Option<WindowRef>,
    minimized: bool,
) -> Vec<ControlRequest> {
    match (action, window) {
        (MiddleClickAction::None, _) => Vec::new(),
        (MiddleClickAction::NewInstance, _) => vec![ControlRequest::LaunchApplication {
            app: app_id.clone(),
            options: ApplicationLaunchOptions::default(),
        }],
        (MiddleClickAction::Close, Some(window)) => vec![ControlRequest::CloseWindow(window)],
        (MiddleClickAction::ToggleMinimized, Some(window)) if minimized => {
            vec![ControlRequest::RestoreWindow(window)]
        }
        (MiddleClickAction::ToggleMinimized, Some(window)) => {
            vec![ControlRequest::MinimizeWindow(window)]
        }
        (MiddleClickAction::Close | MiddleClickAction::ToggleMinimized, None) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window() -> WindowRef {
        WindowRef::new(7, 1)
    }

    #[test]
    fn default_new_instance_opens_a_new_instance_of_the_task_application() {
        let app = DesktopAppId::new("editor");
        let requests =
            middle_click_requests(MiddleClickAction::default(), &app, Some(window()), false);
        assert_eq!(
            requests,
            vec![ControlRequest::LaunchApplication {
                app: DesktopAppId::new("editor"),
                options: ApplicationLaunchOptions::default(),
            }]
        );
    }

    #[test]
    fn new_instance_launches_even_for_a_pinned_launcher_without_a_window() {
        let app = DesktopAppId::new("editor");
        let requests = middle_click_requests(MiddleClickAction::NewInstance, &app, None, false);
        assert_eq!(requests.len(), 1);
        assert!(matches!(
            requests.as_slice(),
            [ControlRequest::LaunchApplication { .. }]
        ));
    }

    #[test]
    fn none_sends_nothing_for_any_target() {
        let app = DesktopAppId::new("editor");
        let none = MiddleClickAction::None;
        assert_eq!(
            middle_click_requests(none, &app, Some(window()), false).len(),
            0
        );
        assert_eq!(middle_click_requests(none, &app, None, false).len(), 0);
    }

    #[test]
    fn close_closes_only_the_task_window() {
        let app = DesktopAppId::new("editor");
        assert_eq!(
            middle_click_requests(MiddleClickAction::Close, &app, Some(window()), false),
            vec![ControlRequest::CloseWindow(window())]
        );
    }

    #[test]
    fn close_on_a_pinned_launcher_without_a_window_sends_nothing() {
        let app = DesktopAppId::new("editor");
        assert_eq!(
            middle_click_requests(MiddleClickAction::Close, &app, None, false).len(),
            0
        );
    }

    #[test]
    fn toggle_minimized_minimises_a_shown_window() {
        let app = DesktopAppId::new("editor");
        let toggle = MiddleClickAction::ToggleMinimized;
        assert_eq!(
            middle_click_requests(toggle, &app, Some(window()), false),
            vec![ControlRequest::MinimizeWindow(window())]
        );
    }

    #[test]
    fn toggle_minimized_restores_a_minimised_window() {
        let app = DesktopAppId::new("editor");
        let toggle = MiddleClickAction::ToggleMinimized;
        assert_eq!(
            middle_click_requests(toggle, &app, Some(window()), true),
            vec![ControlRequest::RestoreWindow(window())]
        );
    }

    #[test]
    fn toggle_minimized_without_a_window_sends_nothing() {
        let app = DesktopAppId::new("editor");
        let toggle = MiddleClickAction::ToggleMinimized;
        assert_eq!(middle_click_requests(toggle, &app, None, false).len(), 0);
    }
}
