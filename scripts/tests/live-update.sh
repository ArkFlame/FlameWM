#!/usr/bin/env bash
# Exercise the update workflow without installing packages or touching a session.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp/bin" "$tmp/pkg/DEBIAN" "$tmp/source/scripts" "$tmp/cache"
cp "$root/scripts/flamewm-update" "$tmp/bin/flamewm-update"
export PATH="$tmp/bin:$PATH" XDG_CACHE_HOME="$tmp/cache" TEST_LOG="$tmp/calls"
export TEST_PACKAGE="$tmp/flamewm.deb" TEST_VERSION="$tmp/version"
printf '0.2.60~dev' > "$TEST_VERSION"
arch="$(dpkg --print-architecture)"
cat > "$tmp/pkg/DEBIAN/control" <<EOF
Package: flamewm
Version: 0.2.60~dev
Architecture: $arch
Maintainer: Test <test@example.invalid>
Description: isolated update test
EOF
dpkg-deb --build "$tmp/pkg" "$TEST_PACKAGE" >/dev/null
cat > "$tmp/bin/flamewm-session" <<'EOF'
#!/usr/bin/env bash
printf 'session %s\n' "$*" >> "$TEST_LOG"
[[ "${TEST_NO_SESSION:-0}" == 0 && ( "$1" != --reload-components || "${TEST_RELOAD_FAIL:-0}" == 0 ) ]]
EOF
cat > "$tmp/bin/sudo" <<'EOF'
#!/usr/bin/env bash
[[ "$1" == -- ]] && shift
exec "$@"
EOF
cat > "$tmp/bin/apt-get" <<'EOF'
#!/usr/bin/env bash
printf 'apt %s\n' "$*" >> "$TEST_LOG"
[[ "$*" != *--only-upgrade* || -z "${TEST_UPGRADE_TO:-}" ]] || printf '%s' "$TEST_UPGRADE_TO" > "$TEST_VERSION"
[[ "${TEST_INSTALL_FAIL:-0}" == 0 ]]
EOF
cat > "$tmp/bin/dpkg-query" <<'EOF'
#!/usr/bin/env bash
case "$2" in
    *Status*) printf 'install ok installed' ;;
    *Version*) cat "$TEST_VERSION" ;;
    *) exit 1 ;;
esac
EOF
cat > "$tmp/source/scripts/dev-deb" <<'EOF'
#!/usr/bin/env bash
[[ "${TEST_BUILD_FAIL:-0}" == 0 ]] || exit 1
mkdir -p "$FLAMEWM_DEV_OUTPUT_ROOT/dev-dist"
cp "$TEST_PACKAGE" "$FLAMEWM_DEV_OUTPUT_ROOT/dev-dist/flamewm_0.2.60~dev_$(dpkg --print-architecture).deb"
EOF
cat > "$tmp/source/scripts/version" <<'EOF'
#!/usr/bin/env bash
printf '0.2.60\n'
EOF
touch "$tmp/source/Cargo.toml"
chmod +x "$tmp/bin/"* "$tmp/source/scripts/"*
run() { : > "$TEST_LOG"; "$tmp/bin/flamewm-update" "$@" > "$tmp/out" 2>&1; }
contains() { grep -Fq -- "$1" "$TEST_LOG" || { cat "$tmp/out" "$TEST_LOG" >&2; exit 1; }; }
absent() { if grep -Fq -- "$1" "$TEST_LOG"; then cat "$TEST_LOG" >&2; exit 1; fi; }
run --package "$TEST_PACKAGE"
contains 'apt install --reinstall'
contains 'session --reload-components'
if TEST_NO_SESSION=1 run --package "$TEST_PACKAGE"; then exit 1; fi
absent 'apt '
if TEST_INSTALL_FAIL=1 run --package "$TEST_PACKAGE"; then exit 1; fi
absent 'session --reload-components'
if TEST_RELOAD_FAIL=1 run --package "$TEST_PACKAGE"; then exit 1; fi
contains 'session --reload-components'
run --source "$tmp/source"
contains 'apt install --reinstall'
contains 'session --reload-components'
if TEST_BUILD_FAIL=1 run --source "$tmp/source"; then exit 1; fi
absent 'apt '
run --install-only --package "$TEST_PACKAGE"
absent 'session '
run --reload-only
contains 'session --reload-components'
absent 'apt '
run
contains 'apt update'
contains 'apt install --only-upgrade flamewm'
absent 'session --reload-components'
if run --reload-only --source "$tmp/source"; then exit 1; fi
mkdir -p "$tmp/cache/flamewm/update"
exec 8>"$tmp/cache/flamewm/update/lock"
flock 8
if run --reload-only; then exit 1; fi
grep -Fq 'another update is already running' "$tmp/out" || { cat "$tmp/out" >&2; exit 1; }
absent 'session '
exec 8>&-
export TEST_UPGRADE_TO='0.2.60~dev'
run
contains 'apt install --only-upgrade flamewm'
contains 'session --reload-components'
unset TEST_UPGRADE_TO
printf 'PASS live update workflow\n'
