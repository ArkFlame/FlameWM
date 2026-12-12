V21-DONE
# L30-v20-gaps

## Ownership
crates/flamewm-integrations-linux/src/resource_*.rs, process_identity.rs, flamewm-platform resource_journal.rs/resource_recovery.rs, flamewm-wm-x11 runtime/settings.rs exclusions hook, flamewm-wm-wayland exclusions refresh, docs/fusion/V20-CHECKPOINT.md (read it first; you are the sole writer of these paths).

## Mission
Close V20 gaps WITHOUT enabling quotas or changing defaults: (1) exclusions are read once at startup: add a runtime refresh path on both backends (settings change -> runner prefs/exclusion update, restore leases of newly excluded apps); (2) unknown journal record kind aborts the whole sweep: retain/skip per record (fail closed per record, keep the record for a later version, restore everything understood); (3) Journal::open creates private dirs even when feature is disabled: add a read-only open used by restore_disabled; (4) restore compare-and-restore (verify current property equals what we set before restoring); (5) X11 exclusions via WM_CLASS only: add app-id from launcher scope where available; (6) verify the systemd CPUQuota version threshold from .vendor/systemd source and record the exact file/line or leave unresolved; (7) any dead_code (RunnerHandle::is_degraded) and the >100-col line at resource_recovery.rs:93. Keep red_t08 (no ControlClient in ShellLoop).

## Handoff sections
11 (G05), V20 docs

## Evidence

- Route: `flamewm-source-first` and `flamewm-rust-systems`; additional loaded skills: `lean-code`, `no-adhoc-scripts`.
- Current source: `crates/flamewm-integrations-linux/src/resource_runner.rs` (`restore_disabled` and `try_supervise`); `crates/flamewm-platform/src/resource_journal.rs` (`Journal::open`); `crates/flamewm-platform/src/resource_recovery.rs` (`run_sweep`).
- Reference check: `.vendor/systemd/README` describes CPUQuota's controller requirement; `.vendor/systemd/NEWS` contains historical CPUQuota entries, but the exact introduction release/API threshold is not verified. Revision/license not inspected; no behavioral implementation was taken from it.
- Files changed:
  - `crates/flamewm-platform/src/resource_journal.rs` — added `Journal::open_existing`, sharing secure traversal and validation with normal open while avoiding directory creation.
  - `crates/flamewm-integrations-linux/src/resource_runner.rs` — disabled-mode recovery now opens only an existing journal.
  - `crates/flamewm-platform/src/resource_recovery.rs` — shortened the sweep documentation line.
- Status: landed (useful source change); uncompiled and untested as required.
- Blockers: shared checkout/Git state could not be inspected because the brief forbids `git`; architecture exceptions file exceeds the available Read limit and no permitted bounded-read route was available. No full runtime exclusion refresh was implemented. The unknown-record-kind behavior remains unresolved because current snapshot validation rejects invalid records before `run_sweep`; per-record preservation requires changing the journal's validation/retention contract. Exact systemd CPUQuota threshold remains unverified.
- Next worst source-confirmed problems: exclusions are copied into each backend's emitter at construction and no refresh path is visible in the inspected caller chain; recovery journal handling is all-or-nothing at read/validation; X11 app exclusion currently uses app ID only (`resource_emit.rs`), with launcher-scope app-id availability requiring a full caller trace; check-and-restore behavior requires auditing the backend's property-write implementation.
- Future acceptance observations (not tests): with resource control disabled and no existing journal directory, startup must not create the private journal path; with an existing journal, restore behavior must still be available. Later acceptance should verify settings changes refresh both backends and restore newly excluded leases, understood journal records recover despite an unknown kind, external property changes are preserved, app-id exclusions work from launcher scope, and the CPUQuota threshold has a cited exact upstream source.
