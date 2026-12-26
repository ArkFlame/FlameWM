use flamewm_api::display::OutputSnapshot;
use flamewm_api::{ErrorCode, FlameError, FlameResult, ModeId, OutputId, TransactionId};

pub use flamewm_api::display::DISPLAY_CONFIRM_TIMEOUT_MS;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDisplayChange {
    pub transaction: TransactionId,
    pub output: OutputId,
    pub mode: ModeId,
    pub topology_generation: u64,
    pub started_ms: u64,
    pub deadline_ms: u64,
    expected_outputs: Option<Vec<OutputSnapshot>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayDecision {
    Keep(TransactionId),
    Revert(TransactionId),
}

/// Product-level Keep/Revert transaction coordinator. Native mode capture/apply/revert stays in the
/// engine adapter so Settings process death cannot strand authoritative display state.
#[derive(Debug, Default)]
pub struct DisplayCoordinator {
    pending: Option<PendingDisplayChange>,
}

impl DisplayCoordinator {
    #[must_use]
    pub fn pending(&self) -> Option<&PendingDisplayChange> {
        self.pending.as_ref()
    }

    #[must_use]
    pub fn is_expired(&self, now_ms: u64) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| now_ms >= pending.deadline_ms)
    }

    /// Record the backend's projected or applied result. Native generations may be timestamps,
    /// and asynchronous backends may publish several revisions for one transaction.
    pub fn expect_outputs(&mut self, outputs: &[OutputSnapshot]) {
        if let Some(pending) = self.pending.as_mut() {
            pending.expected_outputs = Some(outputs.to_vec());
        }
    }

    #[must_use]
    pub fn topology_is_stale(&self, outputs: &[OutputSnapshot]) -> bool {
        self.pending.as_ref().is_some_and(|pending| {
            pending
                .expected_outputs
                .as_ref()
                .is_some_and(|expected| !same_topology(expected, outputs))
        })
    }

    #[must_use]
    pub fn pending_output_missing<'a, I>(&self, outputs: I) -> bool
    where
        I: IntoIterator<Item = &'a OutputId>,
    {
        let Some(pending) = self.pending.as_ref() else {
            return false;
        };
        !outputs.into_iter().any(|output| output == &pending.output)
    }

    /// A different physical output set makes the saved native rollback unsafe.
    #[must_use]
    pub fn output_set_changed(&self, outputs: &[OutputSnapshot]) -> bool {
        self.pending.as_ref().is_some_and(|pending| {
            pending.expected_outputs.as_ref().is_some_and(|expected| {
                let connected =
                    |items: &[OutputSnapshot]| items.iter().filter(|o| o.connected).count();
                connected(expected) != connected(outputs)
                    || expected.iter().filter(|o| o.connected).any(|old| {
                        !outputs.iter().any(|new| {
                            new.connected
                                && new.id == old.id
                                && new.connector == old.connector
                                && new.edid_identity == old.edid_identity
                        })
                    })
            })
        })
    }

    pub fn begin(
        &mut self,
        transaction: TransactionId,
        output: OutputId,
        mode: ModeId,
        topology_generation: u64,
        now_ms: u64,
    ) -> FlameResult<&PendingDisplayChange> {
        if self.pending.is_some() {
            return Err(FlameError::new(
                ErrorCode::Busy,
                "display transaction already pending",
            ));
        }
        if !transaction.is_valid() || !mode.is_valid() || !output.is_valid() {
            return Err(FlameError::new(
                ErrorCode::InvalidArgument,
                "invalid display transaction",
            ));
        }
        Ok(self.pending.insert(PendingDisplayChange {
            transaction,
            output,
            mode,
            topology_generation,
            started_ms: now_ms,
            deadline_ms: now_ms.saturating_add(DISPLAY_CONFIRM_TIMEOUT_MS),
            expected_outputs: None,
        }))
    }

    pub fn keep(&mut self, transaction: TransactionId) -> FlameResult<DisplayDecision> {
        self.take_matching(transaction)
            .map(|_| DisplayDecision::Keep(transaction))
    }

    pub fn revert(&mut self, transaction: TransactionId) -> FlameResult<DisplayDecision> {
        self.take_matching(transaction)
            .map(|_| DisplayDecision::Revert(transaction))
    }

    #[must_use]
    pub fn tick(&mut self, now_ms: u64) -> Option<DisplayDecision> {
        if !self.is_expired(now_ms) {
            return None;
        }
        self.pending
            .take()
            .map(|pending| DisplayDecision::Revert(pending.transaction))
    }

    #[must_use]
    pub fn topology_changed(&mut self, outputs: &[OutputSnapshot]) -> Option<DisplayDecision> {
        if !self.topology_is_stale(outputs) {
            return None;
        }
        self.pending
            .take()
            .map(|pending| DisplayDecision::Revert(pending.transaction))
    }

    fn take_matching(&mut self, transaction: TransactionId) -> FlameResult<PendingDisplayChange> {
        match self.pending.take() {
            Some(pending) if pending.transaction == transaction => Ok(pending),
            Some(pending) => {
                self.pending = Some(pending);
                Err(FlameError::new(
                    ErrorCode::Conflict,
                    "display transaction id mismatch",
                ))
            }
            None => Err(FlameError::new(
                ErrorCode::NotFound,
                "no pending display transaction",
            )),
        }
    }
}

/// Compare physical identities and active layout, independently of enumeration order, native
/// revision counters and shell-only settings. A changed layout must still cancel the transaction.
fn same_topology(expected: &[OutputSnapshot], actual: &[OutputSnapshot]) -> bool {
    let connected = |outputs: &[OutputSnapshot]| outputs.iter().filter(|o| o.connected).count();
    connected(expected) == connected(actual)
        && expected.iter().filter(|o| o.connected).all(|old| {
            actual.iter().any(|new| {
                new.connected
                    && new.id == old.id
                    && new.connector == old.connector
                    && new.edid_identity == old.edid_identity
                    && new.geometry == old.geometry
                    && new.current_mode == old.current_mode
                    && active_mode(new) == active_mode(old)
                    && new.rotation == old.rotation
                    && new.primary == old.primary
            })
        })
}

/// Some backends reuse a mode ID across native timing changes. Compare its active timing too.
fn active_mode(output: &OutputSnapshot) -> Option<(flamewm_api::Size, i32)> {
    output
        .modes
        .iter()
        .find(|mode| mode.id == output.current_mode)
        .map(|mode| (mode.resolution, mode.refresh_millihz))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_change_times_out_to_revert() {
        let mut coordinator = DisplayCoordinator::default();
        coordinator
            .begin(
                TransactionId(7),
                OutputId::new("edid:eDP-1"),
                ModeId(5),
                4,
                100,
            )
            .expect("valid transaction");
        assert_eq!(coordinator.tick(15_099), None);
        assert_eq!(
            coordinator.tick(15_100),
            Some(DisplayDecision::Revert(TransactionId(7)))
        );
    }

    fn begin_hdmi_mode_change(coordinator: &mut DisplayCoordinator) {
        coordinator
            .begin(
                TransactionId(7),
                OutputId::new("edid:HDMI-1"),
                ModeId(9),
                8,
                0,
            )
            .expect("valid transaction");
    }

    fn output() -> OutputSnapshot {
        OutputSnapshot {
            id: OutputId::new("edid:HDMI-1"),
            connector: "HDMI-1".into(),
            edid_identity: "monitor".into(),
            connected: true,
            primary: true,
            geometry: flamewm_api::Rect::new(0, 0, 1920, 1080),
            current_mode: ModeId(9),
            modes: Vec::new(),
            shell_scale_percent: 100,
            rotation: flamewm_api::display::Rotation::Normal,
        }
    }

    #[test]
    fn native_revision_changes_do_not_invalidate_the_same_layout() {
        let mut coordinator = DisplayCoordinator::default();
        begin_hdmi_mode_change(&mut coordinator);
        let expected = output();
        coordinator.expect_outputs(std::slice::from_ref(&expected));
        let mut reordered_metadata = expected.clone();
        reordered_metadata.shell_scale_percent = 125;
        assert_eq!(coordinator.topology_changed(&[reordered_metadata]), None);
    }

    #[test]
    fn external_layout_change_forces_revert() {
        let mut coordinator = DisplayCoordinator::default();
        begin_hdmi_mode_change(&mut coordinator);
        let expected = output();
        coordinator.expect_outputs(std::slice::from_ref(&expected));
        let mut changed = expected;
        changed.geometry.x = 1920;
        assert_eq!(
            coordinator.topology_changed(&[changed]),
            Some(DisplayDecision::Revert(TransactionId(7)))
        );
    }

    #[test]
    fn active_timing_change_is_detected_even_when_the_mode_id_is_reused() {
        let mut expected = output();
        expected.modes.push(flamewm_api::display::DisplayMode {
            id: expected.current_mode,
            resolution: flamewm_api::Size::new(1920, 1080),
            refresh_millihz: 60_000,
            preferred: true,
        });
        let mut coordinator = DisplayCoordinator::default();
        begin_hdmi_mode_change(&mut coordinator);
        coordinator.expect_outputs(std::slice::from_ref(&expected));
        let mut changed = expected;
        changed.modes[0].refresh_millihz = 50_000;
        assert!(coordinator.topology_is_stale(&[changed]));
    }
}
