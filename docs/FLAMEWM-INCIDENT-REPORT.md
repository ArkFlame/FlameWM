# FlameWM — P0 startup failures on Wayland and X11

**Incident:** 2026-12-05, approximately 22:12 local (Argentina).  
**Status:** open; failure observed, root cause(s) unconfirmed.  
**Severity:** P0 / critical — neither FlameWM session is usable on the affected system; logout/recovery fails.  
**Scope:** startup, display/backend initialization, lifecycle, readiness, recovery, diagnostics, regression tests and dependency reliability.  
**Repository:** https://github.com/ArkFlame/FlameWM  
**Companion task:** `FLAMEWM-CLAUDE-GOAL.md`. Place both files where Claude Code can read them. Respect repository instructions and existing tests.

## 1. Executive summary

Two distinct startup failures were reported while testing FlameWM on a secondary computer running Kubuntu 26.04:

| Session | Observed | Expected |
|---|---|---|
| Wayland | Process aborts before first frame; failure report is visible but session remains stuck in safe mode. | Start a working desktop, or show a recoverable error and return to login. |
| X11 | Black screen persists; Ctrl+Alt+F1–F4 did not switch TTY. Physical power button shuts down the system. | Start a working desktop, or time out and return to login without reboot. |

Wayland had worked previously on the affected computer, according to the reporter. The failures do not occur on the reporter's main computer. Do not assume that the two failures share a root cause. The visible diagnostics establish the Wayland abort, missing socket, incorrect/ambiguous readiness reporting and failed safe-mode fallback; **they do not establish what triggers SIGABRT or what blocks X11**.

There are two equally mandatory fixes:

1. Fix the underlying startup failures, including the causes of the abort and black screen; do not merely make the failure prettier.
2. Make session failure recovery predictable and bounded, independent of a functional graphical backend. A readable report followed by a working **Enter / OK → logout → original login screen** is mandatory, with automatic fallback if interaction cannot work.

The engineering goal is a robust architecture that tolerates foreseeable failures, not a promise that hardware, drivers or the kernel can never fail.

## 2. Environment and known limits

| Item | Value / confidence |
|---|---|
| OS | Kubuntu 26.04, reported by user; confirm actual release/build/kernel from target. |
| Affected device | Secondary machine; photograph shows a Conectar Igualdad laptop label. Exact model, CPU/GPU and firmware unconfirmed. Do not assume it is the Argentomática desktop or a specific Coradir model. |
| Main comparison device | Reporter says FlameWM works there. Exact build/configuration parity unknown. |
| Wayland backend requested | DRM, according to displayed command. |
| Visible output | `flamewm-winit 1366x768` printed by binary; surprising under DRM, not proof of incorrect backend. |
| Display manager | Not confirmed; determine from actual target and installed session definitions, do not assume SDDM. |
| FlameWM revision | Unknown; identify package version, binary checksum, git SHA and installed scripts. |
| Reproduction | Hardware-dependent failure reported. No independent physical reproduction, source inspection or execution of tests has taken place for this report. |
| Previously working version | Wayland was working previously; exact known-good revision and environment changes unknown. |

## 3. Evidence: Wayland failure

Source: attached image from user, `IMG_963F323D-1676-46B5-8E42-CC6DDDA0352D.webp`. Transcription below preserves visible technical tokens. The home-directory username is replaced with `$HOME` for portability/privacy; a portion of the long ready line is outside the photo's right edge, so it is explicitly marked as cropped. Obtain the original logs before relying on omitted fields.

```text
== flamewm-wayland session failure: 2026-12-05 22:12:28
command: /usr/libexec/flamewm/flamewm-wayland-session --backend=drm --backend=drm
reason=died_before_ready detail=no_frame_queued backend=drm binary=/usr/bin/flamewm-wayland exit=134 signal=ABRT elapsed=4850ms
  flamewm-wayland: init phase=compositor
  flamewm-wayland: output flamewm-winit 1366x768
  FLAMEWM-WAYLAND-STARTUP stage=socket status=fail code=0 detail=not_detected,continuing,path=/run/user/1000/wayland-flame ms=5330
  FLAMEWM-WAYLAND-STARTUP stage=xwayland status=skip code=0 detail=not_detected,continuing ms=5410
  FLAMEWM-WAYLAND-STARTUP stage=ready status=ok code=0 detail=activation_environment=synced,vars=XDG_SESSION_TYPE XDG_CURRENT_DESKTOP XDG_MENU_PREFIX,wayland_display=[cropped]
,display=none ms=5610
  FLAMEWM-WAYLAND-STARTUP stage=presented status=skip code=0 detail=compositor_exited_before_presented_frame,continuing ms=5710
  FLAMEWM-WAYLAND-STARTUP stage=probe status=fail code=1 detail=advisory,continuing,exit=1 ms=6100
log=$HOME/.cache/flamewm/wayland-session.log (previous run: $HOME/.cache/flamewm/wayland-session.log.1)
durable report=$HOME/.cache/flamewm/wayland-session-last-failure.log

FlameWM safe mode: no usable X display; see ~/.cache/flamewm/session-chain.log
```

### Timeline reconstructed from the report

| Elapsed marker | Evidence | Interpretation / action |
|---:|---|---|
| 4,850 ms | `exit=134 signal=ABRT`, `died_before_ready`, `no_frame_queued` | Child aborts before successful readiness; investigate crash stack and first failing initialization step. |
| 5,330 ms | Wayland socket not detected; `status=fail code=0`; continues. | Why is a required socket absent? Verify status semantics and whether the supervisor should stop rather than continue. |
| 5,410 ms | Xwayland not detected; skipped. | Xwayland may be optional; do not confuse absence with failure of the native compositor. |
| 5,610 ms | `stage=ready status=ok` on activation environment sync; `display=none`. | Environment sync is not a usable desktop. Determine whether this stage is mislabeled or actually gates session readiness. |
| 5,710 ms | Presentation skipped because compositor already exited. | No confirmed first frame; fail startup. |
| 6,100 ms | Probe fails but is advisory. | Distinguish optional probes from a mandatory readiness failure; process death is fatal even if a probe is advisory. |
| Afterward | Safe mode says no usable X display; text remains onscreen. | Recovery must not assume X exists; prompt and session termination must work without it, or exit automatically. |

The elapsed markers are those printed by the report, not necessarily timings collected by one monotonic clock. Verify timing instrumentation and ordering before deriving performance claims.

### What is certain vs. what requires investigation

- **Confirmed:** duplicated `--backend=drm` in command string; investigate argument construction. Duplication does not by itself prove causation.
- **Confirmed:** reported output name contains `winit` despite requested DRM backend; inspect actual backend initialization, fallback logic and whether this is only a static label.
- **Confirmed:** child aborted before a queued/presented frame.
- **Confirmed:** report records missing Wayland socket and no usable X display at safe mode.
- **Confirmed:** failure screen leaves reporter stranded; no effective logout interaction.
- **Unknown:** actual abort site, Rust panic/FFI abort/assertion, GPU/graphics driver failure, invalid session environment, seat/VT problem, incorrect backend selection, missing/incompatible dependency, output/device initialization, stale descriptors or packages.
- **Unknown:** whether apparent ready status affects behavior or is merely a misleading diagnostic label; either way, no successful desktop should be reported without validated readiness.

## 4. Evidence: X11 failure

Source: reporter's live observations following the Wayland attempt. No X11 log or crash stack supplied.

1. From the login manager, the reporter selected the FlameWM X11 session on the same Kubuntu system.
2. Screen went black. A short startup delay alone is acceptable, but the screen remained black after waiting.
3. Ctrl+Alt+F1, F2, F3 and F4 did not switch to a working TTY as expected.
4. The machine appeared frozen. Physical power button caused shutdown.
5. X11 could not be used and the reporter could not recover to login normally.

This is consistent with several possibilities: blocked session startup, failure of window manager initialization/first visible paint, frozen X server or GPU/DRM stack, VT or input handling issue, session-control issue, or another machine-specific failure. **It does not prove a kernel hard lock, nor does power-button shutdown prove that every userspace component is healthy.** Establish whether the system remains reachable by SSH or responds to other already-configured diagnostics; use VM snapshots or a separate test system for fault injection. Do not intentionally lock the reporter's primary workstation.

A correct diagnostic strategy must differentiate:

- Black screen with a responsive process/server.
- Black screen with an unresponsive session process while the OS is alive.
- Xorg/server, seat or GPU failure that prevents normal display/VT recovery.
- Actual system-level lockup beyond what a userspace watchdog can repair.

A working Wayland fix alone does not close this incident, and neither does an X11-only fix.

## 5. Evidence collection before code changes

Identify the actual source tree and installed package version; compare installed launch scripts against the checked-out revision. Read AGENTS.md, project documentation, startup/session definitions and .vendor references. Do not invent paths or names absent from the repository.

Prioritize the original logs (copy before reattempt if they rotate):

- `~/.cache/flamewm/wayland-session.log`
- `~/.cache/flamewm/wayland-session.log.1`
- `~/.cache/flamewm/wayland-session-last-failure.log`
- `~/.cache/flamewm/session-chain.log`
- X11-specific session logs, if present; discover actual files instead of assuming a name.
- Relevant display-manager, Xorg, kernel graphics and user-session logs; relevant crash metadata and stack backtrace when available.

Example read-only collection from a working desktop or TTY after failure (commands assume common Linux tools; skip absent tools, run as the affected user; use privileged access only if authorized):

```sh
cat /etc/os-release
uname -a
lscpu
lspci -nnk
loginctl list-sessions
loginctl seat-status seat0
systemctl status display-manager --no-pager
journalctl --list-boots
journalctl -b -p warning --no-pager
journalctl -b -k --no-pager
journalctl --user -b --no-pager
journalctl -b -1 -k --no-pager
journalctl -b -1 -u display-manager --no-pager
coredumpctl list --no-pager
ls -la "$HOME/.cache/flamewm"
dpkg-query -W '*flamewm*'
```

Select the actual boot/time window, real session ID and core dump PID/executable from results. On the affected host, if an authorized core dump exists, inspect its metadata/backtrace using the installed debugger and matching debug symbols. Do not upload core dumps or unrestricted logs publicly; they may contain private environment values and memory. Filter and redact credentials, private paths and unrelated data before sharing.

Also record GPU model and kernel module, userspace graphics stack, seat/VT ownership, monitor attachment, firmware, session type, exact executable and launch arguments, package dependencies, previous working state and changes since. Record relevant environment variables selectively: DISPLAY, WAYLAND_DISPLAY, XDG_RUNTIME_DIR, XDG_SESSION_TYPE, XDG_CURRENT_DESKTOP and backend-specific configuration. Avoid dumping the entire environment. Verify whether the same config/build is used on the working main machine.

### Targeted code investigation

Search for exact literals visible in evidence, then follow references through callers, install scripts, desktop entries, state transitions, event loops and error paths:

```sh
git status --short
git log -n 20 --oneline
rg -n --hidden -g '!.git' 'died_before_ready|no_frame_queued|FLAMEWM-WAYLAND-STARTUP|no usable X display|flamewm-winit|wayland-flame|flamewm-wayland-session|session-chain\.log|TigerVNC|tigervnc'
```

If `rg` is unavailable, use existing repository search tools. Restrict searches if .vendor contains large trees. Use evidence-led bisect across known-good/bad revisions where the failure has a reproducible test; do not run a destructive bisect or reset in a dirty worktree. Preserve prior user changes.

## 6. Required architecture

Implement the smallest reliable change compatible with the actual codebase. Reuse existing lifecycle/supervision abstractions where sound. Avoid a redundant new daemon or framework unless evidence establishes a need.

```text
Display manager launches selected FlameWM session
    |
    v
Validate inputs/backend/session resources -> start owned processes
    |
    v
Bounded startup: live process + expected usable display/socket + first frame
    | success                                    | failure/timeout/abort
    v                                            v
RUNNING                                     Preserve/report cause
    | normal logout / detected fatal failure      |
    +---------------------> bounded recovery <---+
                                 |
          Safe error UI if possible / log-only if not
          Enter / OK, EOF, timeout or signal
                                 |
                Bounded cleanup of owned resources
                                 |
                    Session leader exits
                                 |
                 Original login/display manager
```

### 6.1 Startup & readiness

- Validate backend selection once; reject conflicting options with helpful diagnostics; eliminate duplicated arguments from owned session launchers.
- Confirm backend chosen is backend initialized. If fallback is supported, explicitly log requested/actual backend, reason, and whether it is safe within the current session.
- Readiness is not an activation-environment sync, a stale socket path, a process spawn or a successful optional probe. Require backend-specific evidence: live correct process, reachable expected display/socket and first usable frame/presentation or equivalent verified readiness event.
- Separate core mandatory readiness from optional components (Xwayland, helpers, services or advisory probes). Required-failure status must be unambiguous and terminal; optional failure must be visible without needlessly ending an otherwise working session.
- Prefer monotonic bounded deadlines and cancellable waits. Replace indefinite waits or busy loops. Handle races: early child exits, notifications before listeners, stale sockets, reused process IDs, signal interruption and partial initialization.
- Verify whether the condition is hardware-specific (renderer, modesetting, output, seat, drivers, software renderer) or packaging-specific. Make explicit fallbacks only when supported and tested. Never silently retry forever or hide a crash by claiming readiness.

### 6.2 Error screen / user control

Suggested content, adapted to available UI and localization:

```text
FlameWM could not start.

Backend: Wayland (DRM)
Error: compositor stopped before presenting its first frame
Exit: 134 (ABRT)
Details: ~/.cache/flamewm/wayland-session-last-failure.log

Press ENTER / OK to log out and return to the login screen.
Returning to login automatically in 30 seconds.
```

The 30-second timeout is a **proposed default**, not a current behavior. Choose a documented, bounded and accessible timeout policy consistent with the repository. Show actual backend, stable error category and actionable diagnostic path; keep readable even on small legacy displays.

- Show dialog if a verified working display is available. Otherwise use a safe session-owned terminal/VT or equivalent mechanism that does not depend on the failed compositor or unavailable X display.
- For a terminal, bind Enter (including CR/LF handling as necessary), avoid non-interactive reads that never finish, and restore original terminal settings. For graphical UI, focus the OK button and make Enter equivalent.
- If no safe interactive UI/input channel is available, do not open a broken fallback display or wait forever. Write durable report and exit promptly or after bounded display time where safe.
- Session failure must not be masked by recovery failure. Repeated launches should not create an autologin/restart storm. Respect display-manager/session semantics; returning to login means ending the actual current FlameWM session, not killing/restarting the global login manager or launching one manually.
- Preserve error logs before cleanup; logout must work even if optional diagnostics, input or report-writing fail. No root prompt, network dependency, remote desktop server or external display should be required for the basic escape path.

### 6.3 Watchdog and cleanup

- Supervise from a process/thread/control path independent of the blocked renderer/event loop; if the renderer wedges, a watchdog sharing that same blocked loop cannot help.
- Bound startup, health checks, shutdown and any fallback attempt. Prevent retry loops and recursive safe-mode launches. Do not require a watchdog to repeatedly restart a crashing compositor.
- Track ownership (process handles/PIDs with identity validation/process groups or safe equivalents; use the actual architecture). End only resources created by the current session. Do not use global `pkill Xorg`, broad process-name kills, unrestricted process-group kills, display-manager restarts or power actions.
- Stop children gracefully first, escalate within bounded deadlines if unresponsive, reap them, close owned handles, release session-owned DRM/seat/VT/input resources through their correct APIs, restore terminal state, and let the original display manager/logind manage the session transition.
- Handle cleanup idempotently after partial startup, repeated failure notifications and shutdown signals. Ensure cleanup failure does not prevent session leader exit.
- Do not assume returning to login is guaranteed after kernel/GPU hard lock. Prove the recovery guarantee for controllable userspace failures; isolate the remaining driver/kernel problem with evidence and document safe host-level recovery separately.

## 7. Programmatic reproduction and regression suite

**Required before considering the task complete:** small deterministic programmatic tests that exercise real session-control paths without requiring the affected hardware or a live physical desktop. A manual-only run or superficial mock test is insufficient.

Use existing test conventions. If no suitable harness exists, add a minimal shell/Python/Rust test harness: launch the production launcher/supervisor in an isolated temporary environment, inject controlled children/backends, use PTY for real input where needed, enforce a test-side timeout, assert actual process exit and state. Do not modify global display manager, real seat, user's current session or real graphics state during automated tests. Use a fake manager/launcher boundary or controlled child process to capture whether the owned session leader returns control; do not claim that a mock proves SDDM/another actual manager will redisplay its UI.

| ID | Deterministic injected scenario | Required result |
|---|---|---|
| W01 | Compositor exits with SIGABRT or equivalent 134 status before any frame. | No ready state; correct report/exit category; bounded recovery. Where supported, test real signal delivery in addition to simulated exit code. |
| W02 | Expected socket missing or stale/unreachable. | Required readiness fails on deadline; no false success due to file existence. |
| W03 | Environment sync succeeds, but no live socket or first frame. | Startup remains not-ready and then fails; no contradictory success. |
| W04 | Optional Xwayland/helper/probe fails while native compositor is actually ready. | Core session stays usable; warning/report is accurate. |
| W05 | Duplicate/conflicting backend args, misleading backend label or fallback. | One effective validated backend; actual selected backend logged, contradictory options rejected or handled explicitly. |
| X01 | X server/session child starts but never becomes responsive or paints. | Watchdog times out; bounded report and cleanup. |
| X02 | X server/display missing or exits before WM ready. | Report failure; no GUI-dependent infinite safe mode. |
| X03 | Child/event loop blocks and ignores TERM. | Independent supervision progresses; owned stuck child escalated/reaped; no unrelated process affected. |
| R01 | Failed Wayland with no DISPLAY or usable X. | Recovery without X, error path preserved; automatic exit if UI impossible. |
| R02 | Error displayed in PTY; send Enter. | Actual session leader exits within bounded time; no extra newline or root requirement. |
| R03 | OK button / Enter in usable GUI, with isolated UI test where practical. | Single logout action, no double cleanup. |
| R04 | EOF, closed input, no tty, unavailable keyboard, prompt timeout or interrupted read. | No hang; automatic exit or validated bounded path. |
| R05 | Report path unwritable, helper failure, cleanup called twice, interrupted startup. | Best-effort diagnostic, idempotent cleanup, actual bounded exit. |
| R06 | Repeated failures/launches, user session and unrelated sibling sentinel. | No recursion, restart storm, owned orphans, resource leaks or collateral kills. |
| S01 | Healthy startup and normal logout. | True readiness, visible desktop contract, normal exit; no regression. |
| S02 | Slow but legitimate startup within configured deadline. | Success without arbitrary short timeouts causing false failures. |

Each test must check semantic assertions, exit codes/signals, elapsed monotonic time with reasonable scheduler tolerance and durable logs if applicable. Assert no false `ready` and no orphaned owned children. Avoid brittle sleep-only timing or tests that merely check printed strings. Use safe process isolation. Run failure injection against the existing code when feasible to demonstrate regression, then fixed code; preserve a red/green result or explain why the old version cannot be exercised. Never weaken tests just to reach green.

### Integration layers

1. **Fast automated:** harness above, unit tests of lifecycle/parser/state transitions and existing repository test suite.
2. **Isolated real backend:** genuine X11 server/nested session and real Wayland nested/headless paths where project supports them; verify startup, first usable output, client launch and logout. A nested backend alone is not proof of direct DRM or target X11.
3. **VM / display-manager test:** installed packaged session on Kubuntu 26.04 (or exact available supported environment), actual login-manager selection and return, failure injection via controlled configuration, isolated direct DRM/virtual GPU if possible. Snapshot test machine; record unavailable coverage.
4. **Affected hardware confirmation:** reproduce and retest with same binary/package and exact environment, then compare with working main computer. This may require reporter access; do not claim completion on physical machine until verified.

No new graphical heavyweight test dependency is justified if a small existing harness or optional isolated integration tool suffices.

## 8. Hardware acceptance checklist

On a test machine with safe recovery available and after preserving old logs:

- [ ] Install the candidate using repository-supported installation method; record commit, package version/checksum, OS, graphics driver and session manager.
- [ ] Select FlameWM Wayland from original login screen; verify actual usable output, input, launch a supported native app, and normal logout.
- [ ] Select FlameWM X11; verify actual readable desktop, input, launch an app, and normal logout.
- [ ] Switch away/back to a VT if the environment supports it; confirm no unexpected loss of control.
- [ ] Exercise a controlled safe startup failure (not deliberate GPU/kernel lock); confirm readable error, exact diagnostic path and Enter/OK return to original login.
- [ ] Repeat with unattended failure/no input; bounded automatic exit, no forced power cycle or reboot.
- [ ] Confirm no leftover session-owned processes, stale sockets or unexpected sessions after both success and failure; verify other users/sessions unaffected.
- [ ] Repeat cold and warm startup multiple times and test at least one restart of the candidate session following a failure.
- [ ] Verify supported features and packaging on the working main machine so the fix does not trade one host's success for another host's failure.

Where possible capture low-resource metrics and startup timings before/after under equivalent configurations; do not turn timings into unjustified hard requirements or manufacture benchmark claims. A real target hardware failure remains open if the host has not been tested.

## 9. Dependency audit and .vendor reference usage

The reporter noticed TigerVNC in dependencies and wants the smallest dependency footprint **without losing features**. Its purpose and whether it is required are not yet established.

- Inventory explicit build, runtime, test, optional and package dependencies; trace each from manifest/package script to actual consumers, dynamic loading, helper executable, feature flags or documentation. Respect distribution and architecture variants.
- Specifically trace TigerVNC / tigervnc across package manifests, installed sessions, remote desktop, testing, fallback display, and optional tooling. Distinguish a runtime requirement from a development/test tool or transitive package.
- If optional, make it optional via the project's established packaging convention; if unused, remove only after source and package verification. If required for an existing feature, retain or replace it only with a proven equivalent. Avoid introducing a VNC or X server as a mandatory workaround for failure UI.
- Inspect .vendor for reference implementations of Linux desktop/session startup, applications, dependency handling, supervision, graphics initialization, and recovery; verify licenses and applicability before adapting ideas. Do not copy entire projects or increase vendored scope without necessity.
- Verify clean install, dependency resolution, startup/logout, supported features and tests with any removed optional component absent, and where relevant with it installed. Publish dependency deltas, including why each change is safe.

## 10. Agent execution ownership and deliverables

Use Claude Code's native agents to parallelize actual investigation, not just generate theories. Plan bounded independent workstreams with a lead integrating evidence and code:

1. Wayland: abort, requested vs actual backend, readiness, first frame, sockets and renderer.
2. X11: black-screen root cause, display-server startup, seat/VT/input and independent supervision.
3. Session/recovery: failure UI, Enter/OK + automatic exit, safe cleanup, manager integration.
4. Test/packaging: deterministic regressions, installed paths, .vendor references, dependency inventory/TigerVNC and compatibility.

The lead must review worktrees/diffs, coordinate shared files, avoid duplicate implementations, integrate incrementally and independently verify claims. Autonomously investigate and fix adjacent proven reliability defects encountered in startup, recovery, applications initialization or dependency handling when within scope. Do more than mechanically follow this checklist, but avoid speculative broad rewrites, new unrelated features, unreviewed vendoring and regressions. No premature completion because one agent or one backend works.

Deliver:

- Cause/evidence for each confirmed defect, including separate X11/Wayland diagnosis and before/after reproduction.
- Implementation diff/commits, affected entrypoints and callers, scripts, configs, packaging, documentation and tests.
- Exact test commands, true results, failing-before/passing-after evidence and environment details.
- Dependency before/after list and reasons; demonstrate no feature loss.
- A clear remaining-coverage/target-hardware list, if blocked, with copyable retest instructions and no invented proof.

**Definition of done:** both sessions are reliable within tested supported environments, foreseeable userspace startup and recovery failures terminate predictably, error reporting remains useful, Enter/OK and automatic logout work, tests are repeatable and pass, dependencies are justified, and actual target hardware is verified or explicitly listed as an unresolved acceptance blocker.

