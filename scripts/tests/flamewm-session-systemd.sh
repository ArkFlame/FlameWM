#!/usr/bin/env bash
# Deterministic tests for the per-session systemd helper (scripts/flamewm-session-systemd.sh).
# No real systemd: a fake `systemctl` on PATH logs every call, so the test checks the exact manager
# requests the session makes and the unit files it writes. No compositor, no cargo, no sleep.
# Usage: bash scripts/tests/flamewm-session-systemd.sh     Tail: SUMMARY checks=<n> passed=<n> failed=<n>
set -uo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
HELPER="$ROOT/scripts/flamewm-session-systemd.sh"
WRAP="$ROOT/scripts/flamewm-session-wrapper"
checks=0; passed=0; failed=0
check() { checks=$((checks + 1)); if [[ "$2" == 0 ]]; then passed=$((passed + 1)); printf 'ok   %s\n' "$1"; else failed=$((failed + 1)); printf 'FAIL %s\n' "$1"; fi; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/flamewm-session-systemd.XXXXXX")" || { echo 'FAIL mktemp'; exit 2; }
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/bin" "$WORK/run" && chmod 700 "$WORK/run"
LOG="$WORK/systemctl.log"
# Fake user manager: records argv, answers show-environment with success unless FAKE_MANAGER_DOWN is set.
cat >"$WORK/bin/systemctl" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$*" >>"$FAKE_SYSTEMCTL_LOG"
if [[ "$*" == "--user show-environment" && -n "${FAKE_MANAGER_DOWN:-}" ]]; then exit 1; fi
exit 0
EOF
chmod 700 "$WORK/bin/systemctl"
export FAKE_SYSTEMCTL_LOG="$LOG"
export PATH="$WORK/bin:$PATH"
export XDG_RUNTIME_DIR="$WORK/run"
# shellcheck source=../flamewm-session-systemd.sh
. "$HELPER"

# ---- unit naming (pure) ----------------------------------------------------------------------------
stem="$(flamewm_session_unit_stem 1234-5678)"
[[ "$stem" == "flamewm-session-1234-5678" ]]; check "token maps to a stable stem (${stem})" $?
stem="$(flamewm_session_unit_stem '../../etc/x$%{y}')"
[[ "$stem" == "flamewm-session-______etc_x___y_" ]]; check "path separators, specifiers and braces never reach a unit name (${stem})" $?
flamewm_session_unit_stem "" >/dev/null 2>&1; [[ $? == 1 ]]; check "empty key names no unit" $?
flamewm_session_stem_valid "flamewm-session-1-2"; check "generated stem is valid" $?
flamewm_session_stem_valid "flamewm-session-"; [[ $? == 1 ]]; check "stem with an empty suffix is refused" $?
flamewm_session_stem_valid "flamewm-session.target"; [[ $? == 1 ]]; check "a stem cannot spell the static target name" $?
flamewm_session_stem_valid "flamewm-session-a/b"; [[ $? == 1 ]]; check "a stem cannot carry a path separator" $?
flamewm_session_stem_valid "gnome-session-1"; [[ $? == 1 ]]; check "a foreign prefix is refused" $?
long="$(printf 'x%.0s' {1..300})"
flamewm_session_stem_valid "$(flamewm_session_unit_stem "$long")"; check "overlong key is clipped to a valid stem" $?

# ---- Environment= quoting (pure) -------------------------------------------------------------------
[[ "$(flamewm_systemd_quote 'DISPLAY=:1')" == 'Environment="DISPLAY=:1"' ]]; check "plain value quotes" $?
[[ "$(flamewm_systemd_quote 'XDG_MENU_PREFIX=a"b$c%d\e')" == 'Environment="XDG_MENU_PREFIX=a\"b$$c%%d\\e"' ]]
check "quote, dollar, percent and backslash are escaped" $?
flamewm_systemd_quote 'lower=1' >/dev/null 2>&1; [[ $? == 1 ]]; check "lower-case name is refused" $?
flamewm_systemd_quote 'NOEQUALS' >/dev/null 2>&1; [[ $? == 1 ]]; check "assignment without = is refused" $?
flamewm_systemd_quote "$(printf 'DISPLAY=:1\nExecStart=/bin/sh')" >/dev/null 2>&1; [[ $? == 1 ]]; check "newline injection is refused" $?

# ---- unit text (pure) ------------------------------------------------------------------------------
target="$(flamewm_render_target_unit flamewm-session-T)"
[[ "$target" == *"Wants=flamewm-session-T-env.service"* && "$target" != *graphical-session* && "$target" != *"[Install]"* ]]
check "target wants only its own env unit and never binds graphical-session.target" $?
envu="$(flamewm_render_env_unit flamewm-session-T DISPLAY=:7 'XDG_SEAT=seat0')"
[[ "$envu" == *"PartOf=flamewm-session-T.target"* && "$envu" == *"RemainAfterExit=yes"* \
    && "$envu" == *'Environment="DISPLAY=:7"'* && "$envu" == *'Environment="XDG_SEAT=seat0"'* ]]
check "env unit carries its variables, is oneshot and is part of the target" $?
flamewm_render_env_unit flamewm-session-T 'bad=1' >/dev/null 2>&1; [[ $? == 1 ]]; check "env unit render fails on a bad name" $?

# ---- environment allow-list ------------------------------------------------------------------------
got="$(env -i PATH="$PATH" HOME=/home/nobody DBUS_SESSION_BUS_ADDRESS=unix:x DISPLAY=:7 XDG_VTNR=2 XDG_SEAT=seat0 \
    bash -c ". '$HELPER'; flamewm_session_env_assignments")"
[[ "$got" == *"DISPLAY=:7"* && "$got" == *"XDG_VTNR=2"* && "$got" == *"XDG_SEAT=seat0"* ]]
check "allow-listed session variables are published" $?
[[ "$got" != *HOME=* && "$got" != *DBUS_* && "$got" != *PATH=* ]]; check "HOME, bus address and PATH are never published" $?

# ---- lifecycle with a fake user manager -----------------------------------------------------------
: >"$LOG"
flamewm_session_systemd_start flamewm-session-A DISPLAY=:7 XDG_VTNR=2; check "start A succeeds" $?
flamewm_session_systemd_start flamewm-session-B DISPLAY=:8 XDG_VTNR=3; check "start B (same uid, second session) succeeds" $?
T="$XDG_RUNTIME_DIR/systemd/transient"
[[ -f "$T/flamewm-session-A.target" && -f "$T/flamewm-session-A-env.service" ]]; check "A's unit files exist" $?
[[ -f "$T/flamewm-session-B.target" && -f "$T/flamewm-session-B-env.service" ]]; check "B's unit files exist beside A's" $?
[[ "$(stat -c %a "$T/flamewm-session-A.target")" == 600 ]]; check "unit files are written mode 600" $?
[[ "$(grep -c 'Environment="DISPLAY=:7"' "$T/flamewm-session-A-env.service")" == 1 \
    && "$(grep -c 'DISPLAY=:8' "$T/flamewm-session-A-env.service")" == 0 ]]
check "A's environment never contains B's values" $?
rg -q 'import-environment|set-environment' "$LOG"; [[ $? == 1 ]]; check "no global import-environment or set-environment is ever requested" $?
rg -qx -- '--user start flamewm-session-A-env.service' "$LOG"; check "A's env unit is started on start" $?
rg -q -- 'start.*flamewm-session-A.target' "$LOG"; [[ $? == 1 ]]; check "the target is not started before readiness" $?

flamewm_session_systemd_ready flamewm-session-A; check "readiness A succeeds" $?
rg -qx -- '--user start --no-block flamewm-session-A.target' "$LOG"; check "readiness starts A's target without blocking" $?
rg -q -- 'flamewm-session-B.target' "$LOG"; [[ $? == 1 ]]; check "readiness of A never touches B's target" $?

flamewm_session_systemd_stop flamewm-session-A; check "stop A succeeds" $?
[[ ! -e "$T/flamewm-session-A.target" && ! -e "$T/flamewm-session-A-env.service" ]]; check "stop A removes exactly A's files" $?
[[ -f "$T/flamewm-session-B.target" && -f "$T/flamewm-session-B-env.service" ]]; check "stop A leaves B's files in place" $?
rg -qx -- '--user stop flamewm-session-A.target flamewm-session-A-env.service' "$LOG"; check "stop A names exactly A's two units" $?
flamewm_session_systemd_stop flamewm-session-A; check "a second stop of A is a no-op" $?
flamewm_session_systemd_stop '../../x'; check "stop with a hostile stem does nothing and succeeds" $?
rg -q -- '\.\./' "$LOG"; [[ $? == 1 ]]; check "a hostile stem never reaches systemctl" $?

# ---- fail-closed paths -----------------------------------------------------------------------------
( export FAKE_MANAGER_DOWN=1; flamewm_session_systemd_start flamewm-session-D DISPLAY=:9 ) >/dev/null 2>&1; [[ $? == 1 ]]
check "no reachable user manager: start refuses" $?
[[ ! -e "$T/flamewm-session-D.target" ]]; check "no reachable user manager: no unit file is left behind" $?
( unset XDG_RUNTIME_DIR; flamewm_session_systemd_start flamewm-session-E DISPLAY=:9 ) >/dev/null 2>&1; [[ $? == 1 ]]
check "missing XDG_RUNTIME_DIR: start refuses" $?
ln -s "$WORK/run" "$WORK/link"; ( XDG_RUNTIME_DIR="$WORK/link"; flamewm_transient_dir ) >/dev/null 2>&1
[[ $? == 1 ]]; check "a symlinked runtime dir is refused" $?
flamewm_session_systemd_stop flamewm-session-C; check "stop C with the manager present succeeds" $?

# ---- wrapper wiring (static) -----------------------------------------------------------------------
rg -q 'flamewm-session-systemd.sh' "$WRAP"; check "wrapper sources the per-session helper" $?
rg -q 'flamewm_session_systemd_ready "\$SYSD_STEM"' "$WRAP"; check "wrapper starts the target from the readiness watchdog" $?
rg -q 'flamewm_session_systemd_stop' "$WRAP"; check "wrapper stops its own units on exit" $?
rg -q '^[^#]*systemctl[^#]*(import|set)-environment' "$HELPER" "$WRAP"; [[ $? == 1 ]]
check "no code path calls systemctl import-environment or set-environment" $?
bash -n "$WRAP" && bash -n "$HELPER"; check "wrapper and helper pass bash -n" $?

printf 'SUMMARY checks=%d passed=%d failed=%d\n' "$checks" "$passed" "$failed"
[[ "$failed" == 0 ]]
