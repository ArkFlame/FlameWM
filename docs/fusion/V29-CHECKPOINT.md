# FlameWM V0.0.29 checkpoint

## Identity
- Repo `/run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender`, branch `main`.
- Release baseline `0.2.48` (`bac1497a3`), preserved for rollback.
- V29 start HEAD `405e7c973`, upstream at start `d80db3072`.
- Toolchain actually available: cargo/rustc 1.97.1 (source tarball); `rustup`/`rust-toolchain` nightly is not enforced.
- Delegation for every subagent: `commandcode/deepseek/deepseek-v4.1-flash` (provider CommandCode, "DeepSeek V4.1 Flash"). No other provider or fallback was used.

## Gate A - freeze and recovery
- 10 uncommitted V28 worker edits recovered and preserved (explorer icon-theme generation, audio optimistic drag, launch-target coalescing). Archive: `.agents/runtime/v29/recovery/workers.diff`.
- Both recorded one-writer collisions reconciled by read-only review: both mechanisms present, no lost hunk, no static formatting debt.
- 419 dirty entries at start preserved: 10 code edits, 70 updated and 334 new v21-unit ledgers. All committed, never reset or cleaned.

## Gate B - compiler and fixtures (PASS)
- `cargo check --locked --offline --workspace --all-targets` -> `INNER_EXIT:0` on run 37
  (`.agents/runtime/v29/gate-b/check-all-targets-37.log`), `CARGO_BUILD_JOBS=2`.
- `cargo fmt --all -- --check` -> exit 0.
- Deferred fixture debt (12 items / 30 sites from `202fe8677`) repaired.
- Fixed real integration drift across api, reactor, render-core/render-x11, ui-x11/ui-document, session-core, control-wire, integrations-core/linux, applications, archiver(-app), desktop, finder, lock, remote-fs, screenshot, settings, shell(-core), task-manager, wm-x11, wm-wayland.
- Commits: `7ff9b8390` (code/UI, 101 files), `2f789d1f9` (V28 ledgers, 404 files); normal push `d80db3072..2f789d1f9`, `PUSH_EXIT:0`, hooks ran, no bypass.

## Gate C - tests (PASS)
- `cargo test --workspace --all-targets --all-features` (`RUST_TEST_THREADS=2`):
  **10,148 passed, 0 failed, 44 ignored, `INNER_EXIT:0`** (`.agents/runtime/v29/gate-b/test-all-features-16.log`).
  This includes the cfg-gated DRM/multi-GPU tests compiled and run by `--all-features`.
- Committed as `715a396bd` and pushed normally (`2f789d1f9..715a396bd`, `PUSH_EXIT:0`).
- Repairs were product fixes where the code was wrong and expectation/golden updates only where a documented contract made the old value obsolete (each with a one-line rationale). No test was deleted, ignored or weakened.
- Known environment caveat: a leftover foreign `Xvfb :115` from another test process caused a false clipboard failure; it was removed, and the clipboard crate then passed.
- `tools/verify_rwr_promotion.py` accepted-baseline pins were re-accepted for six renderer/tooling owners after reviewing `a81410ba3..HEAD` and recording the exact commits (guard exits 0).
- `scripts/check` passes end to end (`INNER_EXIT:0`, run 7): all guard suites, locked workspace check, all-feature tests, release build and the compiled-shell RWR inspection. The font-binary scan now prunes ignored `.agents` evidence and allowlists the one intentional licensed fallback font.
- Isolated runtime checks executed (no host-session mutation, private Xvfb + isolated HOME/XDG + `dbus-run-session`):
  - `scripts/flamewm-nested-smoke` with `env -u WAYLAND_DISPLAY DISPLAY=:142`: PASS, nested compositor survived the 10 s bound.
  - `scripts/break/lib.sh` sandbox with the release binaries: `_NET_SUPPORTING_WM_CHECK` set (WM_READY:yes), 16 root windows, one bottom panel with correct strut geometry (`1280x44` at `y=756`, `panels=1 bad=0`), `flamewm`, `flamewm-shell`, `flamewm-desktop` running, zero panic/"failed to" lines in the session log, clean teardown and no leftover Xvfb.
  - Release `flamewm-wayland --capabilities` reports `drm_compiled=true`, matching what the package requires.
- Still not executed: physical Coradir/Bay Trail runs, real KMS/DRM at a VT, BlueZ/audio hardware, suspend/resume, and every measured performance comparison. Protocol: `docs/fusion/V29-HARDWARE-ACCEPTANCE.md`.

## UI compiler subset decisions (deliberate debt, revisit after hardware acceptance)
- Unsupported CSS properties were replaced by supported equivalents or removed where they were no-ops: `margin-top:auto`, `border-top`, `letter-spacing`, `text-transform`, `font-variant-numeric`, `text-align`, `flex-shrink:0` (-> `min-width`/`min-height`), `flex:1 1 0` (-> `flex-grow:1`).
- Focus rings that used `outline` became borders or rely on already-projected focus-ring elements.

## Gate D - private candidate package (BUILT, hardware-unverified)
- Version bump `0.2.48 -> 0.2.49` (`ac22b161b`): `Cargo.toml`, regenerated `Cargo.lock` (62 workspace members), CHANGELOG entry. No tag, no publication.
- Builder fix `46aef8c37`: `packaging/debian/builder.Dockerfile` pinned Rust 1.88 while `Cargo.toml` declares `rust-version = "1.89"`; the pinned image now installs 1.89.
- `scripts/build-deb` gained an opt-in `FLAMEWM_DEB_DOCKER_NETWORK` (applied to `build` and the inner run) because this host's Docker bridge has no DNS; the default is unchanged. Built with `FLAMEWM_DEB_DOCKER_NETWORK=host CARGO_BUILD_JOBS=2`.
- Artifact: `.target/dist/flamewm_0.2.49_amd64.deb` (24.6 MiB), `INNER_EXIT:0`, script reported "checksums=verified, X11 session=present, terminal=present".
- **Final artifact rebuilt after the RustSec dependency bumps** (`serde_json 1.0.157`,
  `zstd 0.14.3`, `rustix 1.1.6`, commit `4322009ac`), so the shipped lockfile is the
  audited one. The earlier build (`42440850…73ec`) is superseded and must not be used.
- **Final artifact rebuilt again after the Open With fix** (`b6a2a1ab9`: the six
  `openwith-sub-N` text children and the regenerated explorer-only layout golden), from a clean
  tree at that commit. The audit-era build (`39e43fc4…40fc`) is superseded.
- Rebuilt once more from `eda310db7` (test-only grid client, harness fixes, Start-hover proof) so the
  source tarball matches the delivered tree; the installed binaries are byte-identical to the
  `b6a2a1ab9` build (verified per binary), only packaging metadata changed.
- **Rebuilt after the profiler epoch stamp** (`b79338a6c`: each profiler window summary now carries
  `epoch_ms=<window end>`, and `matched-latency` selects present evidence by overlap instead of by
  sample count). The `b46ee5c3…286e` and `98061e38…1907` debs and their tarballs are superseded and
  must not be used.
- SHA256 (final): deb `9788a1b63319123ef8d071e42e36840b8c83dbcd9f63c3ea14b3723e57a06c76`, source tar
  `8958d28e396516fd0246040efd66d440293809aad98ac05ea0fcad6458b21355`, linux tar
  `71ffddc9f54a5aa0cf1ae709a789321a9e71091656ccb5003ad3a9cdacb250e7`; all three listed in
  `SHA256SUMS` and verified with `sha256sum -c` (`OK` for each).
- Re-verified on this artifact: `Version: 0.2.49`, `Architecture: amd64`, `Section: x11`,
  `Installed-Size: 186144`, `Depends: libc6 (>= 2.35), …`; `GLIBC_2.35` is the maximum symbol
  requirement of `flamewm-wayland`, `flamewm-desktop` and `flamewm` (the jammy baseline);
  12,418 package entries; 22 `/usr/bin/flamewm*` at mode 0755; `/usr/share/xsessions/flamewm.desktop`
  and `/usr/share/wayland-sessions/flamewm-wayland.desktop` present; 0 setuid, 0 setgid and 0
  world-writable files (checked with `find -perm -4000/-2000/-0002` after extraction, because a naive
  mode-string regex over-counts).
- Per-binary ABI detail from the earlier verification (not re-measured here): `GLIBC_2.34` for the
  session and `render-x11` binaries; the three binaries above were re-measured at 2.35.
- Build-flow note: the Docker bridge on this host has no DNS (`nameserver 1.1.1.1`, `NXDOMAIN`
  inside the container), so the rebuild requires the supported opt-in
  `FLAMEWM_DEB_DOCKER_NETWORK=host`. Without it the container cannot sync the pinned `nightly`
  toolchain and `scripts/build-deb` fails closed with `FLAMEWM-CONVERT-CARGO: BLOCKED` at line 167.
- Rollback preserved: `.target/dist/flamewm_0.2.48_amd64.deb` unchanged, SHA256 `5a2e2436fafa7b59c8bcc2390850658572b175464080e92f6e5373ae3bf23e08` (plus its source/linux tarballs).

### Final-SHA gate evidence
- `scripts/lint` at HEAD (version 0.2.49): **10,149 passed, 0 failed, 44 ignored**, `INNER_EXIT:0`
  (`.agents/runtime/v29/gate-c/lint-final.log`), covering the architecture guard, `cargo fmt --check`,
  `cargo check --workspace --all-targets`, `cargo clippy --all-targets --all-features -D warnings` and
  `cargo test --workspace --all-features --all-targets`.
- **Re-run on the final source after the present probe** (`cfb19b606`, commit `bc9a2c94c`):
  `scripts/lint` again reported **10,149 passed, 0 failed, 44 ignored**, `INNER_EXIT:0`
  (`.agents/runtime/v29/gate-c/lint-present-probe.log`), same five stages.
- **Re-run again after the profiler epoch stamp** (`b79338a6c`): **10,150 passed, 0 failed,
  44 ignored**, `INNER_EXIT:0` (`.agents/runtime/v29/gate-c/lint-epoch.log`) — the extra pass is the
  new `now_epoch_ms` regression test. `Cargo.lock` still unchanged since the RustSec gate, so
  `cargo-audit` was not re-run.
- `scripts/check` at 0.2.48 source: `INNER_EXIT:0` (`.agents/runtime/v29/gate-c/check-script-8.log`).
- `scripts/build-deb` at clean commit `2973c3501` (HEAD `09ff7f7c` adds only this ledger): `INNER_EXIT:0`.

## Gate C2 - isolated P0 fixtures executed (software-side evidence)
Run on the final SHA from release binaries in `/home/linsaftw/.cache/cargo-target/release`,
with private Xvfb displays and isolated HOME/XDG; the host session is never touched.

| Fixture | Result | Evidence |
|---|---|---|
| `scripts/break/lock-x11.sh` | **PASS** (`INNER_EXIT:0`) | full-screen lock cover; `Super+Space` while locked changed `0.00%` of pixels (launcher blocked); lock respawned 763 ms after SIGKILL with the cover restored; a post-input unsolicited activation was refused with `_NET_WM_STATE_DEMANDS_ATTENTION`; links: `.agents/runtime/v29/p0/lock-x11.log`, `p0/break-run/results.tsv` |
| `scripts/break/explorer_keys_proof.py` | **PASS** (14/14, `EXIT:0`) | arrows, type-ahead, Enter/Backspace navigation, F2 rename on disk, Delete confirm, Escape cancel, Tab focus ring and wrap, Return on Cancel keeps the file, Return on the primary trashes it (`.trashinfo` written) |
| `scripts/flamewm-nested-smoke` | **PASS** | nested compositor survived its 10 s bound under a private Xvfb |
| `scripts/break/shell_sweep_proof.py` | **PASS** (30/30, `INNER_EXIT:0`) | four managed fake windows; Alt+Tab one step, Right/Left equivalence, Shift+Tab back, Escape keeps focus; task menu `Down`=Pin / `Down,Down`=Close / `Up` wraps to Close / Escape fires nothing; taskbar background menu `Down,Down` fires Task Manager and closes; desktop shows `Note.txt` and F2+Return renames it on disk; lock window appears, password Return sends once, empty password sends nothing, second grab is `AlreadyGrabbed` |
| `scripts/break/openwith_proof.py` | **PASS** (`EXIT:0`, all checks) | Enter on a file with no default handler opens the chooser through the real XDG path; **Open** launches exactly once and writes no association; **Always open** launches exactly once and persists `text/plain=testopener.desktop;` in `flamewm-mimeapps.list`; a later Enter uses that default without the chooser. The fixture found a real bug (the chooser aborted projection with `node 'openwith-sub-1' has no text child`), fixed by giving the six subtitle spans a zero-width text child. |
| `scripts/break/media_card_proof.py` | **PASS** (6/6, `INNER_EXIT:0`) | tray media card opens; Tab walks transport stops; `Tab,Tab,Enter` dispatches `PlayPause` exactly once; `Shift+Tab,Space` dispatches `Previous` exactly once; Escape closes it and no transport call follows (fake MPRIS player log) |
| `scripts/break/clipboard_persist.sh` | **PASS** (`PERSIST_EXIT:0`) | a Wayland clipboard text survives its owner's exit on the nested compositor; an oversize selection (>1 MiB) is dropped and not kept |
| `scripts/break/clipboard_history_proof.sh` | **PASS** (`HISTORY_EXIT:0`) | three history entries listed newest-first, selection works, clear empties it, and the compositor log never contains the clipboard texts |
| `scripts/perf/startup.sh` (task-manager) | **PASS** (2/2 runs, 0 failed) | task-manager maps and paints its window in isolation (mapped/painted medians 173/182 ms); PID+start-time selection and kill safety remain covered by the unit suite |
| `scoped-scenarios --scenario window-move` (content drag, 120 steps) | **PASS with qualifying phase samples** | `INNER_EXIT:0`, `Selected tick: tick=12`, `sample_window=1.021s`, `SCRIPT_DRAG steps=120 ... frames=3`. With `windowsCustom=true` + `showContentWhileDragging=true` seeded at `$FLAMEWM_CONFIG_DIR/settings.toml` the move changes the window rect, so probes fire: the drag second recorded `input_dispatch count=68` and `dispatch_scene count=55` (both ≥30). Remaining blocker for a p99: `matched-latency`'s metrics parser takes the **last** PHASE_LATENCY block, not the tick overlapping the drag (the last tick held 6/4), so it needs tick-aware selection before the scenario passthrough is meaningful. |
| `scoped-scenarios --scenario window-move` (outline drag) | **drag ran, phases absent** | The branch now launches the managed terminal (calibration: `880x540+60+91`) and drags its titlebar at `500,76 -> 700,76` with 60 steps. Compositor log: `SCRIPT_DRAG steps=60 planned_ms=1000 elapsed_ms=981 frames=11`, run `INNER_EXIT:0` with a selected tick. Two findings: (a) the compositor presented **11 frames in ~1 s during the drag**, not 60, worth investigating as a nested-pacing signal; (b) `input_dispatch`/`dispatch_scene` remain **0 samples** because the scripted drag path bypasses `on_motion_resolved` where the phase probes are armed (`input/pointer.rs:456-462`), so this scenario cannot feed the phase metric without instrumenting the scripted input path. |
| `scoped-scenarios --scenario window-move` (earlier) | **diagnostic** | Run to test the reviewer's alternative: profiler ticks land inside the harness window (1035, 969, 1022, 1032, 990, 968 ms), so the tick gate is satisfiable on this host for a scene-changing workload. But without `DRAG_FROM`/`DRAG_TO` over a mapped titlebar the scenario performs no drag and the compositor records only `scene_flip count=1`, far below the 30 samples per phase the harness requires; `PRESENT_INTERVAL` is absent for the nested-winit path. Grading this needs titlebar coordinates plus a scenario passthrough in matched-latency. |
| `matched-latency --scenario window-move` | **PASS, n=4 pairs: no regression detected** (`wm-abba7`) | Baseline built from `bac1497a3` (`flamewm` + `flamewm-wayland` + `flamewm-terminal`) against the 0.2.49 release set, undisturbed host: `pairs=4 dropped=1`, `phase_sum_p99` mean **-1.29 ms** with 95% CI -7.71 .. +5.13 ms and sign 2/2. Full breakdown in the matched phase latency section below. `present_p99` stays NA (nested winit emits no `PRESENT_INTERVAL`). The earlier engine work that made this possible: scenario passthrough plus marquee-only gate scoping (`38d0cbf5e`), best-phase-block selection (`378c38916`), the desktop-sha gate limited to marquee (`ce2b5edd9`) and the nearest-tick `NO_TICK` fallback (`4a6493d4b`). |
| `scripts/perf/matched-latency` (marquee attempt 4, still NO-DATA) | **NO-DATA** | Used the `--presentation-only` mode (present_p99 as PRIMARY, since the desktop client paints the marquee so compositor scene probes legitimately record nothing). All 3 pairs were still rejected by host-timing gates: `bracket-not-contained` and `tick-spacing`. Measured evidence: consecutive profiler ticks in a rejected run were 1310, 732, 1321 ms with load average 5.3 on 12 CPUs, i.e. the 1 s sampling window cannot be trusted on a loaded desktop. Its real blocker turned out to be a missing present probe, see the marquee subsection below. |
| Desktop marquee latency (probe added, bracket fixed, still NO-DATA) | **NO-DATA** (no metric on this path) | `record_present()` added to the app render path (`cfb19b606`) and mirrored into the baseline arm. The repeated `bracket-not-contained` rejections were a host clock bug (`date` drifts backward up to ~870 ms, fixed by `EPOCHREALTIME`, `9524cd682`); containment is now `sample_bracket=ok` with `SCRIPT_MARQUEE ... bracket=ok`. The desktop paints only the press and release frames in the marquee second (window 11: `render.present count=2`, no icon spans), the band is compositor work, and the nested winit presenter emits no present intervals, so no marquee frame rate exists on this path. The `present_count=5` rejections were the desktop's startup window picked by a max-samples rule, now being replaced by epoch-overlap selection. |
| `scripts/perf/matched-latency` (historical attempts 1-3, superseded) | **NO-DATA** | Attempt 1/2: `dirty-tree` (user untracked files cannot be removed) then `tick-spacing` in a clean detached worktree. Attempt 3 (clean worktree at `c02503101`, pairs=2): `phase-counts-zero` + `bracket-not-contained` — the release binary's profiler emits `input_dispatch`/`scene_flip` spans but the harness's `dispatch_scene` phase counter stayed zero in an arm, and the injected drag fell outside the sampled second. The run did capture composition shares (`wmwayland.dispatch.render 2.1%`, `dispatch.input 0.1%`). Superseded by the n=4 result above. |
| `scripts/fullscreen-frames` | **PASS** (`--mode fullscreen --size 640x480 --screen 1280x720 --aspect stretch`, `INNER_EXIT:0`) | Missing client supplied as a test-only example (`crates/flamewm-x11-canary/examples/fullscreen_grid.rs`: marker window, `--mode`, `--size`, `_NET_WM_PID`, EWMH fullscreen). Checks: corner markers on frames 01 and 04, no letterbox bars, work-area coverage 0.9609, Alt+Tab switcher indicator (AE 25122) and non-uniform title box, other window visible, return to game. Two harness defects fixed en route: frame 02 raced the switcher map (0.8 s settle) and geometry now uses `_NET_WORKAREA` because the X11 WM deliberately re-homes fullscreen into the work area so a bottom taskbar stays visible (`--mode or` is informational: an override-redirect 640x480 window cannot fit that model). |
| Start-menu hover (`scripts/break/start_hover_proof.py`) | **PASS** (`EXIT:0`) | Super+Space opens Start; one hovered row changes `584x40`; the second row also `584x40`; leaving the first row restores it exactly (`changed_px=0 of 23360`); re-hovering reproduces the same rectangle `(348,205,932,245)` and pixels (`changed_px=0`). Single hover owner proven; the earlier "two rows lit" reading was the fixture parking the pointer inside the menu before the baseline shot. |
| `scripts/fullscreen-frames` (original block, superseded) | **UNBLOCKED, then run** | Originally needed a `fullscreen-grid` client (`FULLSCREEN_GRID_BIN`, default `.target/release/fullscreen-grid`) that did not exist in the tree; it was added as a test-only canary example and the sequence now passes (row above). |
| `cargo-audit` (RustSec) | **PASS after fixes** | `cargo-audit audit --file Cargo.lock` now exits 0 with **0 vulnerabilities**. Four real advisories found and fixed by pin bumps: `serde_json 1.0.154 -> 1.0.157` (RUSTSEC-2026-0649/0650/0659) and `zstd 0.14.2 -> 0.14.3` (RUSTSEC-2026-0391); `rustix 1.1.4 -> 1.1.6` (RUSTSEC-2026-0486, unsound xattr). Remaining 8 warnings are accepted with reasons: `cgmath` unmaintained + unsound, `chrono` and `ttf-parser` unmaintained (all "no fixed upgrade"), and `pin-project-lite`/`serde`/`serde_core`/`serde_derive` locked at yanked-but-functional versions. Logs: `.agents/runtime/v29/security/cargo-audit*.log`. |
| Taskbar/tray hover: same-target no work, partial repaint, no ghosts (named tests) | **PASS** (22 hover tests, `cargo test --all-features -p flamewm-wm-wayland --all-targets hover`) | `one_second_of_motion_rebuilds_the_scene_only_on_hover_transitions` walks 1000 motion events across a titlebar button and asserts exactly **3 scene rebuilds** (cache build plus enter and leave) and **997 cursor-only** moves, i.e. staying on the same target does no scene work. `hover_repaint_touches_only_the_button_rect` bounds the repaint to the button rect and `moving_hover_between_buttons_damages_one_span_covering_both` keeps one covering span, so a hover change neither redraws the whole titlebar nor leaves a stale lit button behind. These live behind the phase-probe feature, which is why the filter only finds them with `--all-features`. |
| Icon theme generation bump | **PASS** (`cargo test -p flamewm-integrations-linux --test j7_icon_guards`, 2/2) | `theme_generation_bump_invalidates_cache_without_filename_treatment` proves a theme switch bumps the resolver generation and invalidates cached rasters without treating the name as a filename. |
| Audio final acknowledgement | **PASS** (`cargo test -p flamewm-audio-helper`, 15/15) | `accepted_write_publishes_the_new_device_level_once`, `accepted_key_write_then_ack_publishes_the_device_level` and `rejected_write_publishes_the_true_snapshot` prove the shell receives a final ack carrying the real level after both a successful and a rejected write, so the optimistic slider never stays pending. |

Harness correction made while running these: a **relative** sandbox `OUT_DIR`/`BREAK_RUN`
produces a relative sandbox `HOME`, which the product correctly rejects ("HOME is not
set" / "not an absolute path"), and that surfaced as a false trash/desktop failure.
`scripts/break/lib.sh`, `explorer_keys_proof.py` and `shell_sweep_proof.py` now reject a
relative sandbox path with a usage error, and the task-menu keyboard checks follow the
documented row policy (Pin above Close, Close last) instead of the older order.

Audio final-dispatch is now covered by `media_card_proof` (exactly one transport call per
activation, none after close); clipboard persistence/cap/history privacy by the two
clipboard proofs; Task Manager launch by `startup.sh`, with PID+start-time selection and
kill safety covered by the unit suite.

Still not executed as an isolated runtime fixture, with the reason:
- **GameMode restore**: the scheduler drives `systemd-run --user --scope` and reads
  logind; the sandbox has no user systemd, so an enable/focus-loss/disable/crash restore
  cannot be observed here. Unit tests cover the policy and journal; the restore claim
  stays unverified until run on a real session.
- **Open With / XDG persistence**: no runtime fixture exists; the chooser, resolver,
  writer and Settings parity are covered only by the workspace tests.
- **Connections radio/pairing**: needs real BlueZ hardware/adapters (user-driven).
- **Capture privacy**: needs a PipeWire/portal session; not available in the sandbox.

These remain unverified claims, not passes.

## Gate E1 - matched idle measurement on this host (preliminary, NOT Coradir)
Baseline built from tag `v0.2.48` (`bac1497a3`) in a detached worktree with an isolated target
dir; candidate is the release binary from the audited tree. Same host, same script
(`scripts/measure-idle`), interleaved order B/C/C/B, one Xvfb + WM per run, strace-sampled 5 s
window after a 6 s warmup.

| arm | idle RSS (kB) | wakeups/s | statx/s |
|---|---|---|---|
| B `bac1497a3` | 10372, 10300 | 0.6, 0.4 | 0.6, 0.4 |
| C `0.2.49` | 11204, 11208 | 0.4, 0.4 | 0.4, 0.4 |

Read-out: wakeups and statx are equal-or-lower in the candidate; **idle WM RSS is ~0.87 MB
higher (+8.4%)**. Two samples per arm with strace in the loop, WM-only idle (no shell/desktop),
and not the Coradir target - a real preliminary signal to investigate, not a release verdict.

Limits: this is a paired host-local number, not the matched Coradir protocol; shell/desktop/XWayland
and gaming loads are not included. The window-move phase delta is measured separately below.

### Matched phase latency, window-move (n=4 valid pairs)
Baseline arm built from tag `v0.2.48` (`bac1497a3`): `flamewm` + `flamewm-wayland` + `flamewm-terminal`
in an isolated target dir; candidate arm is the 0.2.49 release set. Both arms ran
`scoped-scenarios --scenario window-move` (managed terminal, 120-step titlebar drag, content
dragging enabled) in ABBA order through `matched-latency --scenario window-move`.

| attempt | host state | pairs | phase_sum_p99 mean (95% CI, ns) | sign (B faster / C faster / tie) |
|---|---|---|---|---|
| wm-abba3 | loaded | 1 | -1,800,000 (n=1, CI undefined) | 1/0/0 |
| wm-abba7 | undisturbed | **4** | **-1,291,250 (CI -7,708,940 .. +5,126,440)** | **2/2/0** |

Undisturbed run detail (n=4): `input_dispatch_p99` -21,250 ns (sign 2/1/1),
`dispatch_scene_p99` -91,250 ns (3/1/0), `scene_flip_p99` -1,178,750 ns (2/2/0). `present_p99` is
NA because the nested winit path emits no `PRESENT_INTERVAL` at all.

Reading: the candidate shows **no measurable phase-latency regression** against 0.2.48, but the
95% interval spans zero in both directions, so this is "no regression detected", not a proven
improvement. The FPS, frametime, CPU core-second, PSS, wakeup and copy comparison still requires
the Coradir protocol.

Rejection history on this live desktop, arm level: before the `NO_TICK` selector fix (commit
`4a6493d4b`) 9 `tick-spacing`, 9 harness exits and 2 sub-second brackets; after the fix 12
`tick-spacing`, 3 sub-second brackets and **0 harness exits**. The 900-1100 ms profiler-tick window
and the 900 ms sample-bracket floor are host-timing validity gates and were not relaxed; an
undisturbed window is what finally produced valid pairs.

### Desktop marquee latency: unmeasurable until the present probe, still NO-DATA
The marquee workload had **no metric at all**, and the reason was structural rather than host timing:
the desktop client paints the band through `crates/flamewm-render-x11/src/app/render.rs`, which
opened the `render.present` span but never called `flamewm_profiler::record_present()`
(`surface_controller/present.rs` did, for the WM shell surfaces only). `PRESENT_INTERVAL` therefore
could not exist for the desktop in either arm, and the compositor legitimately owes no scene work
because the client paints the grid.

| run | command | result |
|---|---|---|
| `mq-abba1` | `--scenario marquee --pairs 5` (no probe) | `pairs=0 dropped=5`: 5 `bracket-not-contained`, 3 `phase-counts-zero` (`phase_ok=0` with `motions=124`, `bracket=ok`, `elapsed_ms=1003`), 1 `motions-out-of-range`, 1 `tick-spacing` |
| `mq-abba2` | `--scenario marquee --presentation-only --pairs 5` (probe in both arms) | `pairs=0 dropped=5`: 7 `bracket-not-contained`, 2 `present-p99-na`, 1 `tick-spacing` |

Fix committed: `cfb19b606` adds one `record_present()` per presented frame in the app render path
(after the region/full present match; the `Skip` path returns earlier and paint errors propagate), a
no-op when profiling is off. Build 0 errors, `cargo test -p flamewm-render-x11 -p flamewm-desktop`
975 passed / 8 ignored, clippy `-D warnings` clean. A profiled marquee run then emitted
`present-interval count=4 p50=4.25ms p95=137.86ms` in `profiles/flamewm-desktop.profile.log`,
previously zero.

The baseline arm carries the same probe (`git cherry-pick -n cfb19b606` into `/tmp/opencode/v29-base`
auto-merged, rebuild `Finished release in 1m 28s`), so both arms are instrument-identical and differ
only by product code.

**Root cause of the bracket and tick rejections (harness, now fixed, `9524cd682`)**: the host
`/usr/bin/date` is a uutils coreutils build that intermittently returns timestamps up to ~870 ms in
the *past* (10 negative steps in 599 consecutive calls; reproduced independently as
`t1-t0 = -493 ms` in a 15-iteration fork loop). The sampler stamped `T0` with `date +%s%3N`, so `T0`
could land *after* the sweep it was supposed to bracket. `now_ms()` now reads bash's `EPOCHREALTIME`
(0 negative steps, max step 1 ms in 400 calls) everywhere in the sampler; `T0` is stamped before the
helper fork, `T1` closes 50 ms after the reap, containment is self-checked and published as
`sample_bracket=`, and the marquee branch emits `SCRIPT_MARQUEE ... bracket=ok`. Independent
re-verification: `inject_start_epoch_ms=1797379074647` inside `[1797379074646, 1797379075903]`,
`sample_elapsed_ms=1257`, `bracket=ok`, while the idle path still samples 1040 ms with tick deltas
958-1018 ms. No gate was relaxed (bracket 2 ms, tick 900-1100 ms, elapsed 980-1020 ms, motions
122-126, reversals 10, sweeps 5, 30-sample floor all unchanged).

**Attribution corrected, and the earlier open question withdrawn**: the 4-present / 164 ms
`icon.resolve.semantic` window was the desktop's **startup** window, not the marquee second. The
desktop runs with `FLAMEWM_PROFILE_FAST_INTERVAL=1`, so its windows begin at t≈1 s, and
`matched-latency` picked "the window with the most samples" — that startup window, which carries the
one-time icon grid sync (`desktop.scan`, `icon.first_raster`) and the most presents. Window-by-window
inspection of `mq-align2` shows the actual marquee window (11) has **no icon spans**,
`render.present count=2 max_wall=2.82ms`, `present-interval count=2 p50=3.48ms`, one
`desktop.rubber.scan.full` and `desktop.selection.begin=1`/`selection.end=1`: the desktop paints only
the press and release frames, so no per-motion icon resolution or redraw happens there. Icon work is
cached per slot (`slots.rs:39-70` skips unchanged `SlotInputs`; the semantic cache is keyed by
purpose/name/size/theme and palette generation), and 6 slot projections produced only 4 resolves.

The band itself is compositor work (`desktop.marquee-overlay` capability), and the nested winit
presenter has no present probe, so a marquee frame rate cannot be measured on this path at all; it
needs the native/DRM presenter. No marquee p99 is claimed. The harness fix in progress is
epoch-stamping the profiler windows so present evidence is chosen by overlap with the sampled second
instead of by sample count — the rule that produced this startup misattribution.

### RSS attribution (why the candidate is ~0.9 MB heavier)
`scripts/measure-idle-smaps` (new diagnostic; private Xvfb, isolated HOME, one smaps sample after
an 8 s warmup) groups resident memory by mapping class:

| class | `bac1497a3` (kB) | `0.2.49` (kB) | delta |
|---|---|---|---|
| executable mapping | 3852 | 4660 | **+808** |
| heap | 1688 | 1748 | +60 |
| shared libs | 4392 | 4472 | +80 |
| other / stack | 244 | 248 | +4 |
| **smaps_rollup Rss** | **10176** | **11128** | **+952** |
| smaps_rollup Pss | 6311 | 7221 | +910 |
| Anonymous | 2216 | 2292 | +76 |

Section sizes explain the executable growth: `.text` 5010.5 -> 5384.6 kB (+374), `.data.rel.ro`
113.4 -> 119.0 kB, while `.rodata` is slightly smaller. The candidate binary is *smaller on disk*
(6.52 vs 7.30 MB) but touches more code pages at idle.

Verdict: **not a leak** - heap and anonymous memory grow by ~76-136 kB combined; the delta is
resident executable pages from the stabilization wave's added code paths. A future code-size pass
(LTO/`opt-level=s` or trimming dead paths) is the correct lever, not a stabilization fix; the
behavior itself is untouched.

### User-run commands for the service-dependent checks
- **GameMode restore** (real logind/user-systemd session):
  `scripts/break/gamemode_proof.sh --scope-name flamewm-app-gamemode-proof` — it launches a stand-in
  game in the same transient scope wrapper FlameWM uses, then verifies `CPUWeight`/`CPUQuota` after
  enable, focus loss, disable and kill. Authored and syntax-checked here; **execution requires the
  operator's logind session** (the sandbox refuses rather than faking it).
- **Connections pairing** (BlueZ hardware): with the adapter present, run
  `bluetoothctl --timeout 30 scan on`, then in FlameWM open the Bluetooth card, pair, trust and
  forget the device, and confirm the card lists exactly one row per device and that
  `bluetoothctl info <MAC>` agrees after each step.
- **Capture privacy** (PipeWire/portal): in the real session, request a screenshot through the
  portal, confirm the consent dialog names the requesting app, deny once and confirm no file is
  written, then allow and confirm the file. For screencast, `pw-dump` must show the stream only
  while the portal grant is active.


### Open harness anomaly: sub-900 ms brackets with a clock-bounded loop
Two arms in `wm-abba6` recorded `sample_elapsed_ms=201` and `177` although the non-marquee sampler is
now `end=$(( T0 + SAMPLES * 1000 )); while (( $(date +%s%3N) < end )); do pause 0.05; done`
(`scripts/perf/scoped-scenarios:327-329`). A `bash -x` trace of one `window-move` arm shows the
sampler behaving correctly there: `SAMPLES=1`, `T0=1797376053878`, `end=1797376054878`,
`T1=1797376054935`, recorded `sample_elapsed_ms=1057`. So the loop logic is right and the 177-201 ms
readings are a rare, still-unexplained occurrence (2 of 10 arms in one run), not a systematic
mis-design; they are excluded by the 900 ms gate. A p99 claim still waits for surviving pairs.


## Gate E - hardware acceptance (PENDING, user-driven)
- Not executed: no physical Coradir/Bay Trail run, so no FPS/frametime, hover latency, WM CPU core-seconds, PSS, wakeups or GPU-copy measurements exist for 0.2.49, and 0.2.48 was never measured on the same machine under the same conditions.
- Required before any public stable: matched baseline (0.2.48) vs candidate (0.2.49) runs on the same machine, backend, power state, refresh, driver, resolution, scale, wallpaper and game settings; record presented frames and frame intervals (not the game counter), total and per-process CPU core-seconds, PSS, wakeups, GPU copies, and 1%/p99 tail latency. Physical tests remain manual.

## Still unproven
- Full test pass/fail/ignored totals; clippy/lint; architecture and security gates; DRM/multi-GPU feature matrix behavior (not just compilation); isolated runtime UX checks; private `.deb` candidate and hashes; matched performance measurements; all hardware acceptance.
