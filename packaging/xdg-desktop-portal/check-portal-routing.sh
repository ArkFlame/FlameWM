#!/usr/bin/env bash
# Routing contracts for the FlameWM portal backend and the X11 session identity.
# The backend implements Screenshot only: advertising ScreenCast makes xdg-desktop-portal select
# this backend, get a refusal, and never fall back to another installed implementation.
# Usage: bash packaging/xdg-desktop-portal/check-portal-routing.sh
# Tail: SUMMARY checks=<n> passed=<n> failed=<n>
set -uo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)"
PORTAL="$ROOT/packaging/xdg-desktop-portal/flamewm.portal"
CONF="$ROOT/packaging/xdg-desktop-portal/flamewm-portals.conf"
WRAPPER="$ROOT/scripts/flamewm-session-wrapper"

checks=0; passed=0; failed=0
check() { # name command [args...]
    local name="$1"; shift
    "$@"; local rc=$?
    checks=$((checks + 1))
    if [[ $rc == 0 ]]; then passed=$((passed + 1)); printf 'ok   %s\n' "$name"
    else failed=$((failed + 1)); printf 'FAIL %s\n' "$name"; fi
}
eq() { [[ "$1" == "$2" ]]; }
not_contains() { [[ "$2" != *"$1"* ]]; }

interfaces="$(sed -n 's/^Interfaces=//p' "$PORTAL")"
check 'portal advertises Screenshot, Settings and Inhibit only' eq "$interfaces" \
    'org.freedesktop.impl.portal.Screenshot;org.freedesktop.impl.portal.Settings;org.freedesktop.impl.portal.Inhibit;'
check 'portal does not advertise ScreenCast' not_contains ScreenCast "$interfaces"
check 'portals.conf keeps the working Screenshot chain' \
    grep -qxF 'org.freedesktop.impl.portal.Screenshot=flamewm;gtk;' "$CONF"
check 'portals.conf routes Settings to flamewm first' \
    grep -qxF 'org.freedesktop.impl.portal.Settings=flamewm;gtk;kde;' "$CONF"
check 'portals.conf routes Inhibit to flamewm first' \
    grep -qxF 'org.freedesktop.impl.portal.Inhibit=flamewm;gtk;kde;' "$CONF"
check 'portals.conf routes the OpenURI app chooser to KDE with GTK fallback' \
    grep -qxF 'org.freedesktop.impl.portal.AppChooser=kde;gtk;' "$CONF"
check 'portals.conf does not route a nonexistent OpenURI backend interface' \
    not_contains 'org.freedesktop.impl.portal.OpenURI=' "$(<"$CONF")"
check 'portals.conf routes ScreenCast to wlr first, never to flamewm' grep -qxF \
    'org.freedesktop.impl.portal.ScreenCast=wlr;gtk;kde;' "$CONF"
check 'portals.conf does not select flamewm for ScreenCast' \
    not_contains 'org.freedesktop.impl.portal.ScreenCast=flamewm' "$(<"$CONF")"
check 'portals.conf keeps the generic backend fallback' grep -qxF 'default=gtk;kde;' "$CONF"
# KDE sessions keep their own config: flamewm.portal is selected only through FlameWM's UseIn, and no
# portals.conf for KDE or Plasma is shipped, so Plasma's routing never reads this package's files.
check 'flamewm.portal is selected only for FlameWM sessions' grep -qxF 'UseIn=FlameWM;flamewm;' "$PORTAL"
check 'package ships no KDE or Plasma portals.conf' bash -c \
    'test ! -e "$1" && test ! -e "$2"' _ \
    "$ROOT/packaging/xdg-desktop-portal/kde-portals.conf" \
    "$ROOT/packaging/xdg-desktop-portal/plasma-portals.conf"

# Packaging paths: frontends discover the backend under portals/ and read portals.conf from the
# xdg-desktop-portal/ directory. Both the staged package and the install manifest must agree.
MANIFEST="$ROOT/packaging/install-manifest.txt"
PACKAGE="$ROOT/scripts/package"
check 'install manifest ships flamewm.portal to portals/' grep -qE \
    '^packaging/xdg-desktop-portal/flamewm\.portal[[:space:]]+usr/share/xdg-desktop-portal/portals/flamewm\.portal$' "$MANIFEST"
check 'install manifest ships flamewm-portals.conf to xdg-desktop-portal/' grep -qE \
    '^packaging/xdg-desktop-portal/flamewm-portals\.conf[[:space:]]+usr/share/xdg-desktop-portal/flamewm-portals\.conf$' "$MANIFEST"
check 'package stages flamewm.portal to portals/' grep -qF \
    '"$STAGE/usr/share/xdg-desktop-portal/portals/flamewm.portal"' "$PACKAGE"
check 'package stages flamewm-portals.conf to xdg-desktop-portal/' grep -qF \
    '"$STAGE/usr/share/xdg-desktop-portal/flamewm-portals.conf"' "$PACKAGE"

# Fail-closed consent: the Screenshot backend must refuse non-interactive captures until a consent
# source exists, so no full-output PNG is written without the user's consent.
PORTAL_RS="$ROOT/crates/flamewm-screenshot/src/portal.rs"
check 'screenshot portal refuses non-interactive capture without consent' \
    grep -qxF 'const CONSENT_SOURCE_AVAILABLE: bool = false;' "$PORTAL_RS"

# Settings portal: calls reach portal_settings, and the serve loop ticks the live colour-scheme watch.
SETTINGS_RS="$ROOT/crates/flamewm-screenshot/src/portal_settings.rs"
check 'portal dispatches Settings calls to portal_settings' grep -qF 'portal_settings::answer(message)' "$PORTAL_RS"
check 'portal serve loop ticks the colour-scheme watch' grep -qF 'scheme_watch.tick(&pump' "$PORTAL_RS"
check 'Settings portal emits SettingChanged for live switching' grep -qF '"SettingChanged"' "$SETTINGS_RS"

# Behavioral X11 identity check: the wrapper must overwrite a foreign desktop name, not merely
# fill an empty one, so portal config selection matches this session. No session is started:
# --check execs a stub that prints the effective value.
base="$(mktemp -d "${TMPDIR:-/tmp}/flamewm-portal-routing.XXXXXX")" || exit 1
trap 'rm -rf "$base"' EXIT
stub="$base/session"
cat >"$stub" <<'EOF'
#!/usr/bin/env bash
printf 'XDG_CURRENT_DESKTOP=%s\n' "${XDG_CURRENT_DESKTOP:-<unset>}"
EOF
chmod 700 "$stub"
run_wrapper() { XDG_CURRENT_DESKTOP="$1" FLAMEWM_SESSION_BINARY="$stub" \
    bash "$WRAPPER" --check 2>/dev/null; }
run_wrapper_unset() { env -u XDG_CURRENT_DESKTOP FLAMEWM_SESSION_BINARY="$stub" \
    bash "$WRAPPER" --check 2>/dev/null; }

check 'X11 wrapper replaces an inherited KDE desktop name' \
    eq "$(run_wrapper KDE)" 'XDG_CURRENT_DESKTOP=FlameWM'
check 'X11 wrapper replaces an inherited GNOME desktop name' \
    eq "$(run_wrapper GNOME)" 'XDG_CURRENT_DESKTOP=FlameWM'
check 'X11 wrapper sets the desktop name when unset' \
    eq "$(run_wrapper_unset)" 'XDG_CURRENT_DESKTOP=FlameWM'

printf 'SUMMARY checks=%d passed=%d failed=%d\n' "$checks" "$passed" "$failed"
(( failed == 0 ))
