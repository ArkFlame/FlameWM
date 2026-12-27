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

# Prints the debconf answer for shared/default-x-display-manager, or nothing.
flamedm_dm_answer() {
    [ -r /usr/share/debconf/confmodule ] || return 0
    # shellcheck source=/dev/null
    . /usr/share/debconf/confmodule
    if db_get shared/default-x-display-manager; then
        printf '%s\n' "$RET"
    fi
    db_stop || true
}

flamedm_dm_file() {
    echo "${FLAMEDM_ROOT:-}/etc/X11/default-display-manager"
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

    answer=$(flamedm_dm_answer) || answer=""
    case "$answer" in
    "$FLAMEDM_BIN")
        if [ -x "$FLAMEDM_SWITCH" ] && "$FLAMEDM_SWITCH" enable; then
            :
        else
            echo "flamedm: not switched (see the message above). SDDM stays the next-boot manager." >&2
        fi
        ;;
    "$FLAMEDM_SDDM")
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
