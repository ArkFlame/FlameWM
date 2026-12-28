use super::super::tests::production_source;

#[test]
fn session_rows_dispatch_the_same_action_as_their_pointer_buttons() {
    use super::SessionRow;
    use crate::{ShellControl, ShellRuntime, ShellSnapshot};
    use flamewm_api::session::SessionAction;

    let template = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../ui/shell/start-flyout.html"
    ));
    for (row, node, action) in [
        (SessionRow::Lock, "lock", SessionAction::Lock),
        (SessionRow::Logout, "logout", SessionAction::Logout),
        (SessionRow::Suspend, "suspend", SessionAction::Suspend),
        (SessionRow::Hibernate, "hibernate", SessionAction::Hibernate),
        (SessionRow::Reboot, "reboot", SessionAction::Reboot),
        (SessionRow::Shutdown, "shutdown", SessionAction::Shutdown),
    ] {
        assert_eq!(row.node_id(), format!("start-session-{node}"));
        let button = template
            .split_once(&format!("id=\"start-session-{node}\""))
            .and_then(|(_, rest)| rest.split_once('>'))
            .map(|(button, _)| button)
            .expect("session button exists");
        let pointer_action = format!("data-action=\"{}\"", row.action_id());
        assert!(button.contains(&pointer_action), "{node} button action");
        assert_eq!(SessionRow::for_action(row.action_id()), Some(row));
        let mut runtime = ShellRuntime::new(ShellSnapshot::default());
        runtime.dispatch(row.action_id());
        assert_eq!(
            runtime.drain_controls().collect::<Vec<_>>(),
            vec![ShellControl::SessionAction(action)],
            "{node} keyboard action"
        );
    }
}

#[test]
fn confirm_strip_buttons_dispatch_confirm_and_cancel_never_a_launch() {
    use crate::{ShellControl, ShellRuntime, ShellSnapshot};

    let template = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../ui/shell/start-flyout.html"
    ));
    for (node, action, control) in [
        (
            "start-confirm-ok",
            "session.confirm",
            ShellControl::StartSessionConfirm,
        ),
        (
            "start-confirm-cancel",
            "session.cancel",
            ShellControl::StartSessionCancel,
        ),
    ] {
        let button = template
            .split_once(&format!("id=\"{node}\""))
            .and_then(|(_, rest)| rest.split_once('>'))
            .map(|(button, _)| button)
            .expect("confirm strip button exists");
        assert!(
            button.contains(&format!("data-action=\"{action}\"")),
            "{node} must carry {action}"
        );
        let mut runtime = ShellRuntime::new(ShellSnapshot::default());
        runtime.dispatch(action);
        assert_eq!(
            runtime.drain_controls().collect::<Vec<_>>(),
            vec![control],
            "{action} must not fall through to a start.* launch"
        );
    }
}

#[test]
fn space_and_enter_activate_only_a_keyboard_owned_session_row() {
    // A pointer hover owns the same row identity; the key paths must read the
    // keyboard-only accessor, or a stray Space on an empty search runs Shut Down.
    let route = include_str!("../../event_router/route.rs");
    assert!(!route.contains("self.start_session_row()"));
    assert_eq!(
        route.matches("self.start_session_keyboard_row()").count(),
        3
    );
}

#[test]
fn category_selection_keeps_the_rail_view() {
    let source = production_source();
    let body = source
        .split_once("fn open_start_surface(")
        .and_then(|(_, rest)| rest.split_once("\n    }\n"))
        .map(|(body, _)| body)
        .expect("open_start_surface must exist");
    assert!(
        !body.contains("self.reset_start_view()"),
        "open_start_surface must not re-apply the configured view over the category \
             a rail hover or click just selected"
    );
    let toggle = source
        .split_once("ShellControl::ToggleStart {")
        .and_then(|(_, rest)| rest.split_once("ShellControl::ToggleLauncher"))
        .map(|(body, _)| body)
        .expect("ToggleStart branch must exist");
    assert!(
        toggle.contains("self.reset_start_view();"),
        "a real Start open must still apply the configured initial view"
    );
}

#[test]
fn monitor_scoped_start_toggle_transfers_only_when_the_target_output_changes() {
    let output_a = flamewm_api::OutputId::new("A");
    let output_b = flamewm_api::OutputId::new("B");
    assert_eq!(
        super::start_toggle_action(false, None, &output_a),
        super::StartToggleAction::Open,
    );
    assert_eq!(
        super::start_toggle_action(true, Some(&output_a), &output_a),
        super::StartToggleAction::Close,
    );
    assert_eq!(
        super::start_toggle_action(true, Some(&output_a), &output_b),
        super::StartToggleAction::Transfer,
    );
    assert_eq!(
        super::start_toggle_action(true, None, &output_b),
        super::StartToggleAction::Transfer,
    );
}

#[test]
fn start_launch_result_cannot_cross_the_popup_session_origin() {
    use flamewm_shell_core::popup_session::{PopupKind, PopupLease};
    let context = super::StartLaunchContext {
        invocation: 8,
        output: flamewm_api::OutputId::new("A"),
        popup_sequence: 12,
    };
    let lease_a = PopupLease {
        output: flamewm_api::OutputId::new("A"),
        kind: PopupKind::Start,
        topology_generation: 3,
        panels_revision: 6,
        sequence: 12,
    };
    let lease_b = PopupLease {
        output: flamewm_api::OutputId::new("B"),
        sequence: 13,
        ..lease_a.clone()
    };
    assert!(super::start_launch_session_matches(
        &context,
        true,
        Some(&lease_a)
    ));
    assert!(!super::start_launch_session_matches(
        &context,
        true,
        Some(&lease_b)
    ));
    assert!(!super::start_launch_session_matches(
        &context,
        false,
        Some(&lease_a)
    ));
}

#[test]
fn start_slide_pass_also_arms_popup_slide_without_start_button_target() {
    let source = production_source();
    let body = source
        .split_once("fn apply_start_slide(")
        .and_then(|(_, rest)| rest.split_once("\n    }\n"))
        .map(|(body, _)| body)
        .expect("apply_start_slide must exist");
    let body: String = body.split_whitespace().collect();
    assert!(
        body.contains("self.surfaces.set_popup_slide(popup_slide);"),
        "apply_start_slide must arm the popup slide on every Start-slide refresh"
    );
    assert!(
            body.contains(
                "crate::entry::settings_projection::start_slide(snapshot,self.surfaces.panel_edge(),None"
            ),
            "popup slide must use the shared start_slide owner with no Magic Lamp target"
        );
}
