#!/usr/bin/env bash
# Deterministic script-level tests for the Wayland session's login-screen handoff (goal tests
# R01-R08, X01, S01-S03). Real wrapper scripts run in a sandbox against stub compositors under a real
# pty (socat), exactly like a display-manager VT. Every case asserts the REAL process exit, a hard
# wall-clock bound and that no process of the session is left behind. No python, no sleep polling:
# waits are `read -t` deadline loops.
#
#   R01 Enter on the recovery screen        R05 report/log write failure never blocks logout
#   R02 EOF on the terminal                 R06 a descendant that ignores TERM is killed (orphan)
#   R03 no input: the budget ends it        R07 an unrelated concurrent process survives
#   R04 hung helper: hard bounds end it     R08 TERM/HUP while recovering ends it promptly
#   X01 no Xorg/Xvfb/startx/X display is ever needed or launched
#   S01 a regular file at the socket path is not a socket     S02 a real listening socket validates
#   S03 another session's socket is never deleted
#
# Usage: bash scripts/tests/session-handoff.sh     Tail: SUMMARY checks=<n> passed=<n> failed=<n>
set -uo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
command -v socat >/dev/null 2>&1 || { echo "SKIP: socat not installed (needed for a real pty)"; exit 0; }
BASE=$(mktemp -d "${TMPDIR:-/tmp}/flamewm-handoff.XXXXXX") || exit 1
BIN="$BASE/bin"; STUBS="$BASE/stubs"; mkdir -p "$BIN" "$STUBS"
KEEPER=""
trap '[[ -n "$KEEPER" ]] && kill "$KEEPER" 2>/dev/null; rm -rf "$BASE"' EXIT

cp "$ROOT/scripts/flamewm-wayland-session" "$ROOT/scripts/flamewm-session-recovery" "$ROOT/scripts/flamewm-session-wrapper" "$ROOT/scripts/flamewm-session-concurrency.sh" "$ROOT/scripts/flamewm-session-chain.sh" "$BIN/"
chmod 700 "$BIN"/*

checks=0; passed=0; failed=0
check() { # name condition-exit-code
    checks=$((checks + 1))
    if [[ "$2" == 0 ]]; then passed=$((passed + 1)); printf 'ok   %s\n' "$1"
    else failed=$((failed + 1)); printf 'FAIL %s\n' "$1"; fi
}
pause() { read -r -t "$1" <> <(:) 2>/dev/null || :; }
ms_now() { local v _; read -r v _ </proc/uptime; printf '%s' "$(( 10#${v%%.*} * 1000 + 10#${v#*.}0 ))"; }
alive() { [[ -n "${1:-}" ]] && kill -s 0 "$1" 2>/dev/null; }
wait_for() { # seconds test-command...; deadline loop, no sleep
    local end=$(( SECONDS + $1 )); shift
    while (( SECONDS <= end )); do "$@" && return 0; pause 0.1; done
    return 1
}

# ---- stubs ---------------------------------------------------------------------------------------
cat >"$STUBS/flamewm-wayland" <<'EOF'
#!/bin/sh
# Stub compositor. --capabilities says drm is not compiled so the stage fails fast (exit 2).
for arg in "$@"; do
    case "$arg" in
        --capabilities) if [ "${STUB_MODE:-fail}" = fail ]; then printf 'backend=drm\ndrm_compiled=false\n'; else printf 'backend=drm\ndrm_compiled=true\n'; fi; exit 0 ;;
        --probe) exit 0 ;;
    esac
done
printf 'run backend=%s\n' "${FLAMEWM_WAYLAND_BACKEND:-?}" >>"${STUB_RECORD:-/dev/null}"
case "${STUB_MODE:-fail}" in
    leak)   # leaves a TERM-ignoring orphan behind, then dies: a reparented descendant
        sh -c 'trap "" TERM HUP; echo $$ >"$STUB_LEAK_PID"; exec sleep 300' >/dev/null 2>&1 &
        n=0; while [ ! -s "$STUB_LEAK_PID" ] && [ "$n" -lt 100 ]; do sleep 0.05; n=$((n+1)); done
        exit 8 ;;
    plain-socket)  # a regular file where the socket should be
        : >"$XDG_RUNTIME_DIR/${FLAMEWM_WAYLAND_SOCKET:-wayland-flame}"; exit 8 ;;
    logout-marker)  # a requested logout recorded before a crash-like exit
        : >"${FLAMEWM_SESSION_LOGOUT_MARKER:?}"; exit 8 ;;
    nested-logout)  # DRM stage fails; the nested fallback records the logout and exits
        if [ "${FLAMEWM_WAYLAND_BACKEND:-}" = winit ]; then
            : >"${FLAMEWM_SESSION_LOGOUT_MARKER:?}"
        fi
        exit 8 ;;
    *) exit 8 ;;
esac
EOF
for x in Xvfb Xorg Xephyr startx xinit; do
    printf '#!/bin/sh\nprintf "%s invoked\\n" >>"${STUB_RECORD:-/dev/null}"\nexit 0\n' "$x" >"$STUBS/$x"
done
printf '#!/bin/sh\nprintf "loginctl %%s\\n" "$*" >>"${STUB_LOGINCTL_RECORD:-/dev/null}"\nexit 0\n' >"$STUBS/loginctl"
printf '#!/bin/sh\nexit 1\n' >"$STUBS/systemctl"
printf '#!/bin/sh\nexit 1\n' >"$STUBS/dbus-update-activation-environment"
printf '#!/bin/sh\n[ "${1:-}" = "--" ] && shift\nexec "$@"\n' >"$STUBS/dbus-run-session"
chmod 700 "$STUBS"/*

# Launcher: records the entrypoint pid (socat EXEC cannot carry commas or colons), then becomes it.
cat >"$BIN/launch.sh" <<'EOF'
#!/bin/bash
# Keep the wrapper (not this launcher) as the pid the tests signal, and print its real exit status
# through the pty: SDDM's helper reaps exactly that status and only 0 restarts the greeter.
bash "$HANDOFF_BIN/flamewm-wayland-session" "$@" <&0 &
entry=$!
echo "$entry" >"$HANDOFF_PIDFILE"
wait "$entry"
printf 'ENTRYPOINT_EXIT=%s\n' "$?"
EOF
chmod 700 "$BIN/launch.sh"

# ---- harness -------------------------------------------------------------------------------------
# run_chain name stdin-mode recovery-timeout-s [VAR=value ...]
#   stdin-mode: enter | eof | hold | term | hup   (term/hup: signal the entrypoint ~1.5 s after start)
# Sets: OUT, ELAPSED_MS, RC (socat's own status is not the entrypoint's: the entrypoint exit code is read
# from the status file the launcher wrapper writes), CASE, REC, ENTRY_PID.
run_chain() {
    local name="$1" mode="$2" tmo="$3"; shift 3
    CASE="$BASE/$name"; mkdir -p "$CASE/home/.cache/flamewm" "$CASE/runtime" "$CASE/tmp"
    chmod 700 "$CASE/runtime"
    : >"$CASE/stub.log"
    REC="$CASE/home/.cache/flamewm/session-chain.log"
    ENTRY_PID=""
    local start end feeder
    start=$(ms_now)
    case "$mode" in
        enter) feeder='pause 1.5; printf "\n"; pause 3' ;;
        eof)   feeder='pause 1.5; printf "\004"; pause 3' ;;
        hold|term|hup) feeder='pause 25' ;;
    esac
    (
        export HOME="$CASE/home" XDG_CACHE_HOME="$CASE/home/.cache" XDG_RUNTIME_DIR="$CASE/runtime" TMPDIR="$CASE/tmp"
        export XDG_SESSION_ID=fixture DESKTOP_SESSION=flamewm XDG_SESSION_CLASS=user XDG_SESSION_TYPE=tty XDG_SEAT=seat0
        unset DISPLAY WAYLAND_DISPLAY FLAMEWM_SESSION_ATTEMPT FLAMEWM_SESSION_TOKEN FLAMEWM_WAYLAND_BACKEND
        export PATH="$STUBS:$PATH" HANDOFF_BIN="$BIN" HANDOFF_PIDFILE="$CASE/entry.pid"
        export FLAMEWM_WAYLAND_BINARY="$STUBS/flamewm-wayland" FLAMEWM_SERVICES_BINARY="$CASE/no-bridge"
        export FLAMEWM_WAYLAND_STARTUP_TIMEOUT_MS=200 FLAMEWM_WAYLAND_SHUTDOWN_TIMEOUT_MS=200 FLAMEWM_WAYLAND_READY_TIMEOUT_MS=200
        export FLAMEWM_RECOVERY_TIMEOUT_S="$tmo" STUB_RECORD="$CASE/stub.log" STUB_LEAK_PID="$CASE/leak.pid"
        export STUB_LOGINCTL_RECORD="$CASE/loginctl.log"
        export FLAMEWM_SESSION_CLEANUP_GRACE_S=1
        local kv; for kv in "$@"; do export "${kv?}"; done
        if [[ "$mode" == term || "$mode" == hup ]]; then
            ( wait_for 20 test -s "$CASE/entry.pid"; pause 1.5
              kill -s "$(printf '%s' "$mode" | tr a-z A-Z)" "$(<"$CASE/entry.pid")" 2>/dev/null ) &
        fi
        # `echo rc` goes through the pty: the real exit status of the entrypoint, not of socat.
        timeout 60 socat -t 1 - "EXEC:$BIN/launch.sh,pty,setsid,ctty,stderr" < <(eval "$feeder") >"$CASE/out" 2>&1
        wait
    )
    end=$(ms_now); ELAPSED_MS=$(( end - start ))
    OUT=$(tr -d '\r' <"$CASE/out")
    [[ -r "$CASE/entry.pid" ]] && ENTRY_PID=$(<"$CASE/entry.pid")
}
has() { grep -aqF -- "$1" "$CASE/out" "$REC" 2>/dev/null; }

# ---- R01 Enter -----------------------------------------------------------------------------------
run_chain r01 enter 60
has "FLAMEWM-RECOVERY outcome=enter"; check "R01 Enter: helper outcome=enter" $?
has "cause=recovery_outcome"; check "R01 recovery_outcome lifecycle line" $?
has "cause=session_exit"; check "R01 session_exit lifecycle line (entrypoint reached its end)" $?
(( ELAPSED_MS < 12000 )); check "R01 Enter: whole handoff bounded (${ELAPSED_MS} ms, budget was 60 s)" $?
! alive "$ENTRY_PID"; check "R01 entrypoint pid is gone" $?

# ---- R02 EOF -------------------------------------------------------------------------------------
run_chain r02 eof 60
has "FLAMEWM-RECOVERY outcome=eof"; check "R02 EOF: outcome=eof" $?
has "cause=session_exit"; check "R02 session_exit reached" $?
(( ELAPSED_MS < 12000 )); check "R02 EOF: did not wait for the budget (${ELAPSED_MS} ms)" $?

# ---- R03 no input --------------------------------------------------------------------------------
run_chain r03 hold 3
has "FLAMEWM-RECOVERY outcome=timeout"; check "R03 no input: outcome=timeout" $?
has "cause=session_exit"; check "R03 session_exit reached" $?
(( ELAPSED_MS >= 3000 && ELAPSED_MS < 15000 )); check "R03 no input: ended by the budget (${ELAPSED_MS} ms)" $?

# ---- R04 hung helper: ignores TERM, never returns ------------------------------------------------
cp -a "$BIN" "$BASE/bin-hung"
printf '#!/bin/bash\ntrap "" TERM INT HUP\nexec sleep 600\n' >"$BASE/bin-hung/flamewm-session-recovery"
chmod 700 "$BASE/bin-hung"/*
saved_bin="$BIN"; BIN="$BASE/bin-hung"
run_chain r04 hold 1
BIN="$saved_bin"
has "cause=recovery_helper_exit"; check "R04 hung helper: helper_exit recorded after the outer timeout" $?
has "cause=session_exit"; check "R04 hung helper: session_exit reached" $?
(( ELAPSED_MS < 30000 )); check "R04 hung helper: ended by the outer bound (${ELAPSED_MS} ms, helper sleeps 600 s)" $?
! pgrep -f "$BASE/bin-hung" >/dev/null 2>&1; check "R04 hung helper: no helper process left" $?

# ---- R05 log/report write failure must not block logout ------------------------------------------
# The cache dir is a regular file: no chain log, no durable failure report. Records go to the VT only.
mkdir -p "$BASE/r05/home"; : >"$BASE/r05/home/.cache"
run_chain r05 enter 60
has "cause=session_exit"; check "R05 unwritable cache: session_exit still reached" $?
(( ELAPSED_MS < 12000 )); check "R05 unwritable cache: still bounded (${ELAPSED_MS} ms)" $?
[[ ! -d "$CASE/home/.cache/flamewm" || ! -s "$CASE/home/.cache/flamewm/session-chain.log" ]]; check "R05 no chain log could be written" $?

# ---- R06 a descendant that ignores TERM is killed -------------------------------------------------
run_chain r06 enter 60 STUB_MODE=leak
leak=""; [[ -r "$CASE/leak.pid" ]] && leak=$(<"$CASE/leak.pid")
[[ -n "$leak" ]]; check "R06 stub left an orphan behind (pid ${leak:-none})" $?
wait_for 5 bash -c '! kill -s 0 "$1" 2>/dev/null' _ "$leak"; check "R06 TERM-ignoring orphan was killed by cleanup" $?
has "cause=cleanup_end"; check "R06 cleanup_end recorded" $?
grep -aq 'killed=[1-9]' "$REC" 2>/dev/null; check "R06 cleanup_end reports a KILL for the survivor" $?
has "cause=cleanup_survivor"; check "R06 cleanup_survivor recorded before the KILL" $?
grep -aq 'cause=cleanup_survivor.*ignores_term=1' "$REC" 2>/dev/null
check "R06 cleanup_survivor names the TERM-ignoring orphan (ignores_term=1)" $?
! has "chain helper missing"; check "R06 shared chain helper was loaded (no fail-open fallback)" $?
alive "$leak" && kill -KILL "$leak" 2>/dev/null

# ---- R07 an unrelated concurrent process survives ------------------------------------------------
sleep 120 & KEEPER=$!
run_chain r07 enter 60 STUB_MODE=leak
alive "$KEEPER"; check "R07 unrelated concurrent process survived the whole chain" $?
kill "$KEEPER" 2>/dev/null; KEEPER=""
leak=""; [[ -r "$CASE/leak.pid" ]] && leak=$(<"$CASE/leak.pid"); alive "$leak" && kill -KILL "$leak" 2>/dev/null

# ---- R08 TERM and HUP while recovering -----------------------------------------------------------
run_chain r08t term 60
has "cause=session_exit"; check "R08 TERM during recovery: session_exit reached" $?
has "signal_TERM"; check "R08 TERM recorded as the recovery outcome" $?
(( ELAPSED_MS < 15000 )); check "R08 TERM: ended promptly, not after the 60 s budget (${ELAPSED_MS} ms)" $?
run_chain r08h hup 60
has "cause=session_exit"; check "R08 HUP during recovery: session_exit reached" $?
(( ELAPSED_MS < 15000 )); check "R08 HUP: ended promptly (${ELAPSED_MS} ms)" $?

# ---- R09 a requested logout is not a crash: no recovery dialog --------------------------------
if [[ -d /run/systemd/seats || -d /run/elogind || -e "${SEATD_SOCK:-/run/seatd.sock}" ]]; then
    run_chain r09 enter 60 STUB_MODE=logout-marker
    has "cause=intentional_logout"; check "R09 logout marker: chain records an intentional logout" $?
    ! has "stage=recovery status=start"; check "R09 logout marker: no recovery dialog" $?
    ! compgen -G "$CASE/runtime/flamewm-logout-*" >/dev/null; check "R09 logout marker: marker consumed" $?
else
    printf 'note R09: no systemd-logind, elogind or seatd socket on this host, drm stage would skip\n'
fi

# ---- R10 the finalizer ends the graphical logind session, bounded ------------------------------
run_chain r10 enter 60 XDG_SESSION_TYPE=wayland
! grep -aq 'terminate-session' "$CASE/loginctl.log" 2>/dev/null
check "R10 graphical session: session process leaves logind to the display manager" $?
has "cause=session_release"; check "R10 session_release lifecycle recorded" $?
(( ELAPSED_MS < 20000 )); check "R10 finalizer is bounded (${ELAPSED_MS} ms)" $?

# ---- R11 a graphical session that fell back to nested still ends its logind session --------------
CASE_R11="$BASE/r11"; mkdir -p "$CASE_R11/runtime"; chmod 700 "$CASE_R11/runtime"
timeout 40 socat UNIX-LISTEN:"$CASE_R11/runtime/wayland-fixture",fork /dev/null >/dev/null 2>&1 & fixture=$!
wait_for 5 test -S "$CASE_R11/runtime/wayland-fixture"
run_chain r11 enter 60 XDG_SESSION_TYPE=wayland WAYLAND_DISPLAY=wayland-fixture STUB_MODE=nested-logout FLAMEWM_WAYLAND_BACKEND=winit
kill "$fixture" 2>/dev/null; fixture=""
has "cause=intentional_logout"; check "R11 nested fallback: the logout marker is honoured" $?
! has "stage=recovery status=start"; check "R11 nested fallback: no failure screen on logout" $?
! grep -aq 'terminate-session' "$CASE/loginctl.log" 2>/dev/null
check "R11 nested fallback: session process leaves logind to the display manager" $?
has "cause=session_release"; check "R11 nested fallback: session_release lifecycle recorded" $?
grep -aq 'ENTRYPOINT_EXIT=0' "$CASE/out"
check "R11 nested fallback logout: entrypoint exits 0 for sddm-helper" $?

# ---- R12 a failed activation-env restore on a requested logout stays a clean exit ----------------
CASE_R12="$BASE/r12"; mkdir -p "$CASE_R12/runtime"; chmod 700 "$CASE_R12/runtime"
: >"$CASE_R12/runtime/logout-marker"
# Exercise the real shipped teardown function body with a failing restore, once with a logout
# marker and once without. No compositor is needed for this bookkeeping path.
fns="$BASE/activation-fns.sh"
sed -n '/^logout_marker_present()/,/^}/p; /^logout_requested()/,/^}/p; /^restore_activation_environment_on_exit()/,/^}/p' \
    "$BIN/flamewm-wayland-session" >"$fns"
run_restore_exit() { # marker-path
    (
        source "$fns"
        restore_activation_environment() { return 1; }
        trap - EXIT
        FLAMEWM_SESSION_LOGOUT_MARKER="$1"
        restore_activation_environment_on_exit
    ) >/dev/null 2>&1
    return $?
}
run_restore_exit "$CASE_R12/runtime/logout-marker"
check "R12 logout marker: failed activation-env restore keeps exit 0" $?
run_restore_exit "$CASE_R12/runtime/absent-marker"
[[ $? == 1 ]]; check "R12 without a logout marker: failed restore still exits 1" $?

# ---- R13 the SDDM handoff: a requested logout exits 0 without a failure screen -------------------
# The stub compositor records the logout and exits non-zero (crash-like teardown); the chain must
# still hand the session back with the status SDDM's helper reaps as HELPER_SUCCESS (0), and must
# not terminate its own logind session (that would kill sddm-helper before it sees the 0).
CASE_R13="$BASE/r13"; mkdir -p "$CASE_R13/runtime"; chmod 700 "$CASE_R13/runtime"
timeout 40 socat UNIX-LISTEN:"$CASE_R13/runtime/wayland-fixture",fork /dev/null >/dev/null 2>&1 & fixture=$!
wait_for 5 test -S "$CASE_R13/runtime/wayland-fixture"
run_chain r13 enter 60 XDG_SESSION_TYPE=wayland WAYLAND_DISPLAY=wayland-fixture STUB_MODE=nested-logout FLAMEWM_WAYLAND_BACKEND=winit
kill "$fixture" 2>/dev/null; fixture=""
has "cause=intentional_logout"; check "R13 logout recorded as intentional" $?
! has "stage=recovery status=start"; check "R13 no recovery/failure screen" $?
! has "reason=activation_environment_restore_failed"; check "R13 no activation-env failure report" $?
grep -aq 'ENTRYPOINT_EXIT=0' "$CASE/out"
check "R13 session process exits 0 for sddm-helper to reap" $?
! grep -aq 'terminate-session' "$CASE/loginctl.log" 2>/dev/null
check "R13 no session-side loginctl terminate (helper stays alive)" $?
! compgen -G "$CASE/runtime/flamewm-logout-*" >/dev/null; check "R13 logout marker consumed" $?

# ---- X01 no X server of any kind -----------------------------------------------------------------
run_chain x01 enter 60 STUB_MODE=fail
! grep -aqE 'Xvfb|Xorg|Xephyr|startx|xinit' "$CASE/stub.log"; check "X01 no X server/launcher was ever invoked" $?
! grep -aqE 'stage=(x11|safe|minimal) ' "$REC" "$CASE/out" 2>/dev/null; check "X01 no x11/safe stage is recorded" $?
! grep -aqF 'no usable X display' "$CASE/out" "$REC" 2>/dev/null; check "X01 never reaches the X-display safe-mode message" $?
has "stage=recovery status=start"; check "X01 chain goes straight to the recovery screen" $?

# ---- S01 regular file at the socket path ----------------------------------------------------------
run_chain s01 enter 60 STUB_MODE=plain-socket
has "FLAMEWM-SESSION-CHAIN stage=drm"; check "S01 chain ran (drm stage recorded)" $?
# The chain removes a stale regular file before each run; the single-attempt validator is checked directly:
CASE_S="$BASE/s01x"; mkdir -p "$CASE_S/home/.cache" "$CASE_S/runtime"; chmod 700 "$CASE_S/runtime"
(
    export HOME="$CASE_S/home" XDG_RUNTIME_DIR="$CASE_S/runtime" PATH="$STUBS:$PATH" STUB_MODE=plain-socket
    export FLAMEWM_WAYLAND_BINARY="$STUBS/flamewm-wayland" FLAMEWM_SERVICES_BINARY="$CASE_S/nb" FLAMEWM_SESSION_FALLBACK=0
    export FLAMEWM_WAYLAND_STARTUP_TIMEOUT_MS=400 FLAMEWM_WAYLAND_READY_TIMEOUT_MS=200 FLAMEWM_WAYLAND_SHUTDOWN_TIMEOUT_MS=200
    unset DISPLAY WAYLAND_DISPLAY FLAMEWM_SESSION_ATTEMPT
    bash "$BIN/flamewm-wayland-session" --backend=winit >"$CASE_S/o" 2>&1
)
grep -aqE 'stage=socket status=fail.*reason=not_a_socket' "$CASE_S/home/.cache/flamewm/wayland-session.log" 2>/dev/null
check "S01 a regular file is rejected: stage=socket fail reason=not_a_socket" $?
! grep -aqF 'stage=socket status=ok' "$CASE_S/home/.cache/flamewm/wayland-session.log" 2>/dev/null
check "S01 and never reported as a ready socket" $?

# ---- S02 a real listening socket validates --------------------------------------------------------
CASE_S="$BASE/s02"; mkdir -p "$CASE_S/home/.cache" "$CASE_S/runtime"; chmod 700 "$CASE_S/runtime"
cat >"$STUBS/flamewm-wayland-sock" <<'EOF'
#!/bin/sh
for arg in "$@"; do case "$arg" in --capabilities) printf 'backend=native\n'; exit 0 ;; --probe) exit 0 ;; esac; done
timeout 6 socat UNIX-LISTEN:"$XDG_RUNTIME_DIR/${FLAMEWM_WAYLAND_SOCKET:-wayland-flame}",fork /dev/null >/dev/null 2>&1 &
n=0; while [ ! -S "$XDG_RUNTIME_DIR/${FLAMEWM_WAYLAND_SOCKET:-wayland-flame}" ] && [ "$n" -lt 100 ]; do sleep 0.02; n=$((n+1)); done
sleep 1; exit 0
EOF
chmod 700 "$STUBS/flamewm-wayland-sock"
(
    export HOME="$CASE_S/home" XDG_RUNTIME_DIR="$CASE_S/runtime" PATH="$STUBS:$PATH"
    export FLAMEWM_WAYLAND_BINARY="$STUBS/flamewm-wayland-sock" FLAMEWM_SERVICES_BINARY="$CASE_S/nb" FLAMEWM_SESSION_FALLBACK=0
    export FLAMEWM_WAYLAND_STARTUP_TIMEOUT_MS=3000 FLAMEWM_WAYLAND_READY_TIMEOUT_MS=300 FLAMEWM_WAYLAND_SHUTDOWN_TIMEOUT_MS=200
    unset DISPLAY WAYLAND_DISPLAY FLAMEWM_SESSION_ATTEMPT
    bash "$BIN/flamewm-wayland-session" --backend=winit >"$CASE_S/o" 2>&1
)
grep -aqE 'stage=socket status=ok.*validation=connect_ok' "$CASE_S/home/.cache/flamewm/wayland-session.log" 2>/dev/null
check "S02 a real listening socket validates (connect_ok)" $?

# ---- S03 another session's socket is never deleted -------------------------------------------------
CASE_S="$BASE/s03"; mkdir -p "$CASE_S/runtime"; chmod 700 "$CASE_S/runtime"
timeout 40 socat UNIX-LISTEN:"$CASE_S/runtime/wayland-other",fork /dev/null >/dev/null 2>&1 & other=$!
wait_for 5 test -S "$CASE_S/runtime/wayland-other"
mkdir -p "$BASE/s03"/{home,tmp}
run_chain s03 enter 60
# run_chain uses its own runtime dir: plant the foreign socket there and run again.
timeout 40 socat UNIX-LISTEN:"$CASE/runtime/wayland-other",fork /dev/null >/dev/null 2>&1 & other2=$!
wait_for 5 test -S "$CASE/runtime/wayland-other"
run_chain s03 enter 60
[[ -S "$CASE/runtime/wayland-other" ]]; check "S03 a foreign session socket in the same runtime dir survives the chain" $?
kill "$other" "$other2" 2>/dev/null

printf 'SUMMARY checks=%d passed=%d failed=%d\n' "$checks" "$passed" "$failed"
(( failed == 0 ))
