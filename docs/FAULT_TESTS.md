# Fault-injection test index

**Status: script checks verified; cargo suites UNBUILT.** The index script and this document were
written by static reading, then checked at script level with `bash -n scripts/run-fault-tests`
(SYNTAX_OK) and `bash scripts/run-fault-tests --list` (six cases printed, exit 0). No `git`,
`cargo`, build, test, Python or sleep loop was run. The orchestrator owns compilation, test
execution and the commit after the batch lands.

Re-checked 2026-12-27 against the source tree: the test-name rows were matched to their current `fn`
or `mod` with `rg -n "fn <name>"`, and stale line numbers were updated. Five test names had drifted
and were corrected (`helper_exiting_nonzero_at_start_falls_back_to_cpu`,
`missing_helper_binary_falls_back_to_cpu`, `failed_respawns_back_off_and_ask_loginctl_once`,
`immediate_respawn_skips_sleep_loginctl_and_records`, `one_second_of_outline_resize_costs_no_rasters`).
Production-side and shell-script line references that were not re-read (for example the
`supervision.rs` callers and `scripts/x11-startup-faults` line numbers) are unchanged and still need a
check. Line numbers drift; re-run the check after any test move.

## Inventory

Discovery started from `rg -l 'fault' crates --glob '*tests*.rs'`. That bare substring also
matches `default`, so it returns 88 mostly unrelated files; the list below is curated to the
fault-injection modules added this session (standalone `fault`, `fault_tests`, or a documented
fault-injection intent). `backend_fallback_tests.rs` (u36c) and `load_tests.rs` (u34) are included
even though their file names have no `fault`; both declare a documented fault-injection intent.

| Module (file:line of `mod` declaration) | Package | Cargo filter | Fault injected | Unit |
| --- | --- | --- | --- | --- |
| `crates/flamewm-render-x11/src/accel/mod.rs:1249` -> `src/accel/fault_tests.rs` | `flamewm-render-x11` | `fault_tests` | missing helper binary, helper exit at start, mid-session timeout/death; hardware -> software -> CPU chain | u09c |
| `crates/flamewm-platform/src/settings.rs:278` -> `src/settings/load_tests.rs` | `flamewm-platform` | `load_tests` | corrupt settings file quarantined, missing file, legacy keys, atomic persist/load round-trip | u34 |
| `crates/flamewm-wm-x11/src/wm/mod.rs:690` -> `src/wm/startup_fault_tests.rs` | `flamewm-wm-x11` | `startup_fault_tests` | no extensions, no RandR, second WM on root `SubstructureRedirect` | u45 |
| `crates/flamewm-wm-wayland/src/main.rs:151` -> `src/backend_fallback_tests.rs` | `flamewm-wm-wayland` | `backend_fallback_tests` | native DRM init failure, nested winit init failure, failure-record append | u36c |
| `scripts/test-wrapper-faults:39` (shell script, no cargo) | n/a | n/a | missing-library `ldd` preflight vs all-resolved | u15b |
| `scripts/x11-startup-faults` (shell script, no cargo) | n/a | n/a | DISPLAY unset and unreachable (`connect`), second WM on private Xvfb (`become-wm`), healthy WM 3 s timeout; asserts exit and `FLAMEWM-X11-STARTUP-FAIL stage=` with `blast_radius` | w01 |

The Wayland suite is invoked twice, with default features and with `--features drm`, because u36c
requires both feature states to be checked.

## Running

```sh
bash scripts/run-fault-tests --list   # inventory only; no build, test or git
bash scripts/run-fault-tests          # orchestrator only: runs cargo test per module, then the wrapper test
bash scripts/test-wrapper-faults      # standalone shell fault test
```

The runner sets `CARGO_BUILD_JOBS=2` and `RUST_TEST_THREADS=2`, calls `cargo test -p <package> --
<filter>` sequentially (one Cargo owner at a time), and finishes with
`bash scripts/test-wrapper-faults`. It exits 0 only when every case passes and prints a
`SUMMARY fault suites=<n> failed=<n>` tail. A missing module file is a hard failure in both
`--list` and run mode.

`scripts/test-wrapper-faults` already existed from u15b; it was read, not edited. Its two cases
shadow `ldd` with a fake executable in a `mktemp -d` sandbox and source the wrapper's preflight
functions without running the wrapper's main tail. No session, compositor, real `ldd`, network or
build is involved.

## Evidence and precedent

Routes loaded: `flamewm-source-first` (source, declarations and call paths before editing) and
`no-adhoc-scripts` (no Python or temporary scripts; shell inventory in a reusable script).
No vendor-specific harness precedent was needed: the local conventions in
`scripts/test-session-fallbacks` and `scripts/test-wrapper-faults` (documented usage, bounded
exit codes, `mktemp -d` isolation) were followed. `.vendor/**` was not used as a dependency or
runtime input.

Verified here: `bash -n scripts/run-fault-tests` printed SYNTAX_OK and
`bash scripts/run-fault-tests --list` printed all six inventory cases and exited 0 without running
any build, cargo test or git. Verified by static read-back: the four `mod` declarations at
`accel/mod.rs:1249`, `settings.rs:278`, `wm/mod.rs:690` and `main.rs:151`, the crate `name` entries,
the `drm` feature at `crates/flamewm-wm-wayland/Cargo.toml:86`, and the bare `rg` count of 88 files
(matching `default`). Unverified: every `cargo test` invocation and the `--features drm` variant;
no Cargo runner was allowed in this unit.

## Risks

Cargo filters are substring matches on test names: renaming a module requires updating the
`CASES` table and this document. The `--features drm` case needs the DRM development libraries on
the orchestrator host; if unavailable, that case fails while the other four can still pass. The
wrapper test asserts preflight behavior in-process only and does not drive the wrapper supervisor;
`scripts/test-session-fallbacks` covers that path.

## Fallback -> test matrix (p80)

Built from `rg 'fn .*(fallback|missing|corrupt|degrad|absent)' crates/*/src` plus a targeted read of
each named test. A test path is `file:line` (test function); fixture runners use the filters in
`scripts/run-fault-tests:33`. `GAP` means no test injects that condition. Nothing in this matrix was
built or executed. `.vendor/**` holds kwin, smithay and xfwm4 references; no vendor precedent is
needed for a docs-only inventory of already-existing local tests, and no vendor code is a dependency
or runtime input.

| Goal fallback | Test path | Coverage |
| --- | --- | --- |
| Backend: DRM (native) | `crates/flamewm-wm-wayland/src/backend_fallback_tests.rs:16` `native_ok_keeps_the_native_backend`; `:50` `native_without_drm_feature_falls_through_to_nested`; runner `cargo test -p flamewm-wm-wayland -- backend_fallback_tests` (also `--features drm`) | Covered: pure init-outcome mapping, feature gate |
| Backend: nested (winit) | `crates/flamewm-wm-wayland/src/backend_fallback_tests.rs:24` `native_fails_nested_ok_keeps_the_nested_backend`; `:36` `native_fails_nested_fails_goes_headless` | Covered: native -> nested step |
| Backend: X11 (capture chain) | `crates/flamewm-screenshot/src/portal.rs:667` `choose_chain_keeps_only_x11_when_others_unavailable`; `:680` `choose_chain_order_is_portal_then_screencopy_then_x11` | Covered as pure chain; no live X11 connection |
| Backend: minimal / headless | `crates/flamewm-wm-wayland/src/backend_fallback_tests.rs:36` (`NestedFailed` -> `Headless`; `backend.rs:109` "socket alive with no rendering backend") | Partial: mapping only, no runner-state test |
| GPU: hw | `crates/flamewm-render-x11/src/accel/fault_tests.rs:211` `helper_exiting_nonzero_at_start_falls_back_to_cpu`; `:71`, `:142` | Covered via helper-binary injection |
| GPU: sw | `crates/flamewm-render-x11/src/accel/fault_tests.rs:105` (software device kept); `:71` (software tier exhausted -> CPU) | Covered |
| GPU: cpu | `crates/flamewm-render-x11/src/accel/fault_tests.rs:181` `missing_helper_binary_falls_back_to_cpu`; `:326` `helper_timeout_or_death_mid_session_falls_back_to_cpu` | Covered |
| Missing lib | `scripts/test-wrapper-faults:39` (fake `ldd` in `mktemp -d`); `crates/flamewm-session-core/src/diagnostics.rs:621` `fallback_plan_keeps_role_environment_and_stays_alive`; `:636` `shell_fallback_has_no_dialog` | Partial: preflight in-process only; supervisor not driven |
| Missing font | `crates/flamewm-render-core/src/glyphs.rs:1780` `bundled_font_fallback_parses_and_inks_a_glyph`; `crates/flamewm-render-x11/src/xft/default_measure_tests.rs:9` | Partial: bundled asset tested directly; `find_font` (`glyphs.rs:932`) never injected with absent candidates |
| Missing icon | `crates/flamewm-shell/src/icon_loader.rs:1006` `task_icon_miss_with_empty_theme_still_yields_bundled_glyph` | Covered |
| Missing theme | `crates/flamewm-session-core/src/lib.rs:1167` `cursor_theme_core_and_library_fallback_are_explicit`; `:1261` `cursor_theme_resolution_order_and_fallback_chain`; `:1381` `cursor_alias_fallback_covers_standard_names_only_through_targets`; `appearance.rs:512`, `:586` | Covered: theme name/path resolution, no invented theme |
| Missing portal | `crates/flamewm-integrations-linux/src/portal_file_chooser.rs:703` `missing_portal_maps_to_one_clear_message_and_keeps_other_errors`; `crates/flamewm-screenshot/src/portal.rs:651` `choose_chain_skips_unavailable_portal` | Covered as pure map; no live D-Bus injection |
| Corrupt settings | `crates/flamewm-platform/src/settings/load_tests.rs:53` `corrupt_json_is_quarantined_once_and_defaults_are_used`; `:151` truncated; `:176` binary junk; `:196` huge | Covered: quarantine + defaults |
| Panic restart | `crates/flamewm-session-core/src/diagnostics/failure.rs:546` `guard_captures_panic_as_a_failure_record`; `:570` `crash_loop_stops_after_the_window_limit`; `:430`; `src/lib.rs:1267`, `:1285` | Partial: record and bounded-policy tests only; no supervised restart |

### Top 5 gaps - next units

1. p81-missing-font-path: inject zero system font candidates and assert `find_font` (`glyphs.rs:932`) selects the bundled fallback; `glyphs.rs:559` only parses the asset.
2. p82-panic-restart-e2e: drive `install_panic_hook` (`failure.rs:306`) through a supervised child panic and assert the bounded restart plan actually restarts, not just records.
3. p83-wrapper-missing-lib-supervisor: extend `scripts/test-wrapper-faults` beyond the in-process `ldd` shadow to run the wrapper main tail inside a `mktemp -d` sandbox.
4. p84-headless-backend-runner: assert `NextBackend::Headless` (`backend.rs:109`) keeps the socket alive after `NestedFailed` with no rendering backend, not only the pure mapping.
5. p85-portal-absent-bus: inject an absent xdg-desktop-portal over a fake bus and assert both chains degrade live (`portal_file_chooser.rs:468`, `portal.rs:440` are pure maps).

## Wave 2 additions (w13)

Rows below were cited by `rg` against the current shared checkout; every test name and `file:line` was
read from source, not inferred. This is an index of already-existing local tests only, so no
`.vendor/**` precedent is needed and no vendor code is a dependency or runtime input. All rows are
UNBUILT: no `git`, `cargo`, build, test, Python or sleep loop was run in this unit; the orchestrator
owns compilation and the post-batch run.

| Group | Test path (`file:line` — real test name) | Fault injected / coverage |
| --- | --- | --- |
| Config quarantine — core | `crates/flamewm-api/src/safe_config.rs:621` `quarantine_keeps_only_newest_copies` | Retention bounds (`KEEP_QUARANTINED`) on corrupt copies. |
| Config quarantine — explorer prefs | `crates/flamewm-explorer/src/prefs.rs:283` `corrupt_prefs_load_defaults_are_quarantined_and_survive_save`; `:305` `missing_prefs_are_silent_defaults_and_create_no_quarantine` | Corrupt `explorer.toml` quarantined, defaults used, bytes survive save; missing file silent. |
| Config quarantine — terminal store | `crates/flamewm-terminal/src/store.rs:626` `unparsable_terminal_toml_is_quarantined_and_defaults_used`; `:642` `oversized_terminal_toml_is_quarantined_and_defaults_used`; `:660` `missing_terminal_toml_is_silent_defaults` | Unparsable/oversized `terminal.toml` quarantined; missing file silent. |
| Config quarantine — workspaces | `crates/flamewm-platform/src/services/workspaces.rs:425` `corrupt_count_file_is_quarantined_and_bytes_survive_save`; `:454` `missing_count_file_is_silent_none` | Corrupt `workspaces.conf` count quarantined before save; missing file silent. |
| Config quarantine — terminal preferences | `crates/flamewm-terminal/src/app/preferences.rs:193` `corrupt_saved_config_is_quarantined_and_defaults_used` | Corrupt saved config loaded through `store::load_config` quarantined, defaults used. |
| Backend records (G1/G2) | `crates/flamewm-wm-wayland/src/backend_fallback_tests.rs:62` `each_failure_appends_a_record` (G1); `:162` `headless_entry_appends_a_record` (G2) | One record per injected DRM/nested failure; one `headless` record on entering the headless step. |
| Session HOME fallback | `crates/flamewm-wm/src/bin/flamewm-session.rs:708` `mod home_resolution_tests` — `:722` `env_home_wins_and_is_not_a_fallback`; `:737` `unset_or_empty_home_uses_passwd_entry_for_current_uid`; `:757` `fails_when_passwd_has_no_usable_home_and_never_guesses_root`; `:766` `fails_when_status_is_unreadable`; `:774` `passwd_parsing_matches_uid_exactly_and_skips_unusable_homes`; `:797` `real_uid_is_the_first_uid_field` | Unset/empty `$HOME` falls back to the current-uid passwd entry; no root guess, no silent fallback on unusable passwd/unreadable status. |
| Lock — X11 respawn | `crates/flamewm-x11-desktop/src/lock.rs:340` `respawn_until_started<T>` — `:1009` `failed_respawns_back_off_and_ask_loginctl_once`; `:1057` `immediate_respawn_skips_sleep_loginctl_and_records` | Injected spawn/loginctl/sleep closures: crash-loop delay retry and loginctl once; immediate respawn skips both. |
| Lock — fail-safe | `crates/flamewm-lock/src/fail_safe.rs:49` `every_fault_combination_shows_a_lock_and_never_unlocks`; `:75` `each_single_failure_uses_the_solid_colour_without_unlocking`; `:105` `render_fault_keeps_a_cover_and_the_reducer_stays_locked`; `:130` `a_healthy_lock_keeps_the_normal_background_and_stays_locked` | Pure `decide()` table: every render/pam/background fault combination keeps the cover and never unlocks. |
| Lock — PAM dlopen | `crates/flamewm-lock/src/pam.rs:789` `missing_libpam_stays_locked`; `:796` `pam_load_failure_decision_keeps_the_cover_and_loses_only_auth`; `:809` `dlopen_miss_leaves_the_reducer_locked_with_a_cover` | dlopen miss degrades only `lock_auth`; lock surface stays covered, reducer stays locked. |
| Lock — document / wallpaper | `crates/flamewm-lock/src/document.rs:398` `empty_image_uses_builtin_background_and_undecodable_falls_back_to_colour`; `:1288` `self_test_document_decodes`; `:505` `undecodable_wallpaper_still_yields_an_opaque_full_size_cover` | Undecodable/missing wallpaper yields an opaque full-size cover; builtin background fallback. |
| X11 startup | `crates/flamewm-wm-x11/src/wm/startup_fault_tests.rs` (`mod` at `crates/flamewm-wm-x11/src/wm/mod.rs:690`) — `:23` `randr_present_with_successful_selection_has_no_fault`; `:28` `randr_absent_degrades_to_root_geometry_with_a_record`; `:73` `second_wm_on_root_selection_is_fatal_with_a_clear_record`; `:90` `missing_extension_degrades_with_a_record`; `:190` `lost_connection_is_fatal_with_a_blast_radius_record`; `:288` `startup_failure_line_names_each_stage`; `:314` `missing_display_is_named_in_the_connect_cause` | Missing RandR/extensions, second WM on root, lost connection, missing display; each degrades with a classified record/fatal line. |
| Resize budget — snap preview | `crates/flamewm-wm-wayland/src/snap_preview.rs:602` `hundred_translation_motions_rasterise_once`; `:621` `one_second_of_outline_resize_costs_no_rasters` | One simulated second of 1 kHz outline resize stays within the 70-raster budget with injected clock. |
| Resize budget — X11 configure pacing | `crates/flamewm-wm-x11/src/wm/effects.rs:806` `one_second_of_1khz_resize_stays_budgeted_and_flushes_last_batch` (module at `:757` `resize_configure_pacing_tests`) | One second of 1 kHz resize: configure batches <= 70 and trailing deferred batch flushed after the last event. |

## Fallback symbol index (b06)

Built from `rg 'fallback_plan'`, `rg 'FLAMEWM-[A-Z0-9_-]*-(FALLBACK|FAIL)'` and a read of every
quarantine call site under `crates/**`. A test path is `file:line` (the real test name).
`MISSING` means no test asserted that fallback's fault path when the index was taken; the three
MISSING rows below now have tests. All rows are UNBUILT: no `git`, `cargo`, build, test, Python or
sleep loop was run in this unit; the orchestrator owns compilation and the post-batch run.
`.vendor/**` was read-only evidence (kwin, smithay, xfwm4 are present); no vendor code is a
dependency or runtime input. The atomic-write precedent already recorded at
`crates/flamewm-api/src/safe_config.rs:221` (`.vendor/kensaku-master/src-tauri/src/config.rs:500-526`)
was kept, not re-ported; no named vendor reference was supplied for this index.

| Fallback symbol (definition / call site) | Fault-injection test (`file:line` — name) | Coverage |
| --- | --- | --- |
| `fallback_plan` / `fallback_plan_with_cause` — `crates/flamewm-session-core/src/diagnostics.rs:379`, `:385` | `crates/flamewm-session-core/src/diagnostics.rs:621` `fallback_plan_keeps_role_environment_and_stays_alive`; `:636` `shell_fallback_has_no_dialog`; `:644` `window_manager_fallback_shows_a_truthful_notice`; `:656` `restart_exhaustion_fallback_notice_names_the_cause`; `:675` `fallback_message_quotes_hostile_paths` | Covered: environment preserved, per-role notice, exhausted-restart cause, hostile paths quoted. |
| `fallback_plan` supervisor callers — `crates/flamewm-wm/src/bin/flamewm-session/supervision.rs:95`, `:216`, `:247`, `:263`; `crates/flamewm-wm/src/bin/flamewm-session.rs:370`, `:405` | `crates/flamewm-session-core/src/diagnostics.rs:615` (plan shape only) | Partial: no test drives a supervised child through the fallback spawn. |
| `FLAMEWM-GPU-FALLBACK stage=cpu-default status=skip` — `crates/flamewm-render-x11/src/accel/status.rs:108` | `crates/flamewm-render-x11/src/accel/fault_tests.rs:150` `cpu_default_mode_skips_gl_probe_and_records_once` | Covered: exactly one skip record, GL probe never called. |
| `FLAMEWM_RENDER_BACKEND requested=opengl active=cpu device=… reason=…` (replaced `FLAMEWM-GPU-FALLBACK stage=… status=fail`, 2026-12-27) — `crates/flamewm-render-x11/src/accel/classifier.rs` `choice_line`, called from `accel/device.rs` `open_chain` | `crates/flamewm-render-x11/src/accel/classifier.rs` `choice_line_names_the_active_backend_and_the_reason`; `accel/fault_tests.rs` `software_rasteriser_at_hardware_start_is_rejected_and_the_helper_is_dropped`, `helper_exiting_nonzero_at_start_falls_back_to_cpu`, `hardware_start_that_times_out_twice_falls_back_to_cpu` | Covered: one line per decision, reason names the cause. The stage-fail record and its formatter were removed with the software tier. |
| `FLAMEWM-X11-STARTUP-FAIL` — `crates/flamewm-wm-x11/src/startup_failure.rs:76` | `crates/flamewm-wm-x11/src/wm/startup_fault_tests.rs:288` `startup_failure_line_names_each_stage`; `:314` `missing_display_is_named_in_the_connect_cause` | Covered: stage, cause and blast radius in one line. |
| `FLAMEWM-X11-STARTUP-FAIL stage=connect` — `crates/flamewm-wm/src/main.rs:476` | `scripts/x11-startup-faults:81`, `:82`, `:167`, `:168` | Covered by shell fault test: DISPLAY unset/unreachable, second WM on private Xvfb. |

| Quarantine path | Fault-injection test (`file:line` — name) | Coverage |
| --- | --- | --- |
| `crates/flamewm-api/src/safe_config.rs:158` `quarantine`, `:216` `prune_quarantine` | `crates/flamewm-api/src/safe_config.rs:621` `quarantine_keeps_only_newest_copies` | Covered: bounded retention on six injected bad writes. |
| `crates/flamewm-api/src/safe_config.rs:260` `quarantine_and_warn`, `:285` `load_or_default` | MISSING before this unit; now `crates/flamewm-api/src/safe_config.rs:661` `quarantine_and_warn_reports_one_notice_and_preserves_bad_bytes` | Covered: notice names path, cause, defaults and blast radius; bad bytes preserved under a `.corrupt-` copy. |
| `crates/flamewm-api/src/safe_config.rs:318` `quarantine_before_save` | MISSING before this unit; now `crates/flamewm-api/src/safe_config.rs:690` `quarantine_before_save_preserves_bad_bytes_and_passes_valid_file` | Covered: bad bytes quarantined before save, valid file left untouched. |
| `crates/flamewm-api/src/config_store.rs:5` notice contract | `crates/flamewm-api/src/config_store.rs:225` `load_notice_is_delivered_once` | Partial: in-memory notice delivered once; no on-disk fault injected here. |
| `crates/flamewm-explorer/src/prefs.rs:110`, `:126` load, `:119`, `:136` before-save | `crates/flamewm-explorer/src/prefs.rs:283` `corrupt_prefs_load_defaults_are_quarantined_and_survive_save`; `:305` `missing_prefs_are_silent_defaults_and_create_no_quarantine` | Covered: corrupt quarantined and survives save; missing silent. |
| `crates/flamewm-platform/src/host.rs:95` load, `:100` notice-to-failure-record | `crates/flamewm-platform/src/host/tests.rs:872` `start_falls_back_to_defaults_for_non_utf8_settings_file`; `:883` `start_falls_back_to_defaults_for_malformed_settings_value` | Partial: default fallback asserted; the failure-record append is not asserted. |
| `crates/flamewm-platform/src/services/workspaces.rs:39`, `:47` | `crates/flamewm-platform/src/services/workspaces.rs:425` `corrupt_count_file_is_quarantined_and_bytes_survive_save`; `:454` `missing_count_file_is_silent_none` | Covered. |
| `crates/flamewm-platform/src/settings/load.rs:143`, `:154`, `:162`, `:175`, `:182` (`corrupt_name`) | same file at `:143`, `:154`, `:162`, `:175`, `:182` (`corrupt_name_*`) | Covered: naming, extension, collisions, same-directory and bad-path rejection. |
| `crates/flamewm-platform/src/settings/load_tests.rs:53` | `:53` `corrupt_json_is_quarantined_once_and_defaults_are_used`; `:92` `missing_file_loads_defaults_without_quarantine`; `:151` `truncated_file_is_quarantined_and_defaults_are_used`; `:176` `binary_junk_is_quarantined_and_defaults_are_used`; `:196` `huge_file_is_quarantined_and_defaults_are_used` | Covered. |
| `crates/flamewm-terminal/src/store.rs:553` | `crates/flamewm-terminal/src/store.rs:626` `unparsable_terminal_toml_is_quarantined_and_defaults_used`; `:642` `oversized_terminal_toml_is_quarantined_and_defaults_used`; `:660` `missing_terminal_toml_is_silent_defaults` | Covered. |
| `crates/flamewm-terminal/src/app/preferences.rs` saved-config load | `crates/flamewm-terminal/src/app/preferences.rs:193` `corrupt_saved_config_is_quarantined_and_defaults_used` | Covered. |

Three MISSING fallbacks were written as tests; no production behavior changed. The only source
edit beyond tests is the pure `gpu_failure_line` formatter, which emits the identical string as
before, so visuals and log output stay pixel/text-identical. No new dependencies were added.
