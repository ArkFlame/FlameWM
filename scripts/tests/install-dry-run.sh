#!/bin/sh
# Dry-run checks for install.sh: plan lines per distro, unknown distro refused, nothing written.
set -eu

ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
INSTALL=$ROOT/install.sh
WORK=$(mktemp -d "${TMPDIR:-/tmp}/flamewm-install-test.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

for id in arch debian fedora unknownx; do
    printf 'NAME="test"\nID=%s\n' "$id" >"$WORK/os-$id"
done

# plan DISTRO ARGS...: run install.sh --dry-run against a fake os-release, inside WORK.
plan() {
    id=$1
    shift
    FLAMEWM_OS_RELEASE=$WORK/os-$id TMPDIR=$WORK/tmp sh "$INSTALL" --dry-run --prefix "$WORK/prefix" "$@"
}

# expect TEXT OUTPUT: fail unless OUTPUT contains TEXT.
expect() {
    case $2 in
        *"$1"*) ;;
        *) printf '%s\n' "$2" >&2; fail "missing plan line: $1" ;;
    esac
}

before=$(find "$WORK" | sort)

out=$(plan arch --ref main) || fail "arch dry-run exited non-zero"
expect "distribution arch -> pacman" "$out"
expect "pacman -S --needed" "$out"
expect "artifact: source (main)" "$out"
expect "cargo build --release --workspace --locked --features flamewm-wm-wayland/drm" "$out"
expect "+ register x-session-manager and link" "$out"

# Every runtime depends= entry of the Arch PKGBUILD must also be installed by the source route (ARCH_DEPS).
arch_deps=$(sed -n "s/^ARCH_DEPS='\(.*\)'$/\1/p" "$INSTALL")
pkgbuild_deps=$(sed -n '/^depends=(/,/^)/p' "$ROOT/packaging/arch/PKGBUILD" | sed -n "s/^ *'\([^']*\)'.*/\1/p")
[ -n "$arch_deps" ] || fail "could not read ARCH_DEPS from install.sh"
[ -n "$pkgbuild_deps" ] || fail "could not read depends= from packaging/arch/PKGBUILD"
for dep in $pkgbuild_deps; do
    case " $arch_deps " in
        *" $dep "*) ;;
        *) fail "packaging/arch/PKGBUILD depends on $dep but install.sh ARCH_DEPS does not install it" ;;
    esac
done

out=$(plan debian --ref main) || fail "debian dry-run exited non-zero"
expect "distribution debian -> apt" "$out"
expect "apt-get update" "$out"
expect "apt-get install -y" "$out"
expect "artifact: source (main)" "$out"
# The test prefix is not a system prefix, so the closing line must not promise a display manager entry.
expect "Display managers do not list sessions under $WORK/prefix; start FlameWM with flamewm-startx." "$out"
case $out in
    *"appears in your display manager"*) fail "non-system prefix claims a display manager entry" ;;
esac

out=$(plan debian --ref v1.2.3) || fail "debian release dry-run exited non-zero"
expect "artifact: release (v1.2.3)" "$out"
expect "releases/download/v1.2.3/flamewm_1.2.3_amd64.deb" "$out"

out=$(plan fedora --ref main) || fail "fedora dry-run exited non-zero"
expect "distribution fedora -> dnf" "$out"
expect "dnf install -y" "$out"

if out=$(plan unknownx --ref main 2>&1); then
    fail "unknown distribution was accepted"
fi
expect "unsupported distribution" "$out"

if sh "$INSTALL" --bogus >/dev/null 2>&1; then
    fail "unknown argument was accepted"
fi

usage_out=$(sh "$INSTALL" -h) || fail "install.sh -h exited non-zero"
expect "--allow-unverified" "$usage_out"

out=$(plan debian --ref v1.2.3 --allow-unverified) || fail "allow-unverified dry-run exited non-zero"
expect "artifact: release (v1.2.3)" "$out"

# flamewm-startx must answer help before it reaches startx or the wrapper.
startx_out=$(sh "$ROOT/scripts/flamewm-startx" --help) || fail "flamewm-startx --help exited non-zero"
expect "usage: flamewm-startx" "$startx_out"

# Reverse check: a manifest entry that needs a post-install step must have one in install.sh, so a
# source install cannot silently drop the default-apps list or the session alternative again.
MANIFEST_LIST=$ROOT/packaging/install-manifest.txt
if grep -q 'flamewm-mimeapps.list' "$MANIFEST_LIST"; then
    grep -q 'share/applications/mimeapps.list' "$INSTALL" \
        || fail "install-manifest.txt installs flamewm-mimeapps.list but install.sh never links it into share/applications"
fi
if grep -q 'flamewm-session-wrapper' "$MANIFEST_LIST"; then
    grep -q 'x-session-manager' "$INSTALL" \
        || fail "install-manifest.txt installs flamewm-session-wrapper but install.sh never registers x-session-manager"
fi

after=$(find "$WORK" | sort)
[ "$before" = "$after" ] || fail "--dry-run changed the filesystem"
[ ! -e "$WORK/prefix" ] || fail "--dry-run created the prefix"
[ ! -e "$WORK/tmp" ] || fail "--dry-run created the temp dir"

if command -v shellcheck >/dev/null 2>&1; then
    shellcheck "$INSTALL" "$0"
fi

printf 'OK install.sh dry-run checks\n'
