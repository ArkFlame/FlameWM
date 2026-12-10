#!/usr/bin/env bash
# Deterministic tests for same-UID concurrent session decisions (scripts/flamewm-session-concurrency.sh).
# No compositor, no D-Bus, no cargo, no sleep, no python. Fixtures live in a private mktemp directory.
# Usage: bash scripts/tests/flamewm-session-concurrency.sh     Tail: SUMMARY checks=<n> passed=<n> failed=<n>
set -uo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
# shellcheck source=../flamewm-session-concurrency.sh
source "$ROOT/scripts/flamewm-session-concurrency.sh"
checks=0; passed=0; failed=0
check() { checks=$((checks + 1)); if [[ "$2" == 0 ]]; then passed=$((passed + 1)); printf 'ok   %s\n' "$1"; else failed=$((failed + 1)); printf 'FAIL %s\n' "$1"; fi; }
expect_eq() { # name expected actual
    [[ "$2" == "$3" ]] && check "$1" 0 || { printf '     expected=%q actual=%q\n' "$2" "$3"; check "$1" 1; }
}

WORK="$(mktemp -d "${TMPDIR:-/tmp}/flamewm-session-concurrency.XXXXXX")" || { echo 'FAIL mktemp'; exit 2; }
trap 'rm -rf "$WORK"' EXIT

# ---- session_environ_has_token ----------------------------------------------------------------
# Two sessions whose tokens share a prefix: the first is 1234-56, the second 1234-567.
printf '%s\0%s\0' 'HOME=/home/u' 'FLAMEWM_SESSION_TOKEN=1234-567' > "$WORK/prefix-only.env"
printf '%s\0%s\0' 'FLAMEWM_SESSION_TOKEN=1234-56' 'HOME=/home/u' > "$WORK/exact-first.env"
printf '%s\0%s\0' 'HOME=/home/u' 'FLAMEWM_SESSION_TOKEN=1234-56' > "$WORK/exact-last.env"

# The legacy check matches the longer token, which is the defect this helper removes.
grep -aqF 'FLAMEWM_SESSION_TOKEN=1234-56' "$WORK/prefix-only.env"; legacy=$?
expect_eq 'legacy substring grep matches a longer token (defect reproduced)' 0 "$legacy"

session_environ_has_token "$WORK/prefix-only.env" 1234-56; rc=$?
expect_eq 'exact match rejects a token that is only a prefix' 1 "$rc"
session_environ_has_token "$WORK/exact-first.env" 1234-56; rc=$?
expect_eq 'exact match finds the token in the first entry' 0 "$rc"
session_environ_has_token "$WORK/exact-last.env" 1234-56; rc=$?
expect_eq 'exact match finds the token in a later entry' 0 "$rc"
session_environ_has_token "$WORK/exact-last.env" 1234-5; rc=$?
expect_eq 'exact match rejects a shorter token' 1 "$rc"
session_environ_has_token "$WORK/missing.env" 1234-56; rc=$?
expect_eq 'missing environ file is no match' 1 "$rc"
session_environ_has_token "$WORK/exact-last.env" ''; rc=$?
expect_eq 'empty token never matches' 1 "$rc"

# ---- session_log_path -------------------------------------------------------------------------
a="$(session_log_path "$WORK/cache" 1234-56)"; b="$(session_log_path "$WORK/cache" 1234-567)"
expect_eq 'log path for session A' "$WORK/cache/wayland-session.1234-56.log" "$a"
[[ "$a" != "$b" ]]; check 'two sessions of one user get distinct log paths' $?
session_log_path "$WORK/cache" '../evil'  >/dev/null; rc=$?
expect_eq 'log path rejects a key with path separators' 1 "$rc"
session_log_path '' 1234-56 >/dev/null; rc=$?
expect_eq 'log path rejects an empty directory' 1 "$rc"

# ---- activation_restore_action ----------------------------------------------------------------
expect_eq 'restore: still owned, value existed before' 'restore:plasma' \
    "$(activation_restore_action wayland-1 wayland-1 plasma)"
expect_eq 'unset: still owned, absent before' 'unset' \
    "$(activation_restore_action wayland-1 wayland-1 '')"
expect_eq 'skip: another session published a newer WAYLAND_DISPLAY' 'skip' \
    "$(activation_restore_action wayland-2 wayland-1 '')"
expect_eq 'skip: another session removed the key after us' 'skip' \
    "$(activation_restore_action '' wayland-1 '')"
expect_eq 'skip: nothing was published by this session' 'skip' \
    "$(activation_restore_action '' '' '')"

# ---- x display selection ----------------------------------------------------------------------
mkdir -p "$WORK/locks"
printf '%10s\n' "$$" > "$WORK/locks/.X99-lock"                 # live: this shell
bash -c 'exit 0' & dead=$!; wait "$dead"
printf '%10s\n' "$dead" > "$WORK/locks/.X98-lock"               # reaped: stale lock
printf 'not-a-pid\n' > "$WORK/locks/.X97-lock"                  # unparseable: treated as stale
x_display_is_free "$WORK/locks/.X99-lock"; rc=$?
expect_eq 'live lock names a busy display' 1 "$rc"
x_display_is_free "$WORK/locks/.X98-lock"; rc=$?
expect_eq 'stale lock names a free display' 0 "$rc"
x_display_is_free "$WORK/locks/.X96-lock"; rc=$?
expect_eq 'absent lock is free' 0 "$rc"
expect_eq 'first_free_x_display skips the live display and takes the next free number' ':100' \
    "$(first_free_x_display 99 101 "$WORK/locks")"
expect_eq 'first_free_x_display returns the first free number after a stale lock' ':96' \
    "$(first_free_x_display 96 96 "$WORK/locks")"
first_free_x_display 99 99 "$WORK/locks" >/dev/null; rc=$?
expect_eq 'first_free_x_display fails when the whole range is busy' 1 "$rc"

# ---- session_is_chain_child (token and socket inheritance scope) -------------------------------
session_is_chain_child 4242 4242; rc=$?
expect_eq 'chain child: owner pid equals the launching parent' 0 "$rc"
session_is_chain_child 4242 4243; rc=$?
expect_eq 'inherited environment from another ancestor is not a chain child' 1 "$rc"
session_is_chain_child '' 4243; rc=$?
expect_eq 'no owner marker (session started inside another session) is not a chain child' 1 "$rc"

# ---- x_wm_absent (xprop must affirmatively say no WM) ------------------------------------------
x_wm_absent '_NET_SUPPORTING_WM_CHECK:  not found.'; rc=$?
expect_eq 'xprop "not found" is an affirmative absence' 0 "$rc"
x_wm_absent '_NET_SUPPORTING_WM_CHECK(WINDOW):  window id # 0x400001'; rc=$?
expect_eq 'xprop window id means a WM is running' 1 "$rc"
x_wm_absent ''; rc=$?
expect_eq 'empty xprop output (timeout or error) is not absence' 1 "$rc"
x_wm_absent 'Can'"'"'t open display :99'; rc=$?
expect_eq 'xprop connection error is not absence' 1 "$rc"

# ---- x_lock_owned_by (the display is ours only when our Xvfb owns its lock) --------------------
printf '%10s\n' "$$" > "$WORK/locks/.X95-lock"
x_lock_owned_by "$WORK/locks/.X95-lock" "$$"; rc=$?
expect_eq 'lock naming our pid is owned by us' 0 "$rc"
x_lock_owned_by "$WORK/locks/.X95-lock" 1; rc=$?
expect_eq 'lock naming another pid is not ours (lost the race)' 1 "$rc"
x_lock_owned_by "$WORK/locks/.X94-lock" "$$"; rc=$?
expect_eq 'missing lock is not owned' 1 "$rc"

# ---- session_leader_is (no signal to a reused pid) ---------------------------------------------
tail -f /dev/null & leader=$!
start="$(session_start_ticks "$leader")"
[[ "$start" =~ ^[0-9]+$ ]]; check 'starttime of a live process is numeric' $?
session_leader_is "$leader" "$start"; rc=$?
expect_eq 'live leader with its recorded starttime is signalled' 0 "$rc"
session_leader_is "$leader" $(( start + 1 )); rc=$?
expect_eq 'pid whose starttime differs (reused pid) is refused' 1 "$rc"
session_leader_is "$leader" ''; rc=$?
expect_eq 'no recorded starttime is refused' 1 "$rc"
kill -TERM "$leader" 2>/dev/null; wait "$leader" 2>/dev/null
session_leader_is "$leader" "$start"; rc=$?
expect_eq 'reaped leader is refused' 1 "$rc"

# ---- socket_path_fits: sun_path is 108 bytes including NUL, so at most 107 bytes -----------------
d() { printf "%${1}s" '' | tr ' ' r; }   # d N -> N bytes of 'r'
socket_path_fits "$(d 74)" "wayland-flame-$(printf '%018d' 0)"; rc=$?
expect_eq 'path of exactly 107 bytes fits sun_path' 0 "$rc"
socket_path_fits "$(d 75)" "wayland-flame-$(printf '%018d' 0)"; rc=$?
expect_eq 'path of 108 bytes does not fit sun_path' 1 "$rc"
expect_eq 'socket_path_bytes counts bytes (LC_ALL=C), dir plus slash plus name' 107 \
    "$(socket_path_bytes "$(d 74)" "wayland-flame-$(printf '%018d' 0)")"
socket_path_fits /run/user/1000 wayland-flame-12345-1234567890; rc=$?
expect_eq 'typical /run/user/<uid> runtime dir with a real token fits' 0 "$rc"

printf 'SUMMARY checks=%d passed=%d failed=%d\n' "$checks" "$passed" "$failed"
(( failed == 0 ))
