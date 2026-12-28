//! Quick-control popup kind mapping and open-result resolution.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuickOpenResolution {
    Presented,
    Failed,
    /// The helper closed its own popup (Escape or outside release). The lease ends here; no
    /// dismiss latch is set, because no click was swallowed by the shell.
    ClosedByHelper,
    Stale,
}

pub(super) fn apply_quick_open_result(
    session: &mut flamewm_shell_core::popup_session::PopupSession,
    result: OpenResult,
) -> QuickOpenResolution {
    let (sequence, resolution) = match result {
        OpenResult::Presented(sequence) => (sequence, QuickOpenResolution::Presented),
        OpenResult::Refused(sequence)
        | OpenResult::RolledBack(sequence)
        | OpenResult::HostExited(sequence) => (sequence, QuickOpenResolution::Failed),
        OpenResult::Closed(sequence) => (sequence, QuickOpenResolution::ClosedByHelper),
    };
    let Some(lease) = session.active().filter(|lease| lease.sequence == sequence) else {
        return QuickOpenResolution::Stale;
    };
    if !is_quick_popup_kind(&lease.kind) {
        return QuickOpenResolution::Stale;
    }
    if resolution == QuickOpenResolution::Presented {
        return resolution;
    }
    let close = session.close(sequence);
    session.commit(&close);
    resolution
}

pub(super) fn quick_popup_kind(
    kind: flamewm_shell::quick_controls::QuickControlKind,
) -> flamewm_shell_core::popup_session::PopupKind {
    use flamewm_shell::quick_controls::QuickControlKind as Quick;
    use flamewm_shell_core::popup_session::PopupKind as Popup;
    match kind {
        Quick::Audio => Popup::Audio,
        Quick::Network => Popup::Network,
        Quick::Bluetooth => Popup::Bluetooth,
        Quick::Calendar => Popup::Calendar,
        Quick::Battery => Popup::Battery,
        Quick::Weather => Popup::Weather,
    }
}

pub(super) fn is_quick_popup_kind(kind: &flamewm_shell_core::popup_session::PopupKind) -> bool {
    use flamewm_shell_core::popup_session::PopupKind;
    matches!(
        kind,
        PopupKind::Audio
            | PopupKind::Network
            | PopupKind::Bluetooth
            | PopupKind::Calendar
            | PopupKind::Battery
            | PopupKind::Weather
    )
}
