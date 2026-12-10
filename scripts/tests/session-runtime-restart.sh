#!/usr/bin/env bash
# Deterministic tests for the pure session-chain decisions. No compositor, no cargo, no sleep:
#   runtime_restart_decision  (scripts/flamewm-wayland-session)  DRM crash restart budget
#   ran_then_exit_decision    (scripts/flamewm-wayland-session and scripts/flamewm-session-wrapper)
# Each function is loaded from the BEGIN/END marker block in its script, so the test runs the shipped code.
# Usage: bash scripts/tests/session-runtime-restart.sh     Tail: SUMMARY checks=<n> passed=<n> failed=<n>
set -uo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
WAY="$ROOT/scripts/flamewm-wayland-session"
WRAP="$ROOT/scripts/flamewm-session-wrapper"
checks=0; passed=0; failed=0
check() { checks=$((checks + 1)); if [[ "$2" == 0 ]]; then passed=$((passed + 1)); printf 'ok   %s\n' "$1"; else failed=$((failed + 1)); printf 'FAIL %s\n' "$1"; fi; }

# Loads one marker block from a script into the current shell.
load_block() { # script begin-marker end-marker
    local body
    body="$(sed -n "/^# BEGIN $2/,/^# END $3/p" "$1")"
    [[ -n "$body" ]] || { printf 'FAIL cannot extract %s from %s\n' "$2" "$1"; exit 2; }
    eval "$body"
}

# ---- runtime_restart_decision -------------------------------------------------------------------
load_block "$WAY" runtime-restart-decision runtime-restart-decision
NOW=100000
# decide args: stage rc presented logout elapsed wstart count now  -> sets OUT and DRC
decide() { OUT="$(runtime_restart_decision "$@")"; DRC=$?; }

decide drm 134 1 0 100 0 0 "$NOW"
[[ "$OUT" == "restart $NOW 1" && $DRC == 0 ]]; check "abrt after presented: restart, first attempt (${OUT})" $?
decide drm 139 1 0 30 $((NOW - 120)) 1 "$NOW"
[[ "$OUT" == "restart $((NOW - 120)) 2" && $DRC == 0 ]]; check "segv inside window, second attempt keeps window start" $?
decide drm 135 1 0 30 $((NOW - 120)) 2 "$NOW"
[[ "$OUT" == stop\ budget_exhausted* && $DRC == 1 ]]; check "third crash in window is refused (${OUT})" $?
decide drm 134 1 0 30 $((NOW - 601)) 2 "$NOW"
[[ "$OUT" == "restart $NOW 1" && $DRC == 0 ]]; check "expired window (601 s) starts a fresh budget" $?
decide drm 134 1 0 700 $((NOW - 30)) 2 "$NOW"
[[ "$OUT" == "restart $NOW 1" && $DRC == 0 ]]; check "stage healthy for 700 s resets the budget even inside the window" $?
decide drm 134 0 0 100 0 0 "$NOW"
[[ "$OUT" == "stop before_presented" && $DRC == 1 ]]; check "crash before presented never restarts" $?
decide drm 134 1 1 100 0 0 "$NOW"
[[ "$OUT" == "stop logout" && $DRC == 1 ]]; check "logout never restarts, even after a crash-like code" $?
decide drm 0 1 0 100 0 0 "$NOW"
[[ "$OUT" == "stop not_crash rc=0" && $DRC == 1 ]]; check "clean exit (rc 0) never restarts" $?
decide drm 1 1 0 100 0 0 "$NOW"
[[ "$OUT" == "stop not_crash rc=1" && $DRC == 1 ]]; check "ordinary failure rc=1 keeps the fallthrough" $?
decide drm 9 1 0 100 0 0 "$NOW"
[[ "$OUT" == "stop not_crash rc=9" && $DRC == 1 ]]; check "DRM master busy (rc 9) is not a crash" $?
decide nested 134 1 0 100 0 0 "$NOW"
[[ "$OUT" == "stop not_drm" && $DRC == 1 ]]; check "nested stage never gets the runtime restart" $?
decide drm 134 1 0 100 0 0 "$NOW"
decide drm 134 1 0 100 0 0 "$NOW"
[[ "$OUT" == "restart $NOW 1" ]]; check "decision is pure: same input gives the same answer" $?

# ---- ran_then_exit_decision (both scripts carry the same block) ----------------------------------
for script in "$WAY" "$WRAP"; do
    name="$(basename "$script")"
    ( load_block "$script" ran-then-exit-decision ran-then-exit-decision
      ran_then_exit_decision 100 60 1 1 ); rc=$?
    [[ $rc == 0 ]]; check "$name: long ready run ending rc=1 is ran_then_exit" $?
    ( load_block "$script" ran-then-exit-decision ran-then-exit-decision
      ran_then_exit_decision 100 60 1 3 ); rc=$?
    [[ $rc == 0 ]]; check "$name: long ready run ending rc=3 is ran_then_exit" $?
    ( load_block "$script" ran-then-exit-decision ran-then-exit-decision
      ran_then_exit_decision 100 60 0 1 ); rc=$?
    [[ $rc == 1 ]]; check "$name: no readiness evidence is not ran_then_exit" $?
    ( load_block "$script" ran-then-exit-decision ran-then-exit-decision
      ran_then_exit_decision 30 60 1 1 ); rc=$?
    [[ $rc == 1 ]]; check "$name: inside the guard window is not ran_then_exit" $?
    ( load_block "$script" ran-then-exit-decision ran-then-exit-decision
      ran_then_exit_decision 100 60 1 134 ); rc=$?
    [[ $rc == 1 ]]; check "$name: SIGABRT exit keeps the crash path" $?
    ( load_block "$script" ran-then-exit-decision ran-then-exit-decision
      ran_then_exit_decision 100 60 1 139 ); rc=$?
    [[ $rc == 1 ]]; check "$name: SIGSEGV exit keeps the crash path" $?
    ( load_block "$script" ran-then-exit-decision ran-then-exit-decision
      ran_then_exit_decision 100 60 1 0 ); rc=$?
    [[ $rc == 1 ]]; check "$name: rc 0 is not this path (handled as ok before)" $?
done

# ---- syntax of the touched scripts ----------------------------------------------------------------
bash -n "$WAY" && bash -n "$WRAP"; check "bash -n passes for both session scripts" $?

printf 'SUMMARY checks=%s passed=%s failed=%s\n' "$checks" "$passed" "$failed"
(( failed == 0 ))
