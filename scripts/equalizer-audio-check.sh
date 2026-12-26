#!/usr/bin/env bash
# Isolated end-to-end check of the desktop equalizer routing in flamewm-audio-helper.
#
# Runs a private PipeWire, WirePlumber and PipeWire-Pulse inside bwrap (private XDG_RUNTIME_DIR and
# HOME, --dev /dev, no sound cards: /dev/snd is hidden) with one null sink, then drives the real
# helper binary over its stdin protocol and checks the server state with pw-metadata and pw-cli.
# The host audio session is never touched: no DISPLAY, no host runtime dir, no D-Bus.
#
# Usage: scripts/equalizer-audio-check.sh [helper-binary]
set -euo pipefail

if [[ ${1:-} == --inner ]]; then
    W=$2
    HELPER=$3
    export XDG_RUNTIME_DIR="$W/run" HOME="$W/home" XDG_CONFIG_HOME="$W/config"
    export PULSE_SERVER="unix:$XDG_RUNTIME_DIR/pulse/native"
    unset DBUS_SESSION_BUS_ADDRESS
    mkdir -p "$XDG_RUNTIME_DIR" "$HOME" "$XDG_CONFIG_HOME/flamewm"
    chmod 700 "$XDG_RUNTIME_DIR"
    cd "$W"
    # No PID namespace: the private daemons must not outlive the check.
    trap 'kill $(jobs -p) 2>/dev/null || true' EXIT

    fail() { echo "FAIL: $*" >&2; exit 1; }
    wait_until() { # wait_until <seconds> <command...>
        local limit=$1 i
        shift
        for ((i = 0; i < limit * 10; i++)); do
            "$@" && return 0
            sleep 0.1
        done
        return 1
    }
    # grep without -q reads to the end: an early exit would SIGPIPE pw-cli under pipefail.
    has_node() { pw-cli ls Node 2>/dev/null | grep "node.name = \"$1\"" >/dev/null; }
    no_node() { ! has_node "$1"; }
    default_sink() {
        pw-metadata -n default 0 default.audio.sink 2>/dev/null |
            sed -n 's/.*"name":"\([^"]*\)".*/\1/p' | tail -n 1
    }
    default_is() { [[ "$(default_sink)" == "$1" ]]; }
    snapshot_count() { grep -c '^snapshot ' "$W/snapshots" || true; }
    more_snapshots() { (($(snapshot_count) > $1)); }
    write_settings() { # write_settings <enabled 0|1> <bands...>
        local enabled=$1
        shift
        printf 'flamewm-equalizer 1\nenabled %s\npreamp 0\nbands %s\nselected\n' \
            "$enabled" "$*" >"$XDG_CONFIG_HOME/flamewm/equalizer.conf"
    }

    pipewire >"$W/pipewire.log" 2>&1 &
    wait_until 10 pw-cli info 0 >/dev/null 2>&1 || fail "pipewire did not start (see $W/pipewire.log)"
    wireplumber >"$W/wireplumber.log" 2>&1 &
    pipewire-pulse >"$W/pipewire-pulse.log" 2>&1 &
    wait_until 15 test -S "$XDG_RUNTIME_DIR/pulse/native" || fail "pipewire-pulse socket missing"
    pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=flamewm_test_null media.class=Audio/Sink object.linger=true audio.position=[ FL FR ] }' >/dev/null
    wait_until 15 has_node flamewm_test_null || fail "null sink missing"
    wait_until 15 default_is flamewm_test_null || fail "default is not the null sink: '$(default_sink)'"
    echo "ok: private server up, default is the null sink"

    # The helper, fed through a fifo; snapshots go to a log that the checks read.
    mkfifo "$W/requests"
    "$HELPER" <"$W/requests" >"$W/snapshots" 2>"$W/helper.err" &
    exec 3>"$W/requests"
    latest() { awk '/^snapshot /{block=""} {block=block $0 "\n"} END{printf "%s", block}' "$W/snapshots"; }
    get_snapshot() {
        local before
        before=$(snapshot_count)
        echo get >&3
        wait_until 5 more_snapshots "$before" || fail "no snapshot after get"
        latest
    }

    base=$(get_snapshot)
    grep -q 'flamewm_equalizer' <<<"$base" && fail "filter sink visible while off"
    echo "ok: off -> no filter sink in the snapshot"

    write_settings 1 6 3 0 0 0 0 0 0 -2 -4
    wait_until 20 has_node flamewm_equalizer || fail "filter chain did not load (see $W/helper.err)"
    wait_until 10 default_is flamewm_equalizer || fail "default is not the filter: '$(default_sink)'"
    on=$(get_snapshot)
    grep -q 'flamewm_equalizer' <<<"$on" && fail "filter sink leaked into the snapshot: $(grep flamewm_equalizer <<<"$on")"
    grep -q '^snapshot .* flamewm_test_null$' <<<"$on" || fail "snapshot does not report the real output"
    echo "ok: on -> filter loaded, default is the filter, snapshot reports flamewm_test_null"

    write_settings 1 0 0 0 0 0 0 0 0 0 0
    wait_until 15 no_node flamewm_equalizer || fail "flat curve still loaded the filter"
    wait_until 10 default_is flamewm_test_null || fail "flat curve did not restore the default: '$(default_sink)'"
    echo "ok: flat -> nothing loaded, default restored"

    write_settings 0 6 3 0 0 0 0 0 0 -2 -4
    wait_until 15 no_node flamewm_equalizer || fail "disabled filter still loaded"
    wait_until 10 default_is flamewm_test_null || fail "disable did not restore the default"
    echo "ok: disabled -> nothing loaded, default restored"

    write_settings 1 6 3 0 0 0 0 0 0 -2 -4
    wait_until 20 has_node flamewm_equalizer || fail "filter did not reload"
    exec 3>&-
    wait_until 10 no_node flamewm_equalizer || fail "filter survived the helper exit"
    wait_until 10 default_is flamewm_test_null || fail "helper exit left the default on '$(default_sink)'"
    echo "ok: helper exit -> filter removed, default on the real output"
    echo "PASS equalizer routing"
    exit 0
fi

HELPER=${1:-$HOME/.cache/kab-eq-target/debug/flamewm-audio-helper}
HELPER=$(readlink -f "$HELPER")
SELF=$(readlink -f "$0")
WORK=$(mktemp -d "${TMPDIR:-$HOME/.cache}/flamewm-eq-check.XXXXXX")
trap '[[ -n ${FLAMEWM_EQ_KEEP:-} ]] || rm -rf "$WORK"' EXIT
mkdir -p "$WORK/run" "$WORK/home" "$WORK/config"
chmod 700 "$WORK/run"

bwrap \
    --ro-bind / / \
    --dev /dev \
    --tmpfs /dev/snd \
    --proc /proc \
    --tmpfs /run/user \
    --bind "$WORK" "$WORK" \
    --unsetenv DBUS_SESSION_BUS_ADDRESS \
    --unsetenv DISPLAY \
    --unsetenv WAYLAND_DISPLAY \
    bash "$SELF" --inner "$WORK" "$HELPER"
