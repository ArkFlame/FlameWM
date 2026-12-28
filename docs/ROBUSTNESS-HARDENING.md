# Startup robustness hardening

Scope: the `flamewm-session` binary, the `flamewm` binary and the X11 WM startup path, the
shared startup helpers, the lock and the settings/config loads they touch. Release builds use
`panic = "abort"`, so any reachable panic on these paths is a SIGABRT (exit 134). This document
lists every site changed, the risks found but not changed, and the dependency matrix.

Status: uncommitted working-tree changes. Nothing was committed, and nothing outside the owned
crates was edited.

## 1. Shared helpers (one implementation each)

| Helper | File:line | Purpose |
| --- | --- | --- |
| `output_bounded` | `crates/flamewm-wm-x11/src/startup_safety.rs:26` | Bounded `Command::output`. Moved from the session binary; the session's copy is now a one-line delegate (`crates/flamewm-wm/src/bin/flamewm-session/session_env.rs:320`). |
| `reap_after_kill` | `startup_safety.rs:88` | `SIGKILL`, then wait at most `KILL_REAP_LIMIT` (2 s). Returns `false` when the child is abandoned. Replaces four unbounded `kill(); wait();` pairs. |
| `wait_bounded` | `startup_safety.rs:95` | `try_wait` polled to a deadline; `Ok(None)` on timeout. |
| `run_with_deadline` | `startup_safety.rs:109` | Runs a blocking call on a helper thread with a deadline (used for the X handshake). |
| `say` | `startup_safety.rs:133` | Non-panicking stderr line. `eprintln!` panics when stderr is closed. |
| `last_gasp_line`, `append_line`, `install_last_gasp_hook` | `startup_safety.rs:141`, `:153`, `:159` | Last-gasp line written before the panic record and the abort. Wraps the existing `install_panic_hook`. |
| `which_in`, `available` | `crates/flamewm-wm-x11/src/dependencies.rs:132`, `:158` | Pure `PATH` lookup, and a per-process cached variant. |
| `log_missing_once`, `missing_line` | `dependencies.rs:187`, `:170` | The single `FLAMEWM-DEP name=… status=missing effect=…` line, once per process. |
| `INVENTORY` | `dependencies.rs:38` | The one list of external programs; drives the runtime log and the `--check` report. |

The duplicated `find_on_path` / `is_runnable` probe in the session binary now delegates to
`available`. The duplicated `read_to_string` config reads now use the existing bounded
`flamewm_api::safe_config::read_text` (256 KiB cap, UTF-8 check).

## 2. Hardened sites

| # | File:line | Risk | Fix | Test |
| --- | --- | --- | --- | --- |
| H1 | `crates/flamewm-wm/src/bin/flamewm-session/supervision.rs:397` (in `stop_role`) | Unbounded `child.wait()` after `SIGKILL`. A child stuck in uninterruptible sleep (wedged GPU or filesystem call) holds logout forever. | Bounded `wait_bounded` (2 s); on timeout the failure is recorded as "abandoned" and shutdown continues. | `stop_role` is exercised by `stop_all` in `flamewm-session/tests.rs:66`; the bounded wait itself is `wait_bounded_returns_none_for_a_child_still_running` (`startup_safety.rs` tests). |
| H2 | `crates/flamewm-wm/src/bin/flamewm-session/session_env.rs:300` (activation runner) | Unbounded `child.wait()` after kill. | `reap_after_kill`. | `snapshot.restore_with` (`flamewm-session/tests.rs:274`) covers restore order with an injected runner. The bounded runner itself has no unit test. |
| H3 | `crates/flamewm-wm/src/session_app_compat.rs:561`, `:570` (PAM KWallet handoff) | Unbounded `child.wait()` after kill on the error and timeout arms. | `reap_after_kill`. | No unit test (needs the helper binary). Build only. |
| H4 | `crates/flamewm-wm/src/session_diagnostics.rs:298` (`show_failure_dialog`) | Unbounded `.status()` on `/bin/sh`. | Spawn, then `wait_bounded` 5 s, then `reap_after_kill`. | No unit test. Build only. |
| H5 | `crates/flamewm-wm/src/bin/flamewm-session.rs:392` (`unexpected_spawn_now_delay`) and its two call sites at `:434`, `:469` | `unreachable!()` on the supervisor `SpawnNow` arm. A panic here aborts the login. | Logged degradation: a `supervisor` log line, then a retry after the 500 ms grace period. The supervisor's restart budget still bounds it. | Build; the arm is unreachable by the policy, so it is a guard. |
| H6 | `crates/flamewm-wm/src/session_diagnostics.rs:120` and `:162` (preflight X probe) | `x11rb::connect` and the extension queries have no deadline. A wedged server that accepts the socket but never answers stalls the login before the WM starts. | `run_with_deadline(X_PROBE_LIMIT = 3 s, probe_x_extensions)`. On timeout a `display` FATAL finding names the timeout. | `run_with_deadline_times_out_on_a_wedged_call`, `run_with_deadline_returns_the_value_in_time`. |
| H7 | `crates/flamewm-wm/src/bin/flamewm-session.rs:4` and `:16` (`eprintln!`, `println!`) | Both macros panic when stderr or stdout is closed (the display manager went away). Every session log line goes through them. | Textual macros shadow the std ones for the session binary; they write with `let _ =` and never panic. | Build; shadowed forms are used by every session module. |
| H8 | `crates/flamewm-wm/src/bin/flamewm-session.rs:109` and `crates/flamewm-wm/src/bin/flamewm.rs:16` | A panic wrote only the typed failure record, which goes to one path and no plain line on stderr. | `install_last_gasp_hook` writes `flamewm-session: LAST GASP pid=… : <panic>` to stderr and to both the primary and fallback session logs, then runs the previous hook. | `last_gasp_line_is_one_line_and_names_the_component`, `append_line_into_a_missing_directory_is_ignored`. |
| H9 | `crates/flamewm-wm/src/bin/flamewm-session/session_env.rs:320` (`output_bounded`) and `startup_safety.rs:26` | A failed `try_wait` or a timed-out child left the child unreaped; `output_bounded` also waited unbounded after kill. | Kill and bounded reap on both paths; the error from `try_wait` is returned, not panicked on. | `output_bounded_kills_a_wedged_command_at_the_deadline`, `output_bounded_reports_a_missing_program_as_not_found`, `output_bounded_returns_output_of_a_fast_command`. |
| H10 | `crates/flamewm-wm-x11/src/window_config.rs:44` (geometry load) and `:67` (rules reload) | `read_to_string` with no size cap, and a non-UTF-8 or unreadable file was dropped silently (`.ok()`). | `read_text` (bounded). A non-missing failure is logged with its reason (`too large`, `not UTF-8`, `unreadable`). | No dedicated test added for this site. Build and the `flamewm-wm-x11` suite pass. The read itself is `flamewm_api::safe_config::read_text`, which caps size and checks UTF-8. |
| H11 | `crates/flamewm-wm-x11/src/outline_tune.rs:81` (outline tuning reload) | Same unbounded read; a failure was silently defaulted. | `read_text`; a non-missing failure is logged, then defaults are used. | No dedicated test added. Build and `wm-x11` suite (712 passed). |
| H12 | `crates/flamewm-wm/src/session_diagnostics.rs:207` (preflight tools) | `xsetroot` and `xmessage` were probed ad hoc; `busctl`, `systemctl`, `xrandr`, `gnome-keyring-daemon`, `dbus-update-activation-environment`, `xdg-open` and `sh` had no report at all. | Every inventory entry is checked; a missing one is logged once as `FLAMEWM-DEP` and reported as OK, DEGRADED or FATAL with the effect and the install hint. | `an_empty_path_reports_every_inventory_entry_missing`, `missing_line_has_the_stable_grep_format`, `every_entry_names_an_install_hint_for_each_distribution`. |

Audited and already correct (no change):

| Area | Where | Why it is safe |
| --- | --- | --- |
| Home resolution | `crates/flamewm-wm/src/bin/flamewm-session.rs:191`–`:253` | `HOME` empty or unset falls back to the passwd entry for the real uid; every failure is a typed `Err` with a logged startup failure. Tests exist (`home_resolution_tests`). |
| Session log | `crates/flamewm-wm/src/session_diagnostics.rs:36`–`:85` | Falls back from the state directory to `/tmp`, then to stderr only. Write errors are ignored (`let _ =`). Oversized logs rotate. |
| Lock | `crates/flamewm-lock/src/instance.rs:29` | Non-blocking exclusive `flock`; a second instance gets `AlreadyRunning`, never a wait. `username()` falls back from `/proc/self/status` and `/etc/passwd` to `USER`/`LOGNAME` with no panic. |
| Settings load | `crates/flamewm-platform/src/settings/load.rs:58`–`:92` | Already bounded (`MAX_SETTINGS_BYTES`), corrupt files quarantined to `settings.corrupt-<epoch>` once, defaults used. |
| Settings save | `crates/flamewm-platform/src/settings/persist.rs` (`plan_save`, `merge_settings_text`), `crates/flamewm-platform/src/services/settings.rs` (`ensure_writable`) | Each save re-reads the file and merges: keys changed since the last sync take the in-memory value, the rest keep the on-disk value. A file that exists but cannot be read (I/O error at startup or at save) refuses the save and is never overwritten; startup retries the read before each save. A `disk_io` submission that is refused stays pending for the next schedule or flush. |
| Display order | `crates/flamewm-session-core/src/display_order.rs:9` | Caps remembered outputs; corrupt file yields `None`. (Not an owned crate; no change.) |
| Readiness and supervision waits | `crates/flamewm-wm/src/bin/flamewm-session/readiness.rs:33`, `:189`; `supervision.rs:301` | Every wait has a deadline (`READY_TIMEOUT` 30 s, `SUPERVISOR_SAFETY_TIMEOUT` 1 s, backoff bounded). |
| WM X11 connect | `crates/flamewm-wm-x11/src/wm/event_loop.rs:54` | `connect` error is mapped to `Err`, not a panic. |
| Remaining WM panics | `crates/flamewm-wm-x11/src/wm/controllers.rs:54`, `wm/chrome_runtime.rs:101`, `runtime/mod.rs:458` | Local invariants: the value is set in the branch just above each `expect`. Left as is (see section 4). |

Production `unwrap`/`expect`/`panic!` in the session binary: none. The other matches under
`crates/flamewm-wm` and `crates/flamewm-lock` are inside `#[cfg(test)]` modules.

## 3. Dependency matrix

Each row is in `INVENTORY` (`crates/flamewm-wm-x11/src/dependencies.rs`). Missing is never a panic,
a hang or a startup failure. A `FLAMEWM-DEP` line is logged once per process.

| Dependency | Used by | Behaviour when missing | Impact | apt | pacman | dnf |
| --- | --- | --- | --- | --- | --- | --- |
| `xrandr` | session: saved monitor order restore | Order not restored; outputs keep their layout. | DEGRADED | `x11-xserver-utils` | `xorg-xrandr` | `xrandr` |
| `busctl` | session: systemd user env snapshot | systemd user services do not get the session env; portal activation may see stale DISPLAY. | DEGRADED | `systemd` | `systemd` | `systemd` |
| `systemctl` | session: systemd user env snapshot | Same as `busctl`. | DEGRADED | `systemd` | `systemd` | `systemd` |
| `dbus-update-activation-environment` | session: D-Bus activation env | D-Bus activated services may see stale KDE identity and DISPLAY. | DEGRADED | `dbus-x11` | `dbus` | `dbus-x11` |
| `gnome-keyring-daemon` | session: keyring start | No Secret Service; apps use their own store. | DEGRADED | `gnome-keyring` | `gnome-keyring` | `gnome-keyring` |
| `xsetroot` | session: plain background fallback | No plain background fallback. | DEGRADED | `x11-xserver-utils` | `xorg-xsetroot` | `xsetroot` |
| `xmessage` | session: failure dialog | Notices go only to the session log. | DEGRADED | `x11-utils` | `xorg-xmessage` | `xmessage` |
| `xdg-open` | WM: open URL and folder actions | Action does nothing; logged. | DEGRADED | `xdg-utils` | `xdg-utils` | `xdg-utils` |
| `sh` | session: failure dialog launcher | Dialog not shown; session log still records it. | DEGRADED | `dash` | `bash` | `bash` |

Also checked before this change and still in place: the X display and its extensions (RANDR,
and the rest of `X_EXTENSIONS`; a missing RANDR is FATAL there), the window manager, desktop and
shell binaries, `XDG_RUNTIME_DIR`, the config directory and the session log.

No entry is `Blocking` today. The only fatal checks are the display, the window manager binary
and the required X extensions, as before.

The install hints are the package names I believe ship each program on those distributions. They
were not checked against live apt, pacman or dnf repositories in this environment. See section 5.

Empty-`PATH` evidence (run, not a test):

```
env -i HOME=<scratch>/home PATH= DISPLAY=:98 target/debug/flamewm-session --check
```

It printed one `FLAMEWM-DEP name=… status=missing effect=…` line per dependency (9 lines), then
one `[DEGRADED] dependency …` row per dependency with its install hint, then `[FATAL   ] display`
(no X server on `:98`). Exit status 1. The X failure is the expected one; the dependency rows
prove the degradation path ran without a panic or hang.

## 4. Unconfirmed risks deliberately left

- Three production `expect` invariants in `wm/controllers.rs:54`, `wm/chrome_runtime.rs:101` and
  `runtime/mod.rs:458`. Each value is assigned in the branch directly above. Converting them to
  errors would add dead handling; if the invariant ever breaks, the last-gasp hook now records it.
- `eprintln!` in the `flamewm` WM process (`flamewm-wm-x11`, `flamewm-wm`) is still the std macro.
  The shadowing macros exist only in the session binary. A closed stderr in the WM process would
  panic. The session binary captures the WM's stderr into the session log, so this is unlikely.
  Not changed to keep the change inside the session binary.
- `flamewm_session_core::display_order` and `diagnostics` (the typed failure record writer and its
  panic hook) live in `flamewm-session-core`, which is not an owned crate. The panic hook's record
  append ignores errors already; it was not changed.
- `show_failure_dialog` still runs `xmessage` in the background through `sh -c '… &'`. The shell
  exits at once, and the dialog's lifetime is intentionally unbounded.
- The preflight X probe runs on a detached helper thread. A wedged server leaves that thread
  blocked until the process exits (about 3 s later the session continues without it). The thread
  holds no locks the session needs.
- `pam_kwallet_init` and the other lookups in `session_app_compat.rs` check existence by path;
  they do not time-bound the `exists` check on a hung network or FUSE mount. This is unconfirmed.
- The last-gasp hook is tested for its line format and for ignoring a missing log directory. No
  test triggers a real panic through the installed hook; its wiring (install order, both log paths)
  is verified by build and by code reading only.
- Log writes use `OpenOptions::append` on every line. A full disk drops the line silently (by
  design); the session keeps running.

## 5. Notes for the lead (not done here)

- The doctor crate `flamewm-doctor` does not exist in this workspace. `flamewm-session --check` is
  the session doctor, and the inventory report is in it. If a separate `flamewm-doctor` is wanted,
  it should call `flamewm_wm_x11::dependencies::INVENTORY` and `available`.
- The doctor labels are `[ok]`, `[DEGRADED]` and `[FATAL]` (the existing `Severity` labels). The
  request asked for OK, WARN and FAIL. Renaming the labels belongs to `flamewm-session-core`, which
  is not owned here.
- `docs/DEPENDENCIES.md`, `packaging/**` and `scripts/**` were not edited (ownership rule). They
  should list the nine packages above as optional, and the packaging manifests should add the
  names in the matrix where a distribution package is intended to ship them.
- The install hints need checking on a real apt, pacman and dnf system before they are published.

## 6. Verification

Commands run (CARGO_BUILD_JOBS=2, RUST_TEST_THREADS=2):

- `cargo fmt -p flamewm-wm-x11 -p flamewm-wm`: applied; it reformatted only the owned files listed
  in section 7.
- `cargo test -p flamewm-wm-x11 --lib -- startup_safety dependencies`:
  `test result: ok. 19 passed; 0 failed` (filter matched 19 tests).
- `cargo test -p flamewm-wm --bin flamewm-session`:
  `test result: ok. 36 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.31s`.
- `cargo test -p flamewm-wm -p flamewm-wm-x11`:
  flamewm-wm lib `18 passed`, flamewm-session `36 passed`, flamewm-wm-x11 lib
  `712 passed; 0 failed; 4 ignored`.
- `cargo build -p flamewm-wm --bins`: finished with no new warnings in the touched files.

Compiler warnings that were present before this change (unused imports in
`flamewm-render-x11`, `flamewm-wm-x11/src/lib.rs:29`, `flamewm-platform/.../persist.rs:26`) were
not touched.

## 7. Files changed

- New: `crates/flamewm-wm-x11/src/startup_safety.rs`, `crates/flamewm-wm-x11/src/dependencies.rs`,
  `docs/ROBUSTNESS-HARDENING.md`.
- Modified: `crates/flamewm-wm-x11/src/lib.rs` (two module declarations),
  `crates/flamewm-wm-x11/src/window_config.rs`, `crates/flamewm-wm-x11/src/outline_tune.rs`,
  `crates/flamewm-wm/src/bin/flamewm.rs`, `crates/flamewm-wm/src/bin/flamewm-session.rs`,
  `crates/flamewm-wm/src/bin/flamewm-session/session_env.rs`,
  `crates/flamewm-wm/src/bin/flamewm-session/supervision.rs`,
  `crates/flamewm-wm/src/session_app_compat.rs`, `crates/flamewm-wm/src/session_diagnostics.rs`.

Not touched: `crates/flamewm-wm-wayland/**`, `scripts/**`, `packaging/**`, `ui/**`,
`crates/flamewm-settings/**`, `crates/flamewm-api/src/settings.rs`, render-core glyphs,
`docs/DEPENDENCIES.md`. Nothing was committed.
