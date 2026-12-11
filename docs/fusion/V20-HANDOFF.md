# FlameWM V0.0.20: Adaptive GameMode / Resource Scheduler (handoff)

Status: UNBUILT / UNTESTED source phase. Base HEAD `9046d952c` (workspace 0.2.47; do not retag).
Persistent goal is authoritative after compaction. Scoped feature, not a desktop rewrite.

## 0. Phase rules (source only)
- NO builds, cargo check/test/clippy/run/bench, test execution or authoring, smoke, profiling, installs, packaging, releases, session launches, live resource mutations. Applies to all agents, hooks and tools.
- Read docs/source and diffs only. Non-compiling formatting allowed. Do not change host policy, global git hooks, services or session.
- Stop only proven owned prohibited jobs. Do not bypass hooks/security. If a hook/CI would build, checkpoint locally and record the blocker.
- Commit coherent narrow slices marked UNBUILT/UNTESTED. Never force push, never overwrite user changes, never retag 0.2.47. Integrator (parent) serializes Git.
- Preserve confirmed behaviour: responsiveness, fullscreen, movable borderless windows, Alt+Enter, desktop marquee, direct scanout, capture, pacing.

## 1. Product contract
Native application QoS aware of active window and visibility, plus an aggressive fullscreen profile.
Classes (cgroup weights 1-10000, relative under contention, not reservations):

| Class | Policy | Weight |
|---|---|---:|
| Critical / protected | compositor, shell/input/audio/session, positively identified dependencies; never hard capped | 1000 or existing |
| FullscreenBoost | focused, mapped, actually visible TRUE fullscreen covering a powered output; no ceiling | 2000 |
| Foreground | focused normal/maximized/detached-borderless; no ceiling | 500 |
| Visible | other actually visible apps (any output); no ceiling | 200 |
| Background | hidden/minimized/other workspace/fully occluded, eligible | 50 |
| Unknown / shared / excluded | untouched unless identity and scope proven | existing |

Rules: strongest safe class wins per resource unit; protected/unknown/shared veto hard caps; visibility unknown => never cap-eligible; maximized/snap/detached borderless is Foreground, not FullscreenBoost; fullscreen tier applies to non-games too with per-app opt-out; explicit windowed-game profile is separate. No game recognition required. Target: isolated hot helper (e.g. steamwebhelper ~70%) tries adaptive ~10% of one logical CPU while a focused fullscreen app occupies an output. A tuning target, not a promise.

## 2. Architecture
- One pure policy module (no compositor/backend deps) in an existing crate; one Linux backend owner; one off-thread worker; WM sends cheap generation-keyed snapshot deltas only. No per-window thread/timer. Bounded mailbox, urgent promotion lane, latest state never lost. Broker unavailable => WM unchanged.
- Logical types: `WindowResourceSnapshot{generation,session_id,seat_active,locked,outputs,apps}`, `ProcessIdentity{pid,start_time,uid,session,pidfd?}`, `ResourceUnitIdentity{manager,unit_id,verified_cgroup_identity,generation}`, `PriorityClass`, `ResourcePlan`, `AppliedLease`, `Capabilities`, `PolicyStatus`. Strong IDs, explicit unknown states.
- Reuse existing scene visibility, game_mode.rs (`crates/flamewm-shell/src/game_mode.rs`), task-manager sampler, launchers, session supervision. Debounce demotion only; promotion and release immediate. Both WMs (Wayland + X11) feed identical semantic events.

## 3. Identity (safety prerequisite)
Trusted: Wayland peer creds, X11 XRes local PID, verified launcher scope, actual cgroup membership. Hints only: `_NET_WM_PID`, app_id, title, WM_CLASS, argv/env. XWayland creds identify XWayland, not its clients. Validate uid, session, PID starttime, cgroup identity; pidfd for exit. Never arbitrary PID writes; prefer unit ops on owned stable scopes. Launch app-owned transient scope before exec where supported; never wrap/migrate everything; never move user.slice/session.slice/app.slice/system.slice/XWayland; never touch systemd-owned cgroups behind its back. Steam/Proton/Wine/Flatpak/Electron/browsers: shared scope with game/unknown descendants => protected, no quota.

## 4. Backend and actuation
Order: (1) systemd user manager transient scopes + runtime properties (CPUWeight, CPUQuota, optional IOWeight); (2) explicitly delegated cgroup v2 subtree, single writer; (3) no-op with visible status. Detect controllers, delegation, cgroup ns, kernel, effective capacity (cpuset/cpu.max ancestry). No privileged daemon by default. FORBIDDEN: RT classes, SIGSTOP/freezer, kill, memory.high/reclaim, blanket renice, taskset/affinity (default off), global governor/sysctl, GPU sysfs, global LD_PRELOAD, impersonating Feral D-Bus service. Coexist or yield with Feral/system76/Ananicy; expose conflict status. Weight-only by default; hard quota opt-in until physical validation.

## 5. Adaptive sampling
No full /proc scan per event. Cached unit registry from map/unmap, launcher, scope lifecycle, pidfd exit. Aggregate cgroup `cpu.stat` usage_usec deltas, rotating cursor, bounded top-K (K=8), max 4-8 active quota groups, PSI trigger fd when available else bounded sampling. Active interval 500-1000ms; idle event-only or 5-15s discovery with backoff. Hot demand >25-35% of one core over 2 samples; release after 2-3 low samples; floors + hysteresis; elastic aggregate budget bounded by effective capacity. Never throttle newly selected app pending a sample; release old quota in the priority lane before new reductions; generation checks drop stale demotions.

## 6. Lease / recovery
Every mutation is a lease: unit, property, original value, last applied, generation, session token, manager, timestamp. Write-ahead journal (private runtime dir, atomic, off UI thread). CAS restore (restore only if current == last applied; yield on external change). Restore via manager API incl. unset/inherited semantics, else disable that op. Separate supervised recovery path outliving compositor/worker crash; hard quotas gated on it. Release on D-Bus loss, logout, lock, suspend, VT, output removal, disable. Fresh snapshot on unlock/resume. Nested/noninteractive sessions no-op; no cross-session throttling; cross-session unit protected.

## 7. Settings / UX
Performance/Gaming panel: `Adaptive priority` (weights) and `Fullscreen GameMode` (boost; quotas opt-in). Profiles Off/Balanced/Aggressive/Custom. Per-app exclusions, manual profile, reset/restore. Same schema both WMs with migration. Status: active boost app, reason, capabilities, cap groups with CPU/budget, conflicts, restore health. No polling when hidden; no process data while locked. User disable overrides everything.

## 8. Research obligations
Record per source: repo, rev, path/function, mechanism, prerequisites, licence, applicability, FlameWM caller; classify IMPLEMENTED / ALREADY PRESENT / UNSUPPORTED / UNSAFE / DEFERRED. Sources: Feral GameMode, System76 Scheduler, Pop Shell/COSMIC, KWin/PowerDevil/Plasma, Mutter/Shell/gsd, Gamescope, Hyprland/Smithay/wlroots, Xfwm4/IceWM, Ananicy-cpp, systemd, Linux (cgroup-v2, PSI docs). Local `.vendor` first; independent implementation where licences differ. Output: `docs/fusion/V20-RESEARCH.md`.

## 9. Delivery checklist
Distinct fullscreen class on both backends; identity verified before mutation; shared/unknown excluded; bounded quotas with immediate release; reversible settings + recovery or gated; settings/diagnostics/migration/lifecycle/package metadata/docs integrated; no dead helpers; pushed via authorized route; blockers listed. Future validation matrix (disposable sessions only, explicitly authorized) is documentation, not permission.

Full original handoff text lives in the session transcript; this file is the durable contract.
