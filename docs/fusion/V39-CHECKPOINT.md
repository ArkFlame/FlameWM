# FlameWM V39 checkpoint (antiX blockers)

Status: **goal not met.** Nothing in this file is a pass unless a line says so with a command and exit code.
Version: `Cargo.toml` stays at `0.2.50`. Nothing is committed or pushed.

## Verified (command and result recorded)

| Item | Evidence |
|---|---|
| x64 release build with lane A/B/E edits | `build-x64.sh`, jammy container, `Finished release profile in 12m 28s`, `BUILD_DONE`, 0 errors, 2 dead-code warnings in `flamewm-wm-wayland` (`Card`, `choose_render_gpu`). Binaries: `flamewm-wayland` 22:59, `flamewm-lock` 23:05. |
| Guest deploy of new binaries | x64 guest `labx64`, user `demo`. `/home/demo/fw-v39/` sha256 matches host build: `flamewm-lock` `982133c5…`, `flamewm-wayland` `2d4ed47d…`. |
| Guest `flamewm-lock --help` | Printed D-Bus warnings then `Aborted`. Not investigated; no session bus in this probe. |
| Lock invariant C1: no unlock on process exit | `session_lock.rs:322-323` is the Smithay `SessionLockHandler::unlock` callback only. `prune_dead_locks` (`session_lock.rs:849`) does not clear `session_locked`. **PASS in source.** |
| Lock invariant C2: no other shortcuts while locked | `keyboard.rs:520` gates with `shortcuts_active`; unit test `session_lock.rs:1109`. **PASS in source.** |
| Lock invariant C3: `lock:true` only when launchable | `ports.rs:311` uses `lock_launch_command().is_some()`; `program_is_launchable` (`session_lock.rs:696`) checks a regular executable file. **PASS in source.** |
| Lock invariant C4: unlock round trip | `flamewm-lock/src/wayland.rs:868` roundtrip after unlock; `:1097` `unlock_and_destroy`. **PASS in source; not run on guest.** |
| Lock invariant C5: panic on dead-locker path | `drm/init.rs:516,1208,1226,1433` `unwrap()` on `checked_sub`. **UNPROVEN.** |
| Guard port (native, `tools/architecture-guard/`) | Rules `x11rb-dependency`, `x11rb-symbol`, `renderer-dependency`, `raw-ffi-boundary`. `rustc --edition 2021 -O` compiled. Repo run: `OK` for all four, exit 0. Negative fixtures: unexcepted `x11rb` manifest exit 1; exception for a different path not suppressed (exit 1); `renderer-dependency` and `x11rb-symbol` hits exit 1; `extern "C"` and `dlsym(` hits exit 1, `myclibc::` not flagged. |

## Guest lock tests (x64, new build, run by parent)

Compositor restarted from `/home/demo/fw-v39` (`/proc/<pid>/exe` confirmed). Log: `/home/demo/fw-v39.log`. Screenshots (host, scratchpad): `lock2.png` (after wrong password), `lock3.png` (after kill and relaunch).

| Check | Evidence | Result |
|---|---|---|
| Super+L shows lock | log `flamewm-lock: presented lock surface 1280x800`, `session locked`; first compositor frame `FLAMEWM-WAYLAND-STARTUP stage=presented status=ok` | PASS |
| Lock surface renders opaque | `lock2.png`: clock, `demo`, password field, power options over wallpaper; no desktop visible | PASS |
| Wrong password rejected, stays locked | log `flamewm-lock: authentication denied`; `lock2.png` still locked | PASS |
| Kill locker, relaunch, stays covered | log `lock client exited while locked detail=relaunch attempt=2`, new pid 32002 presented; `lock3.png` lock surface again | PASS |
| Relaunch limit | log `attempt=2`, `attempt=3`; five further kills produced no attempt 4 in the window | LIKELY, not confirmed: no give-up diagnostic line was logged |
| Correct password unlocks, unlock round trip | not run | **BLOCKED on test-account password** |

Caveat: the first screenshot (`lock1.png`) was fully black, taken before the lock surface painted. Not a defect found, but not explained either.

## Not verified

- Correct-password unlock: needs the `demo` account password from the user, through a protected channel. Not requested in chat and not recorded here.
- Guard port coverage: 5 of roughly 30 rules. Not ported: `renderer-symbol`, `unsafe-fn-safety-contract`, broad warning suppression, J6/J7/J10–J18 capability guards, exception expiry, LOC budgets.
- i686 VT resume (lane C): the worker diagnosis (`seatd.rs:121`, `Enable` never reaching `ActivateSession`) and a candidate change in `logind/seatd.rs` (`settle`) are **UNVERIFIED**. No guest trace, no VT cycles.
- Matched IceWM vs FlameWM benchmark (lane D): **not started.** The guest command-channel delay (`scripts/vm-run`) is not diagnosed.
- Clippy with and without DRM, workspace tests, doc tests: **not run in the final form.**
- Pre-push hook still runs `python3 -I tools/architecture_guard.py`. The native guard is not wired in.

## Worker runs (OpenCode, open-design/deepseek-v4.1-flash)

| Lane | Run ID | Result |
|---|---|---|
| A lock recovery | `mxtratot-5c084b` | Done. Reported static PASS. Compile was done by the parent. |
| B lock capability / unlock | `mxtravwo-196236` | Done. Reported UNVERIFIED (no build). |
| C i686 resume | `mxtrayhq-c8f52f` | Done. UNVERIFIED diagnosis; `seatd.rs` edit. |
| E flaky tests | `mxtrb0kj-250bd6` | Done. Root causes PROVEN (`realtime.rs`, `pty.rs`). Edits applied; not yet tested. |
| F4 guard file write | `mxtrulxj-2f051b` | Done. Files written; needed a fix. |
| F5 exception matching | `mxtrxqdb-6c896d` | Done. Verified by build and fixtures above. |
| G2 / G3 guard port | `mxtrccj6-f22b85`, `mxtrjrh4-b4e731` | Failed / rejected. G2 wrote no files. G3 reported PASS but files were absent; rejected. |
| G4 guard batch 2 | `mxts4p5w-b65c8a` | Done. Verified by build and fixtures above. |
| Lock review (x2) | `mxtrumbt-02896d`, `mxts4oii-f210bc` | Not usable. First finished with unreadable output; second stuck, aborted. Replaced by parent checks C1–C5. |
| G5 guard batch 3, D0 channel diagnosis | — | Launch failed: `No model passed the availability probe: open-design/deepseek-v4.1-flash (probe timeout)`, two attempts each. Not launched. |

Live fleet at the time of writing: **0 running workers.** The x64 build is finished, not a worker.

## Blocker

OpenDesign/DeepSeek route `open-design/deepseek-v4.1-flash` is timing out at the availability probe. The commandcode route `commandcode/deepseek/deepseek-v4.1-flash` failed the same probe earlier. No model substitution has been made. Workers for G5 and D0 are blocked until the route answers.

## Next actions

1. Guest: restart the compositor from `/home/demo/fw-v39` in a dbus session, then run wrong password, correct password, kill and relaunch. Record screenshots and exit codes here.
2. Retry the OpenDesign launch for guard batch 3 and the D0 channel diagnosis.
3. i686: add a monotonic-timestamp trace across seatd pause, resume, DRM activate and first frame; run VT cycles on the 32-bit guest.
4. Run pinned-nightly Clippy (default and DRM), workspace tests with `--no-fail-fast`, doc tests, release and DRM builds, two Cargo jobs.
5. Only after the above: commit owned changes and push through hooks.

## No-build code-improvement fleet (source review only; nothing compiled, tested or pushed)

Commits (all unverified by execution): baa970b95, 085a96e92, 3840d3575, a5a80a20e, f5d3898a0, 2e241cc6d, 33f5c9fa9, 29d78ca7a, e5e376f06, 251065eea, c6abc7c2c, f7f8c8b61, 623d7a6ed, b11e78e73, e8dfbce68, 973d0e430, 9b7820c5c, 3dbfcb78a.

Fleet stopped: the OpenDesign DeepSeek V4.1 Flash provider returned 402 insufficient_balance (workspace needs its first wallet recharge) and the Savant probe fails; native Agent workers are barred by the quota rule. Relaunch after a recharge.

Remaining work: profiler span overhead; wm-wayland render submission path; desktop-core allocation scan; desktop widgets panels.rs ids; input pointer calloop timer, pressed_keys clone, touch scene walk; render-x11 gpu.rs and paint_region region_ops. Unit-test the NetworkManager parse_property_dict ActiveConnections branch.

Still uncommitted and unreviewed from earlier lanes: realtime.rs, flamewm-lock/wayland.rs, terminal pty.rs, control/ports.rs, drm/init.rs, input/shortcuts.rs, session_lock.rs, control-core lib.rs, V38-CHECKPOINT.md.
