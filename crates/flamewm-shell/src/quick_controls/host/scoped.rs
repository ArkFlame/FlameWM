use super::*;

/// Coalesce queued commands: consecutive OPENs collapse to the newest;
/// CLOSE/SHUTDOWN are best-effort singletons and never duplicate work.
pub(crate) fn coalesce_commands(queue: &mut VecDeque<Command>) -> VecDeque<Command> {
    // Nothing can collapse with zero or one command: keep the queue's buffer instead of
    // rebuilding (and reallocating) it on every idle helper turn.
    if queue.len() <= 1 {
        return core::mem::take(queue);
    }
    let mut out: VecDeque<Command> = VecDeque::new();
    for cmd in queue.drain(..) {
        if matches!(&cmd, Command::Open(req) if req.scope.is_none()) {
            while matches!(out.back(), Some(Command::Open(req)) if req.scope.is_none()) {
                out.pop_back();
            }
        }
        out.push_back(cmd);
    }
    out
}

pub(crate) fn accept_scoped_open(
    latest_sequence: &mut u64,
    scope: Option<&super::super::protocol::OpenScope>,
) -> bool {
    let Some(scope) = scope else { return true };
    if scope.sequence <= *latest_sequence {
        return false;
    }
    *latest_sequence = scope.sequence;
    true
}

pub(crate) fn close_matches_active(active_sequence: Option<u64>, sequence: u64) -> bool {
    active_sequence == Some(sequence)
}

pub(crate) fn scoped_result(
    scope: Option<&OpenScope>,
    presented: bool,
    rolled_back: bool,
) -> Option<OpenResult> {
    let sequence = scope?.sequence;
    Some(if presented {
        OpenResult::Presented(sequence)
    } else if rolled_back {
        OpenResult::RolledBack(sequence)
    } else {
        OpenResult::Refused(sequence)
    })
}

/// The helper closed its own popup during one event (Escape or an outside release). Reports the
/// lease that was presented and clears it, so a later CLOSE2 for that lease is a no-op. `None`
/// when no popup closed, or when it was unscoped and has no lease to report.
pub(crate) fn self_close_result(
    open_before: Option<QuickControlKind>,
    open_after: Option<QuickControlKind>,
    active_sequence: &mut Option<u64>,
) -> Option<OpenResult> {
    if open_before.is_none() || open_after.is_some() {
        return None;
    }
    active_sequence.take().map(OpenResult::Closed)
}

pub(crate) fn send_open_result(result: Option<OpenResult>) {
    use std::io::Write;
    if let Some(result) = result {
        // The parent drains this pipe nonblocking once per shell turn. Frames
        // are tiny and sequence fenced; failure is recovered as host exit.
        let _ = std::io::stdout()
            .lock()
            .write_all(format!("{}\n", result.encode()).as_bytes());
    }
}

#[derive(Debug)]
pub(crate) struct OpenFailure {
    pub(crate) reason: String,
    pub(crate) rolled_back: bool,
}

impl OpenFailure {
    pub(crate) fn refused(reason: impl ToString) -> Self {
        Self {
            reason: reason.to_string(),
            rolled_back: false,
        }
    }
}

impl core::fmt::Display for OpenFailure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.reason)
    }
}

#[cfg(test)]
mod self_close_tests {
    use super::*;

    #[test]
    fn self_close_reports_the_presented_lease_once() {
        let mut active = Some(9);
        assert_eq!(
            self_close_result(Some(QuickControlKind::Audio), None, &mut active),
            Some(OpenResult::Closed(9))
        );
        assert_eq!(active, None);
        assert_eq!(
            self_close_result(Some(QuickControlKind::Audio), None, &mut active),
            None
        );
    }

    #[test]
    fn no_report_while_open_or_without_a_scoped_lease() {
        let mut active = Some(4);
        assert_eq!(
            self_close_result(
                Some(QuickControlKind::Audio),
                Some(QuickControlKind::Audio),
                &mut active
            ),
            None
        );
        assert_eq!(active, Some(4));
        let mut unscoped = None;
        assert_eq!(
            self_close_result(Some(QuickControlKind::Network), None, &mut unscoped),
            None
        );
    }
}
