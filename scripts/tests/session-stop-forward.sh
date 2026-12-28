#!/usr/bin/env bash
# Deterministic tests for the session stop routing and restart socket path. No compositor, no cargo:
#   chain_forward, chain_group_add   (scripts/flamewm-session-wrapper, BEGIN/END chain-forward)   a stop reaches
#                                                                the stage child and every safe or minimal mode process
#   forward                          (scripts/flamewm-session-wrapper, BEGIN/END session-forward) the single-attempt trap stays armed
#   restart_socket_path              (scripts/flamewm-wayland-session, BEGIN/END restart-socket-path) the socket a restart removes
# Each block is loaded from its marker block in the script, so the test runs the shipped code.
# Usage: bash scripts/tests/session-stop-forward.sh     Tail: SUMMARY checks=<n> passed=<n> failed=<n>
set -uo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
WRAP="$ROOT/scripts/flamewm-session-wrapper"
WAY="$ROOT/scripts/flamewm-wayland-session"
checks=0; passed=0; failed=0
check() { checks=$((checks + 1)); if [[ "$2" == 0 ]]; then passed=$((passed + 1)); printf 'ok   %s\n' "$1"; else failed=$((failed + 1)); printf 'FAIL %s\n' "$1"; fi; }

# Loads one marker block from a script into the current shell.
load_block() { # script begin-marker end-marker
    local body
    body="$(sed -n "/^# BEGIN $2/,/^# END $3/p" "$1")"
    [[ -n "$body" ]] || { printf 'FAIL cannot extract %s from %s\n' "$2" "$1"; exit 2; }
    eval "$body"
}

load_block "$WRAP" chain-forward chain-forward

# A stop reaches a safe-mode process that was registered before the stop: killed by TERM, status 143.
CHAIN_CHILD=""; CHAIN_GROUP=(); CHAIN_STOP_SIG=""
sleep 30 & p=$!
chain_group_add "$p"
chain_forward TERM
wait "$p"; rc=$?
[[ "$rc" == 143 && "$CHAIN_STOP_SIG" == TERM ]]; check "registered safe-mode process gets TERM (rc=$rc)" $?

# A stop reaches the stage child. Background jobs of a non-interactive shell ignore SIGINT, so HUP is used.
CHAIN_CHILD=""; CHAIN_GROUP=(); CHAIN_STOP_SIG=""
sleep 30 & CHAIN_CHILD=$!
chain_forward HUP
wait "$CHAIN_CHILD"; rc=$?
[[ "$rc" == 129 && "$CHAIN_STOP_SIG" == HUP ]]; check "stage child gets the stop (rc=$rc)" $?
CHAIN_CHILD=""

# A process started after the stop was requested is signalled as it is added, so no replacement survives.
CHAIN_CHILD=""; CHAIN_GROUP=(); CHAIN_STOP_SIG=TERM
sleep 30 & p=$!
chain_group_add "$p"
wait "$p"; rc=$?
[[ "$rc" == 143 && "${#CHAIN_GROUP[@]}" == 1 ]]; check "process added after a stop is signalled at once (rc=$rc)" $?

# Without a stop, registering a process signals nothing and its normal exit status is kept.
CHAIN_CHILD=""; CHAIN_GROUP=(); CHAIN_STOP_SIG=""
sleep 1 & p=$!
chain_group_add "$p"
wait "$p"; rc=$?
[[ "$rc" == 0 && -z "$CHAIN_STOP_SIG" ]]; check "no stop requested: registration leaves the process alone (rc=$rc)" $?

load_block "$WRAP" session-forward session-forward

# The trap stays armed: two TERMs from the display manager are both forwarded, and the trap is still set.
SIGS=()
signal_session() { SIGS+=("$1"); }
trap forward TERM
kill -TERM $$; :
kill -TERM $$; :
[[ "${#SIGS[@]}" == 2 && "${SIGS[0]}" == TERM && "${SIGS[1]}" == TERM && "$(trap -p TERM)" == *forward* ]]
check "second TERM is forwarded and the trap stays armed (forwarded=${#SIGS[@]})" $?
trap - TERM

# The restart cleanup removes the socket the dead compositor bound: the token name, or an inherited override.
load_block "$WAY" restart-socket-path restart-socket-path
[[ "$(restart_socket_path /run/user/1000 wayland-flame-123-456)" == /run/user/1000/wayland-flame-123-456 ]]
check "restart removes the token-named socket" $?
[[ "$(restart_socket_path /run/user/1000 flame-override)" == /run/user/1000/flame-override ]]
check "restart removes the inherited override socket, not the token name" $?
restart_socket_path /run/user "" >/dev/null; [[ $? == 1 ]]; check "empty socket name yields no path" $?
restart_socket_path "" wayland-flame-1-2 >/dev/null; [[ $? == 1 ]]; check "empty runtime dir yields no path" $?

printf 'SUMMARY checks=%d passed=%d failed=%d\n' "$checks" "$passed" "$failed"
(( failed == 0 ))
