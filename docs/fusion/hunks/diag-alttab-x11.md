# Diagnosis: Alt+Tab switcher over a fullscreen X11 client (nested Xephyr)

Date: 2026-12-10. Binaries: `/home/linsaftw/.cache/cargo-target/release/` (flamewm, flamewm-desktop, flamewm-shell).
Grid client: `tests/fullscreen-grid/build/fsgrid-x11` (rebuilt with `_NET_WM_PID`).

## Result

- Fullscreen client (`ewmh-fs-premap`, 640x480 request) is shown full-width at 1280x676 (above the panel) in the
  capture run, and at 1280x720 with no panel in one live run. Not consistently full-output.
- The Alt+Tab switcher card is NOT visible in any held-Alt capture. Frame 02 is pixel-identical to frame 01
  (ImageMagick AE = 0 with 6% fuzz). Same result with two plain windowed clients (no fullscreen involved).
- Root cause (observed in `wm.log` of every run): `startup shortcuts were not grabbed: Conflict: shortcut for
  ZoomReset conflicts with ZoomIn; blast_radius=keyboard shortcuts are unavailable until the WM is restarted`.
  With no shortcut grabbed, Alt+Tab never reaches the switcher, so the shell is never sent a
  `WindowSwitcherChanged` signal and no switcher window appears in the root tree (`xwininfo -root -tree` during hold).
- Shell and desktop are alive during hold (panel, "FlameWM Desktop" present in the tree), so the card is not missing
  because the shell is down. The shell is started by the harness the same way the session does.
- Defaults in `crates/flamewm-platform/src/shortcuts.rs` bind ZoomIn to `Super+Alt+equal` and ZoomReset to
  `Super+Alt+0`. The user's `~/.config/flamewm/settings.toml` has no shortcut overrides. The conflict is therefore in
  the keycode resolution in `crates/flamewm-x11-desktop/src/shortcuts.rs` (`build_staged` / `resolve`) under this
  nested server, where the WM also reports `XKB absent`. The server keymap itself is correct (keycode 19 = `0`,
  keycode 21 = `equal`, checked with `xmodmap -pke`). Not yet traced to the exact collision; next step is a unit test
  of `resolve` with the Xephyr keysym table.

## Harness fixes made (scripts/, tests/ only; no crates/ edits)

1. `scripts/fullscreen-frames`: the arg-parse loop shifted `"$@"` before the watchdog re-exec, so `--out` was lost.
   Saved in `ORIG_ARGS`.
2. `scripts/fullscreen-frames`: readiness used `xprop -spy`, which resolves the atom with only_if_exists and misses the
   WM's first set (race, 60 s timeout). Replaced by `xinject wait-prop _NET_SUPPORTING_WM_CHECK`.
3. `scripts/xinject.c`: new `wait-prop NAME TIMEOUT_MS` (interns the atom, PropertyNotify, no polling).
4. `scripts/fullscreen-frames`: accepts `ewmh-fs-premap` and `ewmh-fs-late` modes (was rejected with "bad --mode").
5. `tests/fullscreen-grid/src/fsgrid-x11.c`: sets `_NET_WM_PID`, which `xinject wait-map` matches on. Without it the
   grid window never matched and the script failed with "other window never mapped".

## Still open

- Script landmark checks still fail on the capture run (corner markers / letterbox bars / switcher.indicator), which is
  expected from the above: the game is 1280x676, not the 960x720 letterboxed content the checks assume (640x480 request
  with the workarea), and the switcher never draws.
- `wait-map` on the first client of a session was flaky in a probe (window not matched). Not investigated.
- Panel visibility differs between runs (visible in the capture run, absent during hold in one live run). Not root-caused.

## Evidence

Directory: `/run/media/linsaftw/SDD/work/fullscreen-evidence/2026-12-10/x11-alttab/`
- `01-game.png`, `02-switcher.png`, `03-other.png`, `04-game-return.png`: the scripted run (ewmh-fs-premap).
- `diag-live/hold.png`: held Alt, 1280x720 fullscreen, no panel, no card. `diag-live/tree-hold.txt` has no switcher window.
- `diag-live2/hold.png`: held Alt, 1280x676 fullscreen with panel, no card. `diag-live2/tree-hold.txt`.
- `diag-live3/hold.png`: two windowed clients, held Alt, no card. `diag-live3/harness/*/wm.log` has the grab conflict line.
