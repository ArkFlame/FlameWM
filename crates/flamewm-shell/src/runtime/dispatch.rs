use super::*;

impl ShellRuntime {
    pub fn dispatch(&mut self, action: &str) {
        self.dispatch_with_output(action, None);
    }

    /// Dispatch an input action with its already-resolved source output.
    /// The supplied target is captured into the control before another event
    /// can change panel selection. `None` is reserved for global actions,
    /// whose output is resolved by the shell's keyboard policy.
    pub fn dispatch_with_output(&mut self, action: &str, output: Option<flamewm_api::OutputId>) {
        self.dispatch_with_interaction(action, output, None);
    }

    pub fn dispatch_with_context(&mut self, action: &str, context: InteractionContext) {
        self.dispatch_with_interaction(action, Some(context.output.clone()), Some(context));
    }

    pub(super) fn dispatch_with_interaction(
        &mut self,
        action: &str,
        output: Option<flamewm_api::OutputId>,
        interaction: Option<InteractionContext>,
    ) {
        // Each arm consumes `output`/`interaction` exactly once and neither is read after
        // the match, so the arms move them instead of cloning.
        let control =
            match action {
                "start.toggle" => Some(ShellControl::ToggleStart {
                    output,
                    interaction,
                }),
                "start.close" => Some(ShellControl::CloseStart),
                value if value.starts_with("start.category.") => start::category_for_action(value)
                    .map(|category| ShellControl::SelectStartCategory {
                        category,
                        output,
                        interaction,
                    }),
                "media.open" | "media.toggle" | "volume.open" | "network.open"
                | "bluetooth.open" | "battery.open" | "clock.open" | "weather.open"
                | "usage.open" => Some(ShellControl::OpenPopover {
                    name: action.split('.').next().unwrap_or(action).to_owned(),
                    output,
                    interaction,
                }),
                "popover.close" => Some(ShellControl::ClosePopovers),
                "context.menu.close" => Some(ShellControl::CloseContextMenu),
                "session.lock" => Some(ShellControl::SessionAction(SessionAction::Lock)),
                "session.logout" => Some(ShellControl::SessionAction(SessionAction::Logout)),
                "session.suspend" => Some(ShellControl::SessionAction(SessionAction::Suspend)),
                "session.hibernate" => Some(ShellControl::SessionAction(SessionAction::Hibernate)),
                "session.reboot" => Some(ShellControl::SessionAction(SessionAction::Reboot)),
                "session.shutdown" => Some(ShellControl::SessionAction(SessionAction::Shutdown)),
                // Start's confirm strip. Not `start.*`: that prefix would launch an application.
                "session.confirm" => Some(ShellControl::StartSessionConfirm),
                "session.cancel" => Some(ShellControl::StartSessionCancel),
                // Routed to the Start favorite toggle by the event router, never a launch.
                "start.menu.favorite" => None,
                value if value.starts_with("start.") => {
                    Some(ShellControl::Launch(value[6..].to_owned()))
                }
                _ => None,
            };
        if let Some(control) = control {
            self.controls.push_back(control);
        }
    }

    pub fn drain_controls(&mut self) -> impl Iterator<Item = ShellControl> + '_ {
        self.controls.drain(..)
    }

    /// True when a signal- or dispatch-queued control awaits the drain.
    #[must_use]
    pub fn has_pending_controls(&self) -> bool {
        !self.controls.is_empty()
    }

    /// True when a switcher snapshot awaits `tick_switcher`. Not a control, so it stays out of
    /// `needs_output_pointer`; the tick treats it as pending work so damage is flushed on that turn.
    #[must_use]
    pub fn has_pending_switcher(&self) -> bool {
        self.switcher.is_some()
    }

    /// Takes the pending Alt+Tab switcher snapshot, if one arrived since the last tick.
    pub fn take_switcher_frame(&mut self) -> Option<crate::switcher::SwitcherFrame> {
        self.switcher.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorite_context_close_is_scoped_and_start_launch_is_unchanged() {
        let mut runtime = ShellRuntime::new(ShellSnapshot::default());

        runtime.dispatch("context.menu.close");
        assert_eq!(
            runtime.drain_controls().collect::<Vec<_>>(),
            vec![ShellControl::CloseContextMenu]
        );

        runtime.dispatch("popover.close");
        assert_eq!(
            runtime.drain_controls().collect::<Vec<_>>(),
            vec![ShellControl::ClosePopovers]
        );

        runtime.dispatch("start.menu.favorite");
        assert_eq!(runtime.drain_controls().next(), None);

        runtime.dispatch("start.app.1");
        assert_eq!(
            runtime.drain_controls().collect::<Vec<_>>(),
            vec![ShellControl::Launch("app.1".to_owned())]
        );
    }
}
