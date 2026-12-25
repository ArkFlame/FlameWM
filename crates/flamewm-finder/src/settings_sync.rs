//! Orders the startup settings fetch against the live settings subscription.

use flamewm_api::settings::SettingsSnapshot;

#[derive(Default)]
pub(super) struct SettingsInbox {
    pending: Option<SettingsSnapshot>,
    live_seen: bool,
}

impl SettingsInbox {
    /// A late startup response must not overwrite a settings signal already received.
    pub(super) fn accept_startup(&mut self, snapshot: SettingsSnapshot) {
        if !self.live_seen {
            self.pending = Some(snapshot);
        }
    }

    /// The bus is authoritative even after a settings service restart resets its revision.
    pub(super) fn accept_live(&mut self, snapshot: SettingsSnapshot) {
        self.live_seen = true;
        self.pending = Some(snapshot);
    }

    pub(super) fn take(&mut self) -> Option<SettingsSnapshot> {
        self.pending.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::settings::SettingValue;

    fn snapshot(revision: u64, ms: i64) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::new(revision);
        snapshot
            .values
            .insert("pointerDoubleClickMs".into(), SettingValue::Integer(ms));
        snapshot
    }

    #[test]
    fn late_startup_cannot_replace_live_double_click_setting() {
        let mut inbox = SettingsInbox::default();
        inbox.accept_live(snapshot(8, 1000));
        assert_eq!(
            flamewm_api::pointer_controls::double_click_ms(&inbox.take().unwrap()),
            1000
        );
        inbox.accept_startup(snapshot(7, 250));
        assert!(inbox.take().is_none());
        inbox.accept_live(snapshot(1, 600));
        assert_eq!(
            flamewm_api::pointer_controls::double_click_ms(&inbox.take().unwrap()),
            600
        );
    }

    #[test]
    fn live_update_supersedes_pending_startup_and_coalesces() {
        let mut inbox = SettingsInbox::default();
        inbox.accept_startup(snapshot(1, 250));
        inbox.accept_live(snapshot(2, 400));
        inbox.accept_live(snapshot(3, 800));
        assert_eq!(
            flamewm_api::pointer_controls::double_click_ms(&inbox.take().unwrap()),
            800
        );
    }
}
