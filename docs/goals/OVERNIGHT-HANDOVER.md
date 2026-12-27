# Overnight handover (branch `fix/eq-live`)

> **Nothing in this change has been built, compiled, tested or run.** Every check below is pending a build and a real session. Read the frame or the log, not an exit code.

**Snapshot (sixth pass, 2026-12-27).** Base `HEAD` = `fc67eceb2` (release 0.2.78), unchanged. `e12717b32` ("perf: remove throttles and idle wakeups") is already in it. At this pass, `git diff --stat refs/overnight/27-0001`: 385 tracked files, +21038 / -5883; 18 untracked paths (13 code or test files, 5 docs). The docs-pass counts (338 files, +20911 / -5185) are superseded. The tree is still moving: re-run section 1 before acting. Counts from earlier passes are superseded (history in `OVERNIGHT-CHANGES.md`, section 5).

**Seventh pass (2026-12-27).** Read from snapshot `refs/overnight/27-1024` and the snapshots after `27-0942`. New items are in `OVERNIGHT-CHANGES.md` section 4c; the first-compile list is section 0 below; new on-screen checks are section 2, F. Still not built or run.

**Companions.** `OVERNIGHT-CHANGES.md` holds each user-visible change with its verify steps ("CHANGES 1.2" means its item 1.2). `OVERNIGHT-PERF-LEDGER.md` holds units, decisions and follow-ups.

---

## 0. FIRST COMPILE: areas most at risk (read before running cargo)

Nothing has been compiled. These are the places most likely to fail, highest first. Read each one against the source before the first build. Every item is from reading the code, not from a build.

1. **Vendored smithay patch.** `third_party/smithay/src/backend/renderer/utils/wayland.rs` (+48) and `third_party/smithay/FLAMEWM-PATCH.md` (+13). A failure here breaks every Wayland build.
2. **X11 atom cache and the `fonts` field.** `crates/flamewm-render-x11/src/app/mod.rs`: `fonts` is now `OnceCell<HashMap<u8, …>>`; `intern_cached`, `forget_atoms_for_display` (also called from `surface_controller/teardown.rs`). Check `app/mod.rs` near line 1728, `self.fonts.take()`, refers to the `OnceCell` field. Check `app/render.rs` line 179 (`get_or_init`). Callers of `intern_cached`: `surface_controller/dock.rs`, `app/live_backdrop.rs`, and the `XInternAtom` lines removed from them.
3. **Popup backdrop signatures.** `crates/flamewm-render-x11/src/surface_controller/backdrop_shape.rs`: `capture_popup_rect(&self, root, rect)` and `desktop_backdrop_in_root(root, rect, …)` are new. The closure at about line 278 captures `root: Option<(u32, u32)>`.
4. **Resampler rewrite.** `crates/flamewm-render-x11/src/native/image.rs`: `AxisTaps` (`new`, `get`) and `resample_premultiplied_into` (`y_taps.get(y)`, `for x in 0..stride`). Check the old `axis_weights` has no caller left; grep found none.
5. **Text wrap.** `crates/flamewm-render-core/src/text_layout.rs`: the new `WrapStream` path (about line 607) and the reshaped `break_anywhere` branch. Under `-D warnings`, check for bindings left unused in the old word loop (`avail_ok` is still used at about line 619). `crates/flamewm-render-core/src/model/document.rs` (+109 lines in one window).
6. **Secondary output scale.** `crates/flamewm-wm-wayland/src/control/service.rs`: `secondary_scale_change` (about line 734) uses `scale_or_default`, `connector_output_key` (`output_layout.rs`), `state.primary_name`, `handle.current_scale().fractional_scale()`, and `BTreeMap`. Check the imports.
7. **Settings `child_wait` consolidation.** `crates/flamewm-settings/src/child_wait.rs` is deleted. Callers: `app_impl_2.rs` (about line 738), `render_backend_row.rs` (about line 91), `installed_fonts.rs` (about line 532), all `flamewm_api::child_wait::wait_until`. Check the argument list and return type. New modules: `settings/src/output_hold.rs` (`mod` at lib.rs line 59) and `settings_write_gate_tests.rs` (line 258). `installed_fonts.rs` was rewritten (about 115 lines).
8. **Settings XDG rewrite.** `flamewm-settings-core/src/xdg_applications.rs` (182 lines changed in one window) and `xdg_startup.rs`. Callers listed in CHANGES 4c.4. Check any `pub` item whose signature changed.
9. **`flamewm-api` helpers.** `crates/flamewm-api/src/curl_get.rs` (callers: `flamewm-usage/src/fetch.rs`, `flamewm-shell/src/weather_provider.rs`) and `crates/flamewm-api/src/child_wait.rs` (pidfd and poll; rustix features, section 4.2c). `flamewm-api` is a dependency of most crates, so one error here fans out.
10. **Brightness and equalizer rewrites.** `flamewm-integrations-linux/src/ddc_brightness.rs` (237 lines in one window), `flamewm-wm-wayland/src/output_brightness.rs` (+111), `flamewm-audio-helper/src/equalizer.rs` (about 350 lines across windows).
11. **X11 error module.** `crates/flamewm-wm-x11/src/wm/event_errors.rs` (new, large). `mod event_errors;` is at `wm/mod.rs` line 663; `wm/mod.rs` also changed.
12. **Reactor and subprocess.** `crates/flamewm-reactor/src/lib.rs` (+95 lines), `child_pipe.rs`, and `crates/flamewm-platform/src/subprocess.rs` (+43).
13. **Lock.** `crates/flamewm-lock/src/secret.rs` (new, `pub mod secret` at `lib.rs` line 25), `keys.rs`, `ribbons.rs` (+31), `run/tick.rs`.
14. **Paste.** `crates/flamewm-desktop-core/src/paste.rs` (+129 in one window, +24 in another).
15. **Remote files.** `crates/flamewm-remote-fs/src/cancel.rs` (new), `client.rs`, `transport.rs`.
16. **Assistant download.** `crates/flamewm-assistant-core/src/download.rs` (+91 in one window).

Clippy `-D warnings` will flag new unused items and dead bindings. Run the section 1 commands in order; stop at the first failure and read it.

---

## 1. Run first

From the checkout root, in this order. Everything is read-only except the cargo commands, which build. Nothing here has been run by the docs pass.

```sh
git status --short | wc -l                               # 427 at the sixth pass (tree still moving)
cargo metadata --locked --format-version 1 > /dev/null    # fails instead of rewriting Cargo.lock
git diff -- Cargo.lock                                    # the flamewm-assistant-core rustix line should read "rustix 1.1.6"
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test -p flamewm-api -p flamewm-applications -p flamewm-archiver -p flamewm-assistant \
  -p flamewm-assistant-core -p flamewm-audio-helper -p flamewm-clipboard -p flamewm-conversion-core \
  -p flamewm-desktop -p flamewm-desktop-core -p flamewm-explorer -p flamewm-finder \
  -p flamewm-integrations-linux -p flamewm-lock -p flamewm-platform -p flamewm-render-core \
  -p flamewm-render-x11 -p flamewm-screenshot -p flamewm-settings -p flamewm-shell \
  -p flamewm-terminal -p flamewm-ui-document -p flamewm-ui-x11 -p flamewm-wm \
  -p flamewm-wm-wayland -p flamewm-x11-desktop
cargo tree -e features -i rustix                          # rustix features resolve (section 4.2c)
bash -n install.sh scripts/flamewm-session-wrapper scripts/flamewm-wayland-session
```

Then start a real session and work through section 2 in order. Priority: lock, then password and pairing prompts, then session and panel recovery, then the rest. Nothing in section 2 has been run.

---

## 2. On-screen checks, in priority order

Each item: read the frame or the log. "CHANGES x" points to the verify steps in `OVERNIGHT-CHANGES.md`.

### A. Lock screen (highest risk)

1. Three outputs of one size: each shows the lock; none is black or unlocked; the password unlocks all of them.
2. Change resolution or refresh rate while locked: every output redraws at its new size, the clock keeps moving, the password still works.
3. Unplug one output while locked: the others stay locked, nothing crashes, nothing unlocks. Replug it: the lock returns on that output.
4. Unplug and replug the keyboard while locked: typing still reaches the password field, and unlock works.
5. No keystrokes reach apps while locked.
6. Wallpaper sharing on: the lock background crops continuously across outputs. Off: each output gets its own. (CHANGES 1b)
7. Refusal: with the lock's authentication service file missing, the lock prints its message, exits 78 and takes no grab. Restore the file: the lock appears. (CHANGES section 2)
8. If it can be forced: at the three-per-60-s relaunch limit, a locked session keeps its locker, re-checks every 5 s, and never unlocks. (CHANGES 1b)

### B. Password and pairing prompts (test first; not run on a real session)

1. A pairing prompt answers only the card it was shown on: a second device's prompt that arrives first is not answered by Enter or Escape.
2. A password card submits only to the request it shows.
3. Restart `polkitd` and `bluetoothd`: the next request still reaches its card. Polkit re-registers after a service restart and clears the old cards. Both Bluetooth and polkit agents register asynchronously and must re-register after a restart. (CHANGES section 4)

### C. Session and panel recovery

1. The session survives. It boots to the desktop with no panic in the log (text-input init, DRM resume, D-Bus reconnect). Log in and out twice. Suspend, resume and a VT switch: the display comes back with no black screen. DRM resume keeps retrying after its bounded schedule, so the display does not stay paused until a VT switch. [ledger B02 / I01; DRM retry is from diff only]
2. Logout from the menu ends at the display manager, with no failure screen. (CHANGES 1.3)
3. Restart a desktop widget host or the quick-control host: it comes back with its content, not blank. (CHANGES 1b; revival logic not read in full)
4. Widgets over D-Bus: with the desktop idle, a tray change, a notification and a Bluetooth state change each update at once, with no poll delay. Restart a D-Bus service a widget reads: the widget reconnects. Tray, notification, polkit and Bluetooth hosts all reconnect with backoff. (CHANGES 1b and section 2)
5. Usage: make one provider fail (for example, a bad token); the other providers keep refreshing on schedule. (CHANGES 1b)

### D. The rest

1. **Typing.** In Wayland and XWayland text fields, letters type. Key repeat starts at about 600 ms (CHANGES 1.2). Holding a key for 2 s gives about 36 characters. `wayland-info` lists the text-input v3 global and no input-method global.
2. **Desktop launchers.** (CHANGES 1b)
   - a. Add a `.desktop` file to the desktop: its label and icon appear within about one flush. Known: for a few ms a new shortcut shows its file name and no icon.
   - b. Edit a launcher's `Name=`: the label changes. Unrelated bursts do not make labels flicker.
   - c. Double-click a launcher right after creating it: it opens exactly once.
   - d. On a stalled network mount: the desktop still repaints and drags; labels behind the stuck read wait. A held double-click expires after 5 s and reports `launcher was still being read`; it does not open late.
3. **Data safety.** The archiver refuses to overwrite an existing archive (CHANGES 1.1; `sha256sum` unchanged). A file and a PNG on the clipboard survive the owner closing (1.9). A same-folder cut-and-paste is refused (1.11). A Trash entry with the same name is refused. A failed cross-device move keeps the original.
4. **Scale.** At 1.25 the cursor arrow is about 30 px tall; at 2, about 48 px (1.10). At 1.5, `xrdb -query` shows `Xft.dpi: 144` with other lines unchanged. Maximize a window, then drag its edge: it restores and follows the pointer.
5. **Settings, tools and notices.**
   - Settings file with `chmod 000`: a notice, no `settings.corrupt-*` file, saves refused. `chmod 600`: the save works (1.7).
   - A hand-added `hotkey.futureAction` line survives a save from the settings app.
   - `HTTPS_PROXY=http://127.0.0.1:9 ./install.sh --dry-run` exits non-zero; `--ref main` proceeds (1.4).
   - File chooser: pick a file, then cancel once; cancel returns without a long wait (1.6).
   - Bluetooth with rfkill blocked: the toggle shows `Could not change Bluetooth` (1.5).
   - A suppressed `notify-send --replace-id` emits `NotificationClosed` (CHANGES section 2).
6. **Idle cost.** Leave the desktop idle for two minutes with nothing animating. Sample CPU per process (shell, desktop, lock, session) and report the composition, not absolute numbers. The lock frame pacer must be stopped at rest. Fix the largest share first. (CHANGES 1b)
7. **Lower risk, last.**
   - Terminal: cursor hidden under full-screen apps; several terminals with large output stay near the memory budget (CHANGES 1b).
   - Explorer: change one file in a large folder; only that row updates.
   - Finder: several queries in a row; no stuck spinner, no duplicate rows.
   - Remote BSD or macOS host: upload and list a folder (untested; the POSIX fallback has never run).
8. **Startup timing (test first).** Write the timing check before any fix. Run with `FLAMEWM_PROFILE=1`, open Explorer, then Terminal, and read the startup spans in the log. Measure open-to-first-paint per app on the same machine, before and after. The log is `<process>.profile.log` under `FLAMEWM_PROFILE_DIR`; this needs a build first.
9. **Archiver and settings (fourth pass).** Run CHANGES 1d in order: a cancelled edit leaves the archive's hash unchanged and no `.partial` file; compressing onto an existing `x.zip` asks for another name; an edit through a symlink keeps the link; `chmod 640` survives an edit.

---

### E. Sixth pass (not built; read the frame; detail in CHANGES 4b)

1. **Titlebar crop (0.2.78 bug).** At scale 1.0, 1.25 and 2, every titlebar shows its full width and all buttons, unmagnified. Compare with a 0.2.78 frame. (CHANGES 4b)
2. **Titlebar blur and transparency.** Not reproduced. With `reduceTransparency` off, capture a translucent window over a busy wallpaper at 1.0 and 1.25; record bar and body alpha and whether blur shows. Do not claim a cause until a frame shows one.
3. **Drag lag.** Drag a window across a snap zone with `FLAMEWM_PROFILE=1`. Record per-motion time against a 0.2.78 build. No gain is claimed yet.
4. **Toast right-click.** A secondary-button release on a toast card no longer dismisses it. Confirm the toast stays; confirm this is intended.
5. **Suppressed replacement.** `gdbus monitor` shows `NotificationClosed` for a suppressed `notify-send --replace-id` (section 2). The popup behaviour waits on decision 15.
6. **Lock file.** Start the lock twice; the second refuses as before; `stat -c %a` on the lock file reads 600.
7. **Polkit restart.** Section B.3.
8. **Weather and helpers.** Weather refreshes and shows data. Settings font list and GPU row fill.
9. **Compile risk (none compiled).** Callers of `needs_scene_rebuild` (now 3 arguments). `device_bar_size` in `titlebar.rs`. `has_windows_for_app` moved to `flamewm-shell-core`. `curl_get.rs` and the two `child_wait` copies.

---

### F. Seventh pass (not built; read the frame; detail in CHANGES 4c)

1. **Titlebar opacity and blur.** With `surfaceCustom` off, a stored `surfaceOpacity` of 12 is ignored and 75 applies (finding; CHANGES 4c.1). Set `surfaceOpacity` to 12, first with the custom switch off, then on: the bar alpha must differ between the two. Blur absence is still unexplained: capture a translucent bar over a busy wallpaper and record whether blur shows.
2. **Popup edges.** A menu or flyout at the right and bottom edges, at 1.0 and 1.25: the backdrop covers the full popup (CHANGES 4c.2).
3. **Secondary outputs.** Two outputs with different saved scales; change one: the other follows; XWayland follows the largest scale (4c.5).
4. **Brightness per output.** Each output's brightness key and OSD move that output only. Check a DDC monitor and a panel.
5. **Drag and resize.** Drag across a snap zone; resize a maximized window. No jump, no stuck size.
6. **X11 switching.** Alt-Tab order; stacking after a restack; the switcher closes on release.
7. **X11 client death.** Kill a client mid-operation: the WM stays up; the log shows lines, not a flood.
8. **Wrapped text.** Labels, tooltips and Settings text wrap with no lost words and no broken line at a paragraph end.
9. **Settings XDG pages.** Open Startup and Default apps. They are still synchronous (4c.4): note any visible freeze and how long it lasts, using the scoped timing method. Do not fix before the `SettingsJob` exists.
10. **Usage and weather.** Both refresh and show data after the `curl_get` change.
11. **Equalizer.** EQ on and off; one preset.
12. **Security items.** Verify through the checks above and the sections already listed. No details are recorded here.

---

## 3. Open decisions (owner)

1. Keep the keyboard repeat delay at 600 ms? It was 200 ms, and the comment says it matches KDE. (CHANGES 1.2)
2. `install.sh` no longer falls back to `main` when the release tag lookup fails. Right for offline installs? (1.4)
3. Launcher behaviour: a new launcher shows its file name and no icon until its read lands (a few ms), and a double-click on it is held and runs then. Accept? (section 2, D.2)
4. Start menu ranking: kind first, or field first?
5. Input-method and virtual-keyboard Wayland globals stay unadvertised, as at HEAD. Offer them later, and to which clients? Decide before any release that would offer them.
6. Xft now follows the user's fontconfig, so text can look different on some setups. Accept? (1.8)
7. B01 (125% blur and panel placement at device scale) is still unverified. Fix or leave?
8. Commit strategy: the whole change is uncommitted. Commit in slices, or as one WIP commit?
9. Clipboard history limits: 20 items and 32 MiB. Keep these? (1.9)
10. X11 clipboard history: Super+Shift+V has no X11 handler, and history is not published on X11, so previews are not readable there as they are over the session bus on Wayland. Accept the gap, restrict the feature to Wayland, or leave it off on X11?
11. Usage retry and backoff: which `Retry-After` policy, and is it in scope for this change? (CHANGES 1b)
12. Session log cap (`flamewm-api/src/log_cap.rs`): confirm the cap size and behaviour.
13. Window backdrop blur at 33% or less is never cached: the canvas cache needs a blur radius of at least 2 × `BLUR_DOWNSCALE` (8 px, from 24 px × blur/100, so blur ≥ 34). Those windows rebuild on the UI thread when the live path is unavailable. Cache them too, or accept the cost?
14. Deferred double-click wait: is 5 s right (`DEFERRED_OPEN_MAX_WAIT`, `launcher_jobs.rs`)? (section 2, D.2d)
15. Do Not Disturb replacement popups: when Do Not Disturb suppresses a replacement, should it show a popup, a silent card, or nothing? Open. (CHANGES 4b)
16. Toast right-click no longer dismisses: keep the removal or restore it? (CHANGES 4b)
17. Drag lag: accept the removed work only after a live measurement? (CHANGES 4b)
18. Titlebar blur and transparency: cause not found. Capture before deciding a fix. (section 2, E.2)
19. Which switch owns surface opacity: `surfaceCustom` (surface fill) or `glassCustom` (glass path)? The two read different keys (CHANGES 4c.1). Decide after the F.1 capture.
20. Settings XDG pages: build the `SettingsJob` now, or after the first compile? Pages stay synchronous until then (CHANGES 4c.4).
21. X11 scoped text layout: apply after the first compile, and re-attach its design first (CHANGES 4c.3).

---

## 4. Known gaps and compile risk

### 4.1 Known gaps (not fixed, not verified)

- **Launchers.** One worker. A stuck read (a dead mount) also holds up the labels of every launcher behind it. The desktop turn itself never blocks. A double-click on a launcher whose read is stuck is held for up to 5 s, then dropped with a report.
- **Lock.** The X11 lock shield (a black cover when the lock client cannot run) is queued. The data-control device during lock needs a vendored smithay change. Frame pacing has one unit test only.
- **Input method.** Unwired and unadvertised. Text-input v3 is new and not reviewed on screen.
- **Remote-fs POSIX fallbacks.** Untested on BSD and macOS; never run; no read-review record. POSIX `ls -lAn` rows carry no epoch, so their modified time shows as unknown (0).
- **Performance changes** (control-wire, shell taskbar ticks, power CPU sampling, screenshot, terminal combining marks, desktop theme chain, narrowed signal subscriptions): read from the diff only. No timing was taken and no gain is claimed. Measure with the scoped perf method before claiming one.
- **Not read in full:** slot revival (`flamewm-desktop/src/slots.rs`), the clipboard owner recheck path, `icon_theme/watch.rs`, finder duplicate-result handling, `wallpaper_loader.rs`, `flamewm-explorer/src/app/projection.rs`, `flamewm-image-core/src/decode_cache.rs`, render-core layout and paint internals, `drm/outputs.rs`, `flamewm-api/src/resource_status.rs`.
- **No change entry yet.** Untracked files with no description in CHANGES: `wake_timer.rs`, `event_errors.rs`, `client_min.rs`, `effective_cow_tests.rs`, `agent_registration.rs`. `xdnd/incr.rs` and `child_wait.rs` appear only in CHANGES's file list. Read these before committing.
- **Seventh pass gaps (CHANGES 4c):**
  - Settings XDG pages are still synchronous; a new `SettingsJob` is needed (4c.4).
  - X11 scoped text layout is designed but not applied; its design file was not found in the tree (4c.3).
  - Titlebar blur is unexplained; the opacity path is traced to a switch mismatch, not confirmed (4c.1).
  - Settings `child_wait` is consolidated into `flamewm_api` (4c.7); the 4b "two copies" note is closed.
- **Other open items:**
  - I30: a second output shows `unavailable`.
  - I01 follow-up: the ERROR line repeats every 2 s during a DRM outage. Log it once per outage.
  - I08 follow-up: a WM-restart path can still end the session (`supervision.rs`).
  - R2: X11 restack batching was reverted. The restack direction needs a runtime check; the shadow-mask greyscale needs a frame check.
  - The `Xft.dpi` GetProperty round trip per scale sync is still there.
  - Archiver create-refusal is surfaced as a name prompt in the window (CHANGES 1d). Not run.
  - Explorer/terminal ~500 ms open is still unexplained. One unconfirmed candidate: terminal opens a second X connection before first paint. Test first: section 2, D.8.
  - File move fallback on filesystems without no-replace rename: in progress.
  - `WireDict` uses String keys.
  - `flush_settings` drops pending settings text when its write fails. No production caller (CHANGES 1d).
  - Archiver edits do not copy xattrs or ACLs (CHANGES 1d; a known loss).
  - `docs/VERIFY-REAL-REGRESSIONS.md`: the portal match-rule row is present at line 33 (checked by reading this pass).
  - Queued: the `session_teardown` spawn group; refuse client selections while locked; share one X connection for explorer open.

### 4.2 Compile-risk spots (highest first; none compiled)

a. **`Cargo.lock`.** The `flamewm-assistant-core` entry reads `"rustix 1.1.6"` (about line 759). The lock holds two rustix versions (0.38.44 and 1.1.6). Confirm with `cargo metadata --locked`; not re-checked by cargo.
b. **Wayland text-input v3** (`crates/flamewm-wm-wayland/src/handlers.rs`, `init_text_input_protocols`, called at startup). Check these smithay 0.7.0 signatures against `Cargo.lock`: `TextInputManagerState`, `delegate_text_input_manager!`, `delegate_input_method_manager!`, `PopupKind::InputMethod`, `seat.text_input()`, `seat.input_method().keyboard_grabbed()`. A panic in the init path stops every session from starting.
c. **rustix features.** The workspace pin is `=1.1.6` with `default-features = false`. Crates now add `event`, `process`, `net`, `pipe`, `pty`, `termios`, `thread`, `time`, `use-libc` and `fs`. `flamewm-api/src/child_wait.rs` uses `pidfd_open` and `poll`.
d. **Moved tests and `include_str!` guards** (ledger M02). Grep `include_str!` in the touched test modules; a moved file breaks its path.
e. **Clippy `-D warnings` on new code:** the icon-theme inotify watch, the XDND INCR reader, the pidfd helper, the memfd lock buffers, the terminal budget and wake-timer modules, the wm-x11 event-error module, the launcher worker and the catalog watch.

Compile review by reading covered render-x11, explorer, terminal, shell-core, clipboard, tray, ui-x11, wm, wm-x11, integrations-linux, applications and api. Reading is not compiling.

---

## 5. Untracked new files

From `git status --porcelain --untracked-files=all`, read-only, this pass: 16 paths.

Code and tests (11):

- `crates/flamewm-api/src/child_wait.rs`
- `crates/flamewm-applications/src/catalog_watch.rs`
- `crates/flamewm-desktop/src/launcher_jobs.rs`
- `crates/flamewm-finder/src/rank.rs`
- `crates/flamewm-integrations-linux/src/agent_registration.rs` (**new since the earlier list; not described in this handover or in CHANGES. Read it and decide whether it belongs to this change.**)
- `crates/flamewm-platform/src/settings/effective_cow_tests.rs`
- `crates/flamewm-render-x11/src/app/xdnd/incr.rs`
- `crates/flamewm-terminal/src/screen/budget.rs`
- `crates/flamewm-terminal/src/wake_timer.rs`
- `crates/flamewm-wm-wayland/src/model/tests/client_min.rs`
- `crates/flamewm-wm-x11/src/wm/event_errors.rs`

Docs (5): `docs/goals/GOAL-EXPANDED-CHARTER.md`, `docs/goals/GOAL-OVERNIGHT-PERF.md`, `docs/goals/OVERNIGHT-CHANGES.md`, `docs/goals/OVERNIGHT-HANDOVER.md`, `docs/goals/OVERNIGHT-PERF-LEDGER.md`.

Include the code files in any commit of this change: the change refers to them, and without them a build would be expected to fail. That is an expectation from reading, not a build result.

---

## Appendix A. Inspect and roll back

Read-only first:

```sh
git status --short
git diff --shortstat
git for-each-ref refs/overnight/ --format='%(refname:short) %(committerdate:iso8601) %(subject)'
git diff --stat refs/overnight/27-0101                    # working tree vs newest snapshot (by name)
git diff --stat refs/overnight/27-0010 refs/overnight/27-0020   # what changed between two snapshots
git show refs/overnight/27-0010:<path>                    # old content of one file
git ls-tree -r --name-only refs/overnight/27-0101 | grep <name>  # snapshots include untracked files
```

Snapshots (files changed vs `HEAD` at last read): `2351` (9), `2357` (77), `27-0001` (107), `27-0005` (135), `27-0010` (158), `27-0013` (167), `27-0014` (177), `27-0017` (183), `27-0020` (205), then `27-0026`, `27-0033`, `27-0038` and `27-0101` (newest by name; counts not re-taken). `base` = `fc67eceb2` = `HEAD`. The `27-…` names are 2026-12-27 timestamps.

**Before any restore, back up the current work** (this does not change the repo):

```sh
git diff > <backup-dir>/working-tree.patch
git ls-files --others --exclude-standard | tar -cf <backup-dir>/untracked.tar -T -
```

**Destructive. Each one overwrites or deletes uncommitted work. Run only after the backup:**

- `git restore --source=refs/overnight/27-0010 -- <path>`: overwrites one file in the working tree.
- `git reset --hard <ref>`: **discards every uncommitted edit**, all 300+ files. Do not run it.
- `git clean -fd`: **deletes untracked files**, including the new modules and docs. Do not run it.
- `git update-ref -d refs/overnight/<name>`: **deletes a safety snapshot**. Do not run it.

For a clean baseline build without touching the working tree, use `git worktree add <new-dir> refs/overnight/base`. This adds metadata under `.git/worktrees` but leaves the current tree alone.
