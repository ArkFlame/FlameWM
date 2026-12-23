//! Show-desktop strip: minimizes every visible window, then restores exactly that set.

use flamewm_api::window::{WindowSnapshot, WindowState};
use flamewm_api::WindowRef;
use flamewm_control_core::ControlRequest;

/// Requests for one strip click, plus the new saved set. Visible windows are minimized and
/// remembered together with earlier hides that are still minimized; with none visible, the
/// remembered windows that are still minimized are restored.
#[must_use]
pub fn plan(
    windows: &[WindowSnapshot],
    saved: &[WindowRef],
) -> (Vec<ControlRequest>, Vec<WindowRef>) {
    let visible: Vec<WindowRef> = windows
        .iter()
        .filter(|window| window.is_visible())
        .map(|window| window.reference)
        .collect();
    if visible.is_empty() {
        let requests = saved_minimized(windows, saved)
            .into_iter()
            .map(ControlRequest::RestoreWindow)
            .collect();
        return (requests, Vec::new());
    }
    let requests = visible
        .iter()
        .copied()
        .map(ControlRequest::MinimizeWindow)
        .collect();
    // Earlier hides that are still minimized stay in the set: otherwise a later hide would
    // forget them and the next restore would leave them minimized.
    let mut hidden = saved_minimized(windows, saved);
    hidden.extend(visible);
    (requests, hidden)
}

fn saved_minimized(windows: &[WindowSnapshot], saved: &[WindowRef]) -> Vec<WindowRef> {
    windows
        .iter()
        .filter(|window| window.state == WindowState::Minimized)
        .filter(|window| saved.iter().any(|s| s.id == window.reference.id))
        .map(|window| window.reference)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::{DesktopAppId, OutputId, Rect, WorkspaceRef};

    fn window(id: u64, state: WindowState) -> WindowSnapshot {
        WindowSnapshot {
            reference: WindowRef::new(id, 1),
            title: String::new(),
            app_id: DesktopAppId::new("app"),
            outer_geometry: Rect::new(0, 0, 10, 10),
            restore_geometry: Rect::new(0, 0, 10, 10),
            state,
            sticky: false,
            focused: false,
            workspace: WorkspaceRef::new(0, 1),
            output: OutputId::new("A"),
            state_generation: 1,
            unresponsive: false,
            skip_taskbar: false,
            attention: false,
        }
    }

    #[test]
    fn minimizes_visible_then_restores_only_that_set() {
        let mut windows = vec![
            window(1, WindowState::Normal),
            window(2, WindowState::Minimized),
        ];
        let (requests, saved) = plan(&windows, &[]);
        assert_eq!(
            requests,
            vec![ControlRequest::MinimizeWindow(WindowRef::new(1, 1))]
        );
        windows[0].state = WindowState::Minimized;
        let (requests, saved) = plan(&windows, &saved);
        assert_eq!(
            requests,
            vec![ControlRequest::RestoreWindow(WindowRef::new(1, 1))]
        );
        assert_eq!(saved.len(), 0);
    }

    #[test]
    fn second_hide_keeps_windows_the_first_hide_put_away() {
        let windows = vec![
            window(1, WindowState::Normal),
            window(2, WindowState::Normal),
        ];
        let (_, saved) = plan(&windows, &[]);
        // A is restored by hand, B is still minimized from the first hide, C opens.
        let windows = vec![
            window(1, WindowState::Normal),
            window(2, WindowState::Minimized),
            window(3, WindowState::Normal),
        ];
        let (requests, saved) = plan(&windows, &saved);
        assert_eq!(
            requests,
            vec![
                ControlRequest::MinimizeWindow(WindowRef::new(1, 1)),
                ControlRequest::MinimizeWindow(WindowRef::new(3, 1)),
            ]
        );
        assert!(saved.contains(&WindowRef::new(2, 1)));
        assert_eq!(saved.len(), 3);
        // Everything is minimized now; one more click restores all three.
        let windows = vec![
            window(1, WindowState::Minimized),
            window(2, WindowState::Minimized),
            window(3, WindowState::Minimized),
        ];
        let (requests, saved) = plan(&windows, &saved);
        assert_eq!(
            requests,
            vec![
                ControlRequest::RestoreWindow(WindowRef::new(1, 1)),
                ControlRequest::RestoreWindow(WindowRef::new(2, 1)),
                ControlRequest::RestoreWindow(WindowRef::new(3, 1)),
            ]
        );
        assert_eq!(saved, [] as [flamewm_api::WindowRef; 0]);
    }
}
