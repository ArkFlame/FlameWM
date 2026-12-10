# Vendor fusion: session supervision and concurrent same-UID sessions (F23/F24)

Status: findings from code reading; hardware-independent helper and tests landed; existing-script patches
below are NOT applied (owned by the session scripts' owners). No compositor, D-Bus, systemd or cargo was run.

## Scope

- Scripts reviewed: `scripts/flamewm-wayland-session` (1754 lines), `scripts/flamewm-session-wrapper` (705),
  `scripts/flamewm-session-recovery`, `scripts/tests/session-*.sh`.
- Landed: `scripts/flamewm-session-concurrency.sh` (pure decisions) and
  `scripts/tests/flamewm-session-concurrency.sh` (22 checks, `SUMMARY checks=22 passed=22 failed=0`).

## Reference (vendor) facts

| Topic | Reference | Fact |
| --- | --- | --- |
| Target ownership | `.vendor/cosmic-epoch/cosmic-session/data/cosmic-session.target` | `BindsTo=graphical-session.target`, `Before=graphical-session.target`; ordering lives in the target, not in the compositor. |
| Start/stop | `.vendor/cosmic-epoch/cosmic-session/src/systemd.rs` `start_systemd_target` / `stop_systemd_target` | `systemctl --user start --no-block cosmic-session.target` after env publish; `stop` at exit. |
| Env publish | same file, `set_systemd_environment` | `systemctl --user set-environment KEY=VALUE`; global, not per session. |
| Env cleanup | `.vendor/plasma-workspace/startkde/startplasma.cpp` (env cleanup block near line 508-531) | Drops only session variables that are NOT set in the starting process, via systemd `UnsetEnvironment`; then `syncDBusEnvironment` (~line 530). No compare-and-restore. |
| systemd method | `.vendor/systemd/src` | `UnsetAndSetEnvironment` NOT-PRESENT in the vendored tree (only `NOTIFY_SOCKET` in `src/login/logind.c`). Do not depend on it without checking the systemd version. |
| Readiness | none of the above use sd_notify | Repo rule: no NOTIFY_SOCKET. Note that `tools/architecture_guard.py` J11-G08 (line ~663) checks only Rust `env::var` literals; shell reads are not guarded. |

Repo gap versus cosmic: nothing in FlameWM starts `graphical-session.target`, and no user unit ships
(`rg graphical-session` finds only the vendored session notes). User services with
`WantedBy=graphical-session.target` never start in a FlameWM session.

## Findings (ranked)

### H1 Readiness is read from one shared log (high)

`scripts/flamewm-wayland-session` line ~1037-1046 writes `$CACHE_DIR/wayland-session.log` for every
session of the same user (`mv` rotation at start, then `exec >>`). `scan_compositor` (lines ~1251-1272)
and the XWayland display search (line ~1384, `tail -n 1`) grep that same file. Session A can therefore see
`stage=presented status=ok code=8` or `XWayland ready on DISPLAY=:N` written by session B, mark itself
presented, and export B's DISPLAY. The `mv` also moves A's live log to `.1` while A keeps writing to it.

Fix: `session_log_path` (new helper) keyed by `FLAMEWM_SESSION_TOKEN`; keep `wayland-session.log` as a
symlink to the newest file with `ln -sfn` for humans.

### H2 Activation environment is global and restored without ownership (high)

Lines ~1451-1456 publish `XDG_SESSION_TYPE`, `XDG_CURRENT_DESKTOP`, `XDG_MENU_PREFIX`, `WAYLAND_DISPLAY`,
`DISPLAY` with `dbus-update-activation-environment --systemd` (line ~1537). The D-Bus bus and systemd user
manager are shared by all sessions of a UID (`$XDG_RUNTIME_DIR/bus`, lines ~985-990 detect it and reuse it).
On exit, `restore_activation_environment` (lines ~1482-1518) writes the snapshot taken at session start.
If A exits after B published, A's snapshot (taken before B) unsets or rewrites B's `WAYLAND_DISPLAY`.

Fix: compare-and-restore. A key is restored only when its current value equals the value this session
published (`activation_restore_action`). Patch sketch below.

### H3 Socket accepted by name, not by owner (high when two sessions share a runtime dir)

The compositor binds `ListeningSocketSource::with_name(&socket_name)` with the default `wayland-flame`
(`crates/flamewm-wm-wayland/src/main.rs` lines 337-338, 465). `socket_validate` (lines ~1340-1356) accepts
any listener that answers `connect` on `$XDG_RUNTIME_DIR/wayland-flame`. Two sessions of one UID share
`/run/user/UID`, so session B can export `WAYLAND_DISPLAY=wayland-flame` for session A's compositor, or
the second bind fails on the existing node (to verify on a live run: smithay/wayland-rs behaviour on an
existing socket path is not checked here).

Fix: default socket name per session (`wayland-flame-$TOKEN`), exported to the compositor so both sides agree.

### M1 Safe/minimal mode can attach to another live session's X display (medium)

`find_own_x_display` (wrapper lines ~275-290) accepts any X socket owned by this UID that answers `xdpyinfo`.
With two sessions, the safe-mode WM is started on the other session's display, and its cleanup sends TERM
to that WM. `Xvfb :99` is fixed (wrapper line ~300, wayland line ~335) and collides with a second session.

Fix: `first_free_x_display` for Xvfb; refuse a display whose root has `_NET_SUPPORTING_WM_CHECK`
(`xprop -display ":$n" -root _NET_SUPPORTING_WM_CHECK`), i.e. a WM is already running there.

### M2 Process-group kill is missing on the non-chain path (medium)

With `FLAMEWM_SESSION_FALLBACK=0` (or a display manager entry that runs `flamewm-session` directly) the
wrapper starts the session with `"$SESSION" "$@" &` (wrapper line ~648). Stop signals only `session_pid`
(line ~676) and the watchdog runs `pkill -KILL -P` (direct children only, line ~669). Grandchildren
(bridge children, shell clients, XWayland) survive logout and can hold the socket and the X lock for the
next login. The chain path (`chain_cleanup`) covers this only through the token scan.

Fix (to test on a live machine): start with `setsid` so the session is a process-group leader, then signal
`-- -$session_pid`.

### L1 Token scan has no entry terminator (low)

`chain_descendants` (wrapper line ~203) uses `grep -alF "FLAMEWM_SESSION_TOKEN=$TOKEN"`. Tokens differ by
pid, so a live collision needs a pid reuse; the fix is still free. Use `session_environ_has_token`.

### L2 Crash-loop guard is shared on purpose (accepted)

`CHAIN_STATE` (wrapper line ~48) is shared across display-manager entries by design (comment line ~100).
Under two sessions, one clean stop clears the counter of the other. Accepted; document, do not change.

### L3 No session-scoped systemd target (medium, plan)

Add `packaging/systemd/user/flamewm-session.target` with `BindsTo=graphical-session.target` and
`Before=graphical-session.target`, started with `systemctl --user start --no-block` after envsync and stopped
at chain exit. Needs a live user manager to verify, so it is a next unit, not part of this slice.

## Exact patches for existing scripts (applied)

Status: P1-P5 and M2 are applied in `scripts/flamewm-wayland-session` and `scripts/flamewm-session-wrapper`.
Each script sources `flamewm-session-concurrency.sh` near the top, and the helper is registered in
`packaging/install-manifest.txt`. The line numbers below are from before the patches and are historical.

P1 `scripts/flamewm-wayland-session` lines ~1037-1046 (H1):
```
-candidate="$LOG_DIR/wayland-session.log"
+candidate="$(session_log_path "$LOG_DIR" "${FLAMEWM_SESSION_TOKEN:-$$-$RANDOM$RANDOM}")"
 if [[ -f "$candidate" ]]; then mv -f ... ; fi   # delete this rotation: names are unique now
+ln -sfn "$(basename "$candidate")" "$LOG_DIR/wayland-session.log" 2>/dev/null || :
```
Then update every script reader of `wayland-session.log`: `scripts/test-session-fallbacks`,
`scripts/tests/session-handoff.sh`, `scripts/tests/wayland-session-matrix.sh` (plus the docs that name it).
Applied: the matrix log-mode and socket cases now expect per-session logs and the per-session socket name;
the session-handoff S02 stub honours `FLAMEWM_WAYLAND_SOCKET`. `scripts/test-session-fallbacks` passes 147/147
(`SUMMARY checks=147 passed=147 failed=0`).

P2 `scripts/flamewm-session-wrapper` lines ~203-204 (L1):
```
-done < <(grep -alF "FLAMEWM_SESSION_TOKEN=$FLAMEWM_SESSION_TOKEN" /proc/[0-9]*/environ 2>/dev/null)
+for e in /proc/[0-9]*/environ; do
+    session_environ_has_token "$e" "$FLAMEWM_SESSION_TOKEN" || continue
+    f="${e#/proc/}"; printf '%s\n' "${f%%/*}"
+done
```

P3 `scripts/flamewm-wayland-session` lines ~1491-1510 (H2): replace the unconditional restore with
```
+cur_env="$(run_bounded 3 systemctl --user show-environment 2>/dev/null)"
+for key in "${ACTIVATION_SNAPSHOT_KEYS[@]}"; do
+    cur="$(printf '%s\n' "$cur_env" | sed -n "s/^${key}=//p")"
+    case "$(activation_restore_action "$cur" "${ACTIVATION_PUBLISHED[$key]:-}" "${ACTIVATION_SNAPSHOT_VAL[$key]:-}")" in
+        skip) ;;
+        unset) ACTIVATION_UNSET+=("$key") ;;
+        restore:*) ACTIVATION_RESTORE+=("$key=${ACTIVATION_SNAPSHOT_VAL[$key]}") ;;
+    esac
+done
```
where `envsync_publish` fills `ACTIVATION_PUBLISHED[key]` and `ACTIVATION_SNAPSHOT_VAL[key]` (associative arrays),
and the restore then calls `dbus-update-activation-environment` for `ACTIVATION_RESTORE` and
`UnsetAndSetEnvironment` (busctl) only for the keys that passed the check. Verify on a live login with two
sessions before shipping; this sketch is not executed.

P4 `scripts/flamewm-wayland-session` line ~803 (H3):
```
-SOCKET_NAME="${FLAMEWM_WAYLAND_SOCKET:-wayland-flame}"
+SOCKET_NAME="${FLAMEWM_WAYLAND_SOCKET:-wayland-flame-${FLAMEWM_SESSION_TOKEN:-$$}}"
+export FLAMEWM_WAYLAND_SOCKET="$SOCKET_NAME"
```
Keep the compositor default in `crates/flamewm-wm-wayland/src/main.rs:338` in step with this (separate unit).

P5 `scripts/flamewm-session-wrapper` lines ~275-290 and ~299-303 (M1): in `find_own_x_display`, before the
`printf ':%s' "$n"` add
```
+    if timeout 2 xprop -display ":$n" -root _NET_SUPPORTING_WM_CHECK 2>/dev/null | grep -q 'window id'; then continue; fi
```
and replace `export DISPLAY=:99` / `Xvfb :99` with `_d="$(first_free_x_display 99 120 /tmp)"` and use `$_d`.

## Adversarial review follow-up (applied)

- Token and attempt inheritance: only a chain child (`FLAMEWM_CHAIN_OWNER` equals the parent pid) keeps them;
  anything else mints a fresh token and drops `FLAMEWM_SESSION_ATTEMPT`. The bus-wrap re-exec exports the owner.
- Inherited `FLAMEWM_WAYLAND_SOCKET` is honoured only for a chain child.
- `chain_descendants` in both scripts uses the exact NUL-entry match (no substring grep).
- Safe-mode attach requires an affirmative `_NET_SUPPORTING_WM_CHECK: not found`; xprop timeouts skip the display.
- Xvfb: `start_owned_xvfb` exports a display only when its lock names the Xvfb pid and the process is alive.
- Signals to the session leader or group check its start time (`session_leader_is`); a reused pid is refused.
- Residual, not closed: the activation-environment restore reads the manager state and then writes it; neither
  systemd nor D-Bus has a compare-and-set, so a publish by another session inside that window can be overwritten.
- Residual, not closed: `reap_session_group` runs after the leader is reaped; if the whole group exits and the
  pgid is reused in that instant, the signal has no identity check.

## Next units

1. Live two-session run (two logins, same UID) and a read frame: not done; the tests above are fake-session only.
2. M2 process-group test: done (`scripts/tests/flamewm-session-process-group.sh`, 8/8; the HEAD wrapper control fails 2 checks).
3. L3 `packaging/systemd/user/flamewm-session.target` and the start/stop calls (needs user manager).
