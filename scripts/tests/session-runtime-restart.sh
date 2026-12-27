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
[[ "$OUT" == "restart $((NOW - 120)) 3" && $DRC == 0 ]]; check "third restart (third retry) in window is allowed (${OUT})" $?
decide drm 135 1 0 30 $((NOW - 120)) 3 "$NOW"
[[ "$OUT" == "stop budget_exhausted count=3" && $DRC == 1 ]]; check "fourth crash in window ends the session (${OUT})" $?
decide drm 134 1 0 30 $((NOW - 120)) 4 "$NOW"
[[ "$OUT" == "stop budget_exhausted count=4" && $DRC == 1 ]]; check "budget never grows past the three retries (${OUT})" $?
decide drm 1 0 0 3 $((NOW - 10)) 1 "$NOW"
[[ "$OUT" == "restart $((NOW - 10)) 2" && $DRC == 0 ]]; check "failed restart attempt (exit 1) is retried inside the chain" $?
decide drm 134 0 0 3 $((NOW - 10)) 2 "$NOW"
[[ "$OUT" == "restart $((NOW - 10)) 3" && $DRC == 0 ]]; check "retry before presented still counts toward the budget" $?
decide drm 134 0 0 3 $((NOW - 10)) 3 "$NOW"
[[ "$OUT" == "stop budget_exhausted count=3" && $DRC == 1 ]]; check "retries stop at the budget (${OUT})" $?
decide drm 0 0 0 3 $((NOW - 10)) 1 "$NOW"
[[ "$OUT" == "stop not_crash rc=0" && $DRC == 1 ]]; check "clean exit inside a chain is still not a retry" $?
decide drm 134 0 0 3 $((NOW - 601)) 3 "$NOW"
[[ "$OUT" == "stop before_presented" && $DRC == 1 ]]; check "expired window: a pre-presented failure is startup again" $?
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

# ---- responsiveness countdown (the health file is written by the compositor's freeze watchdog) ----
load_block "$WAY" responsiveness-overlay responsiveness-overlay
out="$(countdown_text 30000)"
[[ "$out" == "FlameWM has not responded. Restarting in 30 s" ]]; check "countdown starts at the full 30 s wait (${out})" $?
out="$(countdown_text 29001)"
[[ "$out" == *"Restarting in 30 s" ]]; check "a part second rounds up, so the countdown never shows 0 early (${out})" $?
out="$(countdown_text 29000)"
[[ "$out" == *"Restarting in 29 s" ]]; check "whole seconds step down once a second (${out})" $?
out="$(countdown_text 1)"
[[ "$out" == *"Restarting in 1 s" ]]; check "last second shows 1 s (${out})" $?
out="$(countdown_text -250)"
[[ "$out" == *"Restarting in 0 s" ]]; check "a passed deadline shows 0 s, never a negative count (${out})" $?
out="$(health_deadline_ms "not_responding deadline_uptime_ms=123456 wait_ms=30000 limit_ms=15000")"
[[ "$out" == 123456 ]]; check "deadline is read from the health file body (${out})" $?
out="$(health_deadline_ms "not_responding deadline_uptime_ms=abc wait_ms=30000")"
[[ -z "$out" ]]; check "a non-numeric deadline is ignored (${out})" $?
out="$(health_deadline_ms "")"
[[ -z "$out" ]]; check "an empty health file means no countdown" $?
out="$(health_deadline_ms "something_else=1")"
[[ -z "$out" ]]; check "a body without a deadline means no countdown" $?

# ---- zombie-aware liveness (the countdown loop must end when the compositor has exited) ------------
load_block "$WAY" pid-running pid-running
pid_running "" ; [[ $? == 1 ]]; check "empty pid is not running" $?
pid_running "$$"; [[ $? == 0 ]]; check "this live shell is running" $?
pid_running 999999999; [[ $? == 1 ]]; check "a pid that does not exist is not running" $?

# ---- syntax of the touched scripts ----------------------------------------------------------------
bash -n "$WAY" && bash -n "$WRAP"; check "bash -n passes for both session scripts" $?

printf 'SUMMARY checks=%s passed=%s failed=%s\n' "$checks" "$passed" "$failed"
(( failed == 0 ))
