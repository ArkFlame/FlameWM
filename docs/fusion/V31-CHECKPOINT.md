# V31 checkpoint (source-only; SOURCE-REVIEWED / UNBUILT / UNTESTED)

Base HEAD: 288cff92e. Remote: origin (ArkFlame/FlameWM). Policy: no build/test/run; no stable version bump.
Push: `.githooks/pre-push` runs `cargo fmt --check` and a python guard, both forbidden by the V31 goal,
so commits stay LOCAL until a separately authorized validation run. Not claimed as synchronized.

Models: all workers `commandcode/deepseek/deepseek-v4.1-flash` (CommandCode); no fallback used.

## Landed (hypotheses, no measurements)
1. flamewm-imageviewer decode.rs/lib.rs: Frame replies go through a latest-wins `FrameSlot` instead of an
   unbounded channel (bounds resident full-frame buffers during pan/zoom). Seq/generation gate unchanged.
2. flamewm-reactor child_pipe.rs: post-spawn setup failure kills and detach-reaps the child (was leaked).
3. flamewm-task-manager model.rs `change_nice`: pidfd pin plus identity recheck, mirroring `signal_with`.
   Residual: numeric `renice` still has a small TOCTOU window.
4. flamewm-render-x11 event_loop.rs: MAP_NOTIFY skips the `_NET_WM_STATE_HIDDEN` read when the surface
   does not track it (`net_wm_state == 0`).
5. flamewm-shell settings_projection: removed the duplicate panel clock write; the tick path owns it
   (settings apply calls `request_tick`, which sees the new settings revision).
   Stale doc comment remains in projection/clock.rs.

## Rejected
- Explorer clash probe via plain `std::fs` (loses the 250 ms hung-mount deadline, pins an aux lane).
- Layout scratch reuse (needs owned `Style` per flex child; reverses the deliberate `Cow` choice).
- Terminal hidden-tab find rescan: needs refresh hooks in keyboard.rs/overlay.rs/grid.rs/tabs.rs; deferred.

## Next candidates
- NM root `GetAll` already carries Devices/ActiveConnections; reconcile still issues two more reads.
- Lock subscribes to the whole control interface set; add per-interface match rules.
- Task Manager cold-PID cache never refreshes UID/command (needs product call).
- X11 root extent queried on every backdrop recapture.
- Terminal Run clone in row rebuild.
- Wayland DRM scoped paints (drm/mod.rs:3385, drm/events.rs:1017-1086): `pending_callback_frames` walks every surface tree on cursor-rate paints and allocates a Vec; low-risk option is an out-param scratch buffer. Also per-paint `Vec<String>` output-name clones (events.rs:611-633). Medium risk, claim DRM files before editing.

## Cohort 2 (SOURCE-REVIEWED / UNBUILT / UNTESTED, local)
Landed:
6. flamewm-render-x11 window_backdrop.rs: backdrop recapture reuses the cached root origin (same
   `root_origin_reuse` as surface_backdrop/present); root SIZE stays live per backlog B6.
7. flamewm-control-dbus + flamewm-lock: lock subscribes only to SettingsSnapshotChanged and
   DisplaysSnapshotChanged (per-member match rules, removed on drop). Other clients unchanged.
Rejected:
- DRM `pending_callback_frames` scratch via a process-wide static Mutex held across the paint scope
  (global state and deadlock hazard for one small Vec; revisit only as a `Drm` field via init.rs).
Done items removed from Next candidates above: X11 root extent (origin only landed), lock subscription.

## Cohort 3 (SOURCE-REVIEWED / UNBUILT / UNTESTED, local)
Landed:
8. flamewm-finder watch.rs: reverse `ids_rev` index makes the inode alias check O(1) (was a linear scan of up to
   4096 watches per new dir). Mirrored at all 5 `ids` mutation sites. Residual: an insert that overwrites an
   existing wd with a different id would leave a stale count (alias check runs first, so effectively unreachable).
Rejected / NO-CHANGE:
- Wallpaper `request_layout` sync `metadata` stat: dedupe compares mtime on the reactor; moving it needs a re-apply
  signal from callers (refresh.rs/main.rs). Needs a cross-file design.
New candidates: conversion-core `ffmpeg -encoders` sync probe with no timeout and PATH sweep on the UI thread
(conversion.rs:170-200, media.rs:161-176); desktop downloads.rs:504 unbounded ignored-name prune (<=20k stats per turn);
notification_history incremental-append path has no production caller; screenshot notify.rs:198 BusPump::connect has no timeout.
9. flamewm-conversion-core media.rs: the one-time `ffmpeg -encoders` probe is bounded by a 5 s deadline
   (kill+reap on expiry; result cached as before). Callers are UI-thread (desktop input/menus, explorer convert).
   Residual: the first call can still block up to 5 s; a worker-thread prefetch would need caller changes.
Deferred (scout 12): screenshot clipboard owner holds the PNG twice (Vec -> Arc<[u8]>); portal capture runs on the
D-Bus loop (gated off by CONSENT_SOURCE_AVAILABLE=false); 7z listing materializes the full entry Vec (capped 1M/256 MiB).
Models: all runs commandcode/deepseek/deepseek-v4.1-flash; no fallback. Push: still blocked (pre-push runs cargo fmt + python).

## Cohort 4 (SOURCE-REVIEWED / UNBUILT / UNTESTED, local)
Landed:
10. flamewm-terminal: hidden panes skip the find rescan on output; every reader of search.matches/current
    (draw_find, find_step, find_reveal, find_edit, clear_scrollback, tab open/move/retarget/click) refreshes first.
    The refresh is idempotent via the generation cache. app/tests.rs hidden-pane search assertions were not re-checked.
11. flamewm-clipboard/screenshot: the PNG owner moves the read Vec into `Arc<Vec<u8>>` (no second PNG-sized copy).
    `serve_png(&[u8])`/`png_payloads(&[u8])` kept for other callers.
12. flamewm-desktop downloads.rs: ignored-name prune is incremental (<=256 names or 4 ms per tick, name cursor,
    BTreeSet range) instead of up to 20k stats in one reactor turn.
Rejected:
- NetworkManager reconcile folding Devices/ActiveConnections into the root GetAll: about 160 lines of reply-path
  rewrite in the Wi-Fi/VPN state machine without test updates. Saves two round trips on infrequent reconciles. Revisit only
  with a build and test pass.

## Cohort 5 (SOURCE-REVIEWED / UNBUILT / UNTESTED)
- explorer `search.rs`: `ci_contains` non-ASCII branch streams folded chars, no per-call String allocs (same `char::to_lowercase` mapping).
- explorer `navigation.rs`/`main.rs`/`lifecycle.rs`: `search_paths` HashSet makes search-hit dedup O(1) (was O(hits^2)); rebuilt after retain, cleared in clear_search.
- wm-wayland `xwayland_occlusion.rs`: early exit in `update` when no Desktop unmanaged entries and all private caches are empty.
- Deferred (scouts s13/s14/s15/s16/s17): text layout cache O(256) eviction, adjusted-style cache, SettingsSnapshot clone on settle, theme picker per-theme index scan, GPU full-frame upload/readback (high risk), snap work-area per-motion strut scan (needs layout-revision cache).

- shell `start_view.rs`: apply_start_launch_outcomes borrows active_start_launch instead of cloning it per tick (cohort 6).
- Still deferred: tray metadata-only refresh, text-layout eviction, SettingsSnapshot clone, theme picker scan, snap work-area cache, GPU full-frame upload.

- archiver: one shared `writer::PartialGuard` + `sync_and_rename` replace 3 identical guards and 3 publish sequences (create/edit/sevenz); per-caller error mapping and cancel ordering unchanged (cohort 7).
- Scout s19-s21 deferred: lock display refresh opens a fresh control connection per root event (medium), session readiness 100ms polling with fresh D-Bus connects (startup only), imageviewer full-view frame pixel clone (needs Arc handoff), PTY read double copy, /proc chunk copy, finder inotify event allocs (all micro or API-changing).

## V31.1 cohort 8 (SOURCE-REVIEWED / UNBUILT / UNTESTED)
- shell `popups.rs`: quick popup flags cleared only after close succeeds (or helper NotRunning); shell `timers.rs`: dock catalog wake filtered by GameMode (siblings already were).
- explorer `jobs.rs`: undo/redo of Moved use `move_publish` so cross-device moves can be reversed (was EXDEV forever).
- `flamewm-api::uri::percent_decode_bytes` is now the single decoder; 7 copies (remote-fs, applications, explorer trash, integrations-linux image + portal chooser, finder recent_docs, render-x11 xdnd) delegate. clipboard copy left (no flamewm-api edge; needs Cargo.toml + lock change). Two error strings folded (truncated/incomplete -> bad/invalid percent escape).
- Worker-authored unit tests removed (campaign forbids authoring tests).
### Queue (deferred, new this round)
- NM `parse_properties_changed` (network_manager/reply.rs:415-430) drops the `invalidated` list; bluetooth/power/power_profiles handle it -> stale Wi-Fi state after invalidation (correctness, medium).
- 5 duplicated Properties.GetAll/Get builders across integrations-linux (alt: flamewm-dbus-reactor or integrations-core helper).
- Hand-rolled AddMatch in a provider is never dropped on stop (dedupe by dbus-daemon is absent) -> per-restart signal doubling.
- Remote download commit uses `rename` and silently replaces a local file created during transfer (remote-fs client.rs:860); `.flamewm-part` name is deterministic.
- Trash of files on non-home filesystems is invisible/unrestorable (trash_one always uses home trash; relative Path= rejected on restore).
- Live-backdrop pause has no exit repaint (render-x11 live_backdrop.rs/window_backdrop.rs) -> stale translucent window after GameMode exit.
- Product call: `fullscreenGameModeEnabled` + per-app exclusions never reach shell GameMode scan (shell scan uses focus+fullscreen only).
- Shell settings style pass re-dirties panels on every domain tick (panels.rs:105-107).
- popups.rs name->kind/kind->source-id tables duplicate popup_role.rs; needs `role_for_kind` made pub(crate) first.
- default-MIME resolution duplicated settings-core vs applications (move to applications, settings-core delegates); desktop watcher dirties on Modify/Attrib.
- DRM hotplug settle forces full redraw even when connector set unchanged (init.rs:413-415); frame_clock re-anchor after VT switch.
- render-core: measure memo lives per pass, damage scans all nodes; epoch-based memo is the sound fix (invasive).
- Session/lock: display refresh opens fresh control connection per root event; readiness 100ms polling.

- cohort 9: polkit password wipe (polkit_dialog.rs, child_pipe.rs); NM invalidated re-read; x11 collect_wm_signals reuses refresh_windows cache instead of a second full X property sweep (flamewm-control-core lib.rs:356,375 same pattern, follow-up).
- Queue add: wm-x11 expected-unmap count consumed by any window of the client (events.rs:769-794) can skip unmanage on a racing client withdraw; xres 1ms reactor poll while lookup pending (xres_identity.rs:225-237); lock: hung PAM attempt wedges lock in Authenticating (state.rs/run/input.rs), PAM_MAXTRIES/PERM_DENIED bypass backoff; X11 lost-grab ignored (x11.rs:418-434).

## V31.1 cohort 10 (SOURCE-REVIEWED / UNBUILT / UNTESTED; push still blocked by .githooks/pre-push running cargo fmt + python)
- desktop-core `model.rs`: paste/parked-move scratch names (`.flamewm-paste-`, `.flamewm-moving-`) hidden from desktop icons like the converter's.
- control-core: GetShellBootstrap/GetWindows reuse `host.cached_windows()` instead of a second `engine().snapshot()` sweep (every WindowPort yields non-zero ids, so the is_valid filter is a no-op).
- task-manager `memory()`: missing `MemAvailable` falls back to MemFree+Buffers+Cached (was 100 % used).
- wm-wayland: bare-Super tap is cancelled with the swallowed keys on focus change and session pause; `retire_output` drops a Move/Resize pointer grab and the keyboard grab of re-homed windows (mirrors the destroy path).
- terminal `screen.rs`: `repair_wide_at` repairs WIDE/SPACER pairs cut by resize, DCH, ICH, ECH (scoped to the seam, no whole-line scan).
- clipboard: read prelude deletes the shared data property and drains queued events (late SelectionNotify no longer answers the next request); keeper re-serve (`reserve_owned`) abandons when anyone already owns the selection again. `spawn_owned` removed (dead).
- render-x11/ui-x11/shell: `resume_stale_backdrops` marks one Full frame for stale backdrop surfaces on the GameMode exit edge.
- archiver: temp name falls back to a short stem past NAME_MAX; directory modes restored (owner rwx forced, group/other write dropped, destination root never re-moded); 7z extraction prechecks free space with the zip/tar rule (`available_bytes`, `SPACE_RESERVE`, `no_space` now pub(crate)).
- image-core: embedded PNG in ICO gated by MAX_ENTRY_EDGE before decode; wallpaper decode refuses non-regular files and > 256 MiB.
- wm-x11: `_NET_WM_ICON` read capped at 400k cardinals, candidates over 512 px ignored.
- Process note: worker v311-wam-extract ran `rustfmt --check` once (read-only) outside the source-only rule; nothing was built.
### Queue add (cohort 10)
- control-dbus: signal acceptance has no sender check (same-UID spoof), `GetVersion` never negotiated; BusPump budget only enforced between passes (flooding by a same-UID peer). Needs BUS_NAME owner tracking.
- wm-x11 `events.rs:35-45`: only Window/Drawable/Pixmap/Match X errors are absorbed; any other reply error exits the WM (log-and-continue for X11Error is the minimal fix, product call).
- wm-wayland: no compositor-side key repeat (clients own it; Alt+F7/F8 grab single-steps); stuck Logo modifier on the client after Super+click focus change (smithay filter path, needs a modifiers refresh).
- terminal: REP (CSI b) unclamped (65535 scrolls), scrollback has no byte budget (cols x limit).
- settings: `textScalePercent` and `slowKeys` are persisted but consumed nowhere; every toggle re-projects all 16 keyed sections (global revision key); Sunset schedule gamma reset times need a runtime check.
- task-manager: unreadable-process rows vanish on backoff and shift selection; `sampling_never_counts_process_reuse_as_cpu_usage` test asserts nothing about the sampler.
- clipboard: INCR lifetime is per target (up to 3x30 s on the input thread).
- panics lane: `panic = "abort"` with no catch_unwind in wm-x11/wm-wayland (architectural); wayland watchdog aborts at 8 s.

## V31.1 cohort 11 (SOURCE-REVIEWED / UNBUILT / UNTESTED; push still blocked by .githooks/pre-push; PAUSED not COMPLETE)
Model: all workers `commandcode/deepseek/deepseek-v4.1-flash`, no fallback. Local commits above base `288cff92e`.
- applications: desktop-entry label parse strips a leading BOM (`408ec50f3`).
- screenshot: shm backing files created 0600 (`d3ce3668e`).
- render-x11: per-surface color pixel cache capped at 512, cleared when full (`7f5869e6a`).
- desktop-core: icon positions of files that left the Desktop are pruned on rescan (`e8bc08204`).
- assistant: get-pip curl gets connect/total timeouts and https-only redirects; JSON reply body capped 8 MiB; SSE line 256 KiB / event 4 MiB (`515cda6e6`).
- usage: fetch reads curl stdout through a 1 MiB take() and kills/reaps curl on overflow (`34c5bddae`).
- shell network: Wi-Fi row labels replace control/bidi chars with U+FFFD; zero-length-SSID rows return no action (`1c7727717`).
- shell: `realtime::spawn_user_program_reaped` (detached waiter thread) for the Start/assistant launches, no more zombies (`a61146500`).
- widgets-core: `persist` calls `quarantine_before_save` so a corrupt widget file is preserved (`5aeada8b9`).
- desktop: corrupt desktop-layout.state / sticky-notes.state go through `load_or_default` (quarantine + defaults) instead of exiting the desktop (`878433b67`).
- assistant-core store: dir 0700, history/idx/state 0600, existing looser modes tightened best-effort (`5c79df7f2`).
- wm-x11: keyboard move/resize go through `plan_move`/`plan_resize` (keep-visible, hints, work-area cap); `commit_restore_with` rehomes a restored non-tiled window before mapping (`f4c09e99e`).

### Queue add (cohort 11, deferred)
- shell QuickControlSupervisor: restart budget (3) never decays, no backoff, `start_after_panel` does not reset it, `ensure_child` ignores it; replace with `session_core::ProcessSupervisorPolicy` (public struct and tests touched).
- shortcuts (x11-desktop `shortcuts.rs:27,307,485`, wm-x11 `raw_keys.rs`, `switcher.rs`): grabs cover only none/Lock/Mod2/Lock+Mod2, so ScrollLock (Mod3/Mod5) or a non-Mod2 NumLock kills every shortcut; derive masks from `GetModifierMapping` and grab 8 variants (xfwm4 `keyboard.c:166-337`). MappingNotify(Keyboard) does not re-grab desktop shortcuts.
- start menu / launcher: non-Latin text input is dropped (`printable_key_char` is Latin-1; no IME/XIM); dock resolves icons only by exact app id (no StartupWMClass fallback like the taskbar).
- bluetooth `Pair` is fire-and-forget (no reply tracking or error surface); Wi-Fi hidden-network join form missing; WPA3/802.1x rows selectable without a supported prompt.
- wm-x11 minimized windows are skipped by `reconcile_work_area` (restore now rehomes; strut edits while minimized still leave stale saved frames).
- desktop-layout.state has no version header.

## V31.1 cohort 12 (SOURCE-REVIEWED / UNBUILT / UNTESTED; push still blocked; PAUSED not COMPLETE)
All workers `commandcode/deepseek/deepseek-v4.1-flash`, no fallback.
- image-core `svg.rs`: thread-local tree cache keeps only sources <= 512 KiB, <= 4 MiB total (`41569ab6a`).
- integrations-linux audio helper: stdout read through a 64 KiB bounded line reader; snapshots cap 256 endpoints / 512 streams (`f0a94324a`).
- render-x11: clip stack cleared at the start of each full/region frame replay so a mid-frame paint error cannot clip later frames (`b2c28b91d`); XRender solid-picture cache evicts one entry at the cap instead of flushing all (`9246ab3b0`).
- explorer: undo of a trash recreates the removed parent like undo of a move (`a5970c7fd`); desktop-core: case-only rename of the same inode (dev+ino guard) allowed on case-insensitive fs (`aadf72168`).
- tray: host names must pass `valid_service` (<= 255 B); item Title/ToolTip capped 8 KiB, dbusmenu labels 1 KiB (`fcd3d361d`).
- wm-wayland: a popup grab is dismissed when its toplevel/layer root is destroyed (`c9a2fc8d8`).
- conversion-core: sha256sum gets `--` and null stdin (`ae0a2330c`).
- Reverted without commit: terminal `sanitize_paste` C0 filter (an existing test asserts BEL survives; product call).

### Queue add (cohort 12, deferred)
- wm-wayland: layer surface that commits a null buffer keeps its exclusive zone (smithay `arrange` ignores mapped state; wlroots/KWin drop it on unmap); popup placement ignores `constraint_adjustment` and uses unchecked i32 positioner math (`handlers.rs:1059,1205`).
- explorer: copy never preserves mtime (`jobs.rs:352-408`; `File::set_times`, make non-fatal) - product call; thumbnail key carries no file identity for symlinks and failures are cached for the whole session (`thumbs.rs:73-89,781-806`).
- conversion-core: 30 min media deadline with no stall guard, kill reaches only the direct child (no process group), zip/extract also use the media deadline (`conversion.rs:18-22,113-149`); only the Escape key cancels.
- render-core: node font family is not part of the text measure key (clipped/gapped text in the Fonts preview).
- applications: `directory_open.rs` ignores the desktop-specific `flamewm-mimeapps.list` that Settings writes (folder default toggle has no effect); `DBusActivatable=true` entries without Exec are dropped by the catalog but offered by Settings.
- tray: item slots for non-existent unique names leak (16 connections x 4 items); no GetNameOwner check.
- terminal: pasted C0 controls (^C, ^Z, ^D) reach the pty (xterm/VTE strip them); needs the BEL-surviving test updated.

### Cohort 13 (SOURCE-REVIEWED / UNBUILT / UNTESTED; push blocked)
- `062feed6c` wm-wayland: XWayland `disconnected` clears `display_number` and forgets managed X11 windows.
- `53880b361` desktop: sticky notes clamped into the work area on load and output change (helper `clamp_to_work_area` was dead).
- `6b2376db0` finder: `in:` scope compares case-insensitively against the lowered path.
- Reverted without commit: platform `services/settings.rs` skip-equal-apply (breaks `wallpaper_only_apply...` revision assertion, skips shortcut reconcile; needs a product call and a test update).
### Queue add (cohort 13)
- DRM: `d.device.activate(false)` ignores a failed master acquire (vendored smithay), so resume paints black with endless 16 ms failed commits; `commit_errno::decide` never returns WaitForVblank, so the EBUSY wait budget is dead (`drm/resume.rs:16`, `commit_errno.rs:78-97,282`, `drm/mod.rs:4612`).
- XWayland selection bridge: unbounded in/out transfer buffering, no idle deadline (vendored XWM patch).
- settings service: every accepted write marshals the full 189-key snapshot twice per subscriber; equal-value writes still bump the revision.
- app timers: dock catalog 5 s rescan keeps running in GameMode (`app/dock.rs:579`), task manager 1 Hz and assistant 1 Hz tickers are not gated (no Visibility event for WM-unmapped windows).
- desktop-core: full icon grid stacks overflow icons at cell (0,0) and persists it (`model.rs:290-300`).
- finder: NFD filenames and ß never match (no normalization); bind/FUSE mounts inside home are re-indexed; changes under unwatched dirs trigger a full rebuild.
- lock (X11): no pointer grab, new windows can overlay the lock surface (re-raise at <=1 Hz); Wayland: data-control filter passes `session_locked=false` (`protocols/compat.rs:138`), needs a shared lock flag and already bound objects are not revoked.
- applications: `directory_open` ignores `flamewm-mimeapps.list`.

### Cohort 14 (SOURCE-REVIEWED / UNBUILT / UNTESTED; push blocked; PAUSED not COMPLETE)
- `e4aca2ba3` integrations-linux bluetooth: device Alias/Name sanitized at ingest (controls and bidi to U+FFFD, 64 chars) so a hostile name cannot forge a line on the pairing card.
- `802820375` x11-desktop: power verbs spawn and reap on a detached thread instead of blocking the desktop thread on `.status()` (exit status now only logged).
- `8def8762b` tools/flamewm_desktop_services.py: a dex that outlives its 8 s window is reaped by a daemon thread (python not run).
- `12a83f00d` explorer: unmount/eject refused while a file operation runs (a mid-copy unmount redirected writes to the bare mountpoint).
- `dda32c78e` wm-x11: `_NET_CURRENT_DESKTOP` / `_NET_NUMBER_OF_DESKTOPS` ClientMessages honoured only on the root window.
### Queue add (cohort 14)
- bluetooth: facade dormant forever if bluetoothd is absent at login (`retry_if_due`/`next_retry_in` never wired, same for power_profiles); subscribe failure not retried; rfkill latched once; agent prompt expiry has no armed wake; device map uncapped; agent registration retry missing.
- session: desktop-services barrier gives up after 25 s (no polkit/notifier/dex for the whole login); autostart delay key (`X-GNOME-Autostart-Delay`) has no consumer; bridge env lacks the session's published env; Restart/Shut Down have no confirmation or inhibitor check.
- NetworkManager: Wi-Fi passphrase never wiped (PasswordField pattern exists in polkit_dialog.rs); wrong password reopens the prompt without an error line; one failed per-AP GetAll disables Connect/Scan.
- explorer: Trash view only covers the home trash (per-volume `.Trash-$uid` unreachable, Empty reports success); `MAX_TRASH_ENTRIES` truncates before sorting; Empty/Restore diverge from `Trash::empty`; mount identity not checked mid-batch (only the busy gate landed).
- wm-x11: `window_atom_list` unbounded (16 MiB per snapshot turn, Alt+Tab churn) cap 64/16; `_MOTIF_WM_HINTS` flip storm repaints chrome per event (needs a pending list like titles/icons); root-form `_NET_WM_DESKTOP`/`_NET_ACTIVE_WINDOW`/`_NET_CLOSE_WINDOW` take the target from `event.window` so pager forms are no-ops (use data[2] when on root); UrgencyHint unsupported.

### Cohort 15 (SOURCE-REVIEWED / UNBUILT / UNTESTED; push blocked; PAUSED not COMPLETE)
- `85e669832` wm-x11: window type/state atom list reads capped at 64 (dock filter 16) instead of `u32::MAX`.
- `030d2c5ca` archiver: editing refuses an archive whose kept members include symlink/special entries (they were silently dropped).
- `930f159ad` integrations-linux mpris: metadata dict/artist array iterated by reference, at most 8 artists, clipped while joining.
### Queue add (cohort 15)
- shell Start: every keystroke re-runs `resize_start_group_for_output` (map_raise + shape) even when the fitted rect is unchanged; `start_program_rows` materializes the match list twice (`StartModel::slot_view` has no callers); `sync_icon_geometry` allocates per window-domain tick.
- terminal: multi-line paste of up to 1 MiB with no confirmation or cap (drop path caps 32 KiB); needs a product call plus a test update.
- mpris: `owners` map not capped before the 32-player check; archiver size totals use unchecked u64 addition.
- archiver: editing could preserve symlinks (needs `Entry.link_target` and 5 construction sites) instead of refusing.

### Cohort 16 (in progress)
- `c92a3b3cd` terminal: shell child drops `FLAMEWM_SESSION_SUPERVISOR_PID/LOGOUT_OWNER/LOGOUT_MARKER`.
### Queue add (cohort 16)
- terminal: scrollback search re-scans the whole scrollback on every output batch (generation-keyed refresh in `app.rs:463`), 50-100x slowdown during a flood with the find bar open (defer to idle or incremental); scrollback capped by lines only (byte ledger is `#[cfg(test)]`, 1M lines x 480 cols ~ 552 MB); `selection_text` kept after deselect.
- render-core: word wrap re-measures the whole candidate line per word (quadratic; 1 MB label ~1 s/pass bounded, ~1 h unbounded under `overflow-x: scroll`; texts > 16 KiB never cached); font fallback spawns one `fc-match` per distinct missing glyph (1.6-4 s per 200 chars) and the 64-entry cache clears wholesale.
- `b3085364e` render-core: `CompiledDocument::validate` rejects child/parent link cycles and depth > 256 (layout recursion could overflow the stack).
- `9dfeca159` wm-wayland: last keyboard unplugged releases every held key through the normal input path (no shortcuts) and drops pending swallows.
### Queue add (cohort 16b)
- wm-wayland: DnD grab is not released when the drag source client dies mid-drag (smithay grab stays until the next click; `dnd_grab.rs:187` unwrap on create_object); Escape binding fires under shortcut inhibition (`keyboard.rs:535-615`); inhibitor cache not cleared on session lock; `keyboardLayout` is startup-only (no live change, no control-protocol member).

### Cohort 17
- `5c5b7c0d6` task-manager: session leader and process-group leader refused (rustix getsid/getpgrp, verified in rustix 1.1.6 `process/id.rs`).
- settings: assistant child reaped on a waiter thread; `xdg-open` bounded at 30 s with kill, stdout/stdin nulled (a hung opener no longer pins `pending_open`).
### Queue add (cohort 17)
- settings-core `xdg_startup.rs`: autostart `Exec=`/`Name=` written unescaped (spec requires quoting and `%%`); explorer has the spec tokenizer (private to that crate). Startup page shows only 8 entries with no "N more" row.
- task-manager: external renice is not pidfd pinned; relative nice (F7/F8) uses a stale snapshot base so key repeat collapses to one step; discovery latency up to 4 s (RefreshNow does not force discovery).

### Cohort 18
- `dd7e861da` finder: `launch_app` goes through `launch_application_resolved` (field codes, `Terminal=`, `Path=`, coalescing were skipped when launching the raw tokenized Exec).
### Queue add (cohort 18)
- applications `exec_line.rs`: tokenizer treats `'` as a quote (an apostrophe in Exec drops the entry from the catalog), no `\s \n \t \r \\` first-layer unescape, empty quoted args dropped, `%i` ordering; spawn errors omit program and cwd (`launch.rs:233-241`); no `[Desktop Action]` launch path.
- notifications: `image-path` reads any local PNG (<=1 MiB, 512 px) as a toast icon (file read oracle); dead-sender no-expiry toasts never pruned; DND/mute path skips the active caps so one sender can churn history and force ~4 snapshot fsyncs/s.
- explorer: scan worker clones the full listing (`workers.rs:424` `Ok(all.clone())`), `FactCache` holds the path twice per row (~80 MB peak at 100k rows); header-click sort runs on the UI thread; JPEG EXIF orientation never applied (sideways thumbnails).

### Cohort 19
- `1431caa49` remote-fs: `classify` tests the changed-host-key markers before the generic "Host key verification failed" (a changed key was shown as a first-time Trust prompt).
- wm-x11 `events.rs`: Start tap toggle and show-desktop/fullscreen-escape chords refuse under `_FLAMEWM_SESSION_LOCKED` (fails open on a property read error).
### Queue add (cohort 19)
- remote-fs: `trust_host_key` compares only the first token of known_hosts lines (hashed `|1|` entries never match, so a changed key can be appended); control-socket dir falls back to predictable `/tmp/flamewm-rfs-$USER` without ownership/mode checks (`client.rs:71-77`, `transport.rs:580-587`); no shutdown sweep of ssh masters (`ControlPersist=600`).
- wm-x11 shortcuts: ScrollLock (Mod3) not in the 4-variant lock expansion (`shortcuts.rs:307`), so chords die while ScrollLock is on; MappingNotify regrab (capsule 1 of s78, see log `mxqlf6mq-a3e468`).
- audio/brightness (s79, log `mxqlf8jc-1b9358`): brightness step can reach raw 0 (black panel; pinned by tests `system.rs:719-727`, `battery_popup_tests.rs:78-84`, so a floor needs a product call + test update); X11 `set_percent` blocks the WM thread up to 2 s on logind (Wayland already queues); volume/mute steps from the last published snapshot collapse under key autorepeat.

### Cohort 20
- `9eafdf49b` terminal: CSI REP clamped to cols*rows (10 bytes could scroll ~327 lines and push history rows).
- wm-wayland: `client_from_frame` keeps >=1 px client height (large exclusive zone made a -10 px configure); `apply_mode_geometry` marks the layer layout dirty so a secondary output's panels re-arrange.
### Queue add (cohort 20)
- X11 suspend does not lock first (Wayland holds a delay inhibitor, X11 has none); lock UI PAM attempt has no deadline (`flamewm-lock/src/pam.rs:165`, Authenticating forever); Wayland has no idle-to-lock or manual lock (`session_lock.rs:368`); X11 idle ignores fullscreen video/GameMode and counts synthetic input.
- Wayland hot-unplug of the primary output: phantom primary, windows/layers stay on it (scout s83 capsule 1, log `mxqlkork-72e808`); terminal: replies Vec unbounded, `xdg-open` without `--` (`links.rs:119`).

### Cohort 21
- `df53d7bf7` image-core: themed SVG parse (`from_data`) no longer resolves `<image href>` from disk (nested path already refused).
### Queue add (cohort 21)
- image-core SVG: no node cap/time budget for parse+raster (50k translucent full-canvas elements at 4096 px).
- DRM (s84, log `mxqls326-366166`): resume with zero surfaces takes the kept-fd path and reports ok with a black screen (`drm/events.rs:330-357`, `resume.rs:22`; fix: rescan when surfaces empty); EACCES/ENOSPC commit errors respend the retry budget forever (~125 log lines/s then watchdog abort; `commit_errno.rs:78`, `mod.rs:2955-2966`).
- `6f905b3bf` desktop sticky notes: input capped at 8 KiB per note (hex state file + 256 KiB read bound quarantined the whole store).
- widgets queue (s85, log `mxqls52p-d0b0ba`): weather fetch gated on the taskbar tray item so a desktop weather widget goes stale; desktop widget timers ignore DPMS/battery (~50k wakeups per blanked night); sticky persistence writes without `quarantine_before_save`.

### Cohort 22
- `f0ba412fa` clipboard: non-UTF-8 `STRING` payloads decode as Latin-1 (was U+FFFD, 3x byte inflation past the 256 KiB cap).
- `96d204692` wm-x11: `_NET_WM_ICON` content change invalidates the chrome runtime (cached scene tracked icon presence only).
### Queue add (cohort 22)
- clipboard keeper spawns unconditionally while docs say opt-in (`FLAMEWM_ENABLE_CLIPBOARD_HISTORY` read only by the Python helper); no purge on session lock (`event_loop.rs:80`, `keeper.rs:113-119`); duplicate detection newest-only, one clear drops all 20 entries.
- x11 render (s89, log `mxqlxa2t-7ce181`): interactive resize repaints per motion event with a 238 KB fill `to_vec` each (`frame/chrome.rs:508`); `read_title` blocks two round trips per `_NET_WM_NAME` notify (`client_state.rs:520-538`); icon slot raster recomputed per paint.
- control IPC (s88, log `mxqlx44b-176480`): `read_args` has no argument/element caps (128 MiB `as` array ~1 GB peak), no per-sender rate limit, X11 control turn has no wall-clock budget (Wayland caps 4 ms); no capability check on privileged actions (same-uid session bus by design).

### Cohort 23
- Wi-Fi SSID display text sanitized at ingest via the Bluetooth helper (now `pub(crate)`); `ssid_bytes` identity untouched.
### Queue add (cohort 23, s91 log `mxqm7frj-28539e`)
- NM: AP PropertiesChanged storm triggers a `GetAll` per signal on the shell thread (~1200 calls/min in a dense environment); device removal mid-connect leaves the attempt pending forever (`reply.rs:55-57,1124-1141`); connect failure reasons other than 5 credential ones show no error; airplane switch visual vs click derive from different state (`projection/network.rs:50-68`).
- explorer `jobs.rs` `copy_tree_with`: each created directory fsynced (best effort) before a move-by-copy unlinks the source.
- fileops queue (s90, log `mxqm7cyn-195783`): move-by-copy verification is totals-only (a file appended during the copy deletes a torn image); copy is a byte replay (sparse holes materialised, xattrs/ACL/owner dropped, no `copy_file_range`/reflink).

### Cohort 24
- `a3fadfaf8` XWayland `send_selection` serves kept clipboard text (X11 paste of retained text was empty).
- Start: stale launch error cleared at fresh session open.
### Queue add (cohort 24; logs `mxqmco76-14b32e`, `mxqmcizx-c897f9`)
- XWayland: X-owned selection proxied to Wayland has no byte cap (smithay requests up to 0x1fffffff units, `handlers.rs:1804`); no deadline for a stalled Wayland source during an X11 paste (fd+source retained per retry).
- Start: catalog never refreshed after open (`replace_applications` only from launcher open, `launcher_session.rs:48`; fix: refresh in `open_start_surface` or on dock revision); non-empty query projects via full-list copy though `slot_view` windows exist (`start_view.rs:477-491`).

### Cohort 25
- archiver `extract.rs` `write_file`: expanded length must equal declared size (forged sizes defeated the space pre-flight and progress totals).
### Queue add (cohort 25; logs `mxqmclwx-02fec0`, `mxqmine8-0def54`)
- render-core `text_layout.rs:558-585`: greedy wrap measures the whole growing line per word (W^2; 1700 words ~10 M char advances); char-split path measures growing prefixes (`:676-692`); zero avail width makes one line per char (`:520`, test pinned).
- archiver: no expansion-ratio or total-uncompressed cap, partial tree left on failure (`remove_created_dest` uses `remove_dir`); duplicate names and pre-existing files replaced silently with no overwrite policy (`extract.rs:601-660`).

### Cohort 26
- `dae8bec58` Finder: bare `in:` no longer scopes to `/`.
### Queue add (cohort 26; logs s95 `mxqmilsn-7e4893`, s98 `mxqmnn97-9780f4`, s100 `mxqmp0pw-73f54e`, s97 `mxqmnj72-7ef252`)
- tray `watcher.rs:482-489`: SNI owner restart of a well-known name keeps stale title/menu path (fix: mark dirty + cancel layout when new owner non-empty).
- shell-core `tasks.rs:87-106`: Window task entry with no snapshot is listed (phantom button until panels signal; product call, flicker risk).
- Finder: persisted index/frecency written 0644 without fsync (`index.rs:716-741`, `quick.rs:493`); cache saved only after first walk; no mount filter for the walk.
- screenshot `capture.rs:419` `from_x11` lacks `bounded_frame_len` (reply already resident, low value).
- GameMode: `classify` zeroes fullscreen verdict while locked/seat inactive (`resource_policy.rs:279`), flapping game mode on lock; session wrapper 25 s readiness gate can pre-empt slow-init diagnosis (`scripts/flamewm-wayland-session:1710`).

### Queue add (cohort 27 scouts, no code change; logs s99 `mxqmoxis-e2770c`, s101 `mxqmtrb3-b39b1c`, s102 `mxqmtso4-7a860c`)
- notifications: a replacement without image hint drops the prior icon; `CloseNotification`/`replaces_id` are sender-scoped yet a refused close replies success (`notifications.rs:923-939`, `:801`; product/security call).
- wm-wayland cadence: every pointer motion over an empty desktop costs a full composite + flip (~60/s at 4K) because the hardware cursor-plane move is opt-in (`state/redraw.rs:734-801`, `drm/cursor_plane.rs:294`); fully occluded outputs still composite (capsule 1, needs hardware proof). Both need runtime validation.
- Duplication audit: XDG-dir resolution (4 fallback policies) and atomic text write (4 real reimplementations: assistant-core `store.rs:433`, `session_app_compat.rs:39`, `launcher.rs:47`, `display_order.rs:59`) are not mechanical dedupes; owner would be `flamewm-api::paths` / `safe_config`. Human-size has no duplication.

### Cohort 28
- `ef6c93098` imageviewer `decode.rs`: file read bounded by `take(MAX_SOURCE_BYTES+1)` (stat length can be stale).
- `74e4eb5b9` integrations-linux `audio_protocol.rs`: `encode_snapshot` caps streams at `MAX_STREAMS` and a 48 KiB byte budget (oversized block killed the helper in a respawn loop).
### Queue add (cohort 28; logs s103 `mxqmye1i-637f50`, s104 `mxqmz3rw-5ff73a`, s106 `mxqn48fg-5728a0`)
- imageviewer: 100 MP PNG decoded at natural size (~381 MiB) for a 4096-edge view (`decode.rs:365`, `image-core lib.rs:336`; fix: `decode_rgba_fit` with a source budget); animated GIF/WebP frozen at frame 1.
- lock X11: synthetic `KeyPress` from `XSendEvent` is decoded (deliberate per code comment; lockout primitive); no `PR_SET_DUMPABLE(0)` in lock; >1024-byte passphrase truncated silently.
- audio popup: level above the raise-max cap shows "150%" while thumb is at 100 and one step drops 50 points (`projection/audio.rs:155`, `system.rs:31`); endpoints list has no byte budget either.

### Cohort 29
- `d13200b0b` desktop-core: rename refuses the reserved scratch prefixes (`is_temporary_name` now `pub(crate)`); a renamed file vanished from the desktop and layout.
### Queue add (cohort 29; logs s105 `mxqn46mz-e1722a`, s107 `mxqnas44-813935`, s108 `mxqnb2ny-484015`, s109 `mxqnb653-216c58`)
- terminal: wide emoji widths missing from `char_width`; combining marks/ZWJ dropped (`screen/charset.rs:7`, `screen.rs:631`, copy `selection.rs:166`); OSC 52/8/7 not implemented (safe by absence).
- desktop: inotify drain on the desktop dir has no per-turn budget (`desktop/main.rs:1074`; `downloads.rs` bounds at 256 events/4 ms); dropped `.desktop` launcher trust (exec bit) check; rename also trims spaces silently.
- render-compiler (build-time only): selector-list expansion across nested rules has no cumulative cap (`css.rs:117`); utility class specificity loses to compound selectors.
- scripts: clean sweep; only `flamewm-wayland-session:929` unquoted `${LOG_FILE:+--log ...}` (INFO).

### Cohort 30
- `90c431238` explorer `Tab::visit`: same-path re-entry is a reload, not a history step (255 Enters drained Back).
- `73195a898` shell: Wi-Fi password buffer wiped (`polkit_dialog::wipe_string`) on submit and cancel.
### Queue add (cohort 30; logs s110 `mxqnjagm-9d5a9b`, s111 `mxqnjbq9-dc7c7b`, s112 `mxqnjg2r-f8a67c`)
- explorer: `activity` toast shadows later status/errors indefinitely (`projection.rs:1129`, `navigation.rs:505`); properties scan materialises a whole directory before its gate check.
- shell panels: network list wheel scroll never wired (`network_scroll_offset` always 0, only 4 of 8 AP slots reachable); BT PIN `typed` clone not wiped (`bluetooth_dialog.rs:134`); app-level `network_secret.clear()` sites (`app/control.rs:711-735`, `app/ipc.rs:212`, `app/panels.rs:117`) still use plain clear.
- x11: `_NET_WM_DESKTOP` from a client may exceed `workspace_count` and hide the window (`events.rs:892`; deliberate for pending plans); focus-stealing guard is presence-only (`_NET_STARTUP_ID` `_TIME`, source=2 bypass).

### Cohort 31
- `d999cee5e` applications `desktop_entry.rs`: `OnlyShowIn` no longer falls back to `DESKTOP_SESSION` (could only hide entries).
### Queue add (cohort 31; logs s113 `mxqnrq0h-8057c9`, s114 `mxqnrs0l-9ef928`)
- explorer convert: format probe on UI thread; conversion sets no `busy`, has no cancel (30 min `MEDIA_TIMEOUT`), `cancel_conversions` never wired from Explorer.
- archiver-app: window close joins the worker with no timeout; resume after `LoadFailed` re-decodes from start (O(n^2)); Ark drop staging dir 0755 and orphaned on kill; entry names projected without control filtering; `free_destination` exists()-then-create race.

### Cohort 32
- wm-wayland `handlers.rs` `minimize_request`: dismisses a popup grab rooted on the minimized window (keyboard focus stuck on an invisible popup).
### Queue add (cohort 32; logs s115 `mxqnwx7v-bd5a8b`, s116 `mxqnx1fq-0a9289`)
- xdg-activation accepts any token with a serial (`protocols/compat.rs:49-60,182-210`): focus steal without input; needs an issued-serial ring.
- No per-client layer-surface cap (`handlers.rs:1473`, O(M^2) arrange); popup grab also survives root unmap (`had_buffer -> !has_buffer`).
- settings (flamewm-platform `settings/`): unknown `hotkey.<action>` from a newer version quarantines the whole file (`snapshot_parse.rs:92`, `product_validate.rs:321`); shortcut normalize does not canonicalize modifier order/aliases, so duplicates slip through (`shortcuts.rs:570-601`); no keysym validation.

### Cohort 33
- `559eaabc1` wm-wayland `select_clipboard_history`: offers all text mimes (only `text/plain;charset=utf-8` before).
- assistant `osd_host.rs`: failed child is killed and reaped via `retiring`; `retiring` bounded at 4 (older killed).
### Queue add (cohort 33; logs s117 `mxqoemmc-38e1e2`, s118 `mxqoemuw-7e7dd1`)
- assistant OSD parent writes block (`writeln!` on a blocking pipe, ~3,400 stalled syncs fill 64 KiB); unbounded `.lines()` readers on both ends.
- clipboard history previews keep control/bidi chars (`protocols/clipboard.rs:63-74`); history text not wiped on clear/eviction.
- quick-control parent `send` does not enforce `MAX_LINE_LEN` before encode (latent, > PIPE_BUF).

### Cohort 34
- reactor `pidfd.rs` `wait_readable`: `checked_add` deadline (panic on oversized timeout, documented `InvalidInput`).
### Queue add (cohort 34; logs s119 `mxqot45m-c43916`, s120 `mxqot4th-606741`)
- reactor: `register_raw_fd_with_action` takes a `RawFd` with a caller-lifetime contract; X11 WM registers `x_fd` from a local `conn` that drops before the reactor (`wm-x11/wm/event_loop.rs:63,104`, `runtime/mod.rs:175,451`): stale epoll delete / fd-number reuse risk (fix: dup the fd into an `OwnedFd`).
- task-manager at 50k processes: per-tick 6.4 MB `Vec<Process>` churn, per-pid 128-byte replay copies, `assign_depths` binary search over full `Process`, CPU sort rebuilds a 50k map each sample (`model.rs:576-847`, `app.rs:398-446`).

### Cohort 35
- `68db14e02` ui-core: `RangeSpec::new` survives NaN bounds/value (`f32::clamp` panic); `slider_value_from_pointer` computed in i64.
- image-core `decode_cache.rs` `write_entry`: `sync_all` before rename.
### Queue add (cohort 35; logs s121 `mxqp556o-0989a1`, s122 `mxqp55hc-b1cf2f`)
- ui-core: `RangeSpec` still keeps inf bounds (snap yields NaN fallback); scouts also listed text-field and virtual-list checks (see log).
- image-core: `scale_rgba`/`decode_file_composed_cached` lack a pixel-budget gate (huge but representable target dims); cache entries have no checksum; cache dir/files use umask modes.

### Cohort 36 (no source change; queue only)
- remote-fs `trust_host_key` (`client.rs:1091`): compares only the first known_hosts token, so hashed `|1|` entries, `[host]:port`, comma lists, `@cert-authority`/`@revoked` markers and multi-key hosts are mishandled. Scout patch (s123 `mxqpcfvj-d7de67`) needs an `ssh-keygen -F` subprocess: product call, not applied.
- render-x11 (s124 `mxqpcgc9-6877ea`): `protocol_error_ignore` swallows BadAlloc; raw `XCreatePixmap`/`XCreateGC`/`XRenderCreatePicture` sites bypass the checked allocator (`backend_mask.rs:87`, `live_backdrop.rs:874`); Xft color cache has no eviction bound.

### Cohort 37
- session-env registry skips control-char values (`349ceee4e`); screenshot `new_file` retries after `create_dir_all` on NotFound.
- Queue: screenshot writes the final path directly (no temp+rename), dirs get umask mode, one-shot window crop not revalidated after resize; shell-core `CalendarGrid::build` uses the UTC date (no production caller); session registry `.tmp` files never cleaned, default modes.

### Cohort 38
- `cb983e912` bluetooth agent sanitizes AuthorizeService UUID and DisplayPinCode PIN; `d1b862d00` wm-wayland `retire_output` moves layers to the primary before computing the work area (windows no longer overlap a migrated panel).
- Queue: BlueZ signals not required to come from the bluez owner / DBus (unicast spoof); layer-shell exclusive keyboard arbitration ordering (s130 capsule 1, see log `mxqqauax-94d952`); explorer `clear_entries` keeps `selected_paths` (documented tradeoff).

### Cohort 39
- `1456d3209` wallpaper decode opens O_NONBLOCK and fstats the handle; `577ebde57` locale preference honours `LC_ALL`; `1821a96ef`+`fa8ef91af` X11 focus restack bounded to 128 popups (the first commit mangled a comment/const line, repaired in the second).
- Queue (s133 `mxqqqao7-9b53e3`, s134 `mxqqqbyt-dd4232`): terminal paste has no size cap before queueing and the write backlog cap is not a memory bound; scrollback has no byte budget and find rescans the whole history per output batch on the UI thread; X11 `_NET_CLOSE_WINDOW` from any client reaches `kill_client` for windows without WM_DELETE_WINDOW (X has no isolation, product call); wallpaper loader has no read deadline for hung mounts.

### Cohort 40
- conversion-core: `21f0eca30` ffmpeg operands use `file:` (names with `:`), VideoStrip uses `-map_metadata -1 -map_chapters -1 -c copy` (was ImageMagick `-strip`); `4c1a1cce9` AudioCompress outputs `.mp3` (was `.jpg`, always failed).
- Queue (s136 `mxqr1q0b-50275c`): converters killed by pid only (no process group, orphaned delegates), `.flamewm-convert-*` temp files never swept after a hard kill, relative `-name` operands for magick/zip/unzip; polkit helper failure shows no reason, one attempt per prompt (s135 `mxqqv8r2-e117b0`, UX call).

### Cohort 41
- conversion-core `tools.rs`/`conversion.rs` (s138 `mxqr8ip6-496b91`): VideoCompress/VideoFirst10 add `-sn` and an even-size scale filter; ICO conversion adds `-resize 256x256>`; `.tif` sources keep all pages (no `[0]`).
- Queue: Settings `keyboardLayout` is applied once at seat creation and never live (needs a SetKeyboardLayout control command + modifier re-latch, s139 `mxqr8uun-3917d6`); taskbar drag marker/target uses the whole listed count, not the 9 drawn cells (s137 `mxqr21du-f77fe1`).

### Cohort 42
- `2ea61362d` safe_config `atomic_write_text` rewrites a group/world-readable config even when unchanged (API-key file stayed 0644); remote-fs shell templates prefix `LC_ALL=C` (stderr classification on localized hosts; the one exact-string assertion on `cat` updated to match).
- Queue (s140 `mxqriyc7-1729b9`, s141 `mxqriylq-ae8e28`): udisksctl "not mounted"/"busy" matching is English-only (`explorer/places.rs:688,695`; fix: classify by exit code or `LC_ALL=C` env on the child); settings writer has no quarantine of a file changed by another writer (last writer wins, `persist.rs:107`), line-boundary truncation accepted silently, `settings_persist.rs:72` `unwrap_or_default` persists defaults on a parse failure.

### Cohort 43
- finder calculator `-2^2` = -4 (`ad35a4f78`); launcher/finder `first + slot` saturates (`67ebe90d6`).
- Queue (s142 `mxqrrk76-c7ab82`, s143 `mxqrrlll-dd8194`): finder frecency treats a backward clock jump as maximal recency and can evict the just-recorded id; sticky window `move_to_workspace` rewrites `_NET_WM_DESKTOP` without moving (drag path refuses sticky); `_NET_WM_DESKTOP` adoption deliberately unclamped (comment says count may be pending); udisksctl text matching is English only but the text comes from udisksd (client `LC_ALL` would not help).

### Cohort 44
- `50d1e3222` pulse endpoint `description` drops control chars and is bounded (name stays raw: it is the routing identifier).
- Queue (s144 `mxqs0g8k-d14257`, s145 `mxqs0h8d-2c9f29`): audio drag and focus retain a row slot index, so a default-sink change mid-drag retargets writes to another device (store the row id); a toast visible when game mode starts is never hidden or expired; focus is part of the fullscreen verdict so alt-tab flaps game mode (no hysteresis); `subscribe()` result discarded in the pulse client.

### Cohort 45
- lock `run/input.rs`: PAM worker wraps `authenticate` in `catch_unwind` (X11 lock never learned about a dead worker; the sender lives in the loop so `Disconnected` cannot fire).
- Queue (s146 `mxqs7ynu-60fe75`, s147 `mxqs7znx-645c52`): X11 lock has no authentication deadline and no cancel while Authenticating; lock cover appears up to ~1 s after the grab (two 500 ms service waits before the fallback cover) and 0.5-5 s gap after a locker crash; non-US layouts/AltGr/compose not honoured by the lock entry (see log head); tray menu click is sent for an id the app may have reassigned, no LayoutUpdated subscription; tray rejected registrations log per message and reply `Unhandled` (25 s caller timeout).

### Cohort 46 (scouts only, no source change)
- s148 drm `mxqsftbn-d6ae4e`: a persistent render error loops at ~60 Hz (3 retries, RespendBudget) with no `loop_signal.stop()`, because the renderer is only rebuilt on logind resume; opt-in `FLAMEWM_GAMMA_LUT` blue-light LUT is never cleared in `quiesce()`/exit.
- s149 portal `mxqsfto1-f783c3`: options dict values are cloned ~5x per call with no size bound (single-threaded daemon); session identity trust and request pruning verified clean; Screenshot capture path is unreachable (refused), latent only.
- s150 viewer `mxqsfxa9-bd6909`: zoom set during load is lost at first frame; the folder listing is snapshotted once, so a deleted file stays in the cycle and shows a raw OS error with a stale `n/N`.

### Cohort 47
- `651f8bc26` NM global state 10 -> Disconnected, 50/60 -> connected kind (captive portal no longer stuck on "Connecting").
- Queue (s151 `mxqspb09-772bfa`, s152 `mxqspbzi-38f504`): task manager renice to the same nice value is enqueued and reports success; `comm`/cmdline sanitizer keeps Unicode format chars (RTL override, zero width); NM has no DeviceRemoved/DeviceAdded subscription (dead SSIDs stay clickable); non-credential device FAILED reason is discarded (no user-visible failure). PID-reuse, protected targets, sort totality verified clean.

### Cohort 48
- `5ea73d2fe` terminal `open_tab_here` uses `split_cwd` (deleted/unreadable cwd falls back to home; `split_cwd` now `pub(super)`).
- `4c67628bc` + `4596707c9` bluetooth: power-off and adapter removal drop in-flight discovery replies (stale `discovering=true` blocked a corrective start).
- Queue (s153 `mxqsrzjp-2c5b58`, s154 `mxqss2t4-df21f5`): closing a tab whose shell exits within the 250 ms grace never signals background job groups (`pty.rs:435-472` gated on `!exited`); `keyboard.rs:260` discards the open_tab_here error.

### Cohort 49 (scout only)
- s156 layout `mxqsx84l-83e892`: (1) flex grow ignores max/min clamps and does not redistribute (`layout/engine.rs:442-466,511-529`): a clamped item leaves a hole, CSS 9.7 freeze loop proposed; (2) `hit_test_action` (`layout.rs:129-156`) ignores ancestor clipping, so clipped rows still take clicks. NOT implemented: it needs the exact child-clip contract in paint (the `PushClip` seen in `emit_scroll_chrome` only wraps scrollbar chrome) and `Position::Absolute` children must keep escaping ancestor clips; layout snapshots would change.

### Cohort 50 (scout only)
- s155 clipboard `mxqsx754-7590d4`: C1 (highest, queued) X11 keeper history (20 entries / 256 KiB) is never cleared on lock and has no clear API (`wm-x11/wm/event_loop.rs:80` spawns it and never talks to it; `ClipboardRequest::Clear` only has a Wayland consumer; Reserve can re-publish a pre-lock secret). Needs a keeper control channel (e.g. an atomic generation/clear flag passed to `spawn_keeper`) plus a lock hook in wm-x11. C2: history re-offers only the single captured mime plus aliases (promise vs bytes mismatch for non-text mimes). C3: a Delete before the in-flight list reply lands is overwritten by the stale reply (no generation check in `control_actions.rs:282-300`).

### Cohort 51
- `0f02a98c4` + `65851ed3e` X11 lock clears the keeper history: WM rewrites root `_FLAMEWM_CLIPBOARD_CLEAR` on the lock edge (`wm/events.rs`, `atoms.rs` 66 -> 67 atoms in the name array, destructure and literal), keeper selects PropertyChange on its own connection and `Keeper::clear()` drops history/live/kept/own (`flamewm-clipboard/src/keeper.rs`). Design from s158 `mxqt2v6q-6c0617`.
- Known residual (s158 failure modes): after `Action::Reserve` the separate owner thread still serves the pre-lock text as the live CLIPBOARD (clearing history does not revoke it; revoking = product call); clear latency up to GET_TIMEOUT 500 ms; external lockers that do not write `_FLAMEWM_SESSION_LOCKED` produce no clear; confirm `start_lock_screen()` publishes the property.
- C2/C3 of s155 remain queued.

### Cohort 52
- `desktop-core/paste.rs` `copy_tree(.., sync)`: the cross-device move fsyncs every copied file before parking and unlinking the source (explorer `jobs.rs` already did); plain copy unchanged. Directory fsync and the hidden `.flamewm-moving-*` orphan (kill between park and publish) remain.
- Queue (s157 `mxqt08q8-ee5137`): per-mount Trash writes a mount-relative `Path=` (spec-correct) but the explorer lists only `$XDG_DATA_HOME/Trash`, restore rejects relative paths and Empty Trash only handles home: trashing on another drive is unrecoverable from the UI (feature-sized: list per-mount trash, resolve relative `Path` against the mount top, empty per mount); copies and cross-device moves do not preserve mtime (`jobs.rs:411-414`, `paste.rs`), no fchown.

### Cohort 53
- `90579199a` explorer copy/cross-device move keep source mtime for files and directories (best effort, no fchown).
- shell `runtime/state.rs` `mark_signal`: `ControlSignal::SessionLocked` queues `ShellControl::CloseStart` (same close_transients transaction), so Start/context menus/popups no longer stay mapped over an externally locked session. Source: s159 `mxqt30md-8304aa` capsule 3.
- Queue (s159): a context menu for a task/window that vanished stays open (needs identity check against `snapshot.panels.tasks`); `wheel_start_list` clears the keyboard highlight when the list cannot scroll (minor); Start search first-char focus path and focus restore on Start close are outside the shell crate and unverified.

### Cohort 54
- `88d525bc0` notification summary/body drop raw control chars (keeping `\n`, `\t`) and bidi/zero-width format chars (200B, 200E-200F, 202A-202E, 2066-2069, FEFF; ZWJ/ZWNJ kept for emoji).
- `6e37d3d2f` an exact repeat that coalesces into a live toast no longer records a history row (a loop could evict all 200 history rows).
- Queue (s161 `mxqt8x5y-52f1b1`): `replaces_id=0` returns an existing toast's id (spec wants a fresh id; coalesced hits bypass the per-sender and total caps and each still queues a UI Upsert, 256 -> Reset); `close_all_toasts` on name handover/stop sends no `NotificationClosed` (reason 4 never reaches clients, `stop()` could still emit before ReleaseName); `app_name` is not control-filtered (also the mute key).

### Cohort 55
- `1615207e3` render-x11 live backdrop `track_damage` runs before the `compose_frame` loop (arm/subtract first, then read): a paint during the read is no longer cleared by the post-read subtract nor missed by a damage object created after it. Cost: at most one extra refresh, bounded by the 50 ms cadence. Source: s162 `mxqtc6b5-53bdf7` capsule 2.
- Queue (s162): capsule 1 (see log head: frame-extents / high-contrast chrome issue, wider blast radius); capsule 3: `DAMAGE_REGION_CAP = 8` collapses a 9th disjoint rect to the bounding box (86x the real area on a 4K client) and `plan_expose_paint` has no area gate (`damage_plan.rs:154-179`).
- Queue (s163 `mxqtca0m-b5481b`): finder index walks into foreign filesystems (/proc-like, chroot, cifs/FUSE) and has no visited `(dev, ino)` set, so a bind mount double counts the 250k cap; `read_dir` can park the walker (and `Watcher::rebuild` on the inotify thread) in D state on a hung mount; `rank_pool` runs inline on the UI thread (about 40-100 ms per keystroke at the 250k cap when the pool cannot narrow).

### Cohort 56
- `86f0a21af` session activation registry: dir created 0700 via `DirBuilder`, temp file 0600 with `OFlags::NOFOLLOW` (portable via rustix) and truncate; a planted symlink at `<pid>.tmp` is refused. Source: s165 `mxqtff9b-55b117` capsule 3.
- s165 capsule 1 (unbounded recursive `read_value`/`read_array` in `control-dbus/src/lib.rs:1164-1229`, no depth guard) NOT changed: libdbus/dbus-daemon reject over-nested messages (nesting depth cap 64, `DBUS_INVALID_NESTED_TOO_DEEPLY`) before the decoder runs, so a 120 KB nested variant should never arrive. UNVERIFIED in this checkout; adding `depth: u8` (reject at 32) stays an option if a libdbus-less transport appears.
- Queue (s165): control calls run inline on the reactor thread with a 32-message-per-turn bound and no time budget (`GetShellBootstrap` is expensive; options: wall-clock budget per `on_ready`, revision-memoized snapshot reply); no `GetVersion` handshake call site; unknown member returns `NotFound` instead of `UnknownMethod`.
- Queue (s160 `mxqt8vf3-fc964a`): display scale change has no keep/revert transaction (immediate `SetShellScale`; Revert of a pending resolution leaves the new scale); group default-app change writes `mimeapps.list` once per MIME (partial apply on failure; needs a batch API with per-MIME `default_write_path`).

### Cohort 57
- `b0b49d6bc` switching to system appearance removes all owned files (kdeglobals + both GTK settings.ini), s167.
- `f31784514` icon `theme_dir` refuses empty/`.`/`..`/slash/backslash names (an absolute name made `join` escape the icon root); s167 cap.1.
- `4f4d1729b` MPRIS `PropertiesChanged` rule no longer has `sender='org.mpris.MediaPlayer2'` (an exact name nobody owns, so no player update ever arrived); the unique-owner allowlist still filters. s166 cap.1.
- VT-switch scanout pause now releases held keys and forwarded buttons to clients (`drm/events.rs`, scanout branch only; input-device pauses are untouched since they fire during libinput probing). s164 cap.1.
- Queue s164: pointer lock/confine on a non-managed surface (popup/layer/override-redirect) survives destroy (`forget_x11`, `popup_destroyed`, `layer_destroyed` lack `release_constraint`); a buffer-detached toplevel can receive keyboard focus on refocus.
- Queue s166: media widget registers the MPRIS pump fd once and never refreshes it after a bus reconnect (`flamewm-desktop/src/main.rs:815`); an owner owning 2+ MPRIS names updates only the first (`mpris.rs:726` `find_map`).
- Queue s167: raster/SVG source bytes are read with no size cap before parse (only retention is capped).

### Cohort 58
- archiver `safe_path::sanitize` rejects NUL and >255-byte components at planning (previously mid-extract abort with files left behind); s168 cap.1(a).
- Queue s168: failure cleanup only `remove_dir`s an empty destination (partial tree stays; `window.rs:496` comment overstates; explorer `discard_in_place_output` rollback is the precedent); file-prefix conflicts (`x` then `x/y`) fail mid-way; no collision policy (zip/tar replace silently, 7z refuses; duplicates and case-folded names collapse; `free_destination` check-then-create race).

### Cohort 59
- desktop `refresh_if_changed` restores the dirty flag when the rescan or document sync fails, so the next turn retries instead of losing the burst; s170 cap.3(a) (no backoff added: the retry runs only on turns that already happen).
- Queue s170: the desktop inotify watch is added once and never re-armed after `IN_DELETE_SELF`/`IN_IGNORED` (recreated `~/Desktop` is never watched again; `main.rs:277-289,1049`); 128 projection slots vs unbounded grid cells and `first_free`/`reflow` fall back to cell (0,0) so extra files stack on file 1 (`model.rs:230,290-299`, `state.rs:8`).

### Cohort 60
- XWayland `disconnected` forgets override-redirect/dock entries as well as managed windows, so their struts and scene entries do not outlive the server; s169 cap.1 (`xwayland.rs`).
- Queue s169: override-redirect stacking ignores client raise (`configure_notify` drops `above`, `configure_request` drops reorder; `sync_xwayland_stacking` reverts the raise on the X server).

### Cohort 61
- UPower `PowerProvider::on_ready` drops its pump, resets the request and publishes `Unavailable` when the bus read fails (system bus restart left a permanently readable fd = spin in the WM loop and a frozen "Available" battery); the watch then falls back to the dormant fd via the existing `refresh_provider` swap. s171 cap.1 fix 2, power provider only. NM/MPRIS already drop their pump internally.
- Queue s171: no retry for UPower after the drop (provider never reconnects until restart); PowerProfiles `retry_if_due`/`next_retry_in` are never driven (`lib.rs:226-271`); a provider callback that keeps `FdAction::Continue` on hangup is still a spin hazard for any provider that does not self-drop (fix 1: Remove on error/hangup needs a re-register path first, since `refresh_provider` removes a token that would already be gone).

### Cohort 62
- X11 window title is capped at 1 KiB (char boundary) in `wm-x11/src/ports.rs`: an unbounded `_NET_WM_NAME` made `push_ellipsized` O(title) on every relayout (64 KiB title ≈ 512 KiB `cuts` + ~1.6 M char steps per layout). s172 cap.1 fix 3.
- Queue s172: ellipsis `cuts` vector spans the whole string regardless of box width (`render-core/text_layout.rs:606-631`; bounded-by-min-advance or geometric-probe fix); zero-width/format/C0 chars are measured and painted as `.notdef`.
- Queue s173: shell tray, notification and polkit D-Bus sources return `FdAction::Remove` on the first pump error and never re-attach (`startup.rs:629-680`; the control-signal source re-arms via `arm_or_spawn_bus_retry_fallback`, `startup.rs:1711-1736`). Needs a design (same-Rc swap, tray paint-key invalidation); a design scout is running.

### Cohort 63
- X11 `read_net_wm_state` reads at most 64 atoms instead of `u32::MAX` longs (the property is re-read on every `_NET_WM_STATE` notify and cached per window); s174 cap.2 fix 1. The line at `events.rs:1099` (`u32::MAX`) is a different property and was not touched.
- Queue s174: closing the active X11 window leaves `active=None`, root `_NET_ACTIVE_WINDOW=0` and X focus at `PointerRoot`, with no MRU fallback unless focus-follows-mouse is on (`manage.rs:931-933`; predicate exists at `monitor_actions.rs:74-84`). Behavioral change, needs a product call; a batch-boundary `refocus_pending` is the cheaper shape.

### Cohort 64
- CORRECTION to cohort 61: a provider `Err` becomes `provider_error`, which `runtime/mod.rs:585` turns into a hard turn error that ends the session, so my UPower fix returned `Err` after dropping the pump and would have terminated the WM on a bus restart. `PowerProvider::on_ready` now logs once and returns `Ok(0)` after dropping the pump. s175 found this.
- `PowerProfilesProvider::on_ready` had the same `?` shape; it now drops the pump, marks unavailable, `schedule_retry`s and returns `Ok(0)`; `LinuxIntegrationRuntime::next_retry_in` and `reconcile` now drive the PowerProfiles retry (the x11 wake slot at `runtime/mod.rs:806-812` is source-agnostic, so no WM change).
- Queue s175: UPower has no retry/backoff at all after the drop (design in `mxqu2d5u-4964dc`: `failures`/`retry_at` fields, `retry_delay` from `mpris.rs:46-48`, retry in `reconcile`); other providers (NM, MPRIS, Bluetooth) should be audited for the same `?`-on-pump-error session-fatal shape.

### Cohort 65
- No source change. s176 (`mxqu4luc-2773b9`) produced a tray-only re-attach design: new `register_tray_source` + `arm_tray_retry` in `flamewm-shell/src/startup.rs` (reusing `bus_retry_link_delay`/`bus_retry_next_attempt`, 30 s base, cap 300 s), `TrayHost::reattach` (same `Rc`, `forget_panel_documents()`, dirty) and `watcher.rs` reconnect. Deferred, not landed: three files, two spots the designer flagged as compiler-dependent (`Message::new_method_call` chain in `release_names`, a double borrow in `arm_tray_retry`), and unbuilt code would be the only check. Known gap: items that ignore the watcher owner change stay invisible after re-attach. Notifications and polkit still stay `Remove`d for the session after a user-bus restart (polkit also needs in-flight prompts failed).

### Cohort 66
- Explorer thumbnail `open_source` opens non-blocking first and validates the opened handle (regular file, size cap), mirroring the wallpaper loader; a FIFO swapped in after the old path check can no longer park the single thumbnail worker in `open`. s178 cap.1 fix 1.
- Queue s178: GIF frame decode gates the logical screen but not the image-descriptor size the `gif` crate allocates from (`image-core/gif_frame.rs:26-37`; UNVERIFIED whether gif 0.14 applies its own memory limit: check `DecodeOptions` memory-limit API in the vendored crate before deciding); the thumbnail worker has no read deadline for a hung mount.
- s178 cap.2 (GIF descriptor allocation) REJECTED after reading gif-0.14.2: `DecodeOptions` defaults to `MemoryLimit::Bytes(50 MB)` (`reader/mod.rs:125`) and `read_next_frame` calls `check_buffer_size(frame, &memory_limit)` (`reader/decoder.rs:237`) before allocating, so a 65535x65535 descriptor returns `DecodingError::MemoryLimit`, not an abort. Do not re-report.

### Cohort 67
- Task manager: a failed or non-advancing `/proc/stat` total no longer becomes the per-pid CPU baseline (`model.rs`: `advanced = total > cached.read_total`; baseline and tick counter move only when it advanced or the pid is new). Before, one unreadable sample made every row read ~0 % for two samples. s179 cap.2 fix 1. Existing unit tests that feed a constant `total` across samples may need a look when builds are allowed.
- Queue s179: rows on screen show CPU/RSS up to 4 s stale (`SLOW_TICKS = 4`; fix `!hot && !detail_needed && !slow_due`, but before the first `VisiblePids` message every pid counts as needed, so it needs a UI-side check first); a recycled PID replays the dead process's row for up to 3 samples (`model.rs:686-695` ignores `cached.start` on the replay branch).

### Cohort 68
- NetworkManager slot: `NetworkManagerSlot::on_ready` and `reconcile` demote a failed Connected provider to `Unavailable` (dormant fd, production connector, `wanted`, 5 s `retry_at`) instead of returning `Err`; a provider `Err` is session-fatal (`runtime/mod.rs:585`, and `reconcile()?` at `:593`), so a system-bus restart used to end the WM. Reconcile reports a change on demotion. s180 cap.1 (`network_slot.rs`). The test seam connector (`connect_with`) is not retained across a demotion; production uses `NetworkManagerProvider::connect`.
- MPRIS: a malformed `NameOwnerChanged`/`PropertiesChanged` from any player (parse error, or an `apply` failure) is logged and dropped instead of returned as `Err`, which ended the session; remaining events and `poll_subscription` still run. s180 cap.2.
- Queue s180: Bluetooth `on_ready(&self)` returns the pump read error with `?` (session-fatal on a system-bus restart) and its `retry_if_due`/`next_retry_in` are never called from `lib.rs` (`:227/242-249/267`); the fix needs `&mut self` (pump behind `&self`), so it touches the caller chain. Also audit pulse/audio and notification hosts for the same shape.

### Cohort 69
- Remote-fs: a listing idle timeout now drops the pool key like download/upload and `on_err` do, so the UI's retry re-handshakes instead of multiplexing onto a master that just stalled for `idle` (60 s); matches `INTEGRATION.md:52-53`. s177 cap.2 (`client.rs` `list_stream`). Known cost: dropping the key also `-O exit`s the shared master, so sibling transfers on that host see `ConnectionLost`.
- Queue s177: window close cancels only the local token, so an in-flight remote upload is killed by process exit and its `<name>.flamewm-part-<pid>-<nanos>` temp stays on the remote forever (`explorer/app/lifecycle.rs:273-289`, remote token is `remote_cancel`); the real fix needs a bounded wait for the remote worker (an in-flight counter on `RemoteFs`), since cancelling alone gives the worker no time to clean up before exit.
- Finder walk guard (s182 `mxquan42-ca1dbe`): symlinks are already never followed (`index.rs:432-433,528-533`), so the loop risk is bind mounts only. Proposed same-device gate per root at `walk_entries` (`index.rs:476-490`, enqueue at `:547-549`) NOT landed: btrfs subvolumes and a separately mounted `~/Games` report a different `st_dev` under the same home, so it would silently drop indexable content; a `(dev, ino)` visited set is the safe variant (memory bound = 250k entries cap).

### Cohort 70
- X11 shortcuts: `resolve` skips an optional XF86 keysym that the keyboard map lacks (log + `Ok(Vec::new())`, the shape already used for bare typing keys) instead of returning `NotFound`, which aborted the whole grab set and left the session with zero shortcuts until restart. Honors the existing `is_optional_keysym` doc ("losing one must not drop the rest"). s181 cap.1 fix 1. A skipped binding is not retried on a keymap change (no `unmapped` flag or Settings badge yet).
- Queue s181: Wayland hardcodes the bare-Super Start tap (`wm-wayland/input/keyboard.rs:556-577,647-651`), so rebinding or clearing `ToggleStartMenu` has no effect there and every Super press is swallowed from the client; fix 1 = cache `start_on_super_tap` where `Shortcuts` is rebuilt (`control/apply.rs:64`, `state/mod.rs:979`).

### Cohort 71
- No source change. s184 (`mxqudpso-aebadf`) designed the Bluetooth degrade+retry (`degrade()` + `mark_unavailable()` in `bluetooth.rs`, `on_ready(&mut self)`, `lib.rs` `next_retry_in`/`reconcile`, x11 `runtime/mod.rs:196` registration kept as `mut` and refreshed like the other providers). NOT landed, reasons found while verifying: `BluetoothDeviceControl` also has a Wayland consumer (`wm-wayland/control/media.rs:190` calls `bluetooth.borrow().on_ready()`, would need `borrow_mut`) whose reactor registration is never refreshed, so dropping the pump there leaves a stale closed fd registered (possible bogus wakes after fd reuse); the Wayland side needs its own re-register path first. The shell's Bluetooth source (`startup.rs:692`) is a different type and already removes itself on error.

### Cohort 72
- Terminal paste: `sanitize_paste` now keeps only `\n` (sent as CR) and `\t` besides printable text, dropping every other C0, DEL and C1 (was ESC + C1 only). ^C/^D/^Z/CR in a middle-click PRIMARY paste no longer act as keystrokes (ISIG/EOF are not protected by bracketed paste). s183 cap.1 fix (a). Existing hostile-paste test expectations updated for the dropped BEL (`app/tests.rs:1148,1168`). A pasted `\r\n` now sends one CR instead of two.
- Queue s183: OSC 0/2 title keeps bidi/format chars (U+200B-200F, 202A-202E, 2066-2069) (`screen.rs:1214`); DCS/APC/PM/SOS ignore state has no byte bound (`parser.rs:371`, availability only).

### Cohort 73
- Applications catalog: `collect_desktop_files_at` skips an unreadable directory (log + `Ok(())`) instead of returning `IoFailure`, which `CatalogInputs::scan` propagated with `?`, abandoning every remaining root and leaving the session with an empty catalog (`app_catalog.rs:1155,1164` swallow it). s187 cap.1 fix 1. Known gap: directory stamps drop ctime, so a later `chmod +rx` alone does not trigger a rescan until another change lands. `collect_desktop_files_at` keeps its `FlameResult` signature (recursion still uses `?`); clippy `unnecessary_wraps` could flag it.
- Queue s187 cap.2: no size bound on a `.desktop` file or entry count (`desktop_entry.rs:575` `read_to_string`, `:465`, `:39`); needs a size cap choice (e.g. 256 KiB) before landing.
- s186 (Wayland handler panics): clean, 0 defects. Note: queue entry `dnd_grab.rs:187 unwrap on create_object` has no referent in this checkout (stale).

### Cohort 74
- Control D-Bus: the end-of-drain staged marquee update (`flamewm-control-dbus/src/lib.rs:162`) logs and drops a dispatch failure instead of `?`-propagating it. A same-user peer could stage a zero-size rect, or update after another peer's `DesktopMarqueeEnd`, making the drain return `Err`, which `runtime/control.rs:188` turned into a session-ending turn error. s185 cap.1 edit B. Edit A (drop the link instead of ending the session for any future drain error) not applied.
- Queue s185: `runtime/mod.rs:460-461` `apply_decoration_tokens` / `apply_transition_settings` and `:835` `set_output_work_areas` -> `finish_all_transitions` run outside `handle_event`, so a destroyed-window `BadWindow` there is not filtered by `ignore_destroyed_window_race`. Wrapping them would swallow the error halfway through a per-window loop and leave later frames un-reflowed; needs per-window tolerance inside the loops instead.

### Cohort 75
- No source change. s188 (`mxquioci-b4550e`) confirmed the Wayland side installs NetworkManager and BlueZ calloop sources once at startup (`wm-wayland/control/mod.rs:262-297`) on the fd returned by `watch()`. After the cohort 64/68 degrade paths swap that fd (dormant socketpair, later a new pump fd), the Wayland registration polls a closed descriptor. Design: `network_watch`/`bluetooth_watch: Cell<Option<(i32, RegistrationToken)>>` in `control/service.rs`, `sync_*_watch(state)` called from `after_dispatch` (`service.rs:~428`), replacing the one-shot insertions. NOT landed: 3 files, calloop token removal/insert ordering and borrow lifetimes cannot be checked without a compiler. Same fd-swap hazard blocks the Bluetooth fail-soft change (cohort 71).

### Cohort 76
- No source change. s190 (`mxquktte-fbe738`) queue: (1) a recording (`record.rs:328` `next_frame_until(..)?`) aborts and `PartialOutput::drop` deletes the whole file (`main.rs:423-429,527`) on one transient grab error such as a hot-unplug shrinking the root (X11 `root_bounds` is frozen at connect, `capture.rs:251-258`); fix = stop cleanly with `Ok(None)` and keep the frames, needs a RandR geometry re-read design. (2) A `--name` template without a time placeholder makes the second capture fail with `AlreadyExists` (`main.rs:328-344`) and skips the `--copy` hand-off (`:538-557`); `create_new` is a deliberate anti-overwrite guard, so a numeric-suffix retry is the safe shape; deferred as a UX call.

### Cohort 77
- No source change. Two design-level findings queued:
  - s189 (`mxqukqi0-8a7654`), HIGH: a WM crash kills the `flamewm-lock` child (`PR_SET_PDEATHSIG=SIGKILL`, `flamewm-lock/src/main.rs:50-54`), and the restarted WM comes back unlocked; nothing on WM startup reads `_FLAMEWM_SESSION_LOCKED`. The stale `=1` property (cleared only by the dead supervisor thread, `x11-desktop/src/lock.rs:140-148`) also makes the new WM refuse Super-tap Start, Show-Desktop and fullscreen-escape (`wm-x11/wm/events.rs:420-424,491-492,631-632`). Fix 2 = startup re-lock gated on a flock probe of `flamewm-lock.pid`, plus re-seeding `session_locked`; a security-ordering change that needs a runtime test, so deferred. With `lockTimeoutMinutes=0` nothing re-locks at all.
  - s191 (`mxqulf1r-a10471`): render-x11 never suspends painting for a minimized window (`render-x11/app/mod.rs:1666-1678` has no `PROPERTY_CHANGE_MASK`; no `UNMAP_NOTIFY` arm in `events/event_loop.rs`; `frame.rs:75-87` gates only on `visibility_fully_obscured`). Fix 1 = set suspension from `UNMAP_NOTIFY` (`update_obscured(false, true)`), unsafe alone (reparent unmap+map, stale freeze); needs a runtime check, deferred.

### Cohort 78
- No source change. s192 (`mxqup3pw-76427f`) queue: (1) one out-of-range numeric (e.g. `dock.iconSize=20`, `scale.<out>=0`) fails `snapshot.validate()` and `load_settings` quarantines the whole 189-key file and returns defaults (`settings/load.rs:61-101`, `snapshot_parse.rs:152-160`); `parse_snapshot_clamped` exists but is write-back only. Fix 1 = retry the clamped parse before quarantining. Deferred: it reverses the documented strict-load contract (`snapshot_parse.rs:10-11`, `load_tests.rs`) and must never clamp security-boundary keys, so it is a product decision. (2) No settings file watcher: an external edit made while the session runs is overwritten by the next Settings write from the in-memory snapshot (`services/settings.rs:176-183`, `host.rs:105-145`), with no backup.

### Cohort 79
- Task Manager: after a successful SIGTERM on the pinned pidfd, `signal_with` also sends SIGCONT (best effort, TERM only; `model.rs` ~964). SIGTERM to a stopped (Ctrl-Z `T`) process stays queued until SIGCONT, so the confirmed Terminate reported success and left the process. s194 cap.1 fix 1. The numeric-PID fallback (pre-pidfd kernels) is not changed. A deliberately stopped process (paused VM, debugger break) is resumed by an explicit Terminate; it is about to die anyway. A zombie row still reports success with no effect (needs the row state in `ProcessRequest::Signal`, queued).
- Queue s194 cap.2: signals hit one pid; a Steam/Proton wrapper chain of 5-15 pids survives and keeps GameMode active (`model.rs:916-975`, `lib.rs:37-45`); fix = a separate "End process tree" action (bounded `/proc` walk) or leader-only `killpg`.

### Cohort 80
- No source change. s193 (`mxqup9h7-9d52ec`) queue, both latent (no shipped stylesheet triggers them; `rg` of `ui/` finds `%` sizes only in `ui/lock/lock.css:4-15`, outside any scroller): (1) `%` sizes inside an `overflow` container resolve against the `f32::MAX/1024` scroll probe (`render-core/layout/engine.rs:205-212`, `layout.rs:449-464`), so content extent becomes ~1.7e35 and thumb dragging dies; fix 1 = carry definiteness (`Length::resolve(Option<f32>)`), fix 2 = probe with 0.0. (2) `parse_px` accepts negative padding/gap/border widths (`compile/values.rs:30-63`, `declarations.rs:92-106`) and inverts the layout math (`engine.rs:142-144`). Layout snapshot tests would change either way.

### Cohort 81
- Explorer Trash: `parse_trashinfo` decodes `Path=` byte-faithfully into an `OsString` instead of through `String::from_utf8`. A file with a non-UTF-8 name (legacy Latin-1 archive) was trashed with a raw-byte percent-encoded `Path=` (`desktop-core/trash.rs:305-317`), then dropped by `list` as unparseable: invisible, unrestorable, and skipped by Empty Trash. s195 cap.1 fix 1. `percent_decode` (String) is kept for the bookmarks caller (`places/bookmarks.rs:55`). Display of such an entry still goes through `to_string_lossy` where it already did.
- Queue s195 cap.2: replace-paste/move records an undo entry that cannot restore what it replaced, and undo empties the destination (read `mxqur7jt-52d8e6`).

### Cohort 82
- Notifications: `parse_actions` inspects at most `MAX_ACTION_SCAN_PAIRS = 32` pairs (`notifications/parse.rs`). A client could send an `as` array of up to the D-Bus 64 MiB ceiling (~4M empty-string pairs, none valid so the old early exit never fired) and the shell loop walked all of it. s196 cap.1 fix 1. A `default` action past pair 32 is now ignored; the existing 6-pair test is unaffected.
- Queue s196: the hints dict (`notifications.rs` `while let Some(mut entry) = hints.recurse(..)`) has the same unbounded walk (fix: take the first 64 entries); transport-level `dbus_connection_set_max_message_size` (needs an ffi shim in `flamewm-dbus-reactor`). The rest of the lane was verified clean (text caps, 64/16 queue caps, image-data validation, icon path handling, markup, timeouts, id wrap).

### Cohort 83
- No source change. s198 (`mxquvvb7-72d3a6`) queue, both touch the documented hangup-ordering hazard (`pty.rs:307-314`, the bash 5.2 `$HISTFILE` loss), so a wrong edit regresses it and needs a runtime check: (1) the closing tab's reader thread keeps a dup of the PTY master (`session.rs:188,334-344,397-405`, idle `poll` has no timeout, no `Drop for Session`), so a silent daemonised child (`sleep 3600 &`) never gets the kernel hangup after the shell is reaped; fix = stop socketpair polled by the reader, written after `retire` has taken its master. (2) App exit never waits for the detached teardown threads (`pty.rs:351-365,384-390`, `main.rs:57-61`), so the exit-time master close double-signals HUP and a `trap '' HUP` shell is orphaned; fix = process-wide teardown counter plus a bounded `wait_teardowns` (~350 ms) from `main`.

### Cohort 84
- X11 audio wake source: a read interrupted by a signal (`ErrorKind::Interrupted`) retries instead of returning `FdAction::Remove` (`wm-x11/runtime/mod.rs` ~262). A removed source is never drained again and the producer's `try_send` gates the wake byte, so every later audio snapshot was dropped for the session. s197 cap.1 fix 1. A hard error or EOF still removes it; the re-attach with a fresh socketpair (fix 2) and draining the receiver from the per-turn hook (fix 3) are not landed.
- Queue s197 cap.2: the volume OSD card appears on a default-sink change showing a level the user never set (`shell/osd.rs:53-99,237-252` has no sink identity); fix 1 = add the sink name to `Level` and treat same-volume-different-sink as baseline.

### Cohort 85
- Explorer undo: a transfer that took the `Replace` conflict path is no longer journaled (`jobs.rs` `transfer_one` and `merge_entry`). `replace=true` is a plain `renameat` over the existing entry (`rename_into`, no trash), so undoing the step trashed the new copy (`Undo::Copied`) or moved it back (`Undo::Moved`) and left the destination empty, with the replaced file gone for good. s195 cap.2 / s200 (`mxquyb1b-0655c8`) fix. A replaced transfer now simply has no undo entry (`Step::Done(None)` was already handled by `transfer_batch_with`). Cost: Ctrl+Z after a replace does nothing instead of destroying the destination; a true reversible replace would need the old entry trashed first (queued).

### Cohort 86
- No source change. s199 (`mxquwgds-02c06b`) HIGH, queued with a design scout (s203): unplugging the primary Wayland output never re-homes its windows or layer surfaces. `sync_pointer_layout` (`wm-wayland/drm/outputs.rs:1440-1453`) skips the primary in its `gone` set, so `retire_output` (`state/outputs.rs:169-205`, the only migrator of windows, layer surfaces and grabs) never runs; windows at x >= 1920 on a 2560-wide primary become unreachable, the panel stays on the dead output's layer map (`work_area_on(primary)` keeps the stale rect, `state/mod.rs:1485-1488`), the primary `wl_output` global is never withdrawn (`drm/outputs.rs:464-466`), and `rename_primary_output` is called only at init (`drm/outputs.rs:954`, `backend.rs:319,350`).

### Cohort 87
- Conversion: the document path (`convert_file`, pandoc/pdftotext) refuses a source larger than `MAX_DOCUMENT_SOURCE_BYTES = 32 MiB`. Those children have no memory rlimit (ImageMagick has `-limit`; `unsafe_code = "forbid"` rules out `pre_exec` + `setrlimit`), so a ~5 MB zip-bomb DOCX expanded to ~500 MB of XML and an 8-20x RSS balloon bounded only by the 90 s wall timeout. s202 cap.1 fix 2. Image and media converters are untouched (they return earlier). A legitimate document over 32 MiB now gets a clear error; a small high-ratio zip is not caught (needs a ratio check, queued).
- Queue s202 cap.2: EXIF orientation is never applied (`image-core/jpeg.rs:27-50`, `lib.rs:354-427`), so rotated phone photos get sideways thumbnails and wrong fit boxes; capsule 3 not yet read (`mxqv2sd3-d79184`).

### Cohort 88
- No source change. s203 (`mxqv3wgm-2c3f77`) produced the full design for the cohort-86 primary-unplug defect and confirmed it: in `sync_pointer_layout` (`wm-wayland/drm/outputs.rs`, before the `let primary = state.output.name();` at ~1440) promote the first survivor that has a mode (`d.surfaces.iter().position(|s| s.output.current_mode().is_some())`, never index 0), take its `global` (`global.take()` keeps the `build_output` invariant that only the primary has `global == None`, `outputs.rs:913`), call a new `state.adopt_primary_output(promoted, global)`, and let the existing `gone` filter then run `retire_output`. Order is mandatory: promote first, retire second, `before` scale snapshot first of all. `rename_primary_output` is rejected (it builds a second `Output` and a second global, `state/mod.rs:1166-1178`). Companion edit: lift `work_area()` through `zone_in_layout(self.output_rect_on(&self.primary_name), ..)` (`state/mod.rs:1397-1414`) because a promoted primary is not at (0,0); optional trailing `reflow_if_work_area_changed()` + `request_full_redraw()` as in `apply_mode_geometry:729-734`. Last output unplugged must promote nothing. NOT landed: it adds a new `State` method, changes signatures at three `apply_mode_geometry` call sites and touches the work-area math, none of it compile-checkable here. Residual bug named by the scout: `rename_primary_output` with a different connector name orphans the old output's layer-surface map.

### Cohort 89
- Cursor size: `XCURSOR_SIZE` and the X11 size argument are clamped to 8..=256 (default kept) in `render-x11/native/cursor.rs` (was `> 0` on the argument and no check at all on the env fallback) and `wm-wayland/cursor.rs` (`> 0` only). A theme image near `XCURSOR_SIZE=4096` is 67 MB per shape, ~2.4 GB over the 36 prewarmed Wayland shapes. s205 cap.1 fix 1, applied per backend (the shared helper was not extracted: two call sites in different crates, no common home without a new dependency edge). The X11 reload path (`native/cursor.rs` ~336-340) still only filters `> 0`; its callers pass settings values (24..64). Fix 2 (cap the decoded image edge in Wayland `decode_frame`) not landed.
- Queue s205 cap.2: `icon_theme/walk.rs:176` and `index.rs:122` `read_to_string` an `index.theme` with no size, line or entry cap, per theme on the first icon lookup (wallpaper loader already caps at 256 MiB).

### Cohort 90
- Session activation registry: `partition` reads `<pid>.env` through a new `read_env_file` (`session_env.rs`): `O_NONBLOCK | O_NOFOLLOW`, `fstat` must be a regular file of at most 64 KiB, read bounded by `take`. Before, `fs::read_to_string` on a same-uid FIFO planted at `<pid>.env` blocked in `open(2)` forever, and the activation wave runs before the WM (login hangs until the wrapper's 90 s watchdog). s204 cap.1 fix 1; mirrors the write-side hardening from cohort 56. Publish path untouched.
- Queue s204 cap.2: polkit helper socket (`integrations-linux/polkit_helper.rs:159-213`) is connected and sent the account name and cookie with no `SO_PEERCRED` check or socket-type check, and a stale non-socket file never falls back to the setuid transport (lower rank: `/run/polkit` is root-owned).

### Cohort 91
- No source change. s201 (`mxqv1f55-6219ae`) queue: (1) HIGH, drag-hover activation resolves the task by bare slot index 1000 ms after arming (`shell/taskbar/drag_hover.rs:8,41-55`, `event_router/file_drag_hover.rs:99-108`, `runtime/tasks.rs:120-142,204-213`), so a close or reorder during the hold activates a different window and the dropped file lands there; the click path already captures `TaskSlotTarget` at press and validates it (`app/input.rs:36-45`, `runtime/tasks.rs:108-114,215-238`). Fix = store the captured target with the timer and fire through `task_click_requests_for_target`; needs the timer key bound `Copy` -> `Clone`, a mechanical but compiler-dependent change across two files. (2) A taskbar or dock launch of a removed `.desktop` is silent (`control_actions.rs:170-188,357-370`; only Start registers a launch outcome), and the dock's `mark_launch_pending` (`app/dock.rs:1497-1520`) swallows a second click for 700 ms.

### Cohort 92
- X11 remembered per-app geometry (`wm/manage.rs` ~510): restored with `fit_restore_rect(rect, work_area_for_rect(rect))`, like every other restore path (`wm/window_ops.rs:686-690`), instead of `window_config::fit_to` (the quarter-visible drag rule against the whole-screen bounding box). A rect remembered at `(1500,100,900,150)` with the external monitor later moved to y=300 sat in the gap between outputs and mapped on no output; a rect remembered on a 3840x2160 panel kept its size on a 1920x1080 one. `select_output_for_rect` falls back to the largest overlap, then the primary. s206 cap.1 fix A. `window_config::fit_to` had no other caller and was deleted. A deliberately multi-monitor-wide remembered rect is now shrunk into one output's work area (the stated risk).
- Queue s206 cap.2: a window rule `size` is not capped to the output and its `u32 + decoration -> i32` wraps to a 1 px frame for absurd values (`window-core/window_rules.rs:84-89`, `wm/manage.rs:494-501`, `frame/geometry/configure.rs:46-47,140-157`); Wayland already shrinks into the output (`model/geometry.rs:17-24`).

### Cohort 93
- Remote-fs permissions and host keys (s207, `mxqvaomw-f4a569`):
  - Upload: `stream_to` now runs `umask 077; LC_ALL=C cat > tmp` so the partial file is private while it streams, and `commit_atomic` copies the replaced file's mode onto the temp (`chmod --reference dst -- tmp`) or applies the umask-filtered default for a new file (`chmod +rw`, errors silenced) before `mv -f`. Before, the temp was created with the remote umask (0644) and `mv` carried that over, silently widening a 0600 key. A non-GNU remote (no `--reference`) leaves the file 0600 rather than widening.
  - Download: the local `.flamewm-part` file takes the permissions of an existing destination before the rename (`client.rs` ~863), so a 0600 file is not re-created 0644. A new local file still gets the umask default.
  - `trust_host_key` no longer reads an unreadable or non-UTF-8 `known_hosts` as empty: only `NotFound` means empty, any other read error is returned, so the changed-key guard cannot be skipped and a conflicting second key appended (`client.rs` ~1105).
- Queue s207 cap.2: the remote temp name is `{dst}.flamewm-part-{pid}-{nanos:x}` (+30 bytes) and the local one `{name}.flamewm-part` (+13), so a basename over ~225 / ~242 bytes fails with `File name too long` (`client.rs:873-901`); fix = put the temp in the destination directory with a short fixed name (precedent: archiver short-stem fallback). `cat >` also follows a planted symlink at the temp path (no `O_EXCL`).
- Not landed, untested: the remote command strings (`if [ -e .. ]; then chmod .. fi`) assume a POSIX remote login shell, as the existing `LC_ALL=C cmd` prefix already does.

### Cohort 94
- X11 frame geometry: `apply_frame_geometry` clamps the frame `ConfigureWindow` payload to the 16-bit wire range (`wm/window_ops.rs` ~970): x/y to `i16`, width to `1..=65535`, height to `titlebar+1..=65535`. A client `ConfigureRequest` of height 65520 plus a 25 px titlebar and 1 px inset gave `outer.height = 65546`; X reads the low 16 bits (frame 10 px tall) while `state.outer` kept 65546, and 65510 gave 65536 -> 0 -> a swallowed `BadValue` (`events.rs:170`) with stale state. The create path already clamps (`manage.rs:571-572`). s208 cap.1 fix 1. The client payload (u16 request sizes) is left as is; fix 2 (cap the planned size to the work area) not landed.
- Queue s208 cap.2: `_NET_WM_MOVERESIZE` from any client force-focuses any managed window and starts a WM drag session (`wm/events.rs:1289-1293`, `window_state.rs:263-293`), unlike `_NET_ACTIVE_WINDOW` which goes through `focus_guard::active_request_may_focus`. NOT guarded with the same check: GTK/Qt send this message legitimately right after a button press (recent input is true), so the guard would break client-side-decoration drags; a correct check needs a button-held or owner-window condition. Capsule 3 of s208 not read yet (`mxqvbij7-155bc4`).

### Cohort 95
- X11 root `_NET_DESKTOP_NAMES` read in `reconcile_pending_workspace_metadata` (`wm/events.rs` ~1102) is bounded to 4096 units (16 KiB) instead of `u32::MAX`; any client could grow the property to tens of MiB and have the WM copy it on every PropertyNotify. A truncated read mismatches the WM's own names and takes the existing `Refresh` path (republish), so a legitimate external names list under 16 KiB is unchanged. s208 cap.3 fix 1 (simplified: no `bytes_after` check needed since a mismatch already refreshes).

### Cohort 96
- Archiver create (`flamewm-archiver/src/create.rs`): the walk now skips a file that is the destination archive, its `.partial` or its spool (`is_own_output`, called only for non-directory entries; a name match is required before any `canonicalize`, so the cost is nil for other entries). Before, `create(out=/data/proj/proj.tar.gz, inputs=[/data/proj])` stored the previous `proj.tar.gz` in the new one (about 1 GiB, 2 GiB, 4 GiB per run until ENOSPC) plus the empty spool as a bogus 0-byte entry. s210 cap.2 fix (a), by canonical parent and name instead of `(dev, ino)` (no extra stat per entry). Not covered: the 7z create path (`sevenz::create`, external tool) and a hard-linked or renamed copy of the output.
- Queue s210 cap.1 (7z extraction keeps setuid/setgid/sticky modes: `sevenz.rs:1150-1162` `prune` never chmods; zip/tar mask them at `extract.rs:513,656`); cap.3 (7z has only a pre-flight sum of listed sizes, disabled when the sum is 0 or a `Size` fails to parse, `sevenz.rs:820,936-941`; fix = tally the stage before the move).

### Cohort 97
- 7z extraction (`flamewm-archiver/src/sevenz.rs` `prune`): the staging walk now also strips setuid/setgid/sticky from files (`mode & 0o777`) and applies the zip/tar directory policy (`(mode & 0o755) | 0o700`), best effort (a failed chmod never fails the extraction). Before, the external tool restored the stored unix mode and `prune` only deleted non-regular nodes, contradicting the documented contract at `extract.rs:654`. s210 cap.1 fix (a). Risk accepted as for tar: legitimate setgid directories in group-shared trees lose the bit and group-write on directories is dropped.

### Cohort 98
- Explorer selection (`flamewm-explorer/src/lib.rs` `reconcile_selection`): a missing selected path is dropped only when it is a direct child of the listed folder (`path.parent() == Some(self.path())`). A recursive-search hit lives outside the folder, so a watcher refresh of the folder (one direct-child change, 200 ms quiet) used to drop the highlighted hit, `selected` and `anchor`, and Ctrl+C then copied nothing. Also covers `band_cancel`. s209 cap.1 fix 1; the existing "gone file in /tmp" test is a direct child and keeps its expectation. Risk: a hit under a deleted subtree stays selected until the next search; acting on it fails with NotFound, never on a wrong file.
- Queue s209 cap.2 (HIGH-ish): an inline Rename editor outlives its row after an external delete; `edit == Rename` and `rename_target` are never cleared by a listing install, the field is no longer drawn and `key_inner` keeps routing every key to it (`editing.rs:51-55`, `input.rs:1056-1113,1504-1518`, `projection.rs:845-855,1537-1558`); fix = clear `edit/rename_target` after a listing install when the target is gone and `!busy`, and in `RenameCompleted(Err)` when the target no longer resolves. Not landed: needs the busy/worker ordering checked against a compiler.

### Cohort 99
- Wayland focus (s211, `mxqvkk2u-c9600b`):
  - `state/focus.rs` `LayerKeyboard::Grant`: an open popup keyboard grab is dismissed (`dismiss_popup_grab`, which re-pins the exclusive layer via `restore_keyboard_focus`) before the layer takes the keyboard. Before, a Super-tap launcher mapped over an open panel menu got `wl_keyboard.enter`, but smithay's `PopupKeyboardGrab` re-focused the popup and sent every key to the menu's client. The reverse order was already guarded in `handlers.rs` `grab()`. Risk: the menu client gets `popup_done` while open (its menu closes), matching the invariant of `grab()`.
  - `handlers.rs` `popup_destroyed` and `layer_destroyed` bump `focus_revision.surfaces`, so the gated `refocus_under_cursor` re-runs the hover hit test; before, pointer focus stayed on a destroyed OSD or tooltip until the pointer moved a pixel (no `wl_pointer.enter` for the window beneath, a layer cursor image could persist).
- Queue: s211 capsule 3 not read yet (run `mxqvkk2u-c9600b`).

### Cohort 100
- Wayland idle inhibit (s212, `mxqvkoq8-92cd87` cap.1): `drm/outputs.rs` `on_input_for_power` re-runs `publish_idle_inhibition` (now `pub(crate)`, `protocols/compat.rs`) while inhibited. A video client killed with SIGKILL never sends `zwp_idle_inhibitor_v1.destroy`, smithay only calls `uninhibit` from that request, and the cached level in `output_power` stayed 1, so no idle timer was armed and the panel stayed lit until reboot. The set holds `Weak<WlSurface>` and `is_inhibited(Weak::is_alive)` prunes the dead key, so the next input recomputes the level and `on_inhibit_changed` re-arms the timer. Cost: one tiny-set prune per input event, only while inhibited. This is fix 2 of the capsule; fix 1 (event-driven `Dispatch::destroyed` in vendored smithay) would also remove the wait for the first input.
- Queue s212: two inhibitor objects on one surface collapse into one `HashSet` key (`compat.rs:88-94,241-247`), so destroying either clears the inhibition while the other lives (blanking starts mid-video; needs a per-object id and the "counts surfaces not calls" test rewritten); cap.2 the lock-before-suspend delay inhibitor is released when the lock surface object exists, not when it paints (`drm/init.rs:838-875,946-948`, `session_lock.rs:217-238`; fix = gate on the first committed buffer); cap.3 not read.

### Cohort 101
- Image viewer decode (`flamewm-imageviewer/src/decode.rs` `decode_file_bounded`, s214 `mxqvqpsm-ecc4a9` cap.1+2): the source is opened first with `O_NONBLOCK` and validated on the handle (`file.metadata()`, regular file, size cap) instead of `fs::metadata(path)` followed by a plain `File::open`, so a FIFO or socket swapped in between the two calls cannot block the window's single decode worker forever (every later Load/View/Prefetch job would otherwise never run; prefetching a neighbouring file makes it reachable by browsing). Same pattern as `image-core/src/wallpaper.rs:84-95` and `explorer/src/thumbs.rs:369-382`. The buffer reservation is capped at 8 MiB (`meta.len().min(8 << 20)`), so a doomed 500 MiB non-image grows only as bytes arrive. A hung FUSE/CIFS mount blocking inside the syscall itself is not covered (needs a deadline thread, fix 2).
- Queue s214: header-first read (64 KiB, magic and dimensions) before reading the rest, as the thumbnail path does (`thumbs.rs:400-434`); capsule 3 not read.

### Cohort 102
- Desktop shell game verdict (s213, `mxqvqnut-7f81b5` rank 1; `flamewm-desktop/src/main.rs` ~985): when `client.on_ready` fails, the cached WM verdict (`GameFacts.scheduler`) is dropped and the flag recomputed from the window scan. Before, a `Some(true)` published by a WM that then crashed or lost the bus stayed latched (`verdict()` prefers `scheduler`; the only writer is `ResourceStatusChanged`), so clock, media, weather, sticky notes and wallpaper animation stayed suspended until the desktop restarted. The shell already resets its verdict to `None` on the same loss (`flamewm-shell/src/startup.rs:1683-1689`). Not covered: re-registering the signal client (still a single attempt, fix 1) and the staleness deadline (fix 2).
- Queue s213 rank 2 (MEDIUM): a runner thread panic leaves the published verdict latched, so the shell stays `Some(true)` after the game exits (`sync_resource_status` only republishes on `take_changed()`, `publish_status` dedupes on `last_published`); report ranks 3+ not read (`mxqvqnut-7f81b5` `final_text`).

### Cohort 103
- Polkit helper conversation (s216, `mxqvx2v9-452b93` cap.2; `flamewm-integrations-linux/src/polkit_helper.rs`): `HelperConversation::feed` ends the conversation as `Failed` ("helper line too long") when an unterminated line exceeds `MAX_HELPER_LINE_BYTES = 64 KiB` (`LineBuffer::pending_len`). Before, `LineBuffer::push` appended without bound and only the 120 s conversation limit applied (10 MB/s is about 1.2 GB in the single-threaded shell process). PAM lines are about 1 KiB; the writer is the setuid helper or root, so this is hardening. Fix 1 of the capsule.
- s216 verified: FlameWM has no production `UnixListener::bind` or `listen(` (all in tests); the only production Unix socket is the client connect to polkit's root helper, which still lacks `SO_PEERCRED`/`S_ISSOCK` (queued); all other `UnixStream` uses are in-process `pair()` channels. Queue cap.1 (LOW): `single_instance.rs:41-53` pid file has no exclusive claim (read, decide, `fs::write`; two launches both own, `release` becomes a no-op); fix = `O_EXCL` + `flock` held for the process lifetime.

### Cohort 104
- Notification centre (s217, `mxqvyfu4-0468cf` cap.3; `flamewm-shell/src/notification_host.rs` `Command::DismissItem`): dismissing a row now also dismisses the live toast (`provider.dismiss(id)`, `Ok(false)` when none) and ticks to project the close; before, only the history row went away, so a critical (`expiration()` is `None`) or timeout-0 toast stayed up with no row in the centre and kept counting against the sender's 16-per-sender admission cap. Mirrors `Command::Clear` (`:749-758`). The client now also receives `NotificationClosed(Dismissed)`, as for a toast-side dismiss.
- Queue s217 cap.2 (P2): while game mode is active `tick` returns before `tick_toasts` (`notification_host.rs:1194-1199`), so `expire` never runs; 16 chat messages fill the per-sender cap, the rest are rejected with `LimitsExceeded` before `history.record` (`notifications.rs:832-865`) and are lost for good, and at exit the 16 stale toasts expire in one turn without ever showing; fix = a suppression flag in the provider mirroring DND (record history, no toast), set only from `set_game_mode`. cap.1 (broadcast `ActionInvoked`/`NotificationClosed` instead of addressing the sender) not landed: the id is server-global and monotonic, so the cross-client confusion needs an id wrap, and the spec signals are broadcast.

### Cohort 105 (checkpoint only)
- s215 settings scout (`mxqvwy3o-4f35a4`), nothing landed:
  - cap.1 (product call): the display-scale slider writes a 25% grid (`flamewm-settings/src/consts.rs:128-130`, `sliders.rs:236-245`, `settings-core/src/lib.rs:633-643` rejects non-multiples of 25) while the engine and control API accept every 5% step (`flamewm-platform/src/scale.rs:5-8,60-62`) and the pill shows the true percent, so an output at 110% cannot be nudged from the UI (first arrow sends 125%). The contract test says "a single draggable control", so unifying on `STEP = 5` is a product decision with test/baseline changes.
  - cap.2 (HIGH, deferred): `display/transaction.rs:29-37` retires the pending display transaction before `port.revert_mode`; a failed native revert (RandR `BadMatch` after the driver dropped the mode, 15 s after a mode the monitor cannot show) leaves a black screen with no pending entry, no retry, no OSD and only one `eprintln`. Fix shape: keep the entry (or retry once with the recorded previous mode) when the native revert fails; needs the coordinator state machine checked with a compiler.
  - cap.3: the wallpaper path is persisted before it is validated (not read in full).

### Cohort 106
- Terminal (s218, `mxqvzl5k-d1185f`; "no crash, no unbounded allocation and no PTY echo of attacker bytes" found in the byte state machine and grid):
  - `screen.rs` `osc`: an OSC 0/2 title is the whole remainder joined with `;` (`segments[1..].join(&b';')`), not just the first segment; `printf '\e]2;/src;git status\a'` showed `/src`, dropping `;git status` on every shell or editor title containing a semicolon. The 256-char cap and control filter are unchanged.
  - `screen/charset.rs` `char_width`: the invisible format scalars U+061C, U+180E, U+202A-202E (bidi overrides), U+2060-2064, U+2066-2069, U+FEFF and U+FFF9-FFFB are width 0 like the existing U+200B-200F, so they take no cell and are never stored or copied (a 480-column row of U+202E was 480 cells from 1440 bytes and 480 override characters on the clipboard). U+00AD stays 1 (glibc). Risk: column accounting for output already containing these changes; the tests have no assertion on them.
- Not read: s218 capsule 3.

### Cohort 107 (checkpoint only)
- s219 DRM hotplug scout (`mxqw318n-64c80c`): the lane is already hardened (debounce, errno policy, pageflip watchdog, mode ladder, last-good rollback). Queue, nothing landed:
  - cap.1 (MEDIUM): at runtime `scan_connectors` returns on the first `LegacyRetryRequired` (`drm/outputs.rs:584-596`), so a 3-connector dock hotplug loses the remaining connectors, and the runtime `Err` at `init.rs:403-410` only `eprintln!`s (the legacy retry consumer `init.rs:261-269` is startup only). Fix 1 = per-connector `skip_connector(.., "legacy-interface-required")` + `continue`, returning the error only when `d.surfaces.is_empty()` (the signal-up design is deliberate for first boot, so it needs the `init` consumer read against a compiler). A runtime re-exec must never be triggered.
  - cap.2 (LOW): a failed runtime rescan (`resource_handles()?` EIO/EBUSY after a GPU reset) is dropped after `settle_burst.fire()` with nothing re-armed (`init.rs:394-410`); the stale surface keeps queueing into a disabled CRTC. Fix = one bounded re-arm of the settle timer.
- s221 finder scout (`mxqw4s4h-6f44d6`): the crate has no cancellable search worker or generation-tagged result stream, so a late old-query result cannot land under a new query (matching is synchronous on the UI thread against one index revision). Queue, diagnostics only: (1) every per-item read error (one `ENOENT` race, one root-owned directory) sets `truncated`, shown as "index limit reached" and persisted in the cache header (`index.rs:494-496,517-519,528-530`, `paint.rs:611-618`, `index.rs:679-683`), with no log line; classify `ENOENT`/`ENOTDIR` as benign and count unreadable separately; (2) non-UTF-8 names drop the whole subtree silently while the footer claims completeness (`index.rs:521-526,543-549`, watcher `watch.rs:452-461`); fix = count skipped names and show them, or store `OsStr` paths. A new field must be added to the `Index` equality that `Watcher::rebuild` uses (`watch.rs:616-628`).

### Cohort 108
- App launch (s224, `mxrj55w0-5076bf` cap.1; `flamewm-applications/src/launch.rs` `spawn_reaped_with_id`): the reaper thread logs a non-zero exit within `EARLY_EXIT_WINDOW = 5 s` of launch (`flamewm: launched application <pid> exited early: <status>`), whether or not a startup id exists. Before, an app that died on start (missing shared library, broken script) with `StartupNotify` unset left no trace at all. The startup-notification `Remove` broadcast is unchanged. Not landed: a UI/toast failure signal (needs a per-id dedupe) and a fallback reaper when `thread::Builder::spawn` itself fails (the child stays unreaped, documented in the comment).
- Not landed, product/spec calls: s224 cap.2 unknown Exec field codes abort the launch (`exec_line.rs:109-116`, the spec reading is ambiguous: ignore vs invalid entry); cap.3 the Exec tokenizer accepts single quotes and consumes any backslash escape inside double quotes (`exec_line.rs:10-24`), and drops an empty quoted argument `""` (`:31,43,120`); tightening may regress real-world non-conforming `.desktop` files.

### Cohort 109
- X11 XDND property reads (s225, `mxrj5643-bca04c` cap.1; `flamewm-render-x11/src/app/xdnd.rs`): `MAX_PROPERTY_UNITS` drops from `1 << 22` (16 MiB) to `MAX_SERVED_BYTES / 4 + 1` (65537 units, 256 KiB plus one unit). A foreign client sets `XdndTypeList` with up to 4 Mi 32-bit atoms or `FLAMEWM_XDND_DATA` with 16 MiB; Xlib expands format-32 items to `c_long`, so the read plus `longs()` was about 64 MiB transient on the UI thread before the 256 KiB `MAX_DROP_PAYLOAD_BYTES` check ran. The extra unit keeps an oversized value tripping the existing rejection (`xdnd.rs:201`), and a type list over 65536 atoms is truncated, which only drops formats no real source offers.
- Queue s225 cap.2 (LOW, local attacker model): `copy_tree` checks `symlink_metadata` then reopens by path (`flamewm-desktop-core/src/paste.rs:146-169`), a swap to a symlink between the two follows it; fix = open with `O_NOFOLLOW` and `fstat` the handle. Capsule 3 not read.

### Cohort 110
- Audio stream names (s226, `mxrj58qb-3f2123` cap.1; `flamewm-integrations-linux/src/pulse.rs` `stream_snapshot_from_proplist`): `AudioStreamSnapshot.name` goes through `sanitize_stream_text` (control characters dropped, trimmed, 128 chars) like every proplist field already did. A client-chosen stream name of 10 KiB reached the UI label/subtitle and the wire raw, and one of 70 KB made the encoded line exceed `MAX_LINE_BYTES = 64 KiB`, which aborts the audio event reader (`audio_helper.rs:493-509`), so the whole audio snapshot feed stopped. The existing test (`"Playback"`) is unchanged by the trim.
- Queue s226: cap.2 (MEDIUM): volume writes build a hardcoded 2-channel `ChannelVolumes` (`pulse.rs:238-278`), so a mono source or a 32-channel HDMI sink gets a channel-count mismatch (server rejects or applies two channels); fix = cache the channel count from `SinkInfo`/`SourceInfo`/`SinkInputInfo` and build the cvolume with it. cap.3: the BlueZ device cache and wire snapshot are unbounded (500 cached devices cloned every revision, joined into one ~100 KB string, `bluetooth.rs:361,779-815`, `control-wire/encode.rs:395-414`), the UI shows 5 paired rows; fix = cap at 64 (connected, then paired, then named). Both need the structures read against a compiler. Sink and source endpoint names are not yet checked for the same bound.

### Cohort 111
- Task Manager sampling baselines (s227, `mxrj8hhw-ae2679` caps 1+2; `flamewm-task-manager/src/model.rs`): a failed or non-UTF-8 `/proc/stat` or `/proc/net/dev` read (`read_text` returns `""`, so `total == 0` and `(rx, tx) == (0, 0)`) no longer overwrites the previous baseline. `prev_net` is only replaced when `rx != 0 || tx != 0`, and `prev_global` plus the `prev_cores` swap only when `now.total != 0`. Before, one transient read failure made the next good sample diff against 0: total CPU `100 * 999_000 / 1_000_000 = 99.9%` instead of 2.5%, every core 0.0, and a network rate of the whole accumulated counter (`1e12 B/s`, about 8 Tb/s, instead of 100 MB/s) in the graph history and autoscale. The failed tick itself shows 0 for the affected values. Not covered: a single interface vanishing and returning inside the summed aggregate (needs per-interface counters).
