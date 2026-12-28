#!/usr/bin/env bash
# Test matrix for scripts/flamewm-wayland-session.
#
# Drives the real wrapper against a stub compositor (FLAMEWM_WAYLAND_BINARY), a stub services bridge,
# stub D-Bus/systemd environment tools and a stub Xwayland. Nothing here
# touches a seat, a compositor, Xwayland, cargo or the network: every case runs in its own temporary
# HOME and XDG_RUNTIME_DIR and asserts on the wrapper exit code, the stub's argv/environment record
# and the session log.
#
# Usage: bash scripts/tests/wayland-session-matrix.sh [-v]
# Exit: 0 when every check passes, 1 otherwise. Machine-readable tail: `SUMMARY cases=<n> passed=<n>
# failed=<n>`.
#
# What is covered (one or more checks per case):
#   default-backend, inherited-display-drm, nested-flag-wins, flag-stripped, drm-flag-explicit,
#   capability-gate-missing, capability-unsupported, probe-advisory, runtime-missing,
#   runtime-insecure, missing-binary-127, not-executable-126, sigterm-forward,
#   sigterm-escalate, log-mode-rotation, socket-xwayland-activation, invalid-backend,
#   kde-identity-sanitized, desktop-exec-contract, presented-gate, queued-not-presented,
#   no-frame-queued, activation-restore-failure, abort-before-frame, logout-restore-failure.
set -uo pipefail

SELF_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd -- "$SELF_DIR/../.." && pwd)
WRAPPER="$ROOT/scripts/flamewm-wayland-session"

BASE=$(mktemp -d "${TMPDIR:-/tmp}/flamewm-wayland-session-matrix.XXXXXX") || exit 1
cleanup() { [[ -n "${MATRIX_KEEP:-}" ]] || rm -rf "$BASE"; }
trap cleanup EXIT

PASSES=0
FAILS=0
CASES=0
FAILED_CASES=()

ok() { PASSES=$((PASSES + 1)); printf 'ok   %s: %s\n' "$CASE_NAME" "$1"; }
bad() { FAILS=$((FAILS + 1)); FAILED_CASES+=("$CASE_NAME/$1"); printf 'FAIL %s: %s: %s\n' "$CASE_NAME" "$1" "$2"; }

check_eq() { # name expected actual
    if [[ "$2" == "$3" ]]; then ok "$1"; else bad "$1" "expected [$2] got [$3]"; fi
}
check_ne() { # name unexpected actual
    if [[ "$2" != "$3" ]]; then ok "$1"; else bad "$1" "value must differ from [$2]"; fi
}
check_file_has() { # name file needle
    if [[ -f "$2" ]] && grep -Fq -- "$3" "$2"; then ok "$1"; else bad "$1" "$2 lacks [$3]"; fi
}
check_file_lacks() { # name file needle
    if [[ -f "$2" ]] && grep -Fq -- "$3" "$2"; then bad "$1" "$2 unexpectedly contains [$3]"; else ok "$1"; fi
}
check_file_lacks_line() { # name file line (exact whole line; the record also holds paths that embed the needle)
    if [[ -f "$2" ]] && grep -Fxq -- "$3" "$2"; then bad "$1" "$2 unexpectedly contains line [$3]"; else ok "$1"; fi
}
check_mode() { # name file expected-mode
    local actual
    actual="$(stat -c %a "$2" 2>/dev/null || printf 'missing')"
    if [[ "$actual" == "$3" ]]; then ok "$1"; else bad "$1" "mode of $2: expected $3 got $actual"; fi
}

STUB_COMPOSITOR='#!/bin/sh
# Stub flamewm-wayland: records argv/environment, then behaves per STUB_* variables.
set -u
record="${STUB_RECORD:?STUB_RECORD unset}"
printf "invoke args=[%s] backend=%s display=%s wayland_display=%s kde_full_session=%s kde_session_version=%s kde_session_uid=%s\n" \
    "$*" "${FLAMEWM_WAYLAND_BACKEND:-<unset>}" "${DISPLAY:-<unset>}" "${WAYLAND_DISPLAY:-<unset>}" \
    "${KDE_FULL_SESSION:-<unset>}" "${KDE_SESSION_VERSION:-<unset>}" "${KDE_SESSION_UID:-<unset>}" >> "$record"
for arg in "$@"; do
    case "$arg" in
        --capabilities)
            printf "capabilities\n" >> "$record"
            case "${STUB_CAP_MODE:-ok}" in
                ok) printf "backend=%s\ndrm_compiled=%s\n" "${STUB_CAP_BACKEND:-native}" "${STUB_CAP_DRM:-true}"; exit 0 ;;
                empty) exit 0 ;;
                fail) printf "flamewm-wayland: unknown argument --capabilities\n" >&2; exit 64 ;;
                *) exit 64 ;;
            esac
            ;;
        --probe)
            printf "probe\n" >> "$record"
            printf "[ok] fixture prerequisite present\n"
            printf "[FAIL] fixture failure: no fixture seat\n"
            exit "${STUB_PROBE_RC:-0}"
            ;;
    esac
done
printf "run\n" >> "$record"
case "${STUB_RUN:-exit0}" in
    exit0) exit "${STUB_RUN_RC:-0}" ;;
    socket)
        if [ -n "${XDG_RUNTIME_DIR:-}" ]; then s="$XDG_RUNTIME_DIR/${FLAMEWM_WAYLAND_SOCKET:-${STUB_SOCKET:-wayland-flame}}"; timeout 8 socat UNIX-LISTEN:"$s",fork /dev/null >/dev/null 2>&1 & n=0; while [ ! -S "$s" ] && [ "$n" -lt 100 ]; do sleep 0.02; n=$((n+1)); done; fi
        printf "flamewm-wayland: XWayland ready on DISPLAY=:97\n"
        printf "FLAMEWM-WAYLAND-STARTUP stage=ready status=ok code=6 detail=backend_init t=30ms\nFLAMEWM-WAYLAND-STARTUP stage=firstframe status=ok code=7 detail=card0 t=32ms\nFLAMEWM-WAYLAND-STARTUP stage=presented status=ok code=8 detail=card0_crtc_63 t=48ms\n"
        sleep "${STUB_RUN_SLEEP:-0.4}"
        exit "${STUB_RUN_RC:-0}"
        ;;
    noxwayland)
        # Compositor owns the socket but Xwayland cannot start: no shell or desktop would ever draw.
        if [ -n "${XDG_RUNTIME_DIR:-}" ]; then s="$XDG_RUNTIME_DIR/${FLAMEWM_WAYLAND_SOCKET:-${STUB_SOCKET:-wayland-flame}}"; timeout 8 socat UNIX-LISTEN:"$s",fork /dev/null >/dev/null 2>&1 & n=0; while [ ! -S "$s" ] && [ "$n" -lt 100 ]; do sleep 0.02; n=$((n+1)); done; fi
        printf "flamewm-wayland: XWayland unavailable (fixture); continuing without X11 clients\n"
        trap "printf \"got TERM\\n\" >> \"\$record\"; exit 143" TERM
        while :; do sleep 0.05; done
        ;;
    presented)
        # The successful native start: the event loop runs, a flip is queued and then presented.
        printf "FLAMEWM-WAYLAND-STARTUP stage=ready status=ok code=6 detail=backend_init t=30ms\n"
        printf "FLAMEWM-WAYLAND-STARTUP stage=firstframe status=ok code=7 detail=card0 t=32ms\n"
        printf "FLAMEWM-WAYLAND-STARTUP stage=presented status=ok code=8 detail=card0_crtc_63 t=48ms\n"
        printf "flamewm-wayland: startup timing session=4ms gpu=6ms gbm=1ms egl=2ms renderer=9ms scan=8ms queue=32ms present=48ms\n"
        sleep "${STUB_RUN_SLEEP:-0.4}"
        exit "${STUB_RUN_RC:-0}"
        ;;
    logout-marker)
        # A requested logout: the compositor presents a frame, records the marker and then dies with a
        # crash-like status. The wrapper must still exit 0 so the SDDM helper can reap success.
        printf "FLAMEWM-WAYLAND-STARTUP stage=ready status=ok code=6 detail=backend_init t=30ms\n"
        printf "FLAMEWM-WAYLAND-STARTUP stage=firstframe status=ok code=7 detail=card0 t=32ms\n"
        printf "FLAMEWM-WAYLAND-STARTUP stage=presented status=ok code=8 detail=card0_crtc_63 t=48ms\n"
        : > "${FLAMEWM_SESSION_LOGOUT_MARKER:?}"
        exit "${STUB_RUN_RC:-8}"
        ;;
    abort-early)
        # The Kubuntu incident: the compositor prints its init lines, a native library writes an unprefixed
        # line, then it dies with SIGABRT (134) before it queued or presented any frame.
        printf "flamewm-wayland: init phase=compositor\n"
        printf "flamewm-wayland: output flamewm-winit 1366x768\n"
        printf "free(): invalid pointer\n"
        kill -ABRT \$\$
        exit 134
        ;;
    queued)
        # The reported hardware case: a flip was queued to KMS and never presented, so the panel is
        # black while the compositor holds DRM master. Readiness must never be reached. The wrapper never
        # kills a slow start, so the compositor own first-frame deadline (30 s) is emulated: it exits.
        printf "FLAMEWM-WAYLAND-STARTUP stage=ready status=ok code=6 detail=backend_init t=30ms\n"
        printf "FLAMEWM-WAYLAND-STARTUP stage=firstframe status=ok code=7 detail=card0 t=32ms\n"
        printf "flamewm-wayland: first frame queued on card0 crtc=63 detail=not_presented\n"
        sleep "${STUB_RUN_SLEEP:-0.4}"
        printf "FLAMEWM-WAYLAND-STARTUP stage=firstframe status=fail code=7 detail=pageflip_timeout\n"
        exit "${STUB_RUN_RC:-1}"
        ;;
    unqueued)
        # Nothing was queued: the compositor reports its event loop and then exits on its own deadline
        # with no flip in flight, so the report must say no_frame_queued, not a black panel.
        printf "FLAMEWM-WAYLAND-STARTUP stage=ready status=ok code=6 detail=backend_init t=30ms\n"
        sleep "${STUB_RUN_SLEEP:-0.4}"
        exit "${STUB_RUN_RC:-1}"
        ;;
    term)
        trap "printf \"got TERM\\n\" >> \"\$record\"; printf \"flamewm-wayland: terminated by TERM\\n\"; exit 143" TERM
        trap "printf \"got INT\\n\" >> \"\$record\"; exit 130" INT
        trap "printf \"got HUP\\n\" >> \"\$record\"; exit 129" HUP
        printf "flamewm-wayland: running\n"
        while :; do sleep 0.05; done
        ;;
    ignore-term)
        trap "printf \"got TERM\\n\" >> \"\$record\"" TERM
        trap "" INT HUP
        printf "flamewm-wayland: running\n"
        while :; do sleep 0.05; done
        ;;
    *) exit 0 ;;
esac
'

STUB_BRIDGE='#!/bin/sh
record="${STUB_RECORD:?}"
printf "bridge start args=[%s]\n" "$*" >> "$record"
trap "printf \"bridge TERM\\n\" >> \"\$record\"; exit 0" TERM
while :; do sleep 0.05; done
'

STUB_DBUS_RUN_SESSION='#!/bin/sh
printf "dbus-run-session args=[%s]\n" "$*" >> "${STUB_RECORD:-/dev/null}"
while [ "${1:-}" = "--" ]; do shift; done
exec "$@"
'

STUB_DBUS_UPDATE='#!/bin/sh
{
    printf "dbus-update args=[%s]\n" "$*"
    printf "dbus-update wayland_display=%s display=%s\n" "${WAYLAND_DISPLAY:-<unset>}" "${DISPLAY:-<unset>}"
    printf "dbus-update kde_full_session=%s kde_session_version=%s kde_session_uid=%s\n" \
        "${KDE_FULL_SESSION:-<unset>}" "${KDE_SESSION_VERSION:-<unset>}" "${KDE_SESSION_UID:-<unset>}"
} >> "${STUB_RECORD:-/dev/null}"
if [ "${1:-}" = "--systemd" ]; then rc="${STUB_DBUS_UPDATE_RC:-0}"; shift; else rc="${STUB_DBUS_RESTORE_RC:-0}"; fi
if [ "$rc" = 0 ] && [ -n "${STUB_ENV_STATE:-}" ]; then
    for a in "$@"; do
        case "$a" in
            *=*) grep -v "^${a%%=*}=" "$STUB_ENV_STATE" > "$STUB_ENV_STATE.tmp"; printf "%s\n" "$a" >> "$STUB_ENV_STATE.tmp"; mv "$STUB_ENV_STATE.tmp" "$STUB_ENV_STATE" ;;
            *) eval "v=\${$a-}"
               if [ -n "$v" ]; then grep -v "^$a=" "$STUB_ENV_STATE" > "$STUB_ENV_STATE.tmp"; printf "%s=%s\n" "$a" "$v" >> "$STUB_ENV_STATE.tmp"; mv "$STUB_ENV_STATE.tmp" "$STUB_ENV_STATE"
               else grep -v "^$a=" "$STUB_ENV_STATE" > "$STUB_ENV_STATE.tmp"; mv "$STUB_ENV_STATE.tmp" "$STUB_ENV_STATE"; fi ;;
        esac
    done
fi
exit "$rc"
'

STUB_SYSTEMCTL='#!/bin/sh
printf "systemctl args=[%s]\n" "$*" >> "${STUB_RECORD:-/dev/null}"
if [ "$1" = "--user" ] && [ "$2" = "show-environment" ]; then
    if [ -n "${STUB_ENV_STATE:-}" ] && [ -f "$STUB_ENV_STATE" ]; then cat "$STUB_ENV_STATE"; exit 0; fi
    printf "XDG_SESSION_TYPE=x11\nXDG_CURRENT_DESKTOP=KDE\nXDG_MENU_PREFIX=plasma-\n"
    printf "KDE_FULL_SESSION=true\nKDE_SESSION_VERSION=5\nKDE_SESSION_UID=1000\n"
    printf "WAYLAND_DISPLAY=wayland-prior\nDISPLAY=:8\n"
    exit 0
fi
exit 2
'

STUB_BUSCTL='#!/bin/sh
printf "busctl args=[%s]\n" "$*" >> "${STUB_RECORD:-/dev/null}"
case " $* " in
    *" UnsetAndSetEnvironment "*)
        rc="${STUB_BUSCTL_RESTORE_RC:-${STUB_BUSCTL_RC:-0}}"
        if [ "$rc" = 0 ] && [ -n "${STUB_ENV_STATE:-}" ]; then
            while [ "$1" != UnsetAndSetEnvironment ]; do shift; done
            shift 2
            n="$1"; shift; i=0
            while [ "$i" -lt "$n" ]; do grep -v "^$1=" "$STUB_ENV_STATE" > "$STUB_ENV_STATE.tmp"; mv "$STUB_ENV_STATE.tmp" "$STUB_ENV_STATE"; shift; i=$((i + 1)); done
            m="$1"; shift; i=0
            while [ "$i" -lt "$m" ]; do grep -v "^${1%%=*}=" "$STUB_ENV_STATE" > "$STUB_ENV_STATE.tmp"; printf "%s\n" "$1" >> "$STUB_ENV_STATE.tmp"; mv "$STUB_ENV_STATE.tmp" "$STUB_ENV_STATE"; shift; i=$((i + 1)); done
        fi
        exit "$rc" ;;
    *) exit "${STUB_BUSCTL_RC:-0}" ;;
esac
'

STUB_XWAYLAND='#!/bin/sh
printf "Xwayland invoked args=[%s]\n" "$*" >> "${STUB_RECORD:-/dev/null}"
exit 0
'

install_stub() { # path content
    printf '%s' "$2" > "$1"
    chmod 0755 "$1"
}

start_case() { # name
    CASE_NAME="$1"
    CASES=$((CASES + 1))
    CASE="$BASE/$1"
    HOME_DIR="$CASE/home"
    # Short on purpose: the compositor socket is XDG_RUNTIME_DIR/wayland-flame-<token>, and a Unix socket path
    # must stay under 108 bytes. A long case path made socat fail to bind, so the socket never appeared.
    RT="$BASE/rt$CASES"
    BIN="$CASE/bin"
    RECORD="$CASE/record"
    OUT="$CASE/wrapper.out"
    mkdir -p "$HOME_DIR" "$RT" "$BIN"
    chmod 700 "$RT"
    : > "$RECORD"
    install_stub "$BIN/flamewm-wayland" "$STUB_COMPOSITOR"
    install_stub "$BIN/flamewm-desktop-services" "$STUB_BRIDGE"
    install_stub "$BIN/dbus-run-session" "$STUB_DBUS_RUN_SESSION"
    install_stub "$BIN/dbus-update-activation-environment" "$STUB_DBUS_UPDATE"
    install_stub "$BIN/systemctl" "$STUB_SYSTEMCTL"
    install_stub "$BIN/busctl" "$STUB_BUSCTL"
    install_stub "$BIN/Xwayland" "$STUB_XWAYLAND"
    LOG="$HOME_DIR/.cache/flamewm/wayland-session.log"
    # Shared manager state: dbus-update and busctl stubs write it, systemctl show-environment reads it, so
    # compare-and-restore sees what a real systemd manager would show after this session's publish.
    MANAGER_ENV="$CASE/manager-env"
    printf '%s\n' XDG_SESSION_TYPE=x11 XDG_CURRENT_DESKTOP=KDE XDG_MENU_PREFIX=plasma- \
        KDE_FULL_SESSION=true KDE_SESSION_VERSION=5 KDE_SESSION_UID=1000 \
        WAYLAND_DISPLAY=wayland-prior DISPLAY=:8 > "$MANAGER_ENV"
    # Fully controlled environment: no inherited DISPLAY/WAYLAND_DISPLAY/backend/D-Bus leaks in.
    CASE_ENV=(
        "STUB_ENV_STATE=$MANAGER_ENV"
        "HOME=$HOME_DIR"
        "PATH=$BIN:/usr/bin:/bin:/usr/sbin:/sbin"
        "XDG_RUNTIME_DIR=$RT"
        "FLAMEWM_WAYLAND_BINARY=$BIN/flamewm-wayland"
        "FLAMEWM_SERVICES_BINARY=$CASE/no-such-bridge"
        "FLAMEWM_WAYLAND_STARTUP_TIMEOUT_MS=300"
        "FLAMEWM_WAYLAND_SHUTDOWN_TIMEOUT_MS=300"
        "STUB_RECORD=$RECORD"
        "STUB_CAP_MODE=ok"
        "STUB_CAP_BACKEND=native"
        "STUB_CAP_DRM=true"
        "STUB_RUN=exit0"
        "STUB_PROBE_RC=0"
    )
    printf '\n== case %s\n' "$CASE_NAME"
}

add_env() { CASE_ENV+=("$1=$2"); }

run_wrapper() { # [wrapper args...] -> $RUN_RC, output in $OUT
    timeout 30 env -i "${CASE_ENV[@]}" "$WRAPPER" "$@" >"$OUT" 2>&1
    RUN_RC=$?
}

run_wrapper_signalled() { # signal, [wrapper args...] -> $RUN_RC (runs in background, sends signal)
    local sig="$1"; shift
    env -i "${CASE_ENV[@]}" "$WRAPPER" "$@" >"$OUT" 2>&1 &
    local wrapper_pid=$!
    # Wait (bounded) until the wrapper has actually started the compositor: the signal must exercise
    # the forwarding path, not land in preflight where there is nothing to forward to.
    local waited=0
    while (( waited < 5000 )); do
        grep -Fq "flamewm-wayland started pid=" "$LOG" 2>/dev/null && break
        kill -0 "$wrapper_pid" 2>/dev/null || break
        sleep 0.05
        waited=$(( waited + 50 ))
    done
    kill -s "$sig" "$wrapper_pid" 2>/dev/null || :
    wait "$wrapper_pid" 2>/dev/null
    RUN_RC=$?
}

record_line() { grep -m 1 -F -- "$1" "$RECORD" 2>/dev/null; }

check_activation_restore() { # prefix
    local prefix="$1" update_line dbus_restore_line systemd_restore_line
    check_file_has "${prefix}-snapshot" "$RECORD" "systemctl args=[--user show-environment]"
    check_file_has "${prefix}-dbus-restore" "$RECORD" \
        "dbus-update args=[XDG_SESSION_TYPE=x11 XDG_CURRENT_DESKTOP=KDE XDG_MENU_PREFIX=plasma-"
    check_file_has "${prefix}-systemd-restore" "$RECORD" "UnsetAndSetEnvironment"
    # The shared managers keep the other session's KDE identity untouched: never set, never emptied.
    check_file_lacks "${prefix}-kde-not-touched" "$RECORD" "KDE_FULL_SESSION="
    update_line="$(grep -nF "dbus-update args=" "$RECORD" | head -n 1 | cut -d: -f1)"
    dbus_restore_line="$(grep -nF "dbus-update args=[XDG_SESSION_TYPE=" "$RECORD" | tail -n 1 | cut -d: -f1)"
    systemd_restore_line="$(grep -nF "UnsetAndSetEnvironment" "$RECORD" | tail -n 1 | cut -d: -f1)"
    if [[ -n "$update_line" && -n "$dbus_restore_line" && -n "$systemd_restore_line" ]] \
        && (( update_line < dbus_restore_line && dbus_restore_line < systemd_restore_line )); then
        ok "${prefix}-restore-after-sync"
    else
        bad "${prefix}-restore-after-sync" "D-Bus/systemd restoration did not follow activation sync"
    fi
}

no_leftover_process() { # name pattern
    ps -eo pid=,args= > "$CASE/ps.txt" 2>/dev/null || : > "$CASE/ps.txt"
    if grep -Fq -- "$2" "$CASE/ps.txt"; then
        bad "$1" "process still running: $(grep -F -- "$2" "$CASE/ps.txt" | head -n 2 | tr '\n' ';')"
    else
        ok "$1"
    fi
}

# --- 1. No DISPLAY, no flag: the default backend is drm (no inference at all).
start_case default-backend
run_wrapper
check_eq "exit" 0 "$RUN_RC"
check_file_has "backend-drm" "$RECORD" "backend=drm"
check_file_has "session-stage" "$LOG" "FLAMEWM-WAYLAND-STARTUP stage=session status=ok"
check_file_has "drm-socket-name" "$LOG" "stage=socket"
check_file_has "log-stage" "$LOG" "stage=log status=ok"
check_file_has "no-dbus-address" "$LOG" "dbus_session_bus=absent"

# --- 2. Inherited DISPLAY/WAYLAND_DISPLAY (a greeter leak) must still select drm.
start_case inherited-display-drm
add_env DISPLAY ":0"
add_env WAYLAND_DISPLAY "wayland-0"
run_wrapper
check_eq "exit" 0 "$RUN_RC"
check_file_has "backend-drm" "$RECORD" "backend=drm"
check_file_lacks "no-winit" "$RECORD" "backend=winit"
check_file_has "inherited-display-dropped" "$RECORD" "display=<unset>"
check_file_has "startup-detail" "$LOG" "inherited_display=dropped"

# --- 3. Explicit --backend=nested beats both the environment and an inherited DISPLAY.
start_case nested-flag-wins
add_env DISPLAY ":0"
add_env FLAMEWM_WAYLAND_BACKEND "drm"
run_wrapper --backend=nested
check_eq "exit" 0 "$RUN_RC"
check_file_has "backend-winit" "$RECORD" "backend=winit"
check_file_has "nested-gate-skipped" "$LOG" "stage=capabilities status=skip"
check_file_has "nested-keeps-display" "$RECORD" "display=:0"

# --- 4. The backend flag never reaches the compositor; other arguments are preserved.
start_case flag-stripped
run_wrapper --backend=winit --fixture-keep=1 --fixture-flag
check_eq "exit" 0 "$RUN_RC"
check_file_lacks "flag-not-forwarded" "$RECORD" "--backend"
check_file_has "other-args-forwarded" "$RECORD" "args=[--fixture-keep=1 --fixture-flag]"
check_file_has "env-value" "$RECORD" "backend=winit"

# --- 5. The desktop `Exec` form `--backend=drm` (and the split `--backend drm`) is accepted, selects
#        drm, keeps the capability gate and never reaches the compositor argv.
start_case drm-flag-explicit
add_env DISPLAY ":0"
run_wrapper --backend=drm
check_eq "exit-equals-form" 0 "$RUN_RC"
check_file_has "backend-drm-equals" "$RECORD" "backend=drm"
check_file_has "gate-ran" "$LOG" "stage=capabilities status=ok"
check_file_has "inherited-display-dropped" "$LOG" "inherited_display=dropped"
run_wrapper --backend drm
check_eq "exit-split-form" 0 "$RUN_RC"
check_eq "drm-invocations" 2 "$(grep -c -F 'invoke args=[] backend=drm' "$RECORD")"
check_file_lacks "flag-not-forwarded" "$RECORD" "--backend"
check_file_has "argv-preserved-split" "$RECORD" "invoke args=[]"

# --- 6. drm_compiled=false blocks the drm session with exit 2 and the documented line.
start_case capability-gate-missing
add_env STUB_CAP_DRM "false"
run_wrapper
check_eq "exit" 2 "$RUN_RC"
check_file_has "gate-line" "$LOG" "FLAMEWM-WAYLAND-STARTUP stage=capabilities status=fail code=2 detail=drm_feature_missing"
check_file_lacks_line "compositor-not-started" "$RECORD" "run"
check_file_has "exit-stage" "$LOG" "stage=exit status=fail code=2"

# --- 6. A build that does not answer --capabilities also fails the gate (exit 2).
start_case capability-unsupported
add_env STUB_CAP_MODE "fail"
run_wrapper
check_eq "exit" 2 "$RUN_RC"
check_file_has "unsupported-line" "$LOG" "stage=capabilities status=fail code=2 detail=capabilities_unsupported"
check_file_lacks_line "compositor-not-started" "$RECORD" "run"

# --- 7. A failing probe is recorded but never changes the session exit code.
# The probe is skipped on a healthy presented start, so ask for it explicitly here.
start_case probe-advisory
add_env STUB_PROBE_RC "3"
add_env FLAMEWM_WAYLAND_PROBE "1"
run_wrapper
check_eq "exit" 0 "$RUN_RC"
check_file_has "probe-exit" "$LOG" "probe exit=3"
check_file_has "probe-fail-lines" "$LOG" "[FAIL] fixture failure: no fixture seat"
check_file_has "probe-stage" "$LOG" "stage=probe status=fail code=3 detail=advisory,continuing"

# --- 8. A missing XDG_RUNTIME_DIR warns with an actionable line and the session continues.
start_case runtime-missing
# Since 0.1.8 a missing runtime dir is replaced by a private 0700 dir under TMPDIR (recovered, not failed).
add_env XDG_RUNTIME_DIR "$CASE/absent-runtime"
run_wrapper
check_eq "exit" 0 "$RUN_RC"
check_file_has "runtime-recovered" "$LOG" "stage=runtime status=ok code=0 detail=replaced_missing_dir,recovered="

# ...and when not even a private dir can be made the stage still fails loudly and continues.
start_case runtime-missing-unrecoverable
add_env XDG_RUNTIME_DIR "$CASE/absent-runtime"
add_env TMPDIR "$CASE/no-such-tmp"
run_wrapper
check_eq "exit" 0 "$RUN_RC"
check_file_has "runtime-stage" "$LOG" "stage=runtime status=fail code=0"
check_file_has "runtime-action" "$LOG" "ACTION: XDG_RUNTIME_DIR must be an existing directory"
check_file_has "runtime-detail" "$LOG" "detail=not_a_directory,continuing"

# --- 9. A world-readable runtime dir warns and continues.
start_case runtime-insecure
chmod 0755 "$RT"
run_wrapper
check_eq "exit" 0 "$RUN_RC"
check_file_has "insecure-mode" "$LOG" "detail=insecure_mode=755,expected_700,continuing"

# --- 10. Missing compositor binary: 127.
start_case missing-binary-127
add_env FLAMEWM_WAYLAND_BINARY "$CASE/does-not-exist"
run_wrapper
check_eq "exit" 127 "$RUN_RC"
check_file_has "exit-stage" "$LOG" "stage=exit status=fail code=127 detail=binary_missing"

# --- 11. Non-executable compositor: 126.
start_case not-executable-126
printf '#!/bin/sh\nexit 0\n' > "$CASE/not-executable"
chmod 0644 "$CASE/not-executable"
add_env FLAMEWM_WAYLAND_BINARY "$CASE/not-executable"
run_wrapper
check_eq "exit" 126 "$RUN_RC"
check_file_has "exit-stage" "$LOG" "stage=exit status=fail code=126 detail=binary_not_executable"

# --- 12. SIGTERM is forwarded as TERM, the bridge is stopped, and the code is propagated.
start_case sigterm-forward
add_env FLAMEWM_SERVICES_BINARY "$BIN/flamewm-desktop-services"
add_env STUB_RUN "term"
add_env DBUS_SESSION_BUS_ADDRESS "unix:path=$CASE/fixture-bus"
run_wrapper_signalled TERM
check_eq "exit" 143 "$RUN_RC"
check_file_has "got-term" "$RECORD" "got TERM"
check_file_lacks "no-int" "$RECORD" "got INT"
check_file_lacks "no-hup" "$RECORD" "got HUP"
check_file_has "forwarded" "$LOG" "forwarding SIGTERM to flamewm-wayland pid="
check_file_has "bridge-stopped" "$RECORD" "bridge TERM"
check_file_has "exit-stage" "$LOG" "stage=exit status=fail code=143"
no_leftover_process "no-zombie-compositor" "$BIN/flamewm-wayland"
no_leftover_process "no-zombie-bridge" "$BIN/flamewm-desktop-services"

# --- 13. A compositor that ignores TERM is killed with SIGKILL after the bounded grace period.
start_case sigterm-escalate
add_env FLAMEWM_SERVICES_BINARY "$CASE/no-such-bridge"
add_env STUB_RUN "ignore-term"
add_env DBUS_SESSION_BUS_ADDRESS "unix:path=$CASE/fixture-bus"
run_wrapper_signalled TERM
check_eq "exit" 137 "$RUN_RC"
check_file_has "got-term" "$RECORD" "got TERM"
check_file_has "escalated" "$LOG" "sending SIGKILL"
no_leftover_process "no-zombie-compositor" "$BIN/flamewm-wayland"

# --- 14. The log is 0600 and exactly one .1 is kept.
# Each session writes its own log (keyed by token); wayland-session.log is a link to the newest one.
start_case log-mode-rotation
run_wrapper
check_eq "first-exit" 0 "$RUN_RC"
first_log="$(readlink -f "$LOG")"
check_mode "log-0600" "$first_log" "600"
first_session_line="$(grep -m 1 -F 'stage=session status=ok' "$first_log")"
check_ne "first-session-line-captured" "" "$first_session_line"
run_wrapper
check_eq "second-exit" 0 "$RUN_RC"
second_log="$(readlink -f "$LOG")"
check_ne "second-session-own-log" "$first_log" "$second_log"
check_mode "log-0600-second" "$second_log" "600"
check_file_has "first-log-kept-not-rotated" "$first_log" "$first_session_line"
log_files="$(find "$(dirname "$LOG")" -maxdepth 1 -type f -name 'wayland-session.*.log' | wc -l)"
check_eq "one-log-per-session" 2 "$log_files"

# --- 15. Socket and XWayland DISPLAY exist before the activation environment is synced; the D-Bus
#        address never reaches the log.
start_case socket-xwayland-activation
add_env STUB_RUN "socket"
add_env DBUS_SESSION_BUS_ADDRESS "unix:path=$CASE/fixture-bus-do-not-log"
run_wrapper
check_eq "exit" 0 "$RUN_RC"
check_file_has "socket-stage" "$LOG" "stage=socket status=ok"
check_file_has "xwayland-stage" "$LOG" "stage=xwayland status=ok"
check_file_has "envsync-stage" "$LOG" "stage=envsync status=ok"
check_file_has "activation-wayland-display" "$RECORD" "dbus-update wayland_display=wayland-flame-"
check_file_has "activation-xwayland-display" "$RECORD" "display=:97"
check_file_has "activation-var-list" "$RECORD" "args=[--systemd XDG_SESSION_TYPE XDG_CURRENT_DESKTOP XDG_MENU_PREFIX XDG_SESSION_DESKTOP WAYLAND_DISPLAY DISPLAY]"
check_file_lacks "no-empty-kde-vars-pushed" "$RECORD" "KDE_FULL_SESSION="
check_file_lacks "dbus-address-not-logged" "$LOG" "fixture-bus-do-not-log"
check_file_lacks "xwayland-not-spawned-by-wrapper" "$RECORD" "Xwayland invoked"
check_file_has "dbus-run-session-not-used" "$LOG" "dbus_session_bus=present"
check_activation_restore "normal-activation"

# --- 15a. The inherited activation keys (X authority, Qt theme, SSH/GPG agent) are published when set,
#        and an empty one is never published.
start_case activation-inherited-keys
add_env STUB_RUN "socket"
add_env DBUS_SESSION_BUS_ADDRESS "unix:path=$CASE/fixture-bus-do-not-log"
add_env XAUTHORITY "$CASE/xauth-fixture"
add_env QT_QPA_PLATFORMTHEME "kde"
add_env SSH_AUTH_SOCK ""
run_wrapper
check_eq "inherited-exit" 0 "$RUN_RC"
check_file_has "inherited-publish-args" "$RECORD" "args=[--systemd "
check_file_has "inherited-xauthority" "$RECORD" " XAUTHORITY"
check_file_has "inherited-qt-theme" "$RECORD" " QT_QPA_PLATFORMTHEME"
check_file_lacks "inherited-empty-not-published" "$RECORD" " SSH_AUTH_SOCK"

# --- 15b. XWayland unavailable on the tty backend: the shell would never draw (black screen), so the
#         session fails loudly with its own exit code instead of continuing.
start_case xwayland-unavailable
add_env STUB_RUN "noxwayland"
run_wrapper
check_eq "exit" 3 "$RUN_RC"
check_file_has "xwayland-fail-stage" "$LOG" "xwayland_unavailable"
check_file_has "action-line" "$LOG" "ACTION: "
check_file_has "report-reason" "$LOG" "reason=xwayland_unavailable"
check_file_has "got-term" "$RECORD" "got TERM"

# --- 16. KDE identity inherited from the display manager is removed from the compositor and the
#        systemd/D-Bus activation state is restored on normal exit.
start_case kde-identity-sanitized
add_env STUB_RUN "presented"
add_env STUB_RUN "presented"
add_env KDE_FULL_SESSION "true"
add_env KDE_SESSION_VERSION "5"
add_env KDE_SESSION_UID "1000"
run_wrapper
check_eq "exit" 0 "$RUN_RC"
check_file_has "kde-identity-sanitized" "$RECORD" "kde_full_session=<unset> kde_session_version=<unset> kde_session_uid=<unset>"
check_activation_restore "kde-identity"

# --- 17. An unsupported --backend value is rejected before anything runs (exit 2).
start_case invalid-backend
run_wrapper --backend=surfaceless
check_eq "exit" 2 "$RUN_RC"
if grep -Fq "detail=invalid_backend,source=flag" "$OUT"; then ok "invalid-backend-line"; else bad "invalid-backend-line" "missing structured line in $OUT"; fi
if grep -Fq "invoke" "$RECORD"; then bad "nothing-executed" "the compositor was executed"; else ok "nothing-executed"; fi

# --- 18. The packaging `Exec` line must start this wrapper and every argument it passes must be
#        accepted as-is and still yield a deterministic native (drm) login.
start_case desktop-exec-contract
DESKTOP_FILE="$ROOT/packaging/flamewm-wayland.desktop"
exec_line="$(sed -n 's/^Exec=//p' "$DESKTOP_FILE" 2>/dev/null | head -n 1)"
check_ne "desktop-exec-present" "" "$exec_line"
if [[ -n "$exec_line" ]]; then printf '%s\n' "$exec_line" > "$CASE/desktop-exec.txt"; ok "desktop-exec-captured"; else bad "desktop-exec-captured" "$DESKTOP_FILE has no Exec= line"; fi
read -r -a exec_argv <<< "$exec_line"
check_eq "desktop-exec-wrapper" "/usr/libexec/flamewm/flamewm-wayland-session" "${exec_argv[0]:-}"
add_env DISPLAY ":0"
if (( ${#exec_argv[@]} > 1 )); then
    run_wrapper "${exec_argv[@]:1}"
else
    run_wrapper
fi
check_eq "desktop-exec-exit" 0 "$RUN_RC"
check_file_has "desktop-exec-backend-drm" "$RECORD" "backend=drm"
check_file_has "desktop-exec-gate-ran" "$LOG" "stage=capabilities status=ok"
check_file_lacks "desktop-exec-flag-not-forwarded" "$RECORD" "--backend"

# --- 19. Readiness is a *presented* frame: `stage=presented status=ok code=8` is the gate, and a
#        session that reaches it is accepted (`firstframe`/`ready` are only timing diagnostics).
start_case presented-gate
add_env STUB_RUN "presented"
add_env FLAMEWM_WAYLAND_READY_TIMEOUT_MS "1500"
run_wrapper
check_eq "exit" 0 "$RUN_RC"
check_file_has "compositor-presented" "$LOG" "FLAMEWM-WAYLAND-STARTUP stage=presented status=ok code=8"
check_file_has "gate-accepted" "$LOG" "stage=presented status=ok code=0 detail=presented,ready_ms="
check_file_has "presented-timing" "$LOG" "timing: compositor presented its first frame at"
check_file_lacks "no-timeout" "$LOG" "no_first_frame_timeout"

# --- 20. The reported black-panel case: the flip is queued (`stage=firstframe code=7`) and never
#        presented. That must never satisfy readiness. The wrapper does not kill for slowness: the
#        compositor's own first-frame deadline exits it (here the stub, non-zero), the presentation gate
#        records that it exited before presenting, and the report says reason=died_before_ready
#        detail=queued_but_not_presented.
start_case queued-not-presented
add_env STUB_RUN "queued"
add_env STUB_DBUS_RESTORE_RC "7"
add_env FLAMEWM_WAYLAND_READY_TIMEOUT_MS "1500"
run_wrapper
check_eq "exit" 1 "$RUN_RC"
check_file_has "compositor-queued" "$LOG" "FLAMEWM-WAYLAND-STARTUP stage=firstframe status=ok code=7"
check_file_has "gate-skipped-exited" "$LOG" "stage=presented status=skip code=0 detail=compositor_exited_before_presented_frame"
check_file_has "compositor-exit-named" "$LOG" "watchdog: flamewm-wayland exited exit=1"
check_file_has "black-panel-detail" "$LOG" "detail=queued_but_not_presented"
check_file_has "report-reason" "$LOG" "reason=died_before_ready detail=queued_but_not_presented"
check_file_lacks "never-ready" "$LOG" "stage=presented status=ok code=0"
# 5.5: a compositor that never presented must not publish the environment, so there is nothing to restore.
check_file_has "envsync-not-published" "$LOG" "stage=envsync status=skip code=0 detail=compositor_not_ready,not_published"
check_file_lacks "no-activation-sync-on-failed-start" "$RECORD" "dbus-update --systemd"
check_file_has "envsync-not-published" "$LOG" "stage=envsync status=skip code=0 detail=compositor_not_ready,not_published"
check_file_lacks "no-activation-sync-on-failed-start" "$RECORD" "dbus-update --systemd"

# --- 21. Nothing was ever queued either: the compositor exits on its own deadline, but the report must
#        not claim a flip was in flight (detail=no_frame_queued), a different failure from the black panel.
start_case no-frame-queued
add_env STUB_RUN "unqueued"
add_env FLAMEWM_WAYLAND_READY_TIMEOUT_MS "1500"
run_wrapper
check_eq "exit" 1 "$RUN_RC"
check_file_has "gate-skipped-exited" "$LOG" "stage=presented status=skip code=0 detail=compositor_exited_before_presented_frame"
check_file_has "compositor-exit-named" "$LOG" "watchdog: flamewm-wayland exited exit=1"
check_file_has "no-frame-queued-detail" "$LOG" "detail=no_frame_queued"
check_file_has "report-reason" "$LOG" "reason=died_before_ready detail=no_frame_queued"
no_leftover_process "no-zombie-compositor" "$BIN/flamewm-wayland"

# --- 22. Restoration failures fail a successful session and are visible in its final status.
start_case activation-restore-failure
add_env STUB_RUN "presented"
add_env STUB_RUN "presented"
add_env STUB_DBUS_RESTORE_RC "7"
add_env STUB_BUSCTL_RESTORE_RC "8"
run_wrapper
check_eq "exit" 1 "$RUN_RC"
check_file_has "dbus-restore-failed" "$LOG" "D-Bus activation environment restore failed"
check_file_has "systemd-restore-failed" "$LOG" "systemd activation environment restore failed"
check_file_has "failure-report" "$LOG" "reason=activation_environment_restore_failed"
check_file_has "exit-stage" "$LOG" "stage=exit status=fail code=1"

# --- 23. The incident: SIGABRT before any frame. The wrapper must never claim readiness (activation-env
#        sync is `stage=envsync`, not `ready`), must name died_before_ready with the signal, must keep the
#        compositor's raw last words in the durable report and must finish quickly (no retry loop).
start_case abort-before-frame
add_env STUB_RUN "abort-early"
add_env FLAMEWM_WAYLAND_READY_TIMEOUT_MS "5000"
run_wrapper
check_eq "exit" 134 "$RUN_RC"
check_file_has "died-before-ready" "$LOG" "reason=died_before_ready detail=no_frame_queued"
check_file_has "signal-named" "$LOG" "signal=ABRT"
check_file_has "raw-last-words" "$LOG" "free(): invalid pointer"
check_file_has "durable-report-raw-words" "$HOME_DIR/.cache/flamewm/wayland-session-last-failure.log" "free(): invalid pointer"
check_file_lacks "env-sync-not-called-ready" "$LOG" "stage=ready status=ok code=0"
check_file_lacks "no-validated-ready" "$LOG" "stage=ready status=ok code=0 detail=validated"
check_file_has "exit-stage-fail" "$LOG" "stage=exit status=fail code=134"
run_count="$(grep -c "^run$" "$RECORD" 2>/dev/null || true)"
check_eq "compositor-started-once-no-retry-loop" 1 "${run_count:-0}"

# --- 24. A requested logout is clean even when teardown is noisy: the activation environment is being
#         torn down with the session, so both restore calls fail. SDDM's helper reaps this exit status;
#         only 0 restarts the greeter instead of showing the failure screen.
start_case logout-restore-failure
add_env STUB_RUN "logout-marker"
add_env STUB_RUN_RC "8"
add_env STUB_DBUS_RESTORE_RC "7"
add_env STUB_BUSCTL_RESTORE_RC "8"
run_wrapper
check_eq "exit" 0 "$RUN_RC"
check_file_lacks "no-failure-report" "$LOG" "reason=activation_environment_restore_failed"
check_file_has "exit-stage-ok" "$LOG" "stage=exit status=ok code=0"
check_file_lacks "no-recovery" "$OUT" "FLAMEWM-RECOVERY"
! compgen -G "$RT/flamewm-logout-*" >/dev/null
check_eq "marker-consumed" 0 $?

printf '\nSUMMARY cases=%d passed=%d failed=%d\n' "$CASES" "$PASSES" "$FAILS"
if (( FAILS > 0 )); then
    printf 'FAILED: %s\n' "${FAILED_CASES[*]}"
    exit 1
fi
printf 'OK: wrapper matrix clean\n'
exit 0
