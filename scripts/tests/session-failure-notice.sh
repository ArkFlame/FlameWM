#!/usr/bin/env bash
# Hermetic tests for the failure notice and durable reason of the Wayland session:
#   - scripts/flamewm-session-recovery: graphical notice (fake zenity on PATH), bounded lifetime, the
#     `--notify-only` mode, and the outcome record written to ~/.cache/flamewm/wayland-session.log;
#   - scripts/flamewm-wayland-session: exit 78 when the concurrency helper is missing, and the
#     FAILURE line persisted for an early failure (invalid --backend). No compositor, no GPU, no DM.
# Everything runs under a private HOME and a private PATH entry; nothing is written outside a temp dir.
# Usage: bash scripts/tests/session-failure-notice.sh     Tail: SUMMARY checks=<n> passed=<n> failed=<n>
set -uo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
RECOVERY="$ROOT/scripts/flamewm-session-recovery"
WRAPPER="$ROOT/scripts/flamewm-wayland-session"
BASE=$(mktemp -d "${TMPDIR:-/tmp}/flamewm-notice.XXXXXX") || exit 1
trap 'rm -rf "$BASE"' EXIT
checks=0; passed=0; failed=0
check() { # name condition-exit-code
    checks=$((checks + 1))
    if [[ "$2" == 0 ]]; then passed=$((passed + 1)); printf 'ok   %s\n' "$1"
    else failed=$((failed + 1)); printf 'FAIL %s\n' "$1"; fi
}

# Fresh private home + fake GUI tools. $1 = case name. Sets H (home), FAKEBIN, ARGS (zenity call log).
new_case() {
    H="$BASE/$1"; FAKEBIN="$H/bin"
    mkdir -p "$H/.cache/flamewm" "$FAKEBIN"
    ARGS="$H/zenity.args"
    printf '#!/bin/sh\nprintf "%%s\\n" "$@" >"%s"\nexit 0\n' "$ARGS" >"$FAKEBIN/zenity"
    chmod +x "$FAKEBIN/zenity"
}

# Replace the fake zenity with a dialog that never returns (a user who ignores the notice).
make_hanging_zenity() {
    printf '#!/bin/sh\nexec sleep 20\n' >"$FAKEBIN/zenity"
    chmod +x "$FAKEBIN/zenity"
}

# Run the recovery helper with no waiting for Enter (timeout 0 = show, do not wait).
run_recovery() { # extra env assignments... -- helper args...
    local -a envs=()
    while [[ "${1:-}" != "--" && -n "${1:-}" ]]; do envs+=("$1"); shift; done
    [[ "${1:-}" == "--" ]] && shift
    START=$SECONDS
    env -i PATH="$FAKEBIN:/usr/bin:/bin" HOME="$H" XDG_CACHE_HOME="$H/.cache" \
        FLAMEWM_RECOVERY_TTY=/dev/null FLAMEWM_RECOVERY_TIMEOUT_S=0 \
        ${envs[@]+"${envs[@]}"} bash "$RECOVERY" "$@" >"$H/out.txt" 2>&1
    RC=$?
    ELAPSED=$((SECONDS - START))
}

# 1. With a display, the notice runs (synchronously in test mode) and carries the reason.
new_case gui
run_recovery DISPLAY=:99 FLAMEWM_RECOVERY_GUI_SYNC=1 -- --reason test_reason --detail exit=78
[[ -s "$ARGS" ]]; check "gui: zenity was started with a notice" $?
grep -q 'test_reason' "$ARGS" 2>/dev/null; check "gui: notice names the reason" $?
[[ "$RC" == 0 ]]; check "gui: helper exits 0" $?
grep -q 'FLAMEWM-RECOVERY outcome=disabled reason=test_reason .*gui=zenity' "$H/.cache/flamewm/wayland-session.log"
check "gui: reason persisted to wayland-session.log with gui=zenity" $?

# 2. No display: no GUI is attempted, the reason is still persisted.
new_case nodisplay
run_recovery -- --reason no_display_reason
[[ ! -e "$ARGS" ]]; check "no display: no GUI tool started" $?
grep -q 'reason=no_display_reason timeout_s=0 gui=none' "$H/.cache/flamewm/wayland-session.log"
check "no display: reason still persisted to wayland-session.log" $?

# 3. A hanging dialog is bounded: the helper returns at once even in the detached default mode.
new_case hang
make_hanging_zenity
run_recovery DISPLAY=:99 FLAMEWM_RECOVERY_GUI_TIMEOUT_S=1 -- --reason hang_reason
(( ELAPSED < 5 )); check "hang: helper not blocked by a hung dialog (${ELAPSED}s)" $?
new_case hang_sync
make_hanging_zenity
run_recovery DISPLAY=:99 FLAMEWM_RECOVERY_GUI_SYNC=1 FLAMEWM_RECOVERY_GUI_TIMEOUT_S=1 -- --reason hang_reason
(( ELAPSED < 5 )); check "hang sync: foreground notice bounded by its timeout (${ELAPSED}s)" $?

# 4. --notify-only shows the notice and returns without the text screen or any wait.
new_case notify_only
run_recovery DISPLAY=:99 FLAMEWM_RECOVERY_GUI_SYNC=1 FLAMEWM_RECOVERY_TIMEOUT_S=90 -- --notify-only --reason invalid_backend
[[ "$RC" == 0 && "$ELAPSED" -lt 5 ]]; check "notify-only: exits 0 promptly (${ELAPSED}s)" $?
grep -q 'outcome=notified reason=invalid_backend' "$H/.cache/flamewm/wayland-session.log"
check "notify-only: outcome recorded in wayland-session.log" $?
[[ ! -s "$H/out.txt" || "$(grep -c 'Press Enter' "$H/out.txt")" == 0 ]]; check "notify-only: no Enter prompt printed" $?

# 5. A display manager session without the concurrency helper exits 78 and leaves its reason on disk.
new_case helper_missing
INSTALL="$H/install"; mkdir -p "$INSTALL"
cp "$WRAPPER" "$RECOVERY" "$INSTALL/"
env -i PATH="$FAKEBIN:/usr/bin:/bin" HOME="$H" XDG_CACHE_HOME="$H/.cache" \
    FLAMEWM_RECOVERY_TTY=/dev/null FLAMEWM_RECOVERY_TIMEOUT_S=0 \
    DISPLAY=:99 FLAMEWM_RECOVERY_GUI_SYNC=1 \
    bash "$INSTALL/flamewm-wayland-session" >"$H/wrap.out" 2>&1
RC=$?
[[ "$RC" == 78 ]]; check "helper missing: wrapper exits 78 (got $RC)" $?
grep -q 'FATAL concurrency helper missing' "$H/.cache/flamewm/wayland-session.log"
check "helper missing: FATAL line persisted to wayland-session.log" $?
grep -q 'outcome=disabled reason=helper_missing' "$H/.cache/flamewm/wayland-session.log"
check "helper missing: recovery outcome persisted to wayland-session.log" $?
grep -q 'helper_missing' "$ARGS" 2>/dev/null; check "helper missing: graphical notice names helper_missing" $?

# 6. An early failure (invalid --backend) before any session stage persists its reason and a notice.
new_case early
env -i PATH="$FAKEBIN:/usr/bin:/bin" HOME="$H" XDG_CACHE_HOME="$H/.cache" \
    FLAMEWM_RECOVERY_TTY=/dev/null FLAMEWM_RECOVERY_TIMEOUT_S=0 \
    DISPLAY=:99 FLAMEWM_RECOVERY_GUI_SYNC=1 \
    bash "$WRAPPER" --backend=bogus >"$H/wrap.out" 2>&1
RC=$?
[[ "$RC" == 2 ]]; check "early: invalid backend exits 2 (got $RC)" $?
grep -q 'FAILURE reason=invalid_backend exit=2' "$H/.cache/flamewm/wayland-session.log"
check "early: FAILURE line persisted to wayland-session.log" $?
grep -q 'invalid_backend' "$ARGS" 2>/dev/null; check "early: graphical notice names invalid_backend" $?

# 7. Installed layout: every usr/libexec/flamewm helper from packaging/install-manifest.txt is copied to a
#    package-shaped directory (no checkout paths). A marker injected into the installed recovery proves the
#    failure notice ran from that installed copy, not from scripts/ in the checkout.
new_case installed
INSTALL="$H/usr/libexec/flamewm"; mkdir -p "$INSTALL"
while read -r src dst _; do
    case "$dst" in usr/libexec/flamewm/*) cp "$ROOT/$src" "$INSTALL/${dst##*/}" ;; esac
done < <(grep -v '^#' "$ROOT/packaging/install-manifest.txt" | grep -v '^[[:space:]]*$')
sed -i "2i printf installed >\"$H/installed-recovery.marker\"" "$INSTALL/flamewm-session-recovery"
[[ -x "$INSTALL/flamewm-session-concurrency.sh" && -x "$INSTALL/flamewm-session-chain.sh" && -x "$INSTALL/flamewm-session-systemd.sh" ]]
check "installed: concurrency and systemd helpers are staged" $?
env -i PATH="$FAKEBIN:/usr/bin:/bin" HOME="$H" XDG_CACHE_HOME="$H/.cache" \
    FLAMEWM_RECOVERY_TTY=/dev/null FLAMEWM_RECOVERY_TIMEOUT_S=0 \
    DISPLAY=:99 FLAMEWM_RECOVERY_GUI_SYNC=1 \
    bash "$INSTALL/flamewm-wayland-session" --backend=bogus >"$H/wrap.out" 2>&1
RC=$?
[[ "$RC" == 2 ]]; check "installed: wrapper exits 2 on invalid backend (got $RC)" $?
[[ -e "$H/installed-recovery.marker" ]]; check "installed: failure notice ran from the installed helper" $?
grep -q 'invalid_backend' "$ARGS" 2>/dev/null; check "installed: graphical notice names invalid_backend" $?

printf 'SUMMARY checks=%d passed=%d failed=%d\n' "$checks" "$passed" "$failed"
(( failed == 0 ))
