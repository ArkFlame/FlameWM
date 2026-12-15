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
- Rebuilt from the clean commit `2973c3501` (the first build ran with the packaging script
  edit uncommitted, which would have entered the source tarball). The rebuilt `.deb` is
  byte-identical to the first build: `42440850aba659b83839590cda318302dc54d11cbc1f83bb87d1a0fe066c73ec`.
- SHA256 (clean-source rebuild): deb `42440850aba659b83839590cda318302dc54d11cbc1f83bb87d1a0fe066c73ec`, source tar `dc4cb3719a3adbfe42d36ec6655d32de7f6f8c08a1141f3bf28694c8cb92acf4`, linux tar `e9e579e1bbf12d5e040e2bb7cd373aacb7d2c46be1dcba48425cb3c112347113`; all three listed in `SHA256SUMS` and verified with `sha256sum -c`.
- Metadata: Package `flamewm`, Version `0.2.49`, Architecture `amd64`, Section `x11`, Installed-Size `186156`, `Depends: libc6 (>= 2.35), ...`.
- ABI: max symbol requirement `GLIBC_2.35` (flamewm-wayland, flamewm-shell, flamewm-apps), `GLIBC_2.34` for session/render-x11 - the jammy baseline.
- Contents/permissions: 12,418 entries; `/usr/bin/flamewm*` 0755 (multi-call app hard links), `/usr/share/xsessions/flamewm.desktop` and `/usr/share/wayland-sessions/flamewm-wayland.desktop` present 0644; no setuid/setgid/world-writable files; no font binaries beyond the licensed bundled fallback.
- Rollback preserved: `.target/dist/flamewm_0.2.48_amd64.deb` unchanged, SHA256 `5a2e2436fafa7b59c8bcc2390850658572b175464080e92f6e5373ae3bf23e08` (plus its source/linux tarballs).

### Final-SHA gate evidence
- `scripts/lint` at HEAD (version 0.2.49): **10,149 passed, 0 failed, 44 ignored**, `INNER_EXIT:0`
  (`.agents/runtime/v29/gate-c/lint-final.log`), covering the architecture guard, `cargo fmt --check`,
  `cargo check --workspace --all-targets`, `cargo clippy --all-targets --all-features -D warnings` and
  `cargo test --workspace --all-features --all-targets`.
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
| `scripts/perf/matched-latency` | **NO-DATA** | all three ABBA pairs rejected by the harness's own validity gates: `dirty-tree` in the main worktree (user-provided untracked files cannot be removed), then `tick-spacing` in a clean detached worktree (the host runs a live desktop, so consecutive profiler ticks fall outside 900-1100 ms). No hover/latency number is claimed. |
| `scripts/fullscreen-frames` | **BLOCKED** | needs a `fullscreen-grid` client (`FULLSCREEN_GRID_BIN`, default `.target/release/fullscreen-grid`); no such binary or source exists in the tree, so the Alt+Enter/Alt+Tab frame sequence cannot run. |
| `cargo-deny` / `cargo-audit` | **UNAVAILABLE** | neither tool is installed and the repository defines no `deny.toml`/audit step in `.github/workflows`; the security-adjacent repo gates that do exist (architecture guard, UI contract guard, package dependency/install-surface tests, RWR provenance) all pass in `scripts/lint` and `scripts/check`. |

Harness correction made while running these: a **relative** sandbox `OUT_DIR`/`BREAK_RUN`
produces a relative sandbox `HOME`, which the product correctly rejects ("HOME is not
set" / "not an absolute path"), and that surfaced as a false trash/desktop failure.
`scripts/break/lib.sh`, `explorer_keys_proof.py` and `shell_sweep_proof.py` now reject a
relative sandbox path with a usage error, and the task-menu keyboard checks follow the
documented row policy (Pin above Close, Close last) instead of the older order.

Not executed (no isolated fixture exists in the repo): GameMode restore, Open With
transaction/persistence, audio final-ack, Connections radio/pairing, Task Manager
viewport/PID safety, clipboard/capture privacy beyond the unit tests in the 10,149-test
suite. These remain unverified claims, not passes.

## Gate E - hardware acceptance (PENDING, user-driven)
- Not executed: no physical Coradir/Bay Trail run, so no FPS/frametime, hover latency, WM CPU core-seconds, PSS, wakeups or GPU-copy measurements exist for 0.2.49, and 0.2.48 was never measured on the same machine under the same conditions.
- Required before any public stable: matched baseline (0.2.48) vs candidate (0.2.49) runs on the same machine, backend, power state, refresh, driver, resolution, scale, wallpaper and game settings; record presented frames and frame intervals (not the game counter), total and per-process CPU core-seconds, PSS, wakeups, GPU copies, and 1%/p99 tail latency. Physical tests remain manual.

## Still unproven
- Full test pass/fail/ignored totals; clippy/lint; architecture and security gates; DRM/multi-GPU feature matrix behavior (not just compilation); isolated runtime UX checks; private `.deb` candidate and hashes; matched performance measurements; all hardware acceptance.
