# FlameDM maintainer-script fragment (POSIX sh). scripts/package inserts this file at the
# FlameDM marker line of DEBIAN/postinst, DEBIAN/prerm and DEBIAN/postrm, so it is defined
# before any call. Sourcing defines functions and variables only. Every failure is reported and
# ignored: no install, upgrade or removal fails here.
#
# Rules:
#  - greetd is the distro package (Depends: greetd). Its account (_greetd), unit and config are used
#    as shipped; the switch replaces only /etc/greetd/config.toml, and keeps the distro copy.
#  - Non-interactive install (DEBIAN_FRONTEND=noninteractive): the display manager is never changed.
#  - The switch happens only when the debconf answer is /usr/sbin/greetd.
#  - The switch itself is /usr/bin/flamedm-switch, which also refuses without the self-test marker.

FLAMEDM_SWITCH="${FLAMEDM_SWITCH:-/usr/bin/flamedm-switch}"
FLAMEDM_BIN=/usr/sbin/greetd
FLAMEDM_SDDM=/usr/bin/sddm
FLAMEDM_GREETD_UNIT=/usr/lib/systemd/system/greetd.service
FLAMEDM_SDDM_UNIT=/usr/lib/systemd/system/sddm.service
FLAMEDM_GREETD_CONF=/etc/greetd/config.toml
FLAMEDM_DISTRO_CONF=/var/lib/flamedm/greetd-config.toml.distro
FLAMEDM_EXPORT_DIR=/var/lib/flamedm/export
FLAMEDM_EXPORT_HELPER=/usr/libexec/flamedm/flamegreet-export

# FlameDM is greetd, and greetd (a dependency) owns shared/default-x-display-manager: its answer is
# the package name, `greetd` or `sddm`. Debconf is loaded here, at top level, because it re-runs the
# script with "$@" under its frontend; inside a function the arguments would be lost.
if [ "${1:-}" = configure ] && [ "${DEBIAN_FRONTEND:-}" != noninteractive ] \
    && [ -z "${FLAMEDM_ROOT:-}" ] && [ -r /usr/share/debconf/confmodule ]; then
    # shellcheck source=/dev/null
    . /usr/share/debconf/confmodule
    FLAMEDM_DEBCONF=1
fi

flamedm_dm_file() {
    echo "${FLAMEDM_ROOT:-}/etc/X11/default-display-manager"
}

# Asks which display manager to use, once: the first interactive install that offers FlameDM. Later
# upgrades keep the choice (change it with flamedm-switch). Prints nothing; sets FLAMEDM_ANSWER.
flamedm_ask() {
    FLAMEDM_ANSWER=""
    [ "${FLAMEDM_DEBCONF:-}" = 1 ] || return 0
    asked=/var/lib/flamedm/dm-asked
    [ ! -e "$asked" ] || return 0
    db_metaget shared/default-x-display-manager owners || return 0
    db_subst shared/default-x-display-manager choices "$RET" || return 0
    current=$(cat "$(flamedm_dm_file)" 2>/dev/null || true)
    [ -z "$current" ] || db_set shared/default-x-display-manager "${current##*/}" || :
    db_fset shared/default-x-display-manager seen false || :
    db_input high shared/default-x-display-manager || :
    db_go || return 0
    db_get shared/default-x-display-manager || return 0
    FLAMEDM_ANSWER=$RET
    mkdir -p "${asked%/*}" && : >"$asked" || :
}

# The switch refuses without this marker: written only when the greeter and its compositor exist and
# every library they need resolves.
flamedm_selftest() {
    # Drop the marker from an earlier run first, so a failed check never leaves a stale "ok".
    rm -f /var/lib/flamedm/selftest.ok
    for bin in /usr/bin/FlameGreet /usr/bin/flamewm-wayland; do
        [ -x "$bin" ] || return 1
        ! ldd "$bin" 2>/dev/null | grep -q 'not found' || return 1
    done
    mkdir -p /var/lib/flamedm && : >/var/lib/flamedm/selftest.ok
}

flamedm_postinst() {
    [ "${1:-}" = configure ] || return 0

    # State directories: idempotent, starts nothing. _greetd is created by the distro greetd package.
    root="${FLAMEDM_ROOT:-}"
    if command -v systemd-tmpfiles >/dev/null 2>&1 && [ -r "$root/usr/lib/tmpfiles.d/flamedm.conf" ]; then
        systemd-tmpfiles --create "$root/usr/lib/tmpfiles.d/flamedm.conf" >/dev/null 2>&1 || :
    fi

    if [ "${DEBIAN_FRONTEND:-}" = noninteractive ]; then
        echo "flamedm: non-interactive install; the display manager was not changed." >&2
        return 0
    fi

    flamedm_ask
    case "$FLAMEDM_ANSWER" in
    greetd)
        if flamedm_selftest && "$FLAMEDM_SWITCH" enable; then
            :
        else
            echo "flamedm: not switched (see the message above). SDDM stays the next-boot manager." >&2
        fi
        ;;
    sddm)
        # Answer changed back to SDDM: undo a FlameDM switch made earlier.
        if [ "$(cat "$(flamedm_dm_file)" 2>/dev/null || true)" = "$FLAMEDM_BIN" ] && [ -x "$FLAMEDM_SWITCH" ]; then
            "$FLAMEDM_SWITCH" revert || echo "flamedm: could not revert to SDDM; see the message above." >&2
        fi
        ;;
    *)
        :
        ;;
    esac
    return 0
}

# On removal or purge only (upgrades reinstall). The export is a copy of user data for the login
# screen, so it goes first, through the package's own helper; purge also removes the directory.
flamedm_prerm() {
    case "${1:-}" in
    remove | purge) ;;
    *) return 0 ;;
    esac
    root="${FLAMEDM_ROOT:-}"
    if [ -x "$root$FLAMEDM_EXPORT_HELPER" ]; then
        "$root$FLAMEDM_EXPORT_HELPER" clear >/dev/null 2>&1 || :
    fi
    return 0
}

# On removal of the package only (upgrades reinstall, purge is a removal too).
# The package's own tools are already gone, so this does the minimum by hand: put back the distro
# greetd config the switch replaced, drop the alias to the greetd unit, and if SDDM is installed make
# it the next-boot manager. greetd itself is a distro package and stays installed.
flamedm_postrm() {
    case "${1:-}" in
    remove | purge) ;;
    *) return 0 ;;
    esac
    root="${FLAMEDM_ROOT:-}"
    if [ "${1:-}" = purge ]; then
        rm -rf "$root$FLAMEDM_EXPORT_DIR" 2>/dev/null || :
    fi
    if [ -e "$root$FLAMEDM_DISTRO_CONF" ]; then
        cp -p "$root$FLAMEDM_DISTRO_CONF" "$root$FLAMEDM_GREETD_CONF.tmp" 2>/dev/null \
            && mv -f "$root$FLAMEDM_GREETD_CONF.tmp" "$root$FLAMEDM_GREETD_CONF" \
            && rm -f "$root$FLAMEDM_DISTRO_CONF" || :
    fi

    dm_file=$(flamedm_dm_file)
    [ "$(cat "$dm_file" 2>/dev/null || true)" = "$FLAMEDM_BIN" ] || return 0

    # Hand the default back to SDDM only when SDDM is installed. Otherwise greetd (distro, still
    # installed) stays the next-boot manager: dropping its alias with nothing to replace it would
    # leave the machine with no login screen.
    [ -x "$root$FLAMEDM_SDDM" ] && [ -f "$root$FLAMEDM_SDDM_UNIT" ] || return 0

    alias_link="$root/etc/systemd/system/display-manager.service"
    if [ -L "$alias_link" ] && [ "$(readlink "$alias_link")" = "$root$FLAMEDM_GREETD_UNIT" ]; then
        rm -f "$alias_link"
    fi
    if command -v systemctl >/dev/null 2>&1 && systemctl enable sddm.service >/dev/null 2>&1; then
        printf '%s\n' "$FLAMEDM_SDDM" > "$dm_file" || :
    else
        echo "flamedm: could not enable SDDM; greetd stays the next-boot manager." >&2
        command -v systemctl >/dev/null 2>&1 && systemctl enable greetd.service >/dev/null 2>&1 || :
    fi
    return 0
}
