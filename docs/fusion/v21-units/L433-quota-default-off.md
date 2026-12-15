V21-DONE
# L433 quotas default off proof

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, throttles or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it; edit only templates that the code actually loads (rg the include_str!/loader before touching any ui/*.html, never ui/index.html mock). Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
Resource quotas must default OFF. rg the settings schema default and every code path that creates a limit (resource_supervisor, resource_emit x11 and wayland); confirm every path checks the enabled setting at entry and that missing or malformed settings mean disabled. Fix any path that proceeds when the setting is absent.

## Evidence

- Route: `flamewm-source-first` and `flamewm-rust-systems` loaded. No reference code was needed because the live quota path was traceable end-to-end.
- `crates/flamewm-platform/src/settings/product.rs`: `ProductSettings::default` sets `hard_quota_opt_in` to `false`; `resource_scheduler_prefs` only supplies `background_quota_percent` when that explicit flag is true.
- `crates/flamewm-platform/src/settings/stable.rs`: `gameModeQuotasEnabled` maps to the boolean opt-in, and `backgroundQuotaPercent` is a separate limit value.
- `crates/flamewm-platform/src/settings/load.rs`: missing settings use `ProductSettings::default`; parse/read failures also degrade to defaults. The settings loader therefore cannot turn a missing or malformed opt-in into enabled.
- `crates/flamewm-platform/src/settings/types.rs`: runner `quota_opt_in` is derived from the optional quota percentage, which is absent unless explicitly opted in.
- `crates/flamewm-api/src/resource_worker.rs`: snapshot quota intent is ANDed with runner preferences; acknowledgements are rejected when quotas are disabled, and withdrawing opt-in triggers release.
- `crates/flamewm-api/src/resource_sampler.rs`: new quota work requires active context, explicit opt-in, recovery readiness, and valid capacity.
- `crates/flamewm-integrations-linux/src/resource_supervisor.rs`: quota gate creation requires `prefs.quota_opt_in` and capability checks; isolated worker-group proof is also required. `QuotaGate::open` independently refuses false.
- `crates/flamewm-platform/src/settings/snapshot_parse.rs`: `ConfigStore::parse_snapshot_with` starts from its current snapshot; startup `load_settings` passes `ConfigStore::default()` and every parse error returns `ProductSettings::default()`. Missing quota keys therefore retain the off default during startup; malformed values reject the file and also fall back to defaults.
- `crates/flamewm-integrations-linux/src/resource_supervisor.rs`: `supervise` refuses disabled prefs and mints a quota gate only for explicit `prefs.quota_opt_in`, capability support, and isolated worker-group proof. `restore_stale` is restore-only.
- `crates/flamewm-integrations-linux/src/resource_backend.rs`: `QuotaGate::open` returns `None` when opt-in is false; the proof type is sealed.
- X11 and Wayland emitters were searched and emit resource snapshots but do not create limits. `ResourceRunner`'s `SetQuota` submission additionally requires supervisor authority, owned scope, and `authority.quota()`.

## Status: partial

- Files changed: `docs/fusion/v21-units/L433-quota-default-off.md` — records refreshed current-source trace and the no-defect blocker.
- Blockers: no source-confirmed defect exists in the requested default-off path, so no production code change is justified. Relevant functions read: `ProductSettings::resource_scheduler_prefs`, `ProductSettings::default`, `ConfigStore::parse_snapshot_with`, `load_settings`, `ResourceSchedulerPrefs::runner_prefs`, `ResourceWorker::on_sample`, `ResourceWorker::on_ack`, `ResourceWorker::on_settings`, `QuotaGate::open`, `supervise`, and `ResourceRunner`'s quota submission path. Keep `V21-OPEN`.
- Next worst problems found: none source-confirmed within quota defaulting or limit creation. Emitters were searched; they do not create quota operations.
- Future acceptance observations (not tests): with missing settings, malformed whole-file settings, or an absent/malformed opt-in key, observe that no `SetQuota` operation is submitted; explicit opt-in can only submit quota after capability and isolated-group proof. Verify both compositor backends.

Status: verified by parent: default false (product.rs:370), gate resource_backend.rs:131 and supervisor.rs:206. No change needed.
