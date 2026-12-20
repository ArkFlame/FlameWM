#!/usr/bin/env bash
# Per-session systemd lifecycle for the FlameWM session chain. Sourced by scripts/flamewm-session-wrapper.
#
# Shape of one session (names derive from the private FLAMEWM_SESSION_TOKEN, so two same-UID sessions
# never share a unit name and one session can never stop another's units):
#   flamewm-session-<token>-env.service  oneshot, RemainAfterExit; carries the session-scoped variables
#   flamewm-session-<token>.target      started only once the window manager reports readiness
# Units live in $XDG_RUNTIME_DIR/systemd/transient (volatile, per login, removed on stop). Nothing is
# written with `systemctl import-environment` or `set-environment`: those change the shared user manager
# and would leak one session's DISPLAY or XDG_SESSION_ID into a same-UID session.
#
# Every systemctl call is bounded and fail-open: without a user manager the session runs exactly as before.
# Sourcing this file defines functions only.

# BEGIN systemd-unit-naming (pure; scripts/tests/flamewm-session-systemd.sh extracts this block)
# flamewm_session_unit_stem KEY -> stem on stdout. Every byte outside [A-Za-z0-9_-] becomes "_", so no
# path separator or systemd specifier can reach a unit name. rc 1 for an empty key.
flamewm_session_unit_stem() {
    local key="${1:-}" stem
    [[ -n "$key" ]] || return 1
    stem="${key//[!A-Za-z0-9_-]/_}"
    printf 'flamewm-session-%s' "${stem:0:200}"
}
# flamewm_session_stem_valid STEM -> 0 only for a stem this helper can have produced.
flamewm_session_stem_valid() {
    [[ "${1:-}" =~ ^flamewm-session-[A-Za-z0-9_-]{1,200}$ ]]
}
# flamewm_systemd_quote NAME=VALUE -> one Environment= line. Only allow-listed-shaped names pass; values
# are escaped for systemd (backslash, double quote, $ and % specifiers). rc 1 on a newline or a bad name.
flamewm_systemd_quote() {
    local assign="${1:-}" name value
    [[ "$assign" == *=* ]] || return 1
    name="${assign%%=*}"
    value="${assign#*=}"
    [[ "$name" =~ ^[A-Z][A-Z0-9_]*$ ]] || return 1
    case "$value" in *$'\n'*|*$'\r'*) return 1 ;; esac
    value="${value//\\/\\\\}"
    value="${value//\"/\\\"}"
    value="${value//\$/\$\$}"
    value="${value//%/%%}"
    printf 'Environment="%s=%s"\n' "$name" "$value"
}
# flamewm_render_target_unit STEM -> the per-session target text.
flamewm_render_target_unit() {
    local stem="$1"
    printf '[Unit]\nDescription=FlameWM session %s\nDocumentation=man:systemd.special(7)\nWants=%s-env.service\nAfter=%s-env.service\n' \
        "$stem" "$stem" "$stem"
}
# flamewm_render_env_unit STEM [NAME=VALUE...] -> the per-session environment service text.
flamewm_render_env_unit() {
    local stem="$1" assign line
    shift
    printf '[Unit]\nDescription=FlameWM session environment %s\nPartOf=%s.target\n\n[Service]\nType=oneshot\nRemainAfterExit=yes\nExecStart=/bin/true\n' \
        "$stem" "$stem"
    for assign in "$@"; do
        line="$(flamewm_systemd_quote "$assign")" || return 1
        printf '%s\n' "$line"
    done
}
# END systemd-unit-naming

# BEGIN session-env-allowlist (pure)
# Variables a session may publish to its own environment unit. Never HOME, PATH, bus addresses or tokens.
FLAMEWM_SESSION_ENV_ALLOW="DISPLAY WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_MENU_PREFIX XDG_SESSION_ID XDG_SESSION_TYPE XDG_SESSION_CLASS XDG_SEAT XDG_VTNR"
# flamewm_session_env_assignments -> NAME=VALUE per line, only for allow-listed names that are set.
flamewm_session_env_assignments() {
    local name
    for name in $FLAMEWM_SESSION_ENV_ALLOW; do
        [[ -n "${!name+x}" ]] && printf '%s=%s\n' "$name" "${!name}"
    done
    return 0
}
# END session-env-allowlist

# Bounded command: timeout when installed, direct call otherwise.
_flamewm_sysd_run() { # seconds command...
    local seconds="$1"
    shift
    if command -v timeout >/dev/null 2>&1; then
        timeout -k 2 "$seconds" "$@"
    else
        "$@"
    fi
}

# flamewm_systemd_available -> 0 when this uid has a reachable systemd user manager.
flamewm_systemd_available() {
    command -v systemctl >/dev/null 2>&1 || return 1
    [[ -n "${XDG_RUNTIME_DIR:-}" && -d "$XDG_RUNTIME_DIR" && -O "$XDG_RUNTIME_DIR" ]] || return 1
    _flamewm_sysd_run 3 systemctl --user show-environment >/dev/null 2>&1
}

# flamewm_transient_dir -> prints the private transient unit directory, creating it 0700.
flamewm_transient_dir() {
    local base="${XDG_RUNTIME_DIR:-}" dir
    [[ -n "$base" && -d "$base" && ! -L "$base" && -O "$base" ]] || return 1
    dir="$base/systemd/transient"
    mkdir -p -m 700 "$dir" 2>/dev/null || return 1
    [[ -d "$dir" && ! -L "$dir" && -O "$dir" ]] || return 1
    chmod 700 "$dir" 2>/dev/null || return 1
    printf '%s' "$dir"
}

# write_unit_file DIR NAME TEXT: atomic 0600 write of one unit file.
_flamewm_sysd_write_unit() { # dir name text
    local dir="$1" name="$2" text="$3" tmp
    tmp="$(mktemp "$dir/.${name}.XXXXXX")" || return 1
    if ! ( umask 077; printf '%s' "$text" >"$tmp" ) 2>/dev/null; then rm -f "$tmp"; return 1; fi
    mv -f "$tmp" "$dir/$name" || { rm -f "$tmp"; return 1; }
}

# flamewm_session_systemd_start STEM [NAME=VALUE...]: write the env unit and target, reload the user
# manager, start the env unit. The target is NOT started here: readiness starts it.
flamewm_session_systemd_start() {
    local stem="${1:-}" dir
    shift || true
    flamewm_session_stem_valid "$stem" || return 1
    flamewm_systemd_available || return 1
    dir="$(flamewm_transient_dir)" || return 1
    local env_text target_text
    env_text="$(flamewm_render_env_unit "$stem" "$@")" || return 1
    target_text="$(flamewm_render_target_unit "$stem")"
    _flamewm_sysd_write_unit "$dir" "$stem-env.service" "$env_text" || return 1
    _flamewm_sysd_write_unit "$dir" "$stem.target" "$target_text" || return 1
    _flamewm_sysd_run 10 systemctl --user daemon-reload >/dev/null 2>&1 || return 1
    _flamewm_sysd_run 20 systemctl --user start "$stem-env.service" >/dev/null 2>&1 || return 1
}

# flamewm_session_systemd_ready STEM: readiness reached, so the session target becomes active. --no-block:
# the caller is a watchdog and must never wait on the user manager.
flamewm_session_systemd_ready() {
    local stem="${1:-}"
    flamewm_session_stem_valid "$stem" || return 1
    _flamewm_sysd_run 10 systemctl --user start --no-block "$stem.target" >/dev/null 2>&1
}

# flamewm_session_systemd_stop STEM: stop exactly this session's two units and delete exactly their files.
# Safe to call twice and when the manager is gone (files are still removed).
flamewm_session_systemd_stop() {
    local stem="${1:-}" dir="" available=0
    flamewm_session_stem_valid "$stem" || return 0
    # One probe for the whole stop: flamewm_systemd_available forks systemctl, and the
    # manager cannot appear or vanish between the stop and the reload a moment later.
    if flamewm_systemd_available; then
        available=1
        _flamewm_sysd_run 20 systemctl --user stop "$stem.target" "$stem-env.service" >/dev/null 2>&1 || :
    fi
    dir="$(flamewm_transient_dir 2>/dev/null)" || dir=""
    if [[ -n "$dir" ]]; then
        rm -f "$dir/$stem.target" "$dir/$stem-env.service" 2>/dev/null || :
        if (( available )); then
            _flamewm_sysd_run 10 systemctl --user daemon-reload >/dev/null 2>&1 || :
        fi
    fi
    return 0
}
