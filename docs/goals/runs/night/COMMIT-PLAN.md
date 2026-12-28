# Night commit plan (refreshed at e8b80c165)

Snapshot: worktree `flamewm-webrender-wt/night`, branch `night/self-improve`, HEAD `e8b80c165` (two commits past `042aa2499`: `3f251e77d` and `e8b80c165`). The earlier plan at `042aa2499` is superseded.

Dirty set at this snapshot: 636 entries from `git status --porcelain=v1 -uall` (466 ` M`, 169 `??`, 1 ` D` for `crates/flamewm-shell/src/taskbar/mod.rs`). Every entry maps to one group, EXCLUDE or HOLD through the path rules at the end. Zero unmapped. `3f251e77d` already committed the old `api/system.rs`, `desktop-core`, and two `screenshot`/`ui-x11` files, so those groups shrank.

**The tree is still moving.** Re-run `git status --porcelain=v1 -uall` before executing. Any path the rules table does not match is HOLD until it is mapped here.

## Rules
- Stage by group, in ID order. Commit each group with its untracked files.
- Never commit `Cargo.lock` whole. Stage only the hunks listed per group (14 hunks, all additions). Hunk 783 holds two package entries that belong to different groups. It must be split by hand (`git diff -U0 -- Cargo.lock`, edit the patch, `git apply --cached --recount`).
- G09 restages the full `glyphs.rs` file (`MM` in the earlier snapshot). Re-check that status before committing.
- `scripts/tests/session-keyring.sh` must be mode 755 when staged. It is 664 now; run `chmod +x` before staging.

## What "compiles alone" means here
- Nothing was compiled. Each group is HEAD plus every group before it, plus its own files.
- Ordering is checked: 322 Cargo path edges between the dirty crates were read from the working-tree manifests. No edge points to a later group. Same-group edges (for example `control-wire` to `control-core`, both G17) ship in one commit.
- Every new `.rs` file is declared by a `mod` line in a dirty parent, or by `lib.rs`/`main.rs`/`[[bin]]`. The one exception is `calculator-app/build.rs`, which is expected.
- Clean crates that depend on a dirty crate are not edited by any group. A breaking API change in a dirty crate can still break them, so the boundary gates below cover the whole workspace.

## Groups (G00 to G48, in order)

| ID | Group | Entries | Cargo.lock hunks | Notes |
|---|---|---|---|---|
| G00 | lock: osk `wayland-protocols` | 0 files | osk (1082) | HEAD's lock is stale: `flamewm-osk/Cargo.toml` already declares it. Test: `cargo metadata --locked`. |
| G01 | `third_party/smithay` XWayland start split | 3 | | Riskiest change. Test: `cargo check -p smithay`. |
| G02 | `flamewm-api` (adds `snapshot_gate.rs`, declared at `lib.rs:54`) | 10 | | Boundary gate: `cargo check --locked --workspace`. |
| G03 | `flamewm-session-core` | 2 | | Depends on api only. |
| G04 | `flamewm-reactor` | 2 | | |
| G05 | `flamewm-archiver` | 10 | | |
| G06 | `flamewm-dm-ipc` | 2 | dm-ipc (907) | |
| G07 | `flamewm-calculator` (new crate) | 8 | calculator part of 783 | No flamewm deps. |
| G08 | `flamewm-platform` | 30 | | |
| G09 | `flamewm-render-core` | 7 | | Restage full `glyphs.rs`. |
| G10 | `flamewm-integrations-core` | 1 | | |
| G11 | leaf libs: remote-fs, assistant-core, xsettings, x11-desktop | 8 | | |
| G12 | `flamewm-dbus-reactor` (adds `notify.rs`) | 3 | | Boundary gate: `cargo check --locked --workspace`. |
| G13 | `flamewm-xembed-tray` (new crate) + autostart `.desktop` + `docs/ARCHITECTURE_EXCEPTIONS.toml` | 10 | xembed (1522) | Moved after G12 because it depends on `dbus-reactor`. |
| G14 | `flamewm-inhibit` (new crate) | 4 | inhibit (1011) | Depends on `dbus-reactor` only. |
| G15 | `flamewm-clipboard` | 4 | | |
| G16 | `flamewm-screenshot` + `packaging/xdg-desktop-portal` + `docs/SCREENSHOT.md` | 16 | screenshot (1174) | Test: `cargo test -p flamewm-screenshot`. |
| G17 | `flamewm-control-core` + `flamewm-control-wire` | 6 | | Same-group edge, one commit. |
| G18 | `flamewm-control-dbus` (`lib.rs`) | 1 | | Item 1 in MORNING. |
| G19 | `flamewm-tray` | 3 | | |
| G20 | `flamewm-ui-wayland` | 3 | | |
| G21 | `flamewm-shell-core` (adds `session_confirm.rs`) | 4 | | |
| G22 | `flamewm-window-core` | 5 | | |
| G23 | `flamewm-integrations-linux` (adds `mount_notice.rs`) | 33 | | `removable_mounts.rs` calls `mount_notice.rs`, so both stay here. Boundary gate. |
| G24 | `flamewm-render-x11` | 12 | | |
| G25 | `flamewm-applications` (adds `session_exit.rs`, `exit_offer.rs`) | 16 | | |
| G26 | `flamewm-ui-x11` | 5 | | |
| G27 | `flamewm-lock` | 16 | | Test: `cargo test -p flamewm-lock`. |
| G28 | `flamewm-osk` | 2 | | |
| G29 | `flamewm-desktop` | 13 | | |
| G30 | `flamewm-settings-core` | 2 | | Moved before G31: `flamewm-explorer` depends on it (`explorer/Cargo.toml:29`). |
| G31 | `flamewm-explorer` + `tools/test_flamewm_explorer_source_contract.py` | 35 | | Python contract test is not run by agents. |
| G32 | `flamewm-archiver-app` | 1 | | |
| G33 | `flamewm-assistant` | 1 | | |
| G34 | `flamewm-imageviewer` | 2 | | |
| G35 | `flamewm-task-manager` | 6 | | |
| G36 | `flamewm-terminal` | 2 | | Depends on explorer (G31) and session-core (G03). |
| G37 | `flamewm-calculator-app` + `ui/calculator` + calculator desktop file + root `Cargo.toml` profile block | 9 | calculator-app part of 783 | Root `Cargo.toml` diff is 3 added lines only. Boundary gate. |
| G38 | `flamewm-shell` + `ui/shell/**` (adds `taskbar-tip.html`; deletes `src/taskbar/mod.rs`) | 94 | | Deletion is intentional: `lib.rs:45` uses an inline `pub mod taskbar`. |
| G39 | `flamewm-settings` + `ui/settings.html` | 26 | | Test: `cargo test -p flamewm-settings`. |
| G40 | `flamewm-wm-x11` | 50 | wm-x11 (1480, 1486, 1489, 1501) | |
| G41 | `flamewm-wm-wayland` (one commit, large) | 110 | wm-wayland (1447, 1458) | Includes `input/pointer.rs` (item 11). Boundary gate. |
| G42 | `flamewm-wm` | 8 | wm (1419) | |
| G43 | session-chain scripts + `docs/SESSION_KEYRING.md` + `tools/flamewm_desktop_services.py` | 13 | | Needs `chmod +x` on `scripts/tests/session-keyring.sh`. |
| G44 | `flamewm-apps` | 2 | apps (709) | Boundary gate. |
| G45 | packaging (`build-arch`, `build-deb`, `package`, `flamewm-doctor`, manifests, `packaging/arch/`) | 10 | | `packaging/arch/PKGBUILD` adds hard depends on `greetd` and `pipewire` (Arch only). Needs review before commit. |
| G46 | UI and architecture guard tools (`ui_contract_guard.py`, `architecture_guard.py`) | 3 | | Python, not run by agents. |
| G47 | docs (`ARCHITECTURE.md`, `TODO.md`, `CHANGELOG.md`, `README.md`, etc.) | 12 | | |
| G48 | night run notes (`docs/goals/runs/night/`, including this plan and `MORNING.md`) | 8 | | Last group. |

Lock hunks: 14 in total. Two are the new calculator and calculator-app package entries (hunk 783, split across G07 and G37). The rest are dependency lines on existing packages. Every hunk is an addition.

## Boundary gates
Run in a detached worktree at each commit (no build by workers):
- `cargo metadata --locked` after G00.
- `cargo check -p smithay` after G01.
- `cargo check --locked --workspace` after G02, G12, G23, G37, G41, G44 and G48. Earlier gates only see committed members, so only the last gate covers the full set.

## Excluded and held
- EXCLUDE `packaging/flamewm-mimeapps.list`.
- HOLD `scripts/check-xwayland-startup-logs`: nothing in the code references it.
- Parked: none in the tree. `queue.md` parks NU-40 (phone link), which is not present.
- `*.tmp.*`: 0 entries.

## Verification gaps
- Nothing was compiled or tested in this refresh.
- Split files (wm-wayland `state/`, render-x11 `app/`, settings `app_impl_1/`, explorer `jobs/`, shell `start_view/` and `taskbar` tasks) are moved code. Duplicate or missing items are likely.
- `packaging/arch/PKGBUILD` greetd and pipewire depends are unreviewed.

## Path rules
Longest matching prefix wins. The generated table is below. Re-run the mapping after any change to the dirty set.

| Prefix | Group |
|---|---|
| `Cargo.lock` | LOCK |
| `Cargo.toml` | G37 |
| `third_party/smithay/` | G01 |
| `crates/flamewm-api/` | G02 |
| `crates/flamewm-session-core/` | G03 |
| `crates/flamewm-reactor/` | G04 |
| `crates/flamewm-archiver/` | G05 |
| `crates/flamewm-dm-ipc/` | G06 |
| `crates/flamewm-calculator/` | G07 |
| `crates/flamewm-xembed-tray/` | G13 |
| `docs/ARCHITECTURE_EXCEPTIONS.toml` | G13 |
| `crates/flamewm-platform/` | G08 |
| `crates/flamewm-render-core/` | G09 |
| `crates/flamewm-integrations-core/` | G10 |
| `crates/flamewm-remote-fs/` | G11 |
| `crates/flamewm-assistant-core/` | G11 |
| `crates/flamewm-xsettings/` | G11 |
| `crates/flamewm-x11-desktop/` | G11 |
| `crates/flamewm-dbus-reactor/` | G12 |
| `crates/flamewm-inhibit/` | G14 |
| `crates/flamewm-clipboard/` | G15 |
| `crates/flamewm-screenshot/` | G16 |
| `packaging/xdg-desktop-portal/` | G16 |
| `docs/SCREENSHOT.md` | G16 |
| `crates/flamewm-control-core/` | G17 |
| `crates/flamewm-control-wire/` | G17 |
| `crates/flamewm-control-dbus/` | G18 |
| `crates/flamewm-tray/` | G19 |
| `crates/flamewm-ui-wayland/` | G20 |
| `crates/flamewm-shell-core/` | G21 |
| `crates/flamewm-window-core/` | G22 |
| `crates/flamewm-integrations-linux/` | G23 |
| `crates/flamewm-render-x11/` | G24 |
| `crates/flamewm-applications/` | G25 |
| `crates/flamewm-ui-x11/` | G26 |
| `crates/flamewm-lock/` | G27 |
| `crates/flamewm-osk/` | G28 |
| `crates/flamewm-desktop/` | G29 |
| `crates/flamewm-explorer/` | G31 |
| `tools/test_flamewm_explorer_source_contract.py` | G31 |
| `crates/flamewm-archiver-app/` | G32 |
| `crates/flamewm-assistant/` | G33 |
| `crates/flamewm-imageviewer/` | G34 |
| `crates/flamewm-task-manager/` | G35 |
| `crates/flamewm-terminal/` | G36 |
| `crates/flamewm-calculator-app/` | G37 |
| `ui/calculator/` | G37 |
| `packaging/flamewm-calculator.desktop` | G37 |
| `crates/flamewm-shell/` | G38 |
| `ui/shell/` | G38 |
| `crates/flamewm-settings-core/` | G30 |
| `crates/flamewm-settings/` | G39 |
| `ui/settings.html` | G39 |
| `crates/flamewm-wm-x11/` | G40 |
| `crates/flamewm-wm-wayland/` | G41 |
| `crates/flamewm-wm/` | G42 |
| `scripts/flamewm-session-chain.sh` | G43 |
| `scripts/flamewm-session-wrapper` | G43 |
| `scripts/flamewm-wayland-session` | G43 |
| `scripts/test-session-fallbacks` | G43 |
| `scripts/tests/session-` | G43 |
| `scripts/tests/wayland-` | G43 |
| `scripts/tests/x11-session-watchdog.sh` | G43 |
| `tools/flamewm_desktop_services.py` | G43 |
| `tools/tests/test_flamewm_desktop_services.py` | G43 |
| `docs/SESSION_KEYRING.md` | G43 |
| `crates/flamewm-apps/` | G44 |
| `scripts/check-xwayland-startup-logs` | HOLD |
| `scripts/build-arch` | G45 |
| `scripts/build-deb` | G45 |
| `scripts/package` | G45 |
| `scripts/flamewm-doctor` | G45 |
| `packaging/install-manifest.txt` | G45 |
| `packaging/source-manifest.txt` | G45 |
| `packaging/arch/` | G45 |
| `tools/test_flamewm_package_pipeline.py` | G45 |
| `tools/test_dev_deb_lane.py` | G45 |
| `tools/ui_contract_guard.py` | G46 |
| `tools/test_ui_contract_guard.py` | G46 |
| `tools/architecture_guard.py` | G46 |
| `docs/ARCHITECTURE.md` | G47 |
| `docs/ENGINEERING_LEDGER.md` | G47 |
| `docs/ROBUSTNESS-HARDENING.md` | G47 |
| `docs/TODO.md` | G47 |
| `docs/VERIFY-REAL-REGRESSIONS.md` | G47 |
| `docs/DEPENDENCIES.md` | G47 |
| `docs/fusion/gaps-wlroots.md` | G47 |
| `docs/START-MENU-KDE-STYLE.md` | G47 |
| `docs/SETTINGS_BACKEND_MATRIX.md` | G47 |
| `docs/WINDOW_SHADOWS.md` | G47 |
| `CHANGELOG.md` | G47 |
| `README.md` | G47 |
| `docs/goals/runs/night/` | G48 |
| `packaging/flamewm-mimeapps.list` | EXCLUDE |
| `packaging/autostart/flamewm-xembed-tray.desktop` | G13 |
