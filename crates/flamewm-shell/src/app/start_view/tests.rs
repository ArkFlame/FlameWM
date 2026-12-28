use super::SessionRow;
use crate::{ShellControl, ShellRuntime, ShellSnapshot};
use flamewm_api::session::SessionAction;

#[test]
fn session_rows_dispatch_the_same_action_as_their_keyboard_path() {
    for (row, action) in [
        (SessionRow::Lock, SessionAction::Lock),
        (SessionRow::Logout, SessionAction::Logout),
        (SessionRow::Suspend, SessionAction::Suspend),
        (SessionRow::Hibernate, SessionAction::Hibernate),
        (SessionRow::Reboot, SessionAction::Reboot),
        (SessionRow::Shutdown, SessionAction::Shutdown),
    ] {
        assert_eq!(SessionRow::for_action(row.action_id()), Some(row));
        let mut runtime = ShellRuntime::new(ShellSnapshot::default());
        runtime.dispatch(row.action_id());
        assert_eq!(
            runtime.drain_controls().collect::<Vec<_>>(),
            vec![ShellControl::SessionAction(action)],
            "keyboard action"
        );
    }
}

#[test]
fn confirm_strip_actions_dispatch_confirm_and_cancel_never_a_launch() {
    for (action, control) in [
        ("session.confirm", ShellControl::StartSessionConfirm),
        ("session.cancel", ShellControl::StartSessionCancel),
    ] {
        let mut runtime = ShellRuntime::new(ShellSnapshot::default());
        runtime.dispatch(action);
        assert_eq!(
            runtime.drain_controls().collect::<Vec<_>>(),
            vec![control],
            "{action} must not fall through to a start.* launch"
        );
    }
}
