#!/usr/bin/env bash
# Pure decisions for FlameWM sessions that run concurrently under the same UID (one user, two seats or
# two logins). No side effects: nothing here starts a process, writes a file or touches D-Bus. Each block
# is loaded by scripts/tests/flamewm-session-concurrency.sh from its BEGIN/END markers, so the test runs
# the same code the session scripts will run once they adopt it (see docs/VENDOR_FUSION_SESSION_PLAN.md).
# Sourcing this file defines functions only.

# BEGIN session-token-match
# session_environ_has_token ENVIRON_FILE TOKEN -> 0 when one NUL-separated entry is exactly
# FLAMEWM_SESSION_TOKEN=TOKEN. The old check was `grep -aqF "FLAMEWM_SESSION_TOKEN=$TOKEN"`, which has
# no entry terminator, so a token that is a prefix of another token also matched.
session_environ_has_token() {
    local file="$1" token="$2" entry
    [[ -n "$token" && -r "$file" ]] || return 1
    while IFS= read -r -d '' entry; do
        [[ "$entry" == "FLAMEWM_SESSION_TOKEN=$token" ]] && return 0
    done < "$file"
    return 1
}
# END session-token-match

# BEGIN session-log-path
# session_log_path CACHE_DIR KEY -> per-session compositor log. KEY is the session token (PID-RANDOM), so
# two sessions of one user never share, rotate or read each other's log. Rejects any other KEY shape.
session_log_path() {
    local dir="$1" key="$2"
    [[ -n "$dir" && "$key" =~ ^[0-9]+-[0-9]+$ ]] || return 1
    printf '%s/wayland-session.%s.log' "$dir" "$key"
}
# END session-log-path

# BEGIN activation-restore
# activation_restore_action CURRENT PUBLISHED SNAPSHOT -> one of:
#   skip           the key no longer holds the value this session published: another session owns it now
#   unset          this session published it and it was absent before: remove it
#   restore:VALUE  this session published it and VALUE was there before: put VALUE back
# CURRENT is the value now in the user manager ("" when unset); PUBLISHED and SNAPSHOT are "" when unset.
activation_restore_action() {
    local current="$1" published="$2" snapshot="$3"
    [[ -n "$published" && "$current" == "$published" ]] || { printf 'skip'; return 0; }
    if [[ -n "$snapshot" ]]; then printf 'restore:%s' "$snapshot"; else printf 'unset'; fi
}
# END activation-restore

# BEGIN x-display-free
# x_display_is_free LOCK_FILE -> 0 when the X lock file names no live process. /proc is used instead of
# `kill -s 0` because kill fails with EPERM for another user's live X server, which must count as busy.
x_display_is_free() {
    local lock="$1" pid=""
    [[ -e "$lock" ]] || return 0
    read -r pid _ < "$lock" 2>/dev/null || return 0
    [[ "$pid" =~ ^[0-9]+$ ]] || return 0
    [[ -d "/proc/$pid" ]] && return 1
    return 0
}
# first_free_x_display FIRST LAST LOCK_DIR -> prints the first :N in [FIRST,LAST] with no live lock.
first_free_x_display() {
    local n
    for (( n = $1; n <= $2; n++ )); do
        if x_display_is_free "$3/.X$n-lock"; then printf ':%s' "$n"; return 0; fi
    done
    return 1
}
# END x-display-free

# BEGIN chain-scope
# session_is_chain_child OWNER PARENT -> 0 when OWNER (FLAMEWM_CHAIN_OWNER, exported only by a chain
# supervisor on its own child launch) is set and equals PARENT, the pid that started us. A session, token
# or socket name inherited from any other ancestor (a terminal inside another session) never passes.
session_is_chain_child() { [[ -n "$1" && "$1" == "$2" ]]; }
# END chain-scope

# BEGIN x-wm-absent
# x_wm_absent XPROP_OUTPUT -> 0 only when xprop affirmatively reports _NET_SUPPORTING_WM_CHECK as not
# found. Empty output (timeout, error, no xprop answer) is not evidence of absence and returns 1.
x_wm_absent() { [[ "$1" == *"_NET_SUPPORTING_WM_CHECK:"*"not found"* ]]; }
# END x-wm-absent

# BEGIN x-lock-owner
# x_lock_owned_by LOCK PID -> 0 when the X lock file names PID. A freshly started Xvfb must own its lock
# before the display is exported; a lock held by another pid means another server won the race.
x_lock_owned_by() {
    local lock="$1" pid="$2" owner=""
    [[ "$pid" =~ ^[0-9]+$ && -r "$lock" ]] || return 1
    read -r owner _ < "$lock" 2>/dev/null || return 1
    [[ "$owner" == "$pid" ]]
}
# END x-lock-owner

# BEGIN leader-identity
# session_start_ticks PID -> field 22 (starttime) of /proc/PID/stat; empty when the process is gone.
session_start_ticks() {
    local rest
    [[ -r "/proc/$1/stat" ]] || return 0
    rest="$(cat "/proc/$1/stat" 2>/dev/null)" || return 0
    rest="${rest##*) }"
    set -- $rest
    printf '%s' "${20:-}"
}
# session_leader_is PID START -> 0 when PID still names the process that started at START ticks. A pid
# that was reaped and reused by another process has a different starttime, so no signal may reach it.
session_leader_is() {
    local now
    [[ -n "${2:-}" ]] || return 1
    now="$(session_start_ticks "$1")"
    [[ -n "$now" && "$now" == "$2" ]]
}
# END leader-identity

# BEGIN socket-path-length
# socket_path_bytes DIR NAME -> prints the byte length of "DIR/NAME" (LC_ALL=C, so bytes not characters).
# socket_path_fits DIR NAME -> 0 when that path fits sun_path: 108 bytes including the NUL, so at most 107.
# Used by flamewm-wayland-session before the compositor binds $XDG_RUNTIME_DIR/$SOCKET_NAME.
socket_path_bytes() { ( export LC_ALL=C; p="$1/$2"; printf '%s' "${#p}" ); }
socket_path_fits() { (( $(socket_path_bytes "$1" "$2") <= 107 )); }
# END socket-path-length
