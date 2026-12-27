# Overnight workspace changes: user-visible and contract record

Date of review: 2026-12-27. Branch `fix/eq-live`.

This is a docs-only record of the uncommitted workspace. It was written from a
read of `git diff` and the untracked files. Nothing was built, tested or run:
no cargo, no tsc, no git mutation, no agents. Every "verify" step below is
pending a build and a run on a real session.

Scope of the snapshot (read-only `git status` and `git diff --stat refs/overnight/27-0001`, sixth pass, 2026-12-27; the tree is still changing): 385 tracked files differ from `refs/overnight/27-0001` (+21038 / -5883), plus 18 untracked paths. The docs pass (338 files, +20911 / -5185) is superseded. Earlier counts: section 5.

- `crates/flamewm-api/src/curl_get.rs` (shared bounded HTTP GET via system curl; weather provider uses it; new in the sixth pass)
- `crates/flamewm-settings/src/child_wait.rs` (bounded wait for short helpers; new in the sixth pass)
- `crates/flamewm-api/src/child_wait.rs` (pidfd wait helper, used by assistant-core and screenshot)
- `crates/flamewm-applications/src/catalog_watch.rs` (inotify watch on app dirs)
- `crates/flamewm-desktop/src/launcher_jobs.rs` (desktop launcher worker)
- `crates/flamewm-finder/src/rank.rs`
- `crates/flamewm-platform/src/settings/effective_cow_tests.rs` (tests)
- `crates/flamewm-render-x11/src/app/xdnd/incr.rs` (INCR reader)
- `crates/flamewm-terminal/src/screen/budget.rs`, `crates/flamewm-terminal/src/wake_timer.rs`
- `crates/flamewm-wm-x11/src/wm/event_errors.rs`
- `crates/flamewm-wm-wayland/src/model/tests/client_min.rs` (tests)
- `crates/flamewm-integrations-linux/src/agent_registration.rs` (new since the earlier list; no description yet)
- `docs/goals/GOAL-EXPANDED-CHARTER.md`, `docs/goals/GOAL-OVERNIGHT-PERF.md`, `docs/goals/OVERNIGHT-CHANGES.md`, `docs/goals/OVERNIGHT-HANDOVER.md`, `docs/goals/OVERNIGHT-PERF-LEDGER.md` (not code)

Re-run `git diff --stat` before relying on the file list.

Contract rows for the strings and paths below are also in
`docs/VERIFY-REAL-REGRESSIONS.md`.

---

## 1. Known items

### 1.1 Archiver create refuses an existing output

- **What changed.** `create` checks the output path before any work and refuses an existing file of any format, including a dangling symlink, with `AlreadyExists`. The publish step is no-replace too, so a file that appears during the run is never overwritten. `edit` still replaces its own archive. `rename_no_replace` moved from `sevenz.rs` into the shared `writer.rs`.
- **Source.** `crates/flamewm-archiver/src/create.rs`, `writer.rs`, `sevenz.rs`, `edit.rs`; tests in `src/tests/create_edit.rs`.
- **Verify on screen.** Create `x.zip` with any file. Compress the same selection into `x.zip` again from Explorer. Expect a refusal. Run `sha256sum x.zip` before and after: the hash must be unchanged. Then add a file to `x.zip` through the edit action: it must still change (the edit path is unchanged).

### 1.2 Keyboard repeat delay 600 ms

- **What changed.** The Wayland seat's keyboard repeat delay went from 200 ms to 600 ms, for both the saved layout and the default-layout fallback. The rate is still 25 per second. The comment says this matches KDE Plasma's default.
- **Source.** `crates/flamewm-wm-wayland/src/state/mod.rs` (`seat.add_keyboard(…, 600, 25)`).
- **Verify on screen.** In a Wayland text field, hold a letter key. Time from the first keystroke to the first repeated character: expect 550 to 650 ms (was about 200 ms). Holding for 2 s should give about 36 characters (1 + (2 − 0.6) × 25), not about 46. Check an XWayland client too; the delay is seat-wide.

### 1.3 Logout marker location

- **What changed.**
  - The X11 writer creates the marker exclusively with mode 0600 and does not write through an existing link (`crates/flamewm-x11-desktop/src/session.rs`).
  - The session wrapper (`scripts/flamewm-session-wrapper`) and the Wayland session script (`scripts/flamewm-wayland-session`) now choose the marker directory as follows:
    1. `XDG_RUNTIME_DIR`, if it is this user's directory with no group or other access bits;
    2. otherwise `${TMPDIR:-/tmp}/flamewm-runtime-<euid>`, created with mode 0700;
    3. otherwise no marker is set.
  - The old fallback to a shared temp directory is gone. Without a marker, the chain does not treat a stop as a requested logout.
  - The marker is now checked as a regular file, not a symlink.
- **Verify on screen.** Start a session with `XDG_RUNTIME_DIR` unset. Expect a 0700 directory at `${TMPDIR:-/tmp}/flamewm-runtime-$(id -u)`. Expect no `flamewm-logout-*` file directly in `/tmp`. Log out from the menu: the session must end at the display manager with no failure screen.

### 1.4 install.sh has no `main` fallback

- **What changed.** With no `--ref`, the installer reads the latest release tag. If that fails (network error, or no release yet), it stops with an error instead of using `main`. The usage text says so.
- **Error text.** `could not read the latest release tag from $API (network problem, or no release yet). Pass --ref <tag> for a release, or --ref main to build the main branch.`
- **Source.** `install.sh` (usage at about line 41; resolution at about line 542).
- **Verify on screen.** Run `HTTPS_PROXY=http://127.0.0.1:9 ./install.sh --dry-run`. Expect a non-zero exit and the error above. Run `./install.sh --dry-run --ref main`: it must proceed.

### 1.5 Bluetooth toggle errors under rfkill

- **What changed.** When rfkill blocks Bluetooth, a request to change the power state now returns an error: `Bluetooth is blocked by a radio switch (rfkill)`. A request for the current state still returns Ok. The shell turns the failure into a notice.
- **Source.** `crates/flamewm-integrations-linux/src/bluetooth.rs` (about line 1396); `crates/flamewm-shell/src/control_actions.rs` (`failure_notice_title` maps Bluetooth power, discovery and device actions to `Could not change Bluetooth`).
- **Notice rules.** One notice per 10 s; suppressed failures still go to stderr. The notice titles are `Could not change volume`, `Could not change mute`, `Could not change brightness`, `Could not change Bluetooth`, and `Could not remove workspace`.
- **Verify on screen.** `sudo rfkill block bluetooth`. Turn Bluetooth on in quick controls. Expect the notice titled `Could not change Bluetooth` and the toggle not showing as on. `sudo rfkill unblock bluetooth`, then toggle again: it must work.

### 1.6 Portal response match rule

- **What changed.**
  - The match rule now includes `sender='org.freedesktop.portal.Desktop'`.
  - A `Response` is accepted only from the unique name that answered the `OpenFile` call.
  - Request handle tokens are random: `<prefix>_` followed by 16 hex digits from `/dev/urandom`. If no random source can be read, the request fails with an error instead of guessing.
- **Source.** `crates/flamewm-integrations-linux/src/portal_file_chooser.rs`.
- **Verify on screen.** Open a feature that uses the file chooser (wallpaper or theme file pick). Choose a file: it must apply. Cancel once: it must return without waiting for the 300 s timeout. `dbus-monitor` should show the AddMatch rule with the `sender=` clause.

### 1.7 Settings: a transient read failure refuses saves

- **What changed.** Transient I/O errors (EACCES, EIO, EMFILE and similar) no longer quarantine the settings file. Before this change, EACCES was quarantined.
  - The file stays in place.
  - The session runs on defaults and prints one notice.
  - Saves are refused until the file reads again.
  - Bad bytes (not a regular file, not UTF-8, too large, unparsable) are still quarantined as before.
  - A save over a file that cannot be read is refused.
- **Strings.**
  - Load notice (`load.rs`): `flamewm: settings <path> <reason>; not quarantined, using defaults; saving is refused while it cannot be read`. `<reason>` is `unreadable` (EACCES-type) or `could not be read (I/O error)` (EIO-type).
  - Save refusal (`safe_config.rs`, I/O case): `config could not be read (I/O error); refusing to overwrite it`
- **Source.** `crates/flamewm-platform/src/settings/load.rs`, `persist.rs`; `crates/flamewm-api/src/safe_config.rs`.
- **Verify on screen.** With the settings file present, `chmod 000` it as a non-root user and start the desktop. Expect the notice on stderr. Expect no `settings.corrupt-*` file next to it. Change a setting in the settings app: expect a refusal. `chmod 600` the file, change the setting again: the save must succeed and the file must hold the new value.

### 1.8 Xft follows the user's fontconfig

- **What changed.** Draw and measure faces no longer force antialias, hinting or rgba. They follow the user's fontconfig. The A8 text-shadow masks still use greyscale coverage (`rgba=none`), because an 8-bit target cannot hold colour fringes. `FontKey` gained a `gray` field, and an Xft colour cache is capped at 256 entries.
- **Source.** `crates/flamewm-render-x11/src/xft.rs`, `xft/backend.rs`, `xft/backend_mask.rs`, `xft/backend_measure.rs`, `xft/fallback.rs`.
- **Verify on screen.** Set `rgba=rgb` in the user's fontconfig file and restart. Take a screenshot of an Xft text client (for example `xterm`) and zoom to 400%: expect colour fringes on text. FlameWM's own shadowed text must stay grey. Repeat with no custom fontconfig and compare with the previous build.

### 1.9 Clipboard keeps files and PNG up to 16 MiB

- **What changed.**
  - Read order on a new owner: file list (`text/uri-list` or `x-special/gnome-copied-files`), then `image/png`, then text.
  - File lists and PNGs up to 16 MiB (`MAX_ITEM_BYTES`) are kept.
  - History holds up to 20 items and 32 MiB total (was 256 KiB of text).
  - Text reads are still capped at 1 MiB.
  - Owners that advertise a password-manager hint are not kept in history.
  - An explicit clear empties the history.
  - Evicted and cleared items are overwritten before their memory is freed.
- **Source.** `crates/flamewm-clipboard/src/history.rs`, `keeper.rs`, `lib.rs`, `codec.rs`.
- **Verify on screen.**
  1. Copy a file in Explorer, close its window, paste in another folder: the file arrives.
  2. Copy a PNG of 10 MiB in an image app, close the app, paste into an image editor: the image arrives.
  3. Repeat with a PNG over 16 MiB: nothing is kept after the owner closes.
  4. Copy text over 1 MiB, close the owner: nothing is kept.

### 1.10 Cursor scales with output scale

- **What changed.** Named cursors are drawn at device size: `round(nominal × scale)`, clamped to 8 to 256 px. They are drawn 1:1. Each output derives its own device size. XWayland clients get `XCURSOR_SIZE` = nominal × the XWayland scale when sharp mode is on. Native Wayland clients keep the nominal size and are not scaled twice. Decoded shapes are cached per device size, so a cursor shake does not discard them.
- **Source.** `crates/flamewm-wm-wayland/src/cursor.rs` (`device_cursor_size`, `SIZE_RANGE = 8..=256`); `state/mod.rs`.
- **Verify on screen.** Set output scale 1.25 with cursor size 24. In a device-pixel screenshot, the arrow should measure 30 px tall (±2). At scale 2 it should be 48 px. In an XWayland client, `env` should show `XCURSOR_SIZE=30` at 1.25.

### 1.11 Same-folder cut and paste is refused

- **What changed.** A cut-and-paste into the folder the item is already in returns `<path>: already in this folder` and touches nothing. Before this change it would have created a `(copy)` name. Folder comparison follows symlinks. Copy-and-paste in the same folder still creates a `(copy)` name.
- **Source.** `crates/flamewm-desktop-core/src/paste.rs` (`paste_one_with`, `same_directory`).
- **Verify on screen.** In Explorer, cut a file and paste into its own folder: expect the error. `ls` shows no `(copy)` file and the original is intact. Copy and paste in the same folder: a `(copy)` file appears.

---

## 1b. Landed since the last refresh (second pass)

From `git diff` and the untracked files. Not built, tested or run. Each item's verify step is pending a real session.

- **Session log size cap** (`crates/flamewm-api/src/log_cap.rs`). The size is checked before every write. Rotation keeps the current file plus four generations, and the number of session logs is bounded. Repeated lines are collapsed. A line that cannot be written is dropped. Verify: run a log-heavy loop in a session; the log directory stays under the cap and no log file grows past `MAX_LOG_BYTES`.
- **Desktop and shell slot revival** (`crates/flamewm-desktop/src/slots.rs`; `crates/flamewm-shell/src/runtime.rs`, the `shell.quick_control.restart` path). Touched in the diff. The revival logic was not read in full. Verify: restart a desktop widget host or the quick-control host; it comes back with its content, not blank.
- **Usage per-provider backoff** (`crates/flamewm-shell/src/usage_host.rs`). Each provider has its own backoff record, capped at one hour (`USAGE_BACKOFF_CAP`). A provider in backoff does not hold back the others. `Retry-After` handling is still an open decision. Verify: make one provider fail (for example, a bad token); the other providers keep refreshing on schedule.
- **Clipboard owner recheck** (`crates/flamewm-clipboard/src/keeper.rs`). The keeper watches CLIPBOARD owner changes through XFixes and keeps the best content the owner offered. The recheck path was not read in full. Verify: section 1.9 steps.
- **Tray cache pinning.** `crates/flamewm-tray/src/icon_cache.rs`: icons shown by current items are never evicted, and the cache is capped at 1024 entries. Verify: tray icons stay correct with several chatty apps.
- **Settings unknown hotkeys preserved** (`crates/flamewm-platform/src/settings/`). Unknown `hotkey.*` keys from a newer build are kept and written back. A known hotkey action is stored as a hotkey, and validation rejects a known action hidden in the unknown keys. Tests in `settings/tests.rs`, including `parser_preserves_unknown_compatible_keys`. Verify: add `hotkey.futureAction` to the settings file by hand, change another setting in the settings app, and check the key is still there.
- **Finder rank failure** (`crates/flamewm-finder/src/rank.rs`, new). A panicking scan becomes `Reply::Failed(generation)`, and the window stops waiting for that request while keeping the rows on screen. Duplicate-result handling was not read. Verify: run several finder queries in a row; no spinner sticks and no row is duplicated.
- **Explorer refresh cache** (`crates/flamewm-explorer/src/refresh.rs`, `workers.rs`). A live refresh uses a `FactCache` to copy the facts it can vouch for; names known to have changed are re-read. Verify: change one file in a large folder; that row updates and the other rows keep their icons without flicker.
- **Terminal global scrollback budget** (`crates/flamewm-terminal/src/screen/budget.rs`, new). One budget is shared across terminal screens: 64 MiB per screen, 512 MiB total, and a 4 MiB per-screen floor. Verify: open several terminals, produce large output in each, and check the total RSS stays near the budget and scrollback still works.
- **Lock screen, Wayland** (`crates/flamewm-lock/src/`).
  - Frame pacing: `FramePacer` runs only while an animation runs and stops when the lock is idle or obscured. Test: `frame_pacer_wakes_only_while_the_animation_runs` in `run/tests.rs`.
  - Reconfigure: a surface size change calls `reconfigure` (`wayland.rs`).
  - Output removal: a removed output calls `remove_output` (`wayland.rs`).
  - Three same-size outputs no longer exhaust one buffer set (`SlotRing::has_free`). Seat and zero-size handling: see the latest worker report; not confirmed here. Verify: handover section 2, A items 1 to 4.
- **Reactor live-interest bus fd** (`crates/flamewm-dbus-reactor/src/lib.rs`, `crates/flamewm-reactor/src/lib.rs`). The D-Bus socket fd is registered with the reactor for read interest, and for write interest while output is pending (see the comment near `lib.rs` line 300). Registered I/O is handed to calloop. Verify: a D-Bus-driven widget (tray item, notification, Bluetooth state) updates when its signal fires, with no poll delay; idle CPU stays flat.
- **D-Bus wake signal.** `BusPump::wake_reactor` sends a `Wake` signal on `/org/flamewm/DbusReactor` (interface `org.flamewm.DbusReactor`). The pump ignores any wake that is not its own (path, interface, member and sender are checked). Source: `crates/flamewm-dbus-reactor/src/lib.rs`. Verify: idle desktop; trigger a tray change; the widget updates at once. Restart a D-Bus service a widget reads; the widget reconnects.
- **Lock: Wayland relaunch retry.** At the three-per-60 s relaunch limit, a locked session keeps its locker. The supervisor re-checks every `RELAUNCH_RETRY_DELAY` (5 s) and never unlocks. Source: `crates/flamewm-wm-wayland/src/session_lock.rs` (constant at about line 962; pure model test beside it); comment in `drm/init.rs` about line 1021. Verify: handover section 2, A (lock), plus a relaunch-limit scenario if one can be forced. Not run.
- **Lock: wallpaper sharing.** The `shareWallpaper` setting crops one root-sized background across outputs (`crates/flamewm-lock/src/document/wallpaper.rs`, `shared_root_background`; setting in `crates/flamewm-lock/src/settings.rs`). Decoded covers sit in a bounded raster cache. Verify: three outputs with sharing on show one continuous image; with it off, each output shows its own cover. Not run.
- **Lock: seat handling (Wayland).** Pointer and keyboard are acquired when the seat advertises each capability and released when it withdraws it (`crates/flamewm-lock/src/wayland.rs`, `seat.rs` `capability_change`). A guard avoids a keyboard request to a seat that never advertised one. Verify: unplug and replug the keyboard while locked; typing reaches the password field. Not run.
- **Notification history bound.** Persisted text is capped at 256 KiB (`MAX_HISTORY_TEXT_BYTES`); the oldest entries are evicted to meet it and at least one entry is kept. Muted apps are capped at 64 (`MAX_MUTED_APPS`). Entry capacity is set at construction. Source: `crates/flamewm-integrations-linux/src/notification_history.rs`. Verify: send many long notifications; the history stays within the cap and the newest entries remain. Not run.
- **Idle wakeups.** The lock frame pacer stops when the saver leaves the Ribbons phase, so a past deadline no longer keeps the reactor on a zero timeout (`crates/flamewm-lock/src/run/idle.rs`). App catalog revalidation is 30 s when polled (was 5 s) and 300 s while the inotify watch is active (`crates/flamewm-shell/src/app/dock.rs`). Commit `e12717b32` ("perf: remove throttles and idle wakeups") is already in HEAD. Verify: two minutes idle with nothing animating; sample CPU per process. No gain is claimed.
- **Icon theme inotify watch.** Icon-theme index changes are watched with inotify, with a stat fallback (`crates/flamewm-integrations-linux/src/icon_theme/watch.rs`, modified; comment at `crates/flamewm-shell/src/icon_loader.rs` about line 424). The index is rebuilt off the UI thread and swapped in on receipt. Verify: install or change an icon theme while the shell runs; icons update without a restart. `watch.rs` was not read in full. Not run.
- **Desktop launcher worker.** New file `crates/flamewm-desktop/src/launcher_jobs.rs` (untracked). One worker thread (`flamewm-desktop-launchers`); requests coalesce per path; results apply on the flush turn; a per-path generation stops a burst on one file from cancelling another's read. A double-click on an unread launcher is held in `DesktopState::deferred_open` and runs when the read lands. The open path's trust check and spawn run on the `flamewm-desktop-open` worker (`crates/flamewm-desktop/src/events.rs`). Verify: handover section 2, D.2a to D.2d. Known: a new launcher shows its file name and no icon for a few ms. Pure tests: `cargo test -p flamewm-desktop launcher_jobs`. Not run.

---

## 1c. Late work (third pass)

From the code, read this pass. Not built, tested or run. Each item's verify step is pending a real session.

- **Desktop launcher deferred-open expiry** (`crates/flamewm-desktop/src/launcher_jobs.rs`, `refresh.rs`). A double-click on a launcher that is not yet read is held for at most 5 s (`DEFERRED_OPEN_MAX_WAIT`). After that it is dropped and the report `launcher was still being read: <path>` is shown; it does not open late. Verify: on a stalled mount, double-click a launcher; after about 5 s expect the report and no window. Pure test: `cargo test -p flamewm-desktop launcher_jobs`.
- **Terminal deferred history load** (`crates/flamewm-terminal/src/app/selection.rs`, `suggest.rs`). A deferred history open removes secrets the same way an eager open does, and builds no suggestions until the first refresh. The store loads on the first suggestion lookup, and a paste can trigger that lookup. Verify: open a terminal, type a prefix, and check that suggestions appear. Then paste first and check that suggestions still appear afterwards.
- **Clipboard read order.** A new owner is read as file list, then `image/png`, then text. Verify: section 1.9 steps 1 to 4.
- **Shared wallpaper resolver** (`crates/flamewm-render-core/src/backdrop.rs`, `desktop_source`). Every consumer that blends over the desktop resolves the layer through this one function. It repeats the rule in `flamewm-desktop` `source_for_settings`, so the two must agree. Verify, with translucent windows over each source: `custom` (an image), `default` (the bundled image) and `solid` (a colour). In each case the blur behind the window must match the desktop on screen.
- **Solid backdrop** (`DesktopSource::Solid`; Wayland `SolidKey::Backdrop`, `crates/flamewm-wm-wayland/src/render/mod.rs`). The solid desktop is a flat colour. Verify: with `solid` set to a strong colour, a translucent window's blur takes that colour, not the previous wallpaper's.
- **Explorer index release** (`crates/flamewm-explorer/src/lib.rs`, `switch_tab`). Switching tabs drops the listing, path index and filter cache of the tab left behind. Its path, scroll and selection stay, and its search results are dropped. Verify: open two tabs in a large folder, switch between them, and check that the rows, scroll and selection come back correctly after switching back.
- **Startup timing spans, opt-in `FLAMEWM_PROFILE=1`.** Read by `flamewm-profiler`; spans are in `flamewm-render-x11`. Verify: with the variable unset, no spans are logged; with `FLAMEWM_PROFILE=1`, the startup spans appear in the log.
- **Open item: explorer/terminal ~500 ms open is still unexplained.** Test first (handover section 2, D.8): add the timing check and read the spans before any fix.

---

## 1d. Archiver and settings (fourth pass)

From the diff, checked by reading the code and its unit tests. Not built, tested or run. Each verify step is pending a real session. `$WORK` is a scratch folder you make for the test.

- **Archiver cancel no longer publishes or overwrites** (`crates/flamewm-archiver/src/writer.rs`, `sync_and_rename`; `create.rs`; `edit.rs`). The cancel flag is read again after the `.partial` is synced and before it is renamed into place. A cancel seen there returns `Cancelled`; the partial is removed and the existing archive is untouched. A cancel that arrives after that check is not honoured: the publish still goes through.
  - Verify on screen: in `$WORK`, make `big.zip` with many files and `sha256sum big.zip > before`. Remove one entry with the edit action and press Cancel while the job runs. `sha256sum -c before` must pass, and `ls -a` must show no `.partial` file. Then cancel a new create to `new.zip`: no `new.zip` may appear.
- **Compressing onto an existing archive is refused, and the window asks for another name** (`writer.rs`, `refuse_existing`; `create.rs`, `create_inner_with`, before any work; `crates/flamewm-archiver-app/src/window.rs`, `NamePrompt`, `open_name_prompt`). Any existing path refuses, including a dangling symlink. The status line reads `Name taken, type another: <name>  Enter creates, Escape cancels`, and the same selection is kept. Only a plain file name is accepted (no `/`, not `.` or `..`).
  - Verify on screen: with `x.zip` present, `sha256sum x.zip > before`. Compress the same selection to `x.zip`: the prompt appears, and `sha256sum -c before` passes. Press Escape: the prompt closes and no new file appears. Compress again, type `x2.zip`, press Enter: `x2.zip` is created and `x.zip` is unchanged.
- **Cancellable listing, with wake coalescing at 34 ms** (`crates/flamewm-archiver/src/visit.rs`, `visit_until`, `list_cancellable`; `crates/flamewm-archiver-app/src/window.rs`, `ListingSink`, `WakeThrottle`, `PROGRESS_INTERVAL` = 34 ms). Each listing pass has its own cancel flag. Opening another archive, resuming a listing, or closing the window cancels the running pass; a 7z pass kills its `7z l` child. Batches are never dropped or reordered. Only the wake byte is coalesced, to at most one per 34 ms; a held-back wake is sent by a trailing helper, and the closing reply always wakes the window. Replies from a superseded pass are dropped by generation.
  - Verify on screen: open a large archive (tens of thousands of entries), then open a small archive before the first finishes. The list must show only the small archive's entries. Keys and the pointer must stay responsive while the large one loads. Not timed.
- **Faster paging of huge archives** (`crates/flamewm-archiver-app/src/lib.rs`, `stream_entry_batches_from`; the resume path in `window.rs`). Before, each batch past the loaded prefix re-walked the archive from the start. A resume now walks the archive once, skips the loaded prefix, and sends batches at their absolute offsets.
  - Verify on screen: open a huge zip, press End, then page down a few times. Pages must appear in order, with no row repeated or missing. The final row count must equal `unzip -Z1 x.zip | wc -l`. Speed is not measured; compare with the previous build if you have one.
- **Editing through a symlink keeps the link** (`crates/flamewm-archiver/src/edit.rs`, `edit_target`). A symlinked archive resolves to its target, so the publish rename replaces the target, not the link. A dangling link fails before anything is written. Covered by `edit_through_symlink_rewrites_target_and_keeps_link` in `crates/flamewm-archiver/src/tests/create_edit.rs`.
  - Verify on screen: in `$WORK`, `ln -s x.zip link.zip`, then remove an entry through `link.zip`. `test -L link.zip && readlink link.zip` must print `x.zip`, and the entry must be gone when `x.zip` is listed.
- **Editing keeps the mode and owner; xattrs are not copied** (`edit.rs`, `create_partial`, `kept_mode`). The partial is created with the original's owner, group and mode before any byte is written. A non-root user who cannot give the file to another owner or group keeps their own value for that part. Set-id bits go when either is lost; group bits go when the group is lost. The diff has no extended-attribute or ACL copy code, so those are not carried over.
  - Verify on screen: `chmod 640 x.zip`, then `stat -c '%a %U:%G' x.zip`. Edit the archive, then run the same `stat`: the output must match. Any `user.*` xattr set on `x.zip` (where the filesystem allows it) is expected to be gone afterwards; that is a known loss.
- **Settings: a failed immediate write keeps earlier pending changes** (`crates/flamewm-platform/src/services/settings_persist.rs`, the `Command::WriteNow` arm). The path used to clear the debounced text before writing, so a failed write lost the earlier change. Now the older text stays pending and is retried on the backoff; a later write that succeeds supersedes it. Covered by `failed_write_now_keeps_older_pending_text_for_the_retry`.
  - Verify: not reproducible by hand in the app. The unit test is the check, pending a run (`cargo test -p flamewm-platform`, not run here).
- **Open: `flush_settings` still drops pending text on failure.** `Command::Flush` in `settings_persist.rs` takes the pending text and does not restore it when the write fails. `flush_settings` (`crates/flamewm-platform/src/host.rs`) has no production caller; only `crates/flamewm-control-core/tests/platform_control.rs` calls it. Nothing to check on screen.

---

## 2. Other user-visible changes found in the diff

These were not on the known list. Items marked "from diff" were read from the code and comments only; their behaviour was not run.

- **Notifications: suppressed replacement sends a close signal.** A replacement that is suppressed now emits `NotificationClosed` (reason Dismissed) for the replaced id. Source: `crates/flamewm-integrations-linux/src/notifications.rs`. Verify with `gdbus monitor --session --dest org.freedesktop.Notifications` while sending a suppressed `notify-send --replace-id`: a `NotificationClosed` follows.
- **App catalog: inotify watch.** An inotify watch on application directories (`crates/flamewm-applications/src/catalog_watch.rs`, new) drives catalog invalidation. Revalidation spacing (`crates/flamewm-shell/src/app/dock.rs`): 30 s when polled (was 5 s), 300 s when the watch is active. Verify: add a `.desktop` file to an application directory; it should appear in the launcher within about 1 s. Remove it; it should disappear.
- **Trash: no overwrite.** A Trash entry with the same name is refused with `Trash entry already exists`; failures read `move item into Trash: <error>`. Source: `crates/flamewm-desktop-core/src/trash.rs`. From diff: verify by trashing two files with the same name.
- **Cross-device move keeps the original on failure.** If a later step fails, the message reads `moved to <dest>, but <reason>; the original is kept at <path>`, and the original is not deleted. Source: `paste.rs`. From diff.
- **Window drag and resize.**
  - When the titlebar band is not drawn, the drag anchor scales with the frame fraction.
  - A resize that starts on a maximized window first restores the pre-maximize placement, then measures from there.
  - Source: `crates/flamewm-wm-wayland/src/state/mod.rs`, `model.rs`, `input/pointer.rs`.
  - Verify: maximize a window, drag its edge. It restores to its previous size and follows the pointer.
- **XWayland: `Xft.dpi` merged, not replaced.** `Xft.dpi` = round(96 × scale) is written into `RESOURCE_MANAGER` by merging. Other lines, such as `Xcursor.size`, are kept. The line is removed only if FlameWM wrote it, at scale 1.0. Reads are capped at 64 KiB. Source: `crates/flamewm-wm-wayland/src/xwayland.rs`. Verify: `xrdb -query` before and after scale 1.5: `Xft.dpi: 144`, other lines unchanged.
- **Terminal.**
  - The cursor is hidden while the child program hides it, and not while scrolled back.
  - CUU, CPL, CUD and CNL stop at the scroll region edge.
  - The window title is re-read only after a key press or focused-pane output.
  - Source: `crates/flamewm-terminal/src/screen.rs`, `app.rs`, `view.rs`.
- **Screencast.** A started session with a connected consumer is kept alive on a static screen. Idle sessions still end. Source: `crates/flamewm-screenshot/src/screencast.rs`. From diff.
- **D-Bus hosts reconnect.** Tray, notifications, polkit and Bluetooth hosts reconnect with backoff instead of staying down for the session. Source: `crates/flamewm-shell/src/startup.rs`. From diff.
- **DRM resume keeps retrying.** After the bounded retry schedule, kept-fd resume and rebuild retries continue at the idle delay, so the display does not stay paused until a VT switch. Source: `crates/flamewm-wm-wayland/src/drm/resume.rs`. From diff.
- **Wayland selection reads.** A selection source that is idle for 2 s, or still sending after 10 s, is dropped. Source: `crates/flamewm-wm-wayland/src/protocols/clipboard.rs`. From diff.
- **Audio helper.** After 5 failed settings-watch retries, the equalizer settings are no longer watched. Log lines: `settings watch read failed (n/5)`, `settings watch abandoned`. Source: `crates/flamewm-audio-helper/src/main.rs`. From diff.
- **Audio helper: writer-reaped crash arms the retry.** When the writer thread reaps a crashed helper before the reader sees EOF, the backoff is armed and Unavailable is published, as the reader path already did. Previously the next request respawned at once with no backoff. Source: `crates/flamewm-integrations-linux/src/audio_helper.rs` (`ensure_session`, `deliver`; test `writer_reaped_crash_arms_retry_instead_of_respawning`). Not compiled or run: no cargo build by request.
- **Settings startup sweep.** Orphaned `settings.<pid>.<seq>.tmp` files older than 10 minutes, whose pid is dead, are removed at startup. Source: `crates/flamewm-platform/src/settings/`. From diff.
- **Lock screen refuses to start without a usable authentication service file.** If the `flamewm-lock` service file is missing or lacks the needed rules, the lock prints `flamewm-lock: PAM service \`flamewm-lock\` is missing, or lacks auth/account rules or an include, in /etc/pam.d or /usr/lib/pam.d; refusing to lock` and exits 78 (`LOCK_REFUSED_EXIT_CODE`) after taking its instance lock and before any grab. The X11 supervisor treats 78 as "end, do not respawn"; every other failure exits 1 and is respawned. Source: `crates/flamewm-lock/src/main.rs` (about line 116), `crates/flamewm-session-core/src/lib.rs`, `crates/flamewm-x11-desktop/src/lock.rs` (about line 911). Verify: rename the service file, run the locker: expect that line and exit 78; restore it, and the lock must appear. (Earlier text said exit 1 with a different message; corrected.)
- **Lock: shm buffers.** Shm buffers are now memfd-backed, not created in the shared temp directory. Source: `crates/flamewm-lock/src/wayland.rs`. Internal, but visible in `ls /tmp` after a lock.
- **Remote files: POSIX fallbacks.** Remote upload and listing use a POSIX `sh` path when the host lacks GNU `ls`, so BSD and macOS hosts no longer need `mv -T`. POSIX `ls -lAn` rows carry no epoch, so their modified time shows as unknown (0). Source: `crates/flamewm-remote-fs/src/shell.rs`, `entry.rs`. Parser tests exist in `entry.rs`; nothing was run. **Untested on BSD or macOS.** Verify: upload to and list a folder on one of them.
- **Wayland text-input v3 is new.** `zwp_text_input_manager_v3` is advertised (`crates/flamewm-wm-wayland/src/handlers.rs`). The input-method manager is still not advertised, as at HEAD, so there is no input-method regression. Verify: `wayland-info` lists the text-input v3 global and no `zwp_input_method_manager_v2`.
- **Signal subscriptions narrowed** in settings and shell: fewer change signals are subscribed to. From diff; not run.
- **Performance changes (from diff; not measured).** control-wire, shell taskbar ticks, power CPU sampling, screenshot, terminal combining marks, desktop theme chain. No timing was taken, so no gain is claimed. Measure with the scoped perf method before claiming one.
- **Dependency.** `Cargo.lock` adds `rustix` to `flamewm-api` and `flamewm-assistant-core`. The assistant-core entry now reads `"rustix 1.1.6"`, as the lock holds two rustix versions. Not yet re-checked with `cargo metadata --locked`. See `OVERNIGHT-HANDOVER.md`.

Not examined line by line, so no user-visible change is recorded: `flamewm-desktop/src/wallpaper_loader.rs`, `flamewm-explorer/src/app/projection.rs`, `flamewm-image-core/src/decode_cache.rs`, render-core layout and paint internals, `drm/outputs.rs`, `flamewm-api/src/log_cap.rs` (write batching; rotation points are unchanged by design), `flamewm-api/src/resource_status.rs`.

Not found in this diff: a render format version change (`FORMAT_VERSION`) and a new `FLAMEWM_*` environment variable other than the logout marker. The existing render format v11 row in `VERIFY-REAL-REGRESSIONS.md` is not part of this workspace diff.

---

## 3. Open items

- No build or test has been run on this diff. Every verify step needs a build and a run on a real session.
- The working tree changed during the read. Re-check the file list before acting on this record.
- The "From diff" items above have not been run.
- Remote-fs POSIX fallbacks are untested on BSD and macOS hosts.
- Settings: `flush_settings` still drops pending text when its write fails; no production caller (section 1d).
- Scope header counts were refreshed in the docs pass (338 files, +20911 / -5185); re-run `git diff --shortstat` before relying on them.
- No change entry yet for `wake_timer.rs`, `event_errors.rs`, `client_min.rs`, `effective_cow_tests.rs` or `agent_registration.rs`. `xdnd/incr.rs` and `child_wait.rs` appear only in the scope list. Handover section 4.1 lists them.
- `docs/VERIFY-REAL-REGRESSIONS.md` line 33 has the portal match-rule row (checked by reading, docs pass).

## 4. Fifth pass (finder, pairing, agents, polkit, audio)

- Finder app ranking (`crates/flamewm-finder/src/quick.rs`, `rank_apps`): one scratch buffer is reused across apps, so a keystroke no longer allocates three times per app. Ranking and scores are unchanged; pure test `reused_buffers_score_like_fresh_ones_and_fold_like_to_lowercase`. Not compiled.
- Pairing and password prompts only answer the request shown (`crates/flamewm-shell/src/runtime/bluetooth_surface.rs`).
- Bluetooth agent registration is asynchronous (`crates/flamewm-integrations-linux/src/bluetooth_agent.rs`).
- Polkit re-registers after a service restart and clears the old cards (`crates/flamewm-shell/src/runtime/polkit_surface.rs`).
- Audio helper retry race: a crash reaped by the writer arms the retry before respawn (`crates/flamewm-integrations-linux/src/audio_helper.rs`); see 1b.

---

## 4b. Sixth pass (later today, after the docs pass)

From `git diff --stat refs/overnight/27-0001` and `git diff refs/overnight/27-0942` (the docs pass matches roughly that snapshot). Not built, tested or run. No git mutation. Each verify step is pending a real session. Items are in the order of the handover's section 2 E.

- **Titlebar crop fixed (the 0.2.78 bug).** `crates/flamewm-wm-wayland/src/render/titlebar.rs` (bar element build, about line 679). The render element now names its source rectangle as the device-pixel bar size (`device_bar_size`). Without a source, smithay took it from the logical size: only the top-left 1/scale of the device buffer showed, magnified, and the controls were cropped off the bar.
  - Verify on screen: at scale 1.0, 1.25 and 2, each titlebar shows its full width and every button, the text is not magnified, and the edges are sharp. Compare with a 0.2.78 frame.
- **Titlebar blur and transparency: cause not found.** The diff touches nearby code, but nothing in it is an identified cause. `GLASS_FLAT` in `render/mod.rs` has a new comment (true only until the first settings commit; the code is unchanged). The blur test comment in `render/blur/pass.rs` now says 3 passes (comment only). `stable_solid` saturates its cache clock instead of renumbering.
  - Verify on screen: `reduceTransparency` off, a translucent window over a busy wallpaper at 1.0 and 1.25. Capture the bar and the body and check the blur is present and the bar's alpha matches the body. Not reproduced yet.
- **Drag lag: work removed, not measured.**
  - `crates/flamewm-wm-wayland/src/input/move_feedback.rs` (`needs_scene_rebuild`, now 3 arguments): in fast mode a snap ring that moves, appears or vanishes no longer forces a scene rebuild. A snap-zone crossing no longer costs two builds.
  - `input/buttons.rs`: a release clears `pending_configure` for the moved window, so the paint flush does not repeat the final configure.
  - `crates/flamewm-shell/src/app/dock.rs`: drag motion takes the edge from the frame, not from settings, so the pinned list is not rebuilt on each motion.
  - No gain is claimed. Verify on screen: drag a window across a snap zone with `FLAMEWM_PROFILE=1`, and compare per-motion time with a 0.2.78 build.
- **Notifications.**
  - `crates/flamewm-integrations-linux/src/notifications.rs`: expiry, dismiss, action and the new `close_active` share one close path (remove, UI close, `NotificationClosed` with the reason). Section 2 covers the suppressed-replacement signal.
  - `crates/flamewm-shell/src/notification_center.rs`: a secondary-button release on a toast card no longer dismisses it (`is_secondary_dismiss` and `DISMISS_ACTION` are removed). This is a behaviour change. Verify: right-click a toast; it must stay. Confirm this is intended.
  - Buttons of an inactive toast are hidden at projection time (`hide_inactive_actions` is removed); its row text stays.
  - **Do Not Disturb replacement popups: open design question (owner).** No line in this diff mentions Do Not Disturb. Decide what a replacement suppressed by Do Not Disturb should show.
- **Lock instance file.** `crates/flamewm-lock/src/instance.rs`: the lock file opens with stricter flags and is created private; a unit test covers an unusual file at the lock name. Verify: start the lock twice; the second start refuses as before; `stat -c %a` on the lock file reads 600.
- **Polkit agent restart.** `crates/flamewm-integrations-linux/src/polkit_agent.rs`: when polkitd restarts, a registration still in flight is kept instead of being sent again. Verify: section B.3 of the handover.
- **Shared HTTP helper and bounded child wait (new, untracked).**
  - `crates/flamewm-api/src/curl_get.rs`: one bounded GET through the system `curl`, with time and size limits. `crates/flamewm-shell/src/weather_provider.rs` now calls it. The usage fetcher was not checked in this pass.
  - `crates/flamewm-api/src/child_wait.rs` and `crates/flamewm-settings/src/child_wait.rs` are two copies of a bounded wait for short helpers. Consolidate later.
  - Verify on screen: weather refreshes and shows data; the font list and GPU row in settings still fill.
- **Changed, not read in full (verify only).** `crates/flamewm-shell/src/weather_auto.rs`, `weather_host.rs`, `quick_controls/host/*`, `crates/flamewm-shell/src/settings_projection/palette.rs` (96 lines removed).
- **Compile risk (none compiled).** Callers of `needs_scene_rebuild` (arity changed from 4 to 3). `device_bar_size` in `titlebar.rs`. `has_windows_for_app` (moved to `crates/flamewm-shell-core/src/dock.rs`, imported in `flamewm-shell`).
- **Pending, carried forward.**
  - 0.2.78 titlebar crop: fixed in `titlebar.rs`, not built.
  - Titlebar blur and transparency: cause not found.
  - Do Not Disturb replacement popups: open design question.
  - Drag lag: needs live measurement.
  - Explorer and terminal ~500 ms open: unproven (handover section 2 D.8).

---

## 4c. Seventh pass: since the docs pass

Read from the snapshot diffs `git diff refs/overnight/27-0942 refs/overnight/27-1024` (six snapshots: 27-0956, 27-1001, 27-1005, 27-1011, 27-1017, 27-1024; 192 files, +5357 / -2249, docs included). The tree at 27-1024 has the same docs as this record. The 27-1024 to working-tree diff is not used: untracked files show as deletions there. Not built, tested or run. No git mutation.

**4c.1 Titlebar transparency: finding (owner read; not reproduced on screen).**
- With the custom-surface switch off (`surfaceCustom` = false), a stored `surfaceOpacity` of 12 is ignored and the default of 75 applies. The default is `DEFAULT_GLASS_OPACITY` (`crates/flamewm-api/src/settings_groups.rs`, line 48). The surface fill takes the theme colour when the group is not custom (`crates/flamewm-ui-core/src/surface.rs`, `surface_fill_with`, about line 71).
- Mismatch to check: `glass_opacity_from_settings` (`crates/flamewm-ui-core/src/glass/settings.rs`, lines 180 to 199) chooses between `surfaceOpacity` and `glassOpacityPercent` by `glassCustom`, not `surfaceCustom`. Two different switches decide the one value.
- Blur absence: still unexplained. Nothing in this pass identifies it.
- Verify: HANDOVER section 2, F.1. Do not change the default until a frame shows the path.

**4c.2 Popup backdrop crop fix (27-0956).** `crates/flamewm-render-x11/src/surface_controller/backdrop_shape.rs`. The root size is read once per popup show and passed to `capture_popup_rect(root, rect)` and to the desktop fallback (`desktop_backdrop_in_root`). Before, the containment check and the fallback could each read the root size.
- Verify: a menu or flyout at the right and bottom edges, at scale 1.0 and 1.25. The backdrop covers the whole popup with no cropped or uncovered strip. Not run.

**4c.3 X11 scoped text layout: design left unapplied.** Needs a compiler to apply and check. No code for it was found in the tree. The design file was not found in the working tree or in snapshots 27-0942 to 27-1024, so the design must be re-attached before anyone applies it. The X11 text-path changes in this window are the atom cache and the lazy core-font load (4c.5), not layout.

**4c.4 Settings XDG pages still synchronous.** These pages call `ApplicationSettings::from_environment()` on the UI path:
- `crates/flamewm-settings/src/startup_page.rs` (lines 45, 51, 134, 140, 146)
- `crates/flamewm-settings/src/file_manager.rs` (lines 26, 81)
- `crates/flamewm-settings/src/default_apps_page.rs` (line 282)
- `crates/flamewm-settings/src/xdg_cache.rs` (line 65)
- `crates/flamewm-settings/src/app_impl_1.rs` (line 2510)

`flamewm-settings-core` (`xdg_applications.rs`, `xdg_startup.rs`) was changed in this window, but the callers were not. Needed: a new `SettingsJob` in `crates/flamewm-settings/src/settings_jobs.rs` that loads off the UI thread and posts the result. Not applied.

**4c.5 Wayland and X11 behaviour changes needing on-screen checks.** Each is from the code and comments only.

Wayland:
- Secondary outputs re-apply their saved scale when it differs (`crates/flamewm-wm-wayland/src/control/service.rs`, `secondary_scale_change`; the XWayland client scale is re-synced after). Check: two outputs with different saved scales; change one; the other follows. XWayland follows the largest output scale.
- Output brightness rewritten (`output_brightness.rs`, `drm/outputs.rs`; `flamewm-integrations-linux/src/ddc_brightness.rs`). Check: brightness keys and OSD on each output, on a DDC monitor and on a panel.
- Drag and resize: `input/move_feedback.rs`, `input/pointer.rs`, `input/buttons.rs`, and the new `geometry_hold.rs`. Check: drag across a snap zone; resize a maximized window; no jump, no stuck size.
- Focus: `state/focus.rs`, `state/outputs.rs`. Check: click-to-focus across outputs; keys go to the focused window.
- Dock and popup backdrop: `render/dock_backdrop.rs`, `render/backdrop.rs`. Check: blur matches the desktop.
- Clipboard: `protocols/clipboard.rs`. Check: copy from a native client, paste into XWayland, and back.
- Session: `scripts/flamewm-wayland-session` (+32). Check: login, logout, and a restart of the desktop.

X11:
- Atom cache per display (`crates/flamewm-render-x11/src/app/mod.rs`, `intern_cached`, `forget_atoms_for_display`; callers in `surface_controller/dock.rs`, `app/live_backdrop.rs`; purge on drop in `app/mod.rs` and `surface_controller/teardown.rs`). Check: dock band and desktop-frame properties still update after a WM restart.
- XInput raw-press opcode cached per display (`surface_controller/raw_press.rs`). Check: pointer press on a window still starts a drag.
- Core fonts load on first use (`app/mod.rs`, field `fonts` is now a `OnceCell`; `app/render.rs`, `font_for_size`). Check: a window that draws without Xft still shows text.
- Application fonts registered once per process (`xft/fonts.rs`, `register_application_fonts`). Check: fonts from `FLAMEWM_RENDER_FONT_FILES` render.
- Stacking and switching: `wm/publish.rs`, `wm/stack_layer.rs`, `wm/window_ops.rs`, `wm/switcher.rs`, `wm/keyboard_grab.rs`, `wm/transition.rs`. Check: Alt-Tab order, stacking after a restack, the switcher closes on release.
- X error handling: `crates/flamewm-wm-x11/src/wm/event_errors.rs` (new and large). Check: a client that dies mid-operation does not end the WM, and the log shows lines, not a flood.
- Native image resampling rewritten (`crates/flamewm-render-x11/src/native/image.rs`). Check: icons and wallpaper thumbnails are smooth, with no edge fringe.

Both:
- Text wrapping (`crates/flamewm-render-core/src/text_layout.rs`, a streaming wrap replaces the greedy word fill for wrapped text). Check: wrapped labels, tooltips and settings text in Settings, Explorer and the shell. No lost words, no broken line at a paragraph end.

**4c.6 Security items (neutral wording).** Several hardening changes in this window cover helper-process spawning, session environment setup, lock state and file handling, and remote-file cancellation. Details are not recorded here. Verify through the on-screen checks in HANDOVER section F and the sections already listed.

**4c.7 Other changes in the window (from the snapshot diffs; not run).**
- Vendored smithay: `third_party/smithay/FLAMEWM-PATCH.md` (+13) and `third_party/smithay/src/backend/renderer/utils/wayland.rs` (+48). A patch to a vendored crate, so the first compile must cover it.
- Settings `child_wait` copy removed. The three callers (`app_impl_2.rs`, `render_backend_row.rs`, `installed_fonts.rs`) use `flamewm_api::child_wait::wait_until`. This closes the "two copies" note in 4b. New modules: `settings/src/output_hold.rs` (lib.rs line 59) and `settings_write_gate_tests.rs` (line 258). `installed_fonts.rs` rewritten.
- Usage and weather: `flamewm-usage/src/fetch.rs` (+94 in one window) now calls `curl_get`, so the usage path is no longer unchecked (4b). `weather_auto.rs`, `weather_host.rs` changed. Check: usage and weather refresh and show data.
- Equalizer rewritten (`flamewm-audio-helper/src/equalizer.rs`). Check: EQ on and off, and a preset, change the sound.
- Paste (`flamewm-desktop-core/src/paste.rs`). Check: cut and paste on one device and across devices; the same-folder refusal (1.11).
- Explorer (`jobs.rs`, `lib.rs`, `remote.rs`, `view.rs`, `app/input.rs`), terminal (`screen/history.rs`, `screen.rs`, `scroll.rs`, `app/pointer.rs`). Check: tab switch; remote folder listing; scrollback and mouse.
- Shell and quick controls (`quick_controls/host/*`, `notification_center.rs`, `osd.rs`, `projection/network.rs`, `bluetooth_dialog.rs`, `polkit_dialog.rs`, `settings_projection/palette.rs`). Check: quick-controls host restart; Bluetooth dialog.
- Lock (`secret.rs` new, `keys.rs`, `ribbons.rs`, `run/tick.rs`, `x11.rs`, `instance.rs`). Check: unlock on each output.
- Tray (`flamewm-tray/src/watcher.rs`), task manager (`flamewm-task-manager`), notification history (`notifications/parse.rs`, `notification_history.rs`). Check: tray items appear and vanish; task list refreshes.
- Image and capture: `flamewm-image-core` (`png.rs`, new `ico.rs`), `flamewm-imageviewer/src/decode.rs`, `flamewm-screenshot` (`wayland.rs`, `capture.rs`, `screencast/stream.rs`). Check: PNG and ICO display; full and region capture on Wayland and X11.
- Assistant (`flamewm-assistant-core` `download.rs`, `process.rs`, `speech.rs`; `flamewm-assistant/src/model.rs`). Check: voice setup and one model download.
- Remote files (`flamewm-remote-fs` `cancel.rs` new, `client.rs`, `transport.rs`). Check: a cancelled remote copy stops.
- Reactor and subprocess (`flamewm-reactor/src/lib.rs`, `child_pipe.rs`, `flamewm-platform/src/subprocess.rs`). Check: idle CPU is flat; child processes are reaped.
- Control bus (`flamewm-control-dbus/src/lib.rs`). Check: one control call from a script.
- Session (`flamewm-session` `session_env.rs`, `autostart.rs`; `flamewm-session-core` `diagnostics.rs`). Check: each autostart entry starts once.
- Render core (`model/document.rs`, `layout/engine.rs`). Covered by the text-wrap check above.
- Tracked files still differ from 27-1024 in a few places (settings, lock, shell, wm-wayland, wm-x11). Re-take with `git diff --stat refs/overnight/27-1024` before relying on the list.

---

## 5. Corrections log

Earlier notes that this record has superseded. Kept so the history is not lost.

- **Scope counts.** Earlier: 306 tracked files modified (`+17967 / -4553`) and 15 untracked paths. Docs pass: 338 modified (`+20911 / -5185`) and 16 untracked (adds `agent_registration.rs`).
- **Untracked list.** `crates/flamewm-desktop/src/launcher_jobs.rs` was missing from an earlier list and has been added. `agent_registration.rs` was missing from every list until the docs pass.
- **Lock refusal.** Earlier notes said exit 1 with different message text. It is exit 78 (`LOCK_REFUSED_EXIT_CODE`), with the message in section 2 and in 1b.
- **Held double-click on an unread launcher.** Earlier notes said it stays held until the read returns. It expires after 5 s and reports `launcher was still being read` (1c). The earlier wording is replaced.
- **Archiver create-refusal.** Earlier notes said it was not surfaced in the GUI. It is: the window opens a name prompt (1d).
- **Installer.** Earlier notes had the installer falling back to `main`. It no longer does (1.4).
- **Cargo.lock.** The `flamewm-assistant-core` rustix line was corrected to `"rustix 1.1.6"`. Confirmed by reading `Cargo.lock` in the docs pass; `cargo metadata --locked` has not been run.
- **Commit subject.** Earlier notes named the commit "remove throttles and idle wakeups". Its subject is "perf: remove throttles and idle wakeups" (`e12717b32`, in HEAD).
- **Portal match-rule row.** Earlier handover listed it as "confirm it exists". It is present at `docs/VERIFY-REAL-REGRESSIONS.md` line 33.
- **Settings child_wait (4b).** "Two copies" is now one: the settings copy is removed and its callers use `flamewm_api::child_wait::wait_until` (4c.7).
- **Scope counts (sixth pass).** The docs-pass counts (338 / +20911 / -5185, 16 untracked) are superseded by 385 / +21038 / -5883 and 18 untracked, from `git diff --stat refs/overnight/27-0001`. The tree is still moving.
