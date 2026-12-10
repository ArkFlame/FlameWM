# Fullscreen / Alt+Tab verification (scripts/fullscreen-frames)

Purpose: a bounded, repeatable frame sequence from the nested FlameWM session, with landmark
assertions and saved PNGs, plus the manual smoke list the user runs on real hardware.
A script PASS is not a visual PASS: every PNG must still be read by a human or reviewer.

## 1. Automated frame sequence

```
scripts/fullscreen-frames [--mode windowed|fullscreen|or] [--size WxH] [--screen WxH] [--aspect fit|stretch]
scripts/fullscreen-frames --dry-run      # preconditions only, starts nothing
```

What runs:
1. `scripts/xephyr` in its own session (`setsid`), on a free display (`:97`..`:140`), screen `--screen`
   (default 1280x720), `FLAMEWM_XEPHYR_BUILD=0` so no cargo runs; uses `.target/release/flamewm*`.
   Waits (bounded 60 s) until the WM claims `_NET_SUPPORTING_WM_CHECK` on the root.
2. Other window: `fullscreen-grid --mode windowed --size 640x480`, mapped first.
3. Game: `fullscreen-grid --mode <mode> --size <size>` (focus).
4. Frames, all via `import -window root` on the nested display:
   - `01-game.png` game focused
   - `02-switcher.png` Alt held, Tab pressed (`xdotool keydown alt key Tab`)
   - `03-other.png` Alt released, focus moved to the other window
   - `04-game-return.png` `alt+Tab` tap, game focused again
5. Assertions (written to `summary.txt`, `PASS|FAIL name detail`):
   - `game01.corner-markers`, `game04.corner-markers`: pixel at 2 px inset of each expected content
     corner matches the marker RGB (`FRAMES_MARKER`, default 255,0,255, tolerance `FRAMES_TOL`=40).
   - `game01.bars`, `game04.bars`: letterbox bars dark exactly on the axis where the content rect is
     smaller than the screen (fit), no bars when `--aspect stretch` or the aspect matches.
   - `game01.coverage`, `game04.coverage`: non-black fraction of a 64x36 downscale >= 0.9 x content
     area fraction - 0.02 (a small top-left box fails here).
   - `switcher.indicator`: AE pixel diff game vs switcher >= 0.5 % of the frame.
   - `switcher.title-box`: `FRAMES_SWITCH_BOX` (x%,y%,w%,h%, default 30,42,40,8) has 1-99 % bright
     pixels, i.e. text on a panel, not flat background. The default box is a guess: tune it to the real
     switcher layout once seen in `02-switcher.png`.
   - `other.visible`: windowed other client covers > 5 % of the frame.
   - INFO only: AE diff game01 vs game04.

Exit codes: 0 all PASS, 1 an assertion failed (diagnostics in `diag/`), 2 bad arguments,
3 environment blocked (message names the missing tool or binary). The whole run is bounded by
`FRAMES_TIMEOUT` (default 150 s). Nothing is left running: the session group is killed on exit.

Evidence: `/run/media/linsaftw/SDD/work/fullscreen-evidence/<YYYY-MM-DD>/<HHMMSS>-<mode>-<size>/`
(`01-game.png 02-switcher.png 03-other.png 04-game-return.png summary.txt harness.log game.log other.log diag/`).

### Preconditions on this machine (checked)
- present: Xephyr, xdpyinfo, xprop, xwininfo, import/convert/magick (ImageMagick 7.1.2), awk, setsid, timeout
- missing: `xdotool` (needed for XTEST key injection; install `sudo apt install xdotool`)
- missing: `.target/release/fullscreen-grid` (tests/fullscreen-grid exists, not built here; no cargo for workers)
- no `grim`, no wlr-screencopy client: Wayland nested capture is not available. The capture path is the
  Xephyr X11 root via ImageMagick. A native Wayland nested run needs its own capture tool (open item).

### Grid client contract assumed by the script (confirm with tests/fullscreen-grid)
- accepts `--mode windowed|fullscreen|or --size WxH`
- sets `_NET_WM_PID` (the script waits with `xdotool search --pid`)
- draws its corner markers in `FRAMES_MARKER` at its own content rect corners

## 2. Manual user smoke checklist (real session)

Run on the real desktop, with the grid client or TF2 at low internal resolution. Record each item PASS/FAIL
with a photo or screenshot and what was seen.

1. TF2, low-res fullscreen (e.g. 640x480 on a 1920x1080 display): the game fills the output, or letterboxes
   with bars on one axis only. No small borderless box at the top-left.
2. Menu click: click the main menu button in the game. The click lands on the button (not offset above it).
3. Aim: move the mouse across the game; the crosshair stays under the pointer and motion is not stuck.
4. Alt+Tab held: hold Alt, tap Tab. The switcher shows titles/icons immediately, drawn above the game.
   Previews may fill in later. Release Alt: focus moves to the chosen window.
5. Taskbar/resolution restore: after alt-tab away and back, the taskbar comes back where it was, and
   any resolution or mode change made for the game is restored.
6. Second monitor: repeat 1 and 4 with the game on the second output. Switcher appears on the game's output.
7. Meta+drag on the game window: it becomes a normal window that keeps its size (no stuck state).

## 3. Failure diagnostics (copy-paste)

```
EV=/run/media/linsaftw/SDD/work/fullscreen-evidence/<date>/<run>
cat "$EV/summary.txt"                       # which assertion failed and the measured value
tail -n 80 "$EV/harness.log"                # nested session startup/teardown
tail -n 40 "$EV/game.log" "$EV/other.log"   # grid client stderr
cat "$EV/diag/final.txt"                    # root tree + _NET_* props at the end
cat "$EV/diag/failure.txt"                  # root tree + props at a fail_run
D=:NN   # the display from summary.txt geometry/harness lines
DISPLAY=$D xprop -root _NET_SUPPORTING_WM_CHECK _NET_ACTIVE_WINDOW _NET_CLIENT_LIST
DISPLAY=$D xwininfo -root -tree | rg -i 'fullscreen|grid|switch'
magick "$EV/02-switcher.png" -crop 1x1+640+360 +repage -format '%[pixel:p{0,0}]\n' info:
compare -metric AE "$EV/01-game.png" "$EV/02-switcher.png" null: 2>&1
```

If the WM never claims the root: check `harness.log` for `Xephyr readiness failed` or a
missing binary; run `scripts/xephyr` by hand with `FLAMEWM_XEPHYR_BUILD=0`.

If the marker check fails on a fullscreen run: open `01-game.png` and confirm the markers are at the output
corners; if the content is letterboxed, the expectation is the content rect, so confirm the aspect policy.

## 4. Open items
- install `xdotool` (blocks the Alt+Tab step)
- build `fullscreen-grid` into `.target/release` (or set `FULLSCREEN_GRID_BIN`)
- confirm the switcher title box (`FRAMES_SWITCH_BOX`) from a real `02-switcher.png`
- a native Wayland nested capture tool (grim/screencopy absent)
