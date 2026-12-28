#!/usr/bin/env bash
# Deterministic tests for the X11 session readiness watchdog in scripts/flamewm-session-wrapper.
# A stub `flamewm-session` stands in for the real binary (no X server, no desktop, no cargo build):
#   hang      alive forever, never writes the ready marker      -> watchdog TERMs it, exit 124, bounded
#   stubborn  ignores TERM and spawns a child                   -> KILL after the grace, nothing left over
#   ready     writes the marker, then runs and exits 0          -> no timeout, exit 0, marker removed
#   legacy    old binary without the marker string, runs 3s     -> watchdog NOT armed, exit 0
# Usage: bash scripts/tests/x11-session-watchdog.sh     Tail: SUMMARY checks=<n> passed=<n> failed=<n>
set -uo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
BASE=$(mktemp -d "${TMPDIR:-/tmp}/flamewm-x11-watchdog.XXXXXX") || exit 1
trap 'rm -rf "$BASE"' EXIT
checks=0; passed=0; failed=0
check() { checks=$((checks + 1)); if [[ "$2" == 0 ]]; then passed=$((passed + 1)); printf 'ok   %s\n' "$1"; else failed=$((failed + 1)); printf 'FAIL %s\n' "$1"; fi; }

BIN="$BASE/bin"; mkdir -p "$BIN"
cp "$ROOT/scripts/flamewm-session-wrapper" "$ROOT/scripts/flamewm-session-concurrency.sh" "$ROOT/scripts/flamewm-session-chain.sh" "$BIN/"; chmod 700 "$BIN/flamewm-session-wrapper"

# The marker name must appear as a literal in the binary: that is how the wrapper knows to arm.
cat >"$BIN/flamewm-session" <<'STUB'
#!/bin/bash
# FLAMEWM_SESSION_READY_FILE  (literal kept so the wrapper arms its watchdog)
echo "$$" >>"${STUB_PIDS:?}"
case "${STUB_MODE:?}" in
    hang)     while :; do sleep 0.1; done ;;
    stubborn) trap '' TERM; sleep 300 & echo "$!" >>"$STUB_PIDS"; while :; do sleep 0.1; done ;;
    ready)    echo "pid=$$" >"$FLAMEWM_SESSION_READY_FILE"; sleep 1; exit 0 ;;
esac
STUB
printf '#!/bin/bash\necho "$$" >>"${STUB_PIDS:?}"\nsleep 3\nexit 0\n' >"$BIN/flamewm-session-legacy"
chmod 700 "$BIN"/flamewm-session "$BIN"/flamewm-session-legacy

run_case() { # name mode binary timeout-s ; sets RC ELAPSED HOME_DIR PIDS
    local name="$1" mode="$2" bin="$3" tmo="$4"
    HOME_DIR="$BASE/$name"; mkdir -p "$HOME_DIR/home"; mkdir -m 700 "$HOME_DIR/rt"; PIDS="$HOME_DIR/pids"; : >"$PIDS"
    local start=$SECONDS
    env -i PATH="$PATH" HOME="$HOME_DIR/home" XDG_CACHE_HOME="$HOME_DIR/home/.cache" XDG_RUNTIME_DIR="$HOME_DIR/rt" \
        TMPDIR="$HOME_DIR" FLAMEWM_SESSION_FALLBACK=0 FLAMEWM_SESSION_BINARY="$bin" \
        FLAMEWM_SERVICES_BINARY="$HOME_DIR/no-bridge" FLAMEWM_X11_READY_TIMEOUT_S="$tmo" \
        STUB_MODE="$mode" STUB_PIDS="$PIDS" timeout 40 bash "$BIN/flamewm-session-wrapper" >"$HOME_DIR/out" 2>&1
    RC=$?; ELAPSED=$((SECONDS - start))
}
alive_any() { local p; while read -r p; do [[ -n "$p" ]] && kill -s 0 "$p" 2>/dev/null && return 0; done <"$1"; return 1; }

run_case hang hang "$BIN/flamewm-session" 2
[[ $RC == 124 ]]; check "hang: exit 124 (no_ready_timeout)" $?
(( ELAPSED >= 2 && ELAPSED <= 9 )); check "hang: bounded by the budget + grace (${ELAPSED}s)" $?
grep -q 'no_ready_timeout' "$HOME_DIR/home/.cache/flamewm/session-chain.log" "$HOME_DIR/out" 2>/dev/null; check "hang: no_ready_timeout record written" $?
! alive_any "$PIDS"; check "hang: session process is gone" $?

run_case stubborn stubborn "$BIN/flamewm-session" 2
[[ $RC == 124 ]]; check "stubborn: exit 124 after KILL escalation" $?
(( ELAPSED <= 14 )); check "stubborn: bounded despite ignored TERM (${ELAPSED}s)" $?
! alive_any "$PIDS"; check "stubborn: session and its child are gone" $?

run_case ready ready "$BIN/flamewm-session" 30
[[ $RC == 0 ]]; check "ready: exit 0, no timeout" $?
(( ELAPSED < 8 )); check "ready: returned with the session, not the budget (${ELAPSED}s)" $?
! grep -q 'no_ready_timeout' "$HOME_DIR/out"; check "ready: no timeout record" $?
[[ -z "$(ls -A "$HOME_DIR"/rt 2>/dev/null)" ]]; check "ready: marker dir cleaned up" $?
! grep -q 'watchdog disabled' "$HOME_DIR/out"; check "ready: private dir used (watchdog armed)" $?

run_case legacy legacy "$BIN/flamewm-session-legacy" 1
[[ $RC == 0 ]]; check "legacy binary: watchdog not armed, exit 0" $?

printf 'SUMMARY checks=%d passed=%d failed=%d\n' "$checks" "$passed" "$failed"
(( failed == 0 ))
