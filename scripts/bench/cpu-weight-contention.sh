#!/usr/bin/env bash
# Contention microtest for cgroup v2 CPU weights (work-conserving priority).
#
# Starts busy loops in user-manager scopes (`systemd-run --user --scope`, the same way FlameWM
# launches apps), pins them to one CPU, and reports each scope's CPU share over a fixed window:
#   alone      background scope only                 -> expect ~100 % (a weight never caps)
#   contended  background vs foreground, 50 : 500   -> expect ~9 % : ~91 %
#   capped     background with CPUQuota=5 %, alone  -> expect ~5 % (the failure mode to avoid)
#
# Stops only the scopes it created (`systemctl --user stop`), so nothing else is signalled.
set -euo pipefail

export LC_ALL=C
SECONDS_PER_CASE=${SECONDS_PER_CASE:-3}

# Default CPU: the one with the most idle time over a 1 s sample of /proc/stat.
idle_cpu() {
    local before after
    before=$(awk '/^cpu[0-9]/ {print substr($1,4), $5+$6, $2+$3+$4+$5+$6+$7+$8}' /proc/stat)
    sleep 1
    after=$(awk '/^cpu[0-9]/ {print substr($1,4), $5+$6, $2+$3+$4+$5+$6+$7+$8}' /proc/stat)
    join <(sort <<<"$before") <(sort <<<"$after") |
        awk '{t=$5-$3; if (t>0) print ($4-$2)/t, $1}' | sort -rn | awk 'NR==1 {print $2}'
}
CPU=${CPU:-$(idle_cpu)}
TAG="cpuw-probe-$$"
UNITS=()

stop_all() {
    for unit in "${UNITS[@]:-}"; do
        systemctl --user stop "$unit" 2>/dev/null || true
    done
}
trap stop_all EXIT
# Route signals through EXIT so an interrupted run still stops its scopes.
trap 'exit 130' INT TERM HUP

# Starts one busy scope: $1 unit name, rest: systemd properties.
start_scope() {
    local unit=$1; shift
    local props=()
    for p in "$@"; do props+=("-p" "$p"); done
    systemd-run --user --scope --quiet --unit="$unit" "${props[@]}" \
        taskset -c "$CPU" sh -c 'while :; do :; done' >/dev/null 2>&1 &
    UNITS+=("$unit")
    # Wait until the scope exists and its loop runs.
    for _ in $(seq 1 100); do
        [ -n "$(scope_cgroup "$unit")" ] && break
        sleep 0.05
    done
}

scope_cgroup() { # unit -> absolute cgroup dir, empty until it exists
    local path
    path=$(systemctl --user show -p ControlGroup --value "$1.scope" 2>/dev/null || true)
    [ -n "$path" ] && [ -d "/sys/fs/cgroup$path" ] && echo "/sys/fs/cgroup$path"
    return 0
}

usage_usec() { awk '/^usage_usec/ {print $2}' "$1/cpu.stat"; }

# Runs one case: $1 label, rest: unit names. Prints each unit's share of one CPU.
run_case() {
    local label=$1; shift
    local -A before=() after=() dir=()
    local u
    for u in "$@"; do dir[$u]=$(scope_cgroup "$u"); before[$u]=$(usage_usec "${dir[$u]}"); done
    sleep "$SECONDS_PER_CASE"
    for u in "$@"; do
        after[$u]=$(usage_usec "${dir[$u]}")
        printf '%-10s %-18s share %6.1f %% of CPU %s\n' "$label" "$u" \
            "$(awk -v u="$(( after[$u] - before[$u] ))" -v t="$SECONDS_PER_CASE" \
                'BEGIN {printf "%.1f", u / (t * 1e6) * 100}')" "$CPU"
    done
    for u in "$@"; do systemctl --user stop "$u.scope" 2>/dev/null || true; done
    UNITS=()
}

BG="$TAG-bg"
FG="$TAG-fg"

start_scope "$BG" CPUWeight=50
run_case alone "$BG"

start_scope "$BG" CPUWeight=50
start_scope "$FG" CPUWeight=500
run_case contended "$BG" "$FG"

start_scope "$BG" CPUQuota=5%
run_case capped "$BG"
