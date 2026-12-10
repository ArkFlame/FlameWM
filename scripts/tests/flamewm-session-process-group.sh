#!/usr/bin/env bash
# Process-group kill for the non-chain session path (scripts/flamewm-session-wrapper), with a fake session.
# The fake session starts a grandchild that blocks on a FIFO, then reports both pids. Cases:
#   stop  : TERM to the wrapper must end the grandchild too (group signal)
#   exit  : the session leader exits 0 and leaves the grandchild behind; the wrapper must reap the group
# No compositor, no D-Bus, no systemd, no sleep. Every blocking step is bounded by `timeout`.
# Usage: bash scripts/tests/flamewm-session-process-group.sh   Tail: SUMMARY checks=<n> passed=<n> failed=<n>
set -uo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
WRAP="${FLAMEWM_TEST_WRAPPER:-$ROOT/scripts/flamewm-session-wrapper}"
checks=0; passed=0; failed=0
check() { checks=$((checks + 1)); if [[ "$2" == 0 ]]; then passed=$((passed + 1)); printf 'ok   %s\n' "$1"; else failed=$((failed + 1)); printf 'FAIL %s\n' "$1"; fi; }

if ! command -v setsid >/dev/null 2>&1 || ! command -v timeout >/dev/null 2>&1; then
    echo 'SKIP setsid or timeout missing'; echo 'SUMMARY checks=0 passed=0 failed=0'; exit 0
fi
WORK="$(mktemp -d "${TMPDIR:-/tmp}/flamewm-session-pg.XXXXXX")" || { echo 'FAIL mktemp'; exit 2; }
trap 'rm -rf "$WORK"' EXIT
mkdir -m 700 "$WORK/run" "$WORK/home"

# Fake session: a grandchild blocks on a FIFO; the leader reports both pids on a FIFO, then either blocks
# (stop mode) or exits 0 (exit mode). Written to disk so the wrapper runs it as its SESSION binary.
cat > "$WORK/fake-session" <<'EOF'
#!/usr/bin/env bash
bash -c 'read -r _ < "$1"' _ "$FAKE_BLOCK_FIFO" &
gc=$!
printf '%s %s\n' "$$" "$gc" > "$FAKE_PIDS"
printf 'ready\n' > "$FAKE_READY"
if [[ "${FAKE_MODE:-stop}" == exit ]]; then exit 0; fi
wait
EOF
chmod +x "$WORK/fake-session"

# True when pid is gone or a zombie (zombies hold no resources and no longer run).
pid_gone() {
    local stat
    [[ -r "/proc/$1/stat" ]] || return 0
    stat="$(< "/proc/$1/stat")"; stat="${stat##*) }"
    [[ "${stat%% *}" == Z ]]
}

# run_case NAME MODE ACTION   MODE: stop (session blocks) | exit (leader exits 0 leaving the grandchild)
#                              ACTION: term (send TERM to the wrapper) | none
run_case() {
    local name="$1" mode="$2" action="$3" wpid spid gpid rc
    rm -f "$WORK/ready" "$WORK/pids"; mkfifo "$WORK/ready" "$WORK/block" 2>/dev/null
    env -i PATH="$PATH" HOME="$WORK/home" XDG_RUNTIME_DIR="$WORK/run" XDG_CACHE_HOME="$WORK/home/cache" \
        XDG_STATE_HOME="$WORK/home/state" FLAMEWM_SESSION_FALLBACK=0 FLAMEWM_SESSION_BINARY="$WORK/fake-session" \
        FLAMEWM_SERVICES_BINARY="$WORK/none" FAKE_MODE="$mode" FAKE_PIDS="$WORK/pids" \
        FAKE_READY="$WORK/ready" FAKE_BLOCK_FIFO="$WORK/block" \
        bash "$WRAP" >"$WORK/$name.out" 2>&1 &
    wpid=$!
    timeout 20 cat "$WORK/ready" >/dev/null 2>&1; check "$name: fake session reached readiness" $?
    read -r spid gpid < "$WORK/pids" 2>/dev/null
    [[ "$action" == term ]] && kill -TERM "$wpid" 2>/dev/null
    wait "$wpid"; rc=$?
    if [[ -n "${gpid:-}" ]]; then pid_gone "$gpid"; check "$name: grandchild $gpid is gone" $?; else check "$name: grandchild pid was reported" 1; fi
    if [[ -n "${spid:-}" ]]; then pid_gone "$spid"; check "$name: session leader $spid is gone" $?; else check "$name: session leader pid was reported" 1; fi
    if [[ "$mode" == exit ]]; then (( rc == 0 )); check "$name: wrapper exits 0 when the session exits 0 (rc=$rc)" $?
    else (( rc != 0 )); check "$name: wrapper reports the signalled stop (rc=$rc)" $?; fi
    # Safety net: never leave a grandchild holding the FIFO past this case.
    [[ -n "${gpid:-}" ]] && kill -KILL "$gpid" 2>/dev/null
    :
}

run_case stop stop term
run_case exit exit none

printf 'SUMMARY checks=%d passed=%d failed=%d\n' "$checks" "$passed" "$failed"
(( failed == 0 ))
