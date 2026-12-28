#!/usr/bin/env bash
# Shared session-chain helpers. SOURCED, never executed. flamewm-session-wrapper (X11) and
# flamewm-wayland-session (Wayland) both load this file, so timing, the stage record, the crash-loop guard,
# bounded waits and the owned-process cleanup exist once. Stage policy stays in each entrypoint: forwarding,
# causes, the works/degraded tables and the logind release differ per backend.
#
# Loading this file has no side effects beyond the constants and helper functions below. Callers set, before
# the first call: CHAIN_START_MS (CHAIN_START_MS="$(chain_now_ms)"), CHAIN_LOG, CHAIN_STATE, CHAIN_GUARD_WINDOW_S,
# CHAIN_GUARD_MAX and CHAIN_ATTEMPTS. CHAIN_WATCHDOG_PID and CHAIN_STAGE_MS are optional.
# session_environ_has_token (flamewm-session-concurrency.sh) must be loaded first.
#
# Environment: FLAMEWM_SESSION_CLEANUP_GRACE_S sets the TERM grace before owned survivors are KILLed.
# Default 2 s; a non-numeric value falls back to the default and a value above the maximum is clamped.

# Chain log size cap, enforced on every append: past it the file moves to FILE.1, replacing the previous generation.
CHAIN_LOG_CAP_BYTES=10485760
CHAIN_CLEANUP_GRACE_DEFAULT_S=2
CHAIN_CLEANUP_GRACE_MAX_S=10
_chain_pause_fd=""

chain_now_ms() {
    local value sec frac
    if [[ -r /proc/uptime ]] && read -r value _ < /proc/uptime 2>/dev/null; then
        sec="${value%%.*}"; frac="${value#*.}000"
        printf '%s' "$(( 10#${sec:-0} * 1000 + 10#${frac:0:3} ))"
    else
        printf '%s' "$(( $(date +%s) * 1000 ))"
    fi
}
chain_ms() { printf '%s' "$(( $(chain_now_ms) - CHAIN_START_MS ))"; }

log_append() { # file line
    local size
    printf '%s\n' "$2" 2>/dev/null >>"$1" || return 0
    size="$(stat -c %s -- "$1" 2>/dev/null)" || return 0
    if [[ "$size" =~ ^[0-9]+$ ]] && (( size > CHAIN_LOG_CAP_BYTES )); then
        mv -f -- "$1" "$1.1" 2>/dev/null || :
    fi
    return 0
}

# One machine-readable record per stage outcome. Always written to stderr (the VT) and to the private chain log
# when the log directory is writable; an unwritable log dir never blocks startup.
chain_record() { # stage status cause code works degraded [extra]
    local line prefix
    prefix="$(date '+%F %T' 2>/dev/null)"
    line="$prefix FLAMEWM-SESSION-CHAIN stage=$1 status=$2 cause=$3 code=$4 blast_radius=works:$5|degraded:$6 ms=$(chain_ms)"
    # ms is session-relative; stage_ms is the duration of the stage this record closes (when known).
    [[ -n "${CHAIN_STAGE_MS:-}" ]] && line+=" stage_ms=$CHAIN_STAGE_MS"
    [[ -n "${7:-}" ]] && line+=" detail=$7"
    printf '%s\n' "$line" >&2
    [[ -n "${CHAIN_LOG:-}" ]] && log_append "$CHAIN_LOG" "$line"
    return 0
}

# The state file is shared by both entrypoints, so a display manager that bounces between the two session
# entries cannot multiply the number of attempts. Returns 0 when this attempt trips the guard.
chain_guard_trip() {
    local now last
    CHAIN_ATTEMPTS=1
    [[ -n "${CHAIN_STATE:-}" ]] || return 1
    now="$(date +%s)"
    if [[ -r "$CHAIN_STATE" ]]; then
        read -r last CHAIN_ATTEMPTS < "$CHAIN_STATE" 2>/dev/null || { last=0; CHAIN_ATTEMPTS=1; }
        [[ "$last" =~ ^[0-9]+$ ]] || last=0
        [[ "$CHAIN_ATTEMPTS" =~ ^[0-9]+$ ]] || CHAIN_ATTEMPTS=1
        if (( now - last <= CHAIN_GUARD_WINDOW_S )); then
            CHAIN_ATTEMPTS=$(( CHAIN_ATTEMPTS + 1 ))
        else
            CHAIN_ATTEMPTS=1
        fi
    fi
    ( umask 077; printf '%s %s\n' "$now" "$CHAIN_ATTEMPTS" > "$CHAIN_STATE" ) 2>/dev/null || :
    (( CHAIN_ATTEMPTS > CHAIN_GUARD_MAX ))
}
chain_clear_guard() { [[ -n "${CHAIN_STATE:-}" ]] && rm -f "$CHAIN_STATE" 2>/dev/null || :; }

# A bash `wait` returns at once when a trapped signal arrives, so every wait on a stage or safe-mode process
# loops until that process is really gone. Without the loop a stop reads as a crash and starts another WM.
chain_wait() {
    local pid="$1" rc=0
    while :; do
        wait "$pid"; rc=$?
        kill -s 0 "$pid" 2>/dev/null || break
    done
    return "$rc"
}

# Fork-free bounded pause: `read -t` on a pipe whose write end this shell holds, opened once on first use.
# The read waits the full interval because nothing ever closes that write end (no EOF, no external sleep).
chain_pause() {
    if [[ -z "$_chain_pause_fd" ]]; then exec {_chain_pause_fd}<> <(:); fi
    read -r -t "$1" -u "$_chain_pause_fd" 2>/dev/null || :
}

chain_lifecycle() { # event [detail]
    chain_record lifecycle ok "$1" 0 "login_handoff" "none" "${2:-}"
}

# Own descendants only. Two sources, both scoped to this session and never by name or by user:
#   1. a breadth-first walk of this shell's process tree (pgrep -P);
#   2. processes whose environment carries this run's private FLAMEWM_SESSION_TOKEN, which finds
#      orphans that were reparented to init after their parent exited (a compositor's leftover helpers).
# Another session's processes and unrelated concurrent processes carry neither, so they are never touched.
chain_descendants() {
    local -a queue=("$$")
    local p c f e
    if command -v pgrep >/dev/null 2>&1; then
        while (( ${#queue[@]} > 0 )); do
            p="${queue[0]}"; queue=("${queue[@]:1}")
            for c in $(pgrep -P "$p" 2>/dev/null); do
                printf '%s\n' "$c"
                queue+=("$c")
            done
        done
    fi
    # Exact NUL-delimited entry match: a token that is a prefix of another session's token must never match.
    if [[ -n "${FLAMEWM_SESSION_TOKEN:-}" ]]; then
        for e in /proc/[0-9]*/environ; do
            session_environ_has_token "$e" "$FLAMEWM_SESSION_TOKEN" 2>/dev/null || continue
            f="${e#/proc/}"; f="${f%%/*}"
            [[ "$f" =~ ^[0-9]+$ ]] && printf '%s\n' "$f"
        done
    fi
}

# Describe a surviving process for the log, from /proc with no external command: its command name, its scheduler
# state, and whether it ignores SIGTERM (SigIgn bit 14 is signal 15). Tells a stuck child from a slow one.
chain_survivor_info() { # pid
    local pid="$1" comm="?" stat="" rest="" state="?" line ign="" term=0
    read -r comm 2>/dev/null < "/proc/$pid/comm" || comm="?"
    if read -r stat 2>/dev/null < "/proc/$pid/stat"; then
        rest="${stat##*) }"; state="${rest%% *}"
    fi
    while IFS= read -r line; do
        case "$line" in SigIgn:*) ign="${line#SigIgn:}"; break ;; esac
    done 2>/dev/null < "/proc/$pid/status"
    ign="${ign//[[:space:]]/}"
    if [[ "$ign" =~ ^[0-9a-fA-F]+$ ]] && (( (16#$ign >> 14) & 1 )); then term=1; fi
    printf 'comm=%s,state=%s,ignores_term=%s' "$comm" "$state" "$term"
}

# TERM every owned descendant, wait a bounded grace, KILL the survivors. The whole call is bounded by grace + 1 s,
# so optional-service shutdown can never hold up a logout. Records cleanup_start, one cleanup_survivor per KILL
# and cleanup_end. Optional argument: grace seconds; without it FLAMEWM_SESSION_CLEANUP_GRACE_S applies.
chain_cleanup() { # [grace-seconds]
    local grace="${1:-${FLAMEWM_SESSION_CLEANUP_GRACE_S:-$CHAIN_CLEANUP_GRACE_DEFAULT_S}}" pid t0 n=0 killed=0 i
    local -a pids=() alive=()
    [[ "$grace" =~ ^[0-9]{1,3}$ ]] || grace=$CHAIN_CLEANUP_GRACE_DEFAULT_S
    grace=$(( 10#$grace ))  # base 10: "08" or "09" are invalid octal and would otherwise clamp to the maximum
    (( grace <= CHAIN_CLEANUP_GRACE_MAX_S )) || grace=$CHAIN_CLEANUP_GRACE_MAX_S
    while IFS= read -r pid; do
        [[ -n "$pid" && "$pid" != "$$" && "$pid" != "${CHAIN_WATCHDOG_PID:-}" ]] && pids+=("$pid")
    done < <(chain_descendants | sort -un)
    chain_lifecycle cleanup_start "descendants=${#pids[@]},grace_s=$grace"
    t0="$(chain_now_ms)"
    for pid in ${pids[@]+"${pids[@]}"}; do kill -TERM "$pid" 2>/dev/null && n=$(( n + 1 )); done
    # Check liveness at least once and after every pause, so a zero grace still KILLs survivors and the
    # final list is never stale.
    for (( i = 0; ; i++ )); do
        alive=()
        for pid in ${pids[@]+"${pids[@]}"}; do kill -s 0 "$pid" 2>/dev/null && alive+=("$pid"); done
        (( ${#alive[@]} == 0 || i >= grace * 10 )) && break
        chain_pause 0.1
    done
    # Name each survivor before its KILL, so the log says which child ignored the TERM and why.
    for pid in ${alive[@]+"${alive[@]}"}; do
        chain_lifecycle cleanup_survivor "pid=$pid,$(chain_survivor_info "$pid")"
        kill -KILL "$pid" 2>/dev/null && killed=$(( killed + 1 ))
    done
    chain_lifecycle cleanup_end "termed=$n,killed=$killed,took_ms=$(( $(chain_now_ms) - t0 ))"
}
