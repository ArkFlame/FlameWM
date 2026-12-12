V21-OPEN
# L30-v20-gaps

## Ownership
crates/flamewm-integrations-linux/src/resource_*.rs, process_identity.rs, flamewm-platform resource_journal.rs/resource_recovery.rs, flamewm-wm-x11 runtime/settings.rs exclusions hook, flamewm-wm-wayland exclusions refresh, docs/fusion/V20-CHECKPOINT.md (read it first; you are the sole writer of these paths).

## Mission
Close V20 gaps WITHOUT enabling quotas or changing defaults: (1) exclusions are read once at startup: add a runtime refresh path on both backends (settings change -> runner prefs/exclusion update, restore leases of newly excluded apps); (2) unknown journal record kind aborts the whole sweep: retain/skip per record (fail closed per record, keep the record for a later version, restore everything understood); (3) Journal::open creates private dirs even when feature is disabled: add a read-only open used by restore_disabled; (4) restore compare-and-restore (verify current property equals what we set before restoring); (5) X11 exclusions via WM_CLASS only: add app-id from launcher scope where available; (6) verify the systemd CPUQuota version threshold from .vendor/systemd source and record the exact file/line or leave unresolved; (7) any dead_code (RunnerHandle::is_degraded) and the >100-col line at resource_recovery.rs:93. Keep red_t08 (no ControlClient in ShellLoop).

## Handoff sections
11 (G05), V20 docs

## Evidence
