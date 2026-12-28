#!/usr/bin/env bash
# Regression: a prefix install must start flamewm-wayland from <prefix>/bin, not /usr/bin.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/flamewm-wayland-prefix.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

PREFIX="$WORK/prefix"
LIBEXEC="$PREFIX/libexec/flamewm"
BIN="$PREFIX/bin"
HOME_DIR="$WORK/home"
RT="$WORK/runtime"
RECORD="$WORK/stub.record"
mkdir -p "$LIBEXEC" "$BIN" "$HOME_DIR" "$RT"
chmod 700 "$RT"

cp "$ROOT/scripts/flamewm-wayland-session" "$LIBEXEC/flamewm-wayland-session"
cp "$ROOT/scripts/flamewm-session-concurrency.sh" "$LIBEXEC/flamewm-session-concurrency.sh"
cp "$ROOT/scripts/flamewm-session-chain.sh" "$LIBEXEC/flamewm-session-chain.sh"
chmod 0755 "$LIBEXEC/flamewm-wayland-session"

cat >"$BIN/flamewm-wayland" <<'EOF'
#!/bin/sh
record="${STUB_RECORD:?}"
printf 'invoke self=%s autostart=%s args=%s\n' "$0" "${FLAMEWM_WAYLAND_AUTOSTART:-}" "$*" >>"$record"
case " $* " in
    *" --capabilities "*)
        printf 'backend=native\ndrm_compiled=true\n'
        exit 0
        ;;
esac
printf 'run\n' >>"$record"
exit 0
EOF
chmod 0755 "$BIN/flamewm-wayland"
cat >"$BIN/flamewm-session" <<'EOF'
#!/bin/sh
printf 'helper %s\n' "$1" >>"${STUB_RECORD:?}"
case "$1" in
    --prepare-wayland-compat)
        printf '%s\n' "$HOME/.config/flamewm-test" "$HOME/.local/share/flamewm-test"
        ;;
    --finish-kwallet-login) ;;
    *) exit 64 ;;
esac
EOF
chmod 0755 "$BIN/flamewm-session"
: >"$RECORD"

# No FLAMEWM_WAYLAND_BINARY / FLAMEWM_BINDIR: the wrapper must derive both from its own path.
set +e
env -i \
    "HOME=$HOME_DIR" \
    "PATH=/usr/bin:/bin" \
    "XDG_RUNTIME_DIR=$RT" \
    "XDG_CACHE_HOME=$HOME_DIR/.cache" \
    "STUB_RECORD=$RECORD" \
    "FLAMEWM_WAYLAND_BACKEND=nested" \
    "FLAMEWM_WAYLAND_STARTUP_TIMEOUT_MS=300" \
    "FLAMEWM_WAYLAND_SHUTDOWN_TIMEOUT_MS=300" \
    "FLAMEWM_WAYLAND_READY_TIMEOUT_MS=300" \
    bash "$LIBEXEC/flamewm-wayland-session" --backend=nested \
    >"$WORK/wrapper.out" 2>&1
rc=$?
set -e

LOG="$HOME_DIR/.cache/flamewm/wayland-session.log"
if grep -Fq '/usr/bin/flamewm-wayland' "$LOG" "$WORK/wrapper.out" 2>/dev/null; then
    fail "prefix session still resolved /usr/bin/flamewm-wayland (rc=$rc)"
fi
if ! grep -Fq "self=$BIN/flamewm-wayland" "$RECORD"; then
    printf '%s\n' "--- wrapper ---" >&2
    cat "$WORK/wrapper.out" >&2 || true
    printf '%s\n' "--- log ---" >&2
    cat "$LOG" >&2 || true
    fail "prefix compositor was not invoked (rc=$rc)"
fi
if grep -Fq 'binary_missing' "$LOG" 2>/dev/null; then
    fail "prefix session reported binary_missing"
fi
if ! grep -Fq "autostart=$BIN/flamewm-desktop:$BIN/flamewm-shell" "$RECORD"; then
    fail "autostart did not use the prefix bin directory"
fi

if ! grep -Fq 'helper --prepare-wayland-compat' "$RECORD"; then
    fail "Wayland compatibility helper was not invoked"
fi
if ! grep -Fq 'Wayland application compatibility prepared' "$LOG"; then
    fail "Wayland compatibility directories were not accepted"
fi
printf 'OK wayland prefix bindir\n'
