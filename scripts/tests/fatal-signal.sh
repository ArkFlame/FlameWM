#!/usr/bin/env bash
# Regression: a native abort in the compositor must leave a backtrace in the session log and keep exit 134.
# Usage: bash scripts/tests/fatal-signal.sh [path-to-flamewm-wayland]   (default: cargo target debug/release)
set -uo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
BIN="${1:-}"
if [[ -z "$BIN" ]]; then
    BIN=$(ls -t "${CARGO_TARGET_DIR:-/nonexistent}"/{release,debug}/flamewm-wayland "$HOME"/.cache/cargo-target/{release,debug}/flamewm-wayland "$ROOT"/.target/{release,debug}/flamewm-wayland 2>/dev/null | head -1)
fi
[[ -x "$BIN" ]] || { echo "SKIP no flamewm-wayland binary (build it first)"; exit 0; }
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
env -i PATH="$PATH" HOME="$T" XDG_STATE_HOME="$T/state" FLAMEWM_DEBUG_ABORT_AT_START=1 "$BIN" >/dev/null 2>&1; rc=$?
f=0
[[ $rc == 134 ]] && echo "ok   exit status stays 134" || { echo "FAIL exit=$rc"; f=1; }
grep -q 'FATAL SIGABRT backtrace' "$T/state/flamewm/session.log" 2>/dev/null && echo "ok   backtrace in session log" || { echo "FAIL no backtrace in session log"; f=1; }
exit $f
