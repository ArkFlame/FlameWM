# V32 checkpoint (VERIFIED FUSION + CONTINUOUS IMPROVEMENT)

Status: VALIDATING (P0: COMPILED + unit tests green on the SHA below; guard, clippy, nested visual, perf pending).

## Recovery (2026-12-17)
- Branch `main`, HEAD `03e535fa2` (V31.1 cohort 111). `@{u}..HEAD` = 233 local commits; no push evidenced.
- Working tree clean except two untracked user files (left alone): the `2026-12-07-...local-command-caveat...txt` export and `FLAMEWM_V0.0.21_UI_REFERENCE.html`.
- Scouts s228-s230 finished (`mxrjd2j2-9ead4c`, `mxrjdne4-037403`, `mxrjfp3n-fd74de`); reports to be triaged.
- Workspace version 0.2.50 (manifest); private 0.2.49 candidate untouched.
- Models: `commandcode/deepseek/deepseek-v4.1-flash` (tier 1), no fallback so far.

## P0 findings (real executed output, logs in ignored `.agents/runtime/v32/`)
1. `cargo fmt --all -- --check` exit 1 on HEAD: 19 rustfmt diffs from the unbuilt V31.1 source, plus a parse error: `flamewm-shell` (edition 2021) used a let-chain (cohort 104, `notification_host.rs`). Fixed by nesting; `cargo fmt --all` applied.
2. `tools/architecture_guard.py` could not run: the session security policy denies `python3`. Guard status UNVERIFIED (needs the user to run it).
3. `cargo check --workspace --all-targets --locked` (CARGO_BUILD_JOBS=2): running.

## Gate states (separate, per exact SHA)
SOURCE_REVIEWED: yes. COMPILED: pending. TESTS_PASSED: pending. NESTED_VISUAL_PASSED: no. HARDWARE_VERIFIED: no. RELEASED: no.

## P0 result (2026-12-17)
- Compile fixes (commit `b2dc8a6c5`): edition-2021 let-chain in flamewm-shell (my cohort 104), `XCURSOR_SIZE` parsed as i32, clipboard `Arc<Vec<u8>>` from `&[u8]`, polkit wipe without `unsafe` (workspace forbids it), `BTreeSet::range::<str,_>`, rustfmt of 19 diffs. All V31.1 source was never compiled before; these five were the only compile errors.
- `cargo check --workspace --all-targets --locked --keep-going`: exit 0.
- `cargo test --workspace --locked --no-fail-fast` (RUST_TEST_THREADS=2): 9555 passed, 5 failed. Triage: 3 stale fixtures updated (voice curl prefix gained timeouts; two Wi-Fi tests need `ssid_bytes` since empty-SSID rows are now inert); 2 flakes that pass alone under load (`audio_helper::exited_helper_is_reaped...` zombie /proc check, `start_view::cancelled_hover_forces_a_fresh_projection_on_reentry`): queued for a root-cause look, not weakened.
- assistant + shell crates re-run: all pass.
- UNVERIFIED: `tools/architecture_guard.py` (python3 denied by session policy), clippy, nested visual, perf. Push not attempted until the guard can run (hook requires it, not bypassed).

## Cohort A (2026-12-17)
- Commits: `b2dc8a6c5` compile fixes, `9488ebbe8` fixtures+checkpoint, `8ede90694` clippy clean (`cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` exit 0; without `--all-features` wm-wayland reports feature-gated dead-code, as the repo gate intends all-features).
- Fix (this commit): X11 `manage.rs` published `_NET_WM_DESKTOP = current_workspace` for every new window even when a window rule or transient parent placed it on another workspace; now publishes the real `workspace` (pagers/taskbar/EWMH clients saw the wrong desktop). `cargo test -p flamewm-wm-x11`: 846 passed, 0 failed.
- Scouts (all `commandcode/deepseek/deepseek-v4.1-flash`, no fallback): p1 `mxrpg9ds-f416b1`, p2 `mxrpg9sc-0a1eef`, p3 `mxrpga7x-660666`, flaky `mxrpgd18-22b992`, hotplug `mxrpgfgu-2f26a0`, wakes `mxrpgi3g-d6545c`, dups `mxrpgkoi-dbd421`, harness `mxrpgn0s-3bbcd1`.
- Verified harness: Xephyr and dbus-run-session are installed; weston is not. Safe isolated commands: `FLAMEWM_XEPHYR_SCREEN=1280x800 scripts/xephyr` (builds unless `FLAMEWM_XEPHYR_BUILD=0`), `scripts/verify-visual --product`, `scripts/bench-baseline`, `scripts/measure-idle`, `scripts/measure-idle-smaps`. `scripts/check`, `release-gate`, `gate`, `lint`, `bench-memory` and `scripts/version` need python3 (denied in this session).

## Queue (ranked, from scouts)
1. P1 window rules (X11 only live: `window-rules.conf`, `window_config.rs`, `manage.rs:457-509`): add `output=<connector>`, `position=x,y` (output-relative), `maximized=true`; extend recall guard at `manage.rs:502-509`; Wayland has no rules hook (`handlers.rs:952-973`). A second `settings.toml [[window_rule]]/[[monitor_rule]]` engine (`flamewm-api/src/rules.rs`, `flamewm-window-core/src/rules.rs`) has zero consumers: decide delete vs wire.
2. P2 Screenshot portal advertised (`flamewm.portal:3`, `flamewm-portals.conf:10` routes Screenshot=flamewm;gtk first) but `portal.rs:271` `CONSENT_SOURCE_AVAILABLE=false` refuses every call with response 2 (frontends do not fall through to gtk). Fix = production `ConsentSource` (trait `screencast/session.rs:243`) or demote routing; security-sensitive, needs user decision. ScreenCast: stub, `Start` refused, no PipeWire stream owner (`flamewm-pipewire` is a codec only).
3. P3 Explorer Space Quick Look: greenfield; design in scout `mxrpga7x-660666` (new `preview.rs`, Space branch at `app/input.rs:1152`, reuse `thumbs.rs` bounded decode, separate `preview_generation`, UI overlay in `ui/explorer/explorer.html`).
4. Wayland primary unplug (HIGH, deferred, needs real DRM): `drm/outputs.rs:1445-1452` `sync_pointer_layout` excludes the primary from `gone`, so `retire_output` never runs; fix = promote a survivor (`adopt_primary_output`) first. Keyboard unlatch only when the last keyboard is removed (`drm/input.rs:211-220`).
5. Dedup: percent-encode path in 5 places (`desktop-core/trash.rs:305`, `applications/app_catalog.rs:855`, `explorer/mime.rs:805`, `explorer/places/bookmarks.rs:39`, `explorer/lib.rs:1159`) -> `flamewm-api::uri`; decode wrappers (6 sites).
6. Start hover epoch: `START_PROJECTION_EPOCH` process-global static (`start_view.rs:222`) makes `cancelled_hover_forces_a_fresh_projection_on_reentry` flaky under load and can suppress one legitimate hover retry; fix = per-note epoch.
7. Wakes: occluded toplevels answered at 1 Hz (`drm/events.rs:551`), icon loader 5 s timer (`icon_loader.rs:137`). Rejected: watchdog `limit/4` period (tested design, one atomic load per 2 s).

## Nested X11 smoke (isolated Xephyr 1280x800, private D-Bus, debug binaries, `FLAMEWM_XEPHYR_BUILD=0`)
- HEAD `8a0f7faad`: run 1 T06 move PASS, T07 resize FAIL (geom_changed=3, client shape lagged the frame: first run on a cold machine); runs 2 and 3 T06+T07 PASS (geom_changed=2, final 508x329, client/frame/shape consistent). Baseline `v0.2.50` (worktree `/run/media/linsaftw/SDD/work/tools/flamewm-v0250`, target `.../target-v0250`): T06+T07 PASS. Verdict: one timing flake in the first run, no reproducible regression; shape-lag-on-first-run kept as a watch item. Screenshots not captured (script produced none under canary); NESTED_VISUAL_PASSED NOT claimed.
- Logs: `.performance/20261217T153605Z-1691989/` (ignored) and the scratchpad `xe*/`.

## Cohort B (2026-12-17)
- `20e3e6ba7` dedup: one `flamewm_api::uri::percent_encode_path` replaces five copies (desktop-core trash, applications app_catalog, explorer mime/bookmarks/lib); net -19 lines; api/desktop-core/applications/explorer tests pass (94/83/375/150). Writer `mxrqbmq6-bb8ddc` (tier 1, no fallback), reviewed by the parent.
- P1 window rules (X11 only), writer `mxrqbnww-b4994d` (tier 1), parent-reviewed: `window-rules.conf` gains optional `maximized = true|false`, `position = x,y` (relative to the chosen output's work-area origin, absolute without `output`), `output = <connector>` (fallback: exact connector -> primary -> global work area; manage never fails). `position` disables geometry recall like `size`; `fit_restore_rect` keeps the window on screen; transients still ignore rules. Same parser/first-match/whole-file-rejection. `cargo test -p flamewm-window-core -p flamewm-wm-x11`: 120 + 846 passed. NOT yet proven live in nested Xephyr; unplug/reconnect behaviour of an `output=` rule is initial-placement only (no live re-homing); Wayland has no rules hook; dormant `settings.toml [[window_rule]]` engine still unconsumed.

## Cohort C scout queue (2026-12-17, scout `mxrqk40x-e44c96`, tier 1)
- Terminal HIGH: scrollback bounded by lines only; clamp 1,000,000 lines x 480 cols x 16 B = 7.7 GB/pane (`screen.rs:305-322`, `store.rs:159`); fix: byte ledger via `history.rs charged_bytes` (drop cfg(test)) + `scrollback_mb` budget.
- Terminal MEDIUM: paste has no cap (4 copies, ~800 MiB for 200 MiB) and bodies over the 1 MiB PTY write backlog are dropped silently while `LineInput` keeps them and bracketed-paste end marker is lost (`app/selection.rs:275-335`, `pty.rs:17-80`); fix: cap source at 1 MiB + skip LineInput paste when refused.
- Verified clean: OSC/DCS bounds, no OSC 52/8, title single slot, CSI flood bounds, flood repaint is per 16 ms frame.
- GameMode scout `mxrqk9ta-04c42f`: MEDIUM Wayland scanout veto uses a 256 px ring around the hotspot, so a pointer parked 10 px inside the neighbouring output vetoes direct scanout on a fullscreen output (software cursor), costing a composite per frame (`drm/mod.rs:1211-1230, 3578-3586`; pinned by tests `:5322-5333`; product call: comment calls it an accepted false positive). Verified clean: X11 fullscreen restore on client death, Alt+Tab fullscreen, frame-callback pacing, shell-layer scanout.
- Settings scout `mxrqk6hr-dd51c2`: HIGH one out-of-range scalar quarantines settings.toml and defaults get persisted (writer `mxrqqi0u-1717ed`); MEDIUM Text persist payload parse failure writes defaults (`settings_persist.rs:70-75`, latent).
- Clipboard scout `mxrqkcyd-5ef7d6`: HIGH lock clear leaves live CLIPBOARD ownership (writer `mxrqqe9g-91c115`); MEDIUM password-hint check not pinned to owner generation (`keeper.rs:219-231`, queued).
- Explorer scout `mxrqvr7e-cc156f`: lane mostly clean (burst coalescing 200 ms/1 s, bounded stat window, span-based marquee, cancellable thumbnails, 100 ms progress throttle). One LOW queued item: on a 100k-row directory every watcher event runs `is_sorted_by` + `merge_refresh` over all rows (~25-50 ms UI thread/s during a copy, `lib.rs:396-400,923-968`); fixes F1 worker-declared order bit, F2 delta merge by name. Not changed (bounded by MAX_WAIT).
- Terminal paste clamp landed `6d571fe03` (writer `mxrqvqg4-fba126` went stale; parent reviewed the edit it left and tested it). Terminal scrollback byte bound still queued.
- Wayland input scout `mxrqvuk0-e61f3c`: (1) session lock does not end an in-flight client DnD grab, so the lock client can be offered a data offer and a drop can complete behind the cover (`session_lock.rs:154-197`, `input/pointer.rs:1398-1410`); writer `mxrr5cb4-125433` dispatched (compile-only, real-compositor proof pending). (2) QUEUED: an xdg toplevel that unmaps via null buffer is not withdrawn from the model/focus/popup grab (`handlers.rs:356-366,1249-1279`, `state/focus.rs:357-360`; X11 path withdraws at `xwayland.rs:2402`); needs a design and real-client proof.
- X11 WM scout `mxrr8w3e-9c971e` (read, all three decided NO CHANGE for now): (1) `session_is_locked()` is an uncached GetProperty per Alt+Tab step (`events.rs:1224`); the fresh read is a deliberate privacy guard (switcher titles never leave the WM while locked, `switcher.rs:645-652`); using the cached `session_locked` would open a one-frame leak window, so kept. (2) `reconcile_frame_redirects` runs a full client-vector walk per event, but only under opt-in `FLAMEWM_UNREDIRECT_FULLSCREEN` (<1% CPU at 200 windows); revisit before that flag becomes default (fix: dirty flag on five transitions). (3) No client max-size clamp on ConfigureRequest/initial map (hostile 20000x20000 = 1.6 GB redirect pixmap): product policy, needs a user decision (clamp to 2x largest output vs verbatim). Verified clean: client-list dedupe, batched workspace switch with server grab.
- Terminal scrollback 64 MiB byte budget landed `7ce3de39b` (writer `mxrr8stz-d8dfe1`, parent-reviewed all four mutation sites; 271 tests).
