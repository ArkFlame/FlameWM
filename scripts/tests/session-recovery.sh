#!/usr/bin/env bash
# Deterministic tests for scripts/flamewm-session-recovery (no compositor, no X server, no desktop).
# Each case runs the real script under a real pty (socat EXEC ... pty,setsid,ctty), exactly like a display
# manager VT, and asserts the outcome token, the durable record and a hard wall-clock bound.
# Usage: bash scripts/tests/session-recovery.sh     Tail: SUMMARY checks=<n> passed=<n> failed=<n>
set -uo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
SCRIPT="$ROOT/scripts/flamewm-session-recovery"
BASE=$(mktemp -d "${TMPDIR:-/tmp}/flamewm-recovery.XXXXXX") || exit 1
trap 'rm -rf "$BASE"' EXIT
checks=0; passed=0; failed=0
check() { # name condition-exit-code
    checks=$((checks + 1))
    if [[ "$2" == 0 ]]; then passed=$((passed + 1)); printf 'ok   %s\n' "$1"
    else failed=$((failed + 1)); printf 'FAIL %s\n' "$1"; fi
}
command -v socat >/dev/null 2>&1 || { echo "SKIP: socat not installed (needed for a real pty)"; exit 0; }

run_case() { # name stdin-mode timeout-s [extra env...]; sets OUT, ELAPSED, REC
    local name="$1" mode="$2" tmo="$3"; shift 3
    local home="$BASE/$name"; mkdir -p "$home/.cache/flamewm"
    printf 'reason=died_before_ready detail=no_frame_queued exit=134\nlog tail line\n' >"$home/report.log"
    REC="$home/.cache/flamewm/session-chain.log"
    local cmd="env HOME=$home FLAMEWM_RECOVERY_TIMEOUT_S=$tmo $* bash $SCRIPT --reason died_before_ready --detail exit=134 --report $home/report.log"
    local start=$SECONDS feeder
    case "$mode" in
        enter) feeder='printf "\n"' ;;
        eof)   feeder='printf "\004"; sleep 3' ;;   # Ctrl-D at line start = EOF on a canonical pty
        hold)  feeder='sleep 12' ;;
    esac
    OUT=$(timeout 20 socat -t 1 - "EXEC:$cmd,pty,setsid,ctty,stderr" < <(eval "$feeder") 2>&1 | tr -d "\r")
    ELAPSED=$((SECONDS - start))
}

run_case enter enter 30
[[ "$OUT" == *"outcome=enter"* ]]; check "enter: outcome=enter" $?
(( ELAPSED < 6 )); check "enter: returned promptly (${ELAPSED}s)" $?
[[ "$OUT" == *"Press Enter"* && "$OUT" == *"died_before_ready"* && "$OUT" == *"report.log"* ]]; check "enter: message names reason, report path and Enter" $?
grep -q 'FLAMEWM-RECOVERY outcome=enter' "$REC"; check "enter: durable record written" $?

run_case eof eof 30
[[ "$OUT" == *"outcome=eof"* ]]; check "eof: outcome=eof" $?
(( ELAPSED < 6 )); check "eof: did not wait for the timeout (${ELAPSED}s)" $?

run_case timeout hold 2
[[ "$OUT" == *"outcome=timeout"* ]]; check "timeout: outcome=timeout" $?
(( ELAPSED >= 2 && ELAPSED < 8 )); check "timeout: bounded by the budget (${ELAPSED}s)" $?
grep -q 'FLAMEWM-RECOVERY outcome=timeout' "$REC"; check "timeout: durable record written" $?

run_case disabled hold 0
[[ "$OUT" == *"outcome=disabled"* ]]; check "disabled: outcome=disabled" $?
(( ELAPSED < 6 )); check "disabled: never waits (${ELAPSED}s)" $?

# No terminal at all (setsid: no controlling tty, stdin /dev/null): log and return at once.
home="$BASE/notty"; mkdir -p "$home/.cache/flamewm"
start=$SECONDS
out=$(env -u XDG_VTNR HOME="$home" FLAMEWM_RECOVERY_TIMEOUT_S=30 setsid -w bash "$SCRIPT" --reason x </dev/null 2>&1)
rc=$?; el=$((SECONDS - start))
[[ "$out" == *"outcome=no_tty"* && $rc == 0 ]]; check "no_tty: outcome=no_tty, exit 0" $?
(( el < 6 )); check "no_tty: returns at once (${el}s)" $?
grep -q 'outcome=no_tty' "$home/.cache/flamewm/session-chain.log"; check "no_tty: durable record written" $?

printf 'SUMMARY checks=%d passed=%d failed=%d\n' "$checks" "$passed" "$failed"
(( failed == 0 ))
