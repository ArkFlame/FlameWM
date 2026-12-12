# V20 checkpoint

- Base HEAD 9046d952c, workspace 0.2.47. Working tree had only untracked scratch files at start (not ours).
- Done: V20-HANDOFF.md (contract), V20-QUEUE.md, 10 research/design workers launched (terra).
- Existing game-mode source: crates/flamewm-shell/src/game_mode.rs (pure focused+fullscreen edge helper); consumers in flamewm-shell app/timers/usage/tray, flamewm-desktop widgets, flamewm-render-x11 backdrops, flamewm-wm-x11 window_ops.rs.
- Resume point: read the 10 docs, decide crate ownership from V20-scout-wiring.md, then launch implementation wave. No commits for V20 yet.
- Nothing built, tested or run.

## Ownership decision (from V20-scout-wiring)
- Pure policy + snapshot + status DTO: flamewm-api (backend-free module). Backend + single worker + settings fields (ProductSettings): flamewm-platform. Settings editing: flamewm-settings-core. Both WMs already depend on api + platform.
- Docs landed: sampler, policy, recovery, identity(partial), compositor(partial, retry running), backend(blocked, retry running), wiring. Reviewers running for sampler/policy/recovery.
- Implementation not started; waits for review fixes (one writer per doc/path).

## Source landed (UNBUILT, uncommitted as of this entry)
- crates/flamewm-api/src/resource_policy.rs (policy; reviewed once, fix: debounce overflow), resource_sampler.rs (reviewing), resource_status.rs (DTO); mods registered in flamewm-api/src/lib.rs.
- crates/flamewm-platform: Cargo.toml + Cargo.lock gained rustix(fs) for the journal; settings fields in settings/{product,types,slots,stable}.rs (partial; v20-i-settings2 finishing).
- Decisions: backend + process_identity + conflicts in flamewm-integrations-linux; lease model + journal in flamewm-platform; backend writes only FlameWM-created owned scopes behind closed MutationGate/QuotaGate (recovery supervisor slice opens them).
- Pending: lease model, journal, backend3, identity, conflicts, wayland/x11 trace retries, wl-identity trace.

## Wave 2 status (parent)
- Landed UNBUILT: resource_lease/journal (platform, mods registered), process_identity/resource_conflicts/resource_backend (integrations-linux, mods registered; backend = contract+Noop only, gates closed), resource_sampler/status (api, registered).
- Decision: no separate resource worker process. Lease custody lives inside the compositor (`supervise()` in `resource_supervisor.rs`). `packaging/systemd/user/flamewm-resource-worker@.service` and the session binary's `--resource-worker` arm were removed; no worker unit exists.
- BLOCKED/open: systemd backend implementation (split: trait submit/poll, resource_systemd.rs codec), worker coordinator (needs mailbox + FactSource), settings bounds/UI, control status hunks, wayland/x11 emit hunks (sender decision: Mailbox in flamewm-api), consolidation.
- Nothing built or tested. Local commit 2aaa31c09 is slice 1; later slices uncommitted.
- PUSH BLOCKER: .githooks/pre-push runs 'cargo fmt --all --check' and python3 tools/architecture_guard.py; both are forbidden in the source-only phase (python3 also by user rule). Commits stay local: 2aaa31c09, 836ee17a9 + manifest commit.

## Slice 5 status (parent, 2026-12-11)
- Landed UNBUILT/UNTESTED: worker coordinator, recovery sweep (journal v2 boot id), systemd backend driver (OwnedUnit::new added), LinuxFactSource, off-thread runner, Wayland+X11 snapshot builders and emit wiring with runner spawn, control ResourceScheduler.Status (not published by any WM yet), mode dispatch in flamewm-session, settings Performance page, provenance classification.
- Gates (MutationGate/QuotaGate) remain unconstructible: runner only reads/degrades; no live mutation.
- Open: recovery supervisor that opens the gate, XRes identity query (X11 fails closed), X11 lock cache, game_mode.rs cut-over (needs status transport), WM StatusSlot publish, Prefs update channel, demotion debounce value (5s placeholder), unit file must not ship until worker body exists.
- PUSH BLOCKER unchanged (pre-push needs cargo fmt + python3). Commits local; bundle on KINGSTON.

## Open blockers (parent, 2026-12-11, post first compile)
- First compile + dev .deb succeeded (one-time exception). Nothing executed/tested.
- game_mode.rs cut-over: blocked on policy decision (fullscreen_active vs focused&&Fullscreen), session epoch, status producer + change signal in both WMs.
- Worker body (--resource-worker) removed; no worker unit exists. Open items: no production Capabilities probe, no Prefs source, SystemdSweepIo::context returns no live session tokens (stop-release unsafe), idle lock hold makes compositor supervise() return JournalLocked. Unit file must not ship.
- Sweep ReadUnit/MutationGate deadlock: fixed in source (ReadAccess, Reason::NoSuchUnit); UNBUILT after the fix.
- Push blocked: pre-push needs cargo fmt + python3.

## Slice 9 (UNBUILT after edit)
- resource_capabilities::probe (systemd_version left to D-Bus probe; no PSI field).
- ResourceSchedulerPrefs::runner_prefs wired in both emitters.
- Live session markers (session-<token>.live flock) in Journal; SystemdSweepIo::context uses them. Residual: marker not held across a supervise refusal.
- Worker body still exit 69: needs owner decision on lock-hold vs compositor supervise(), and a systemd_version-bearing capability probe call.

## Slice 10 (UNBUILT after edit)
- supervise() now called on the runner thread; Ok(Authority) -> systemd backend; Err(Refused) -> Noop, degraded, marker kept.
- Residuals: SystemdSweepIo gets no gate so restores return Ok(false) (leftover leases keep session degraded until restore wiring); now_ms basis (wall vs monotonic) unverified; second D-Bus connection; shutdown release is a no-op without leases.
- Open: game_mode.rs cut-over (policy decision), push (pre-push needs fmt+python3).

## Slice 11 (UNBUILT after edit)
- RestoreGate/RestoreProof (supervisor-minted, restore-only, flamewm-*.scope only); sweep restores via Op::RestoreWeight; monotonic origin Instant shared by supervise/sweep/runner.
- game_mode.rs cut-over deliberately deferred: needs status-changed signal, shell status cache, desktop client in the signal arm (see design doc "Status update").
- Residuals: check-then-write restore (no CAS in systemd), Yield/Retain sessions stay degraded, boost ops have no constructors yet.

## Slice 12 (UNBUILT, source only)
- Authority::session_token() exposes the token; Refused carries no token (not needed by the runner).
- current_boot_id is pub(crate) and reused by the runner for lease records.
- Runner actuation: ApplyPolicy records desired weights; reconcile acts only on scopes in the runner's `owned` registry whose control group matches the policy identity. Lease flow: ReadUnit original, journal write (write-ahead, whole snapshot rewritten under LockGuard), then SetWeight. Release, demotion and shutdown restore via SetWeight or ClearWeight, then remove the record. Busy retries on the next pass. Journal failure sets degraded and submits nothing.
- Accepted residual: restores are check-free (no CAS in systemd). A weight changed externally between read and restore is overwritten.
- Registry is filled by a Created completion (no caller) and by `adopt_app_scopes` (resource_runner.rs), which registers each verified `flamewm-app-*.scope` in the snapshot. Launcher scopes are created by `systemd-run --user --scope` (flamewm-applications/src/launch.rs, `scoped_command`), not CreateOwnedScope. Untested at runtime: source only, no build.
- Quota: still acked as failed. LinuxFactSource::track has no callers and no isolated worker group is known, so quotas stay off and recovery_ready stays false. Left unwired on purpose.
- Shutdown waits up to 6 s for restores. Drop joins only 500 ms, so a late restore can outlive the handle. A missed restore stays journaled for the next sweep.

### Launcher-scope path (item 4, source only, UNBUILT)
- Implemented: `flamewm_applications::set_app_scopes` (set from `adaptive_priority` in both WMs' emitter start). When on and `/run/systemd/system` plus `$XDG_RUNTIME_DIR/systemd` exist, `spawn_with_startup` runs `systemd-run --user --scope --collect --quiet --slice=app.slice --unit=flamewm-app-<wm-pid>-<seq> -p CPUWeight=100 -p Delegate=no -- <argv>`. The env and cwd of the original Command are copied. A failed scoped spawn falls back to the plain command. No PID is moved.
- Owner of scope creation: the launcher (systemd-run creates the scope before exec). The runner adopts by name: `adopt_app_scopes` registers each snapshot app whose unit is `flamewm-app-*.scope` with a nonempty cgroup identity. `validate_scope_name` now expects the `flamewm-app-` prefix.
- Gaps: (a) systemd-run returns exit 127 when the program is missing; that is an app launch failure, not a fallback case. (b) Mapping is by the snapshot's unit facts, not a systemd ListUnits/GetUnit check; the owned cgroup is therefore the one the WM verified, not one the runner re-read. (c) Wayland snapshot builds `unit: None` (resource_emit.rs), so no Wayland window maps to a scope yet. X11 maps via XRes PID to unit (`trusted_unit`), which needs the window's cgroup to carry the scope name; not runtime-verified. (d) `owned` entries are never pruned; growth is one small entry per scope seen. (e) Pre-existing: `Op::CreateOwnedScope` still moves given PIDs and is unused by launches.

## Slice 13 (UNBUILT after edit)
- Launcher scopes (flamewm-applications launch.rs, fail-open systemd-run --scope) + runner adoption of flamewm-app-*.scope; StatusCell wake of both WM loops so ResourceScheduler.StatusChanged is re-emitted on runner publish.
- FLAG: adaptive_priority defaults to true (platform settings product.rs:368) so launches are wrapped by default once built; decide whether default should be false until physically validated.
- Gaps: Wayland snapshot unit None (no window->scope map), X11 XRes mapping unverified, owned entries never pruned, adoption trusts snapshot facts.

## Slice 15 (UNBUILT after edit)
- classify_scope/window_unit/app_excluded shared helper; Wayland+X11 map windows to launcher scopes; Eligible only for verified flamewm-app-*.scope and non-excluded app id.
- Review fixes: adopt via ReadUnit read-back, retry backoff, vanished-scope lease drop, probe-based launcher fallback, bus-safe status emit, NoSuchUnit-only Gone.
- Gaps: X11 per-pid cache (wm/mod.rs), X11 start time not pinned, protected-prefix list unchecked against real shell app ids, exclusions read at startup only, calloop Ping Send+Sync unverified, quota path still acks failed.

## Slice 16 (UNBUILT after edit)
- Opt-in quota path (default off): track() isolated background launcher scopes, QuotaGate minted only with prefs.quota_opt_in + delegated cpu + systemd >= 242 (threshold from memory, unverified), quota lease lifecycle with write-ahead journal and backoff.
- RISKS: sweep (resource_sweep_io.rs) has no CpuQuota restore arm, so a crash can leave a cap and the next sweep may refuse; refuse_quota/on_quota_set failure leaves Releasing and may emit a ReleaseAck for a lease the sampler dropped; restore is unconditional clear (no CAS). Do NOT enable hard quotas until the sweep arm exists.
- X11 unit cache + exact protected app ids; exclusions still read once at startup.

## Slice 17 (UNBUILT after edit)
- Sweep restores CPU quota leases (Op::RestoreQuota under RestoreGate, works with quotas off); Abandoned quota phase avoids stray ReleaseAck.
- Residuals: unknown record kind aborts whole sweep (fail closed, not per-record); restore not CAS; Abandoned clear needs QuotaGate (stuck while quotas disabled); systemd 242 threshold still unverified (.vendor/systemd man lacks version; NEWS only dates CPUQuotaPeriodSec).

## Slice 18 (UNBUILT after edit)
- Restore-only sweep when disabled (restore_stale, sweep_clean shared); quota restore through RestoreGate; ClearQuota removed.
- Static architecture-guard prediction: no failures, no new exceptions (python guard NOT executed). Push blocked on running that guard (python3 rule) — user decision.
- Residual: Journal::open creates private dirs even when disabled on fresh install; exclusions read once at startup; systemd >= 242 threshold unverified; nothing compiled since 5d51c5f45.
