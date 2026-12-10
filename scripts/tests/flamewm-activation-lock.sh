#!/usr/bin/env bash
# Tests for the per-UID activation-environment lock in scripts/flamewm-wayland-session.
# The lock functions are loaded from their BEGIN/END markers; the wrapper wiring is checked statically.
# No compositor, no systemd, no cargo, no sleep: the holder waits on a FIFO that the test writes to.
# Usage: bash scripts/tests/flamewm-activation-lock.sh     Tail: SUMMARY checks=<n> passed=<n> failed=<n>
set -uo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
WRAP="$ROOT/scripts/flamewm-wayland-session"
checks=0; passed=0; failed=0
check() { checks=$((checks + 1)); if [[ "$2" == 0 ]]; then passed=$((passed + 1)); printf 'ok   %s\n' "$1"; else failed=$((failed + 1)); printf 'FAIL %s\n' "$1"; fi; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/flamewm-activation-lock.XXXXXX")" || { echo 'FAIL mktemp'; exit 2; }
holder_pid=""
cleanup() { [[ -n "$holder_pid" ]] && kill "$holder_pid" 2>/dev/null; rm -rf "$WORK"; }
trap cleanup EXIT
mkdir -p "$WORK/run" && chmod 700 "$WORK/run"

# ---- static wiring ---------------------------------------------------------------------------------
sed -n '/^envsync_publish() {/,/^}/p' "$WRAP" | rg -q 'elif ! activation_lock_acquire;'
check 'envsync publish takes the lock before the snapshot and the publish' $?
[[ "$(sed -n '/^envsync_publish() {/,/^}/p' "$WRAP" | rg -c 'activation_lock_release')" -ge 3 ]]
check 'envsync publish releases the lock on every branch that took it' $?
rg -q '^restore_activation_environment\(\) \{' "$WRAP" && sed -n '/^restore_activation_environment() {/,/^}/p' "$WRAP" | rg -q 'activation_lock_acquire'
check 'restore takes the lock around the compare-and-restore body' $?
[[ "$(sed -n '/^run_bounded() {/,/^}/p' "$WRAP" | rg -cF '"$@" 9>&-')" == 2 ]]
check 'run_bounded closes the lock fd in both branches' $?
bash -n "$WRAP"; check 'wrapper passes bash -n' $?

# ---- lock functions (loaded from the wrapper's markers) --------------------------------------------
# shellcheck disable=SC1090
. <(sed -n '/^# BEGIN activation-lock$/,/^# END activation-lock$/p' "$WRAP")
export XDG_RUNTIME_DIR="$WORK/run"
export ACTIVATION_LOCK_WAIT_S=1
LOCK="$WORK/run/flamewm-activation-env.$(id -u).lock"
FIFO="$WORK/hold.fifo"
mkfifo "$FIFO"

# Holder: a separate process takes the same flock, reports readiness on READY, and keeps the lock until
# the test writes to FIFO. Both handshakes are blocking reads, so there is no polling.
READY="$WORK/ready.fifo"
mkfifo "$READY"
flock -x "$LOCK" -c "echo held > '$READY'; read -r _ < '$FIFO'" &
holder_pid=$!
read -r ready_state < "$READY"
[[ "$ready_state" == held ]]; check 'holder process owns the lock before the launcher tries' $?

activation_lock_acquire; rc=$?
[[ "$rc" == 1 && "${ACTIVATION_LOCK_HELD:-0}" == 0 ]]
check 'a second launcher is refused while another holds the lock (rc=1 after wait)' $?

echo go > "$FIFO"
wait "$holder_pid" 2>/dev/null; holder_pid=""

activation_lock_acquire; rc=$?
[[ "$rc" == 0 && "$ACTIVATION_LOCK_HELD" == 1 ]]
check 'lock is granted once the holder exits' $?

activation_lock_release
[[ "$ACTIVATION_LOCK_HELD" == 0 ]]; check 'release clears the held flag' $?
flock -n "$LOCK" -c true; check 'released lock can be taken by another process' $?

activation_lock_release; check 'release is idempotent' $?

printf 'SUMMARY checks=%d passed=%d failed=%d\n' "$checks" "$passed" "$failed"
[[ "$failed" == 0 ]]
