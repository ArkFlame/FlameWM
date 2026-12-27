#!/bin/sh
# FlameWM installer.
#   curl -fsSL https://raw.githubusercontent.com/ArkFlame/FlameWM/main/install.sh | sh
#   sh install.sh [--prefix DIR] [--ref TAG|BRANCH] [--dry-run] [--uninstall] [--yes] [-h]
#
# Debian/Ubuntu/Mint/Pop with a published release: installs the release .deb (checked against
# SHA256SUMS when published). Everything else: clones --ref, builds with the same cargo flags and capability
# gate as scripts/build-deb, and installs the files listed in packaging/install-manifest.txt.
# Both routes build a staging tree laid out like the .deb (usr/..., etc/...), then copy it to PREFIX.
# Plain POSIX sh. Prompts read /dev/tty; without a terminal the install runs as --yes.
set -eu

REPO=https://github.com/ArkFlame/FlameWM
API=https://api.github.com/repos/ArkFlame/FlameWM
OS_RELEASE=${FLAMEWM_OS_RELEASE:-/etc/os-release}
# Runtime packages the .deb declares (packaging/debian/control.in Depends) are listed here too, so a source install
# gets the same doctor-required tools (fontconfig, hicolor icon theme, MIME database, xdg-utils, xclip).
ARCH_DEPS='base-devel git rustup pkgconf python libx11 libxi libxft libxrender libxext libxcursor libxcomposite fontconfig dbus libpulse pam libinput seatd libdrm mesa libglvnd systemd-libs libxkbcommon wayland xorg-xwayland hicolor-icon-theme shared-mime-info xdg-utils xclip bash glibc libgcc pambase xkeyboard-config'
APT_DEPS='build-essential pkg-config python3 git curl ca-certificates libseat-dev libsystemd-dev libx11-dev libxi-dev libxft-dev libxrender-dev libxext-dev libxcursor-dev libxcomposite-dev libfontconfig-dev libdbus-1-dev libpam0g-dev libpulse-dev libinput-dev libdrm-dev libgbm-dev libudev-dev libegl-dev libgles-dev libxkbcommon-dev libwayland-dev xwayland fontconfig hicolor-icon-theme shared-mime-info xdg-utils xclip'
DNF_DEPS='gcc gcc-c++ make pkgconf-pkg-config python3 git curl ca-certificates libseat-devel libX11-devel libXi-devel libXft-devel libXrender-devel libXext-devel libXcursor-devel libXcomposite-devel fontconfig-devel dbus-devel pam-devel pulseaudio-libs-devel libinput-devel libdrm-devel mesa-libgbm-devel systemd-devel mesa-libEGL-devel mesa-libGLES-devel libxkbcommon-devel wayland-devel xorg-x11-server-Xwayland fontconfig hicolor-icon-theme shared-mime-info xdg-utils xclip'

PREFIX=
REF=
DRY_RUN=0
UNINSTALL=0
YES=0
ALLOW_UNVERIFIED=0
NEED_SUDO=0
PM=
TMP=
MANIFEST=
SYSTEM_MANIFEST=
DIRS_MANIFEST=
ALT_MANIFEST=
INSTALLING=0
TAB=$(printf '\t')

say() { printf 'flamewm-install: %s\n' "$*"; }
die() { printf 'flamewm-install: error: %s\n' "$*" >&2; exit 1; }

usage() {
    cat <<'EOF'
usage: install.sh [--prefix DIR] [--ref TAG|BRANCH] [--dry-run] [--uninstall] [--yes] [--allow-unverified] [-h]

  --prefix DIR        install root (default /usr/local as root, otherwise ~/.local)
  --ref REF           release tag or branch (default: latest release tag; fails if it cannot be read)
  --dry-run           print every action and change nothing
  --uninstall         remove what this installer recorded under --prefix: files, the /etc config it created,
                      links, empty directories it created, and the caches it refreshed (never user data)
  --yes               do not prompt (implied when there is no terminal)
  --allow-unverified  install a release .deb even when SHA256SUMS is missing or has no entry for it
                      (default: refuse). A checksum that is present and mismatched always refuses.
  -h                  show this help

Source builds (no release .deb) must run as your user, not root: sudo is used only for install steps.
EOF
}

# Every action goes through run: printed as "+ cmd", executed unless --dry-run.
run() {
    printf '+ %s\n' "$*"
    if [ "$DRY_RUN" = 0 ]; then "$@"; fi
}

# Files under PREFIX use sudo only when the nearest existing parent is not writable.
priv() {
    if [ "$NEED_SUDO" = 1 ]; then run sudo "$@"; else run "$@"; fi
}

# Package installs use sudo unless already root. The sudo prompt is printed by run first.
pkg() {
    if [ "$(id -u)" = 0 ]; then run "$@"; else say "sudo is needed to install packages"; run sudo "$@"; fi
}

need() {
    [ "$DRY_RUN" = 1 ] && return 0
    command -v "$1" >/dev/null 2>&1 || die "$1 not found ($2)"
}

detect_distro() {
    [ -r "$OS_RELEASE" ] || die "cannot read $OS_RELEASE"
    id=$(sed -n 's/^ID=//p' "$OS_RELEASE" | tr -d "\"'" | head -n 1)
    like=$(sed -n 's/^ID_LIKE=//p' "$OS_RELEASE" | tr -d "\"'" | head -n 1)
    case $id in
        arch|manjaro|endeavouros) PM=pacman ;;
        debian|ubuntu|linuxmint|pop|antix) PM=apt ;;
        fedora) PM=dnf ;;
        *)
            # Derivatives name their parent in ID_LIKE; the first known family wins.
            PM=
            for parent in $like; do
                case $parent in
                    arch) PM=pacman ;;
                    debian|ubuntu) PM=apt ;;
                    fedora) PM=dnf ;;
                esac
                [ -n "$PM" ] && break
            done
            if [ -z "$PM" ]; then
                printf 'flamewm-install: unsupported distribution "%s". Build and install by hand:\n' "$id" >&2
                printf '  https://github.com/ArkFlame/FlameWM#build-from-source\n' >&2
                exit 1
            fi ;;
    esac
    say "distribution $id -> $PM"
}

# The release .deb is used only for apt systems with a tag and a published .deb for this host.
use_release() {
    [ "$PM" = apt ] || return 1
    case $REF in v[0-9]*) ;; *) return 1 ;; esac
    [ "$DRY_RUN" = 1 ] && return 0
    [ "$(uname -m)" = x86_64 ] || return 1
    curl -fsSIL "$REPO/releases/download/$REF/$DEB" >/dev/null 2>&1
}

# apt_install PACKAGES...: refresh the package index first, since a fresh container or VM can have empty or stale lists.
apt_install() {
    # A repository without a Release file makes update exit non-zero; the lists already present can still install.
    pkg apt-get update || say "apt-get update failed; installing from the package lists already present"
    pkg apt-get install -y "$@"
}

install_build_deps() {
    say "installing build dependencies with $PM"
    # shellcheck disable=SC2086
    case $PM in
        pacman) pkg pacman -S --needed --noconfirm $ARCH_DEPS ;;
        apt) apt_install $APT_DEPS ;;
        dnf) pkg dnf install -y $DNF_DEPS ;;
    esac
}

fetch_release() {
    base=$REPO/releases/download/$REF
    say "release artifact $DEB from $REF"
    run curl -fsSL -o "$TMP/$DEB" "$base/$DEB"
    if [ "$DRY_RUN" = 1 ]; then
        say "would verify $DEB against SHA256SUMS (refused when missing unless --allow-unverified)"
    elif curl -fsSL -o "$TMP/SHA256SUMS" "$base/SHA256SUMS" 2>/dev/null && grep -qF "  $DEB" "$TMP/SHA256SUMS"; then
        (cd "$TMP" && grep -F "  $DEB" SHA256SUMS | sha256sum -c -) || die "checksum verification failed for $DEB"
        say "checksum verified"
    elif [ "$ALLOW_UNVERIFIED" = 1 ]; then
        say "warning: $DEB is not checksum-verified (no SHA256SUMS entry for $REF; --allow-unverified)"
    else
        die "no SHA256SUMS entry for $DEB in $REF; refusing to install an unverified package (pass --allow-unverified to override)"
    fi
}

# Package names from a Depends field on stdin, one per line: the first alternative of each "a | b" group,
# without versions, arch qualifiers or :any. apt-get install cannot take "|" as a package name.
deb_depends_packages() {
    awk '{
        n = split($0, groups, ",")
        for (i = 1; i <= n; i++) {
            split(groups[i], alts, "|")
            p = alts[1]
            gsub(/\([^)]*\)/, "", p)
            gsub(/\[[^]]*\]/, "", p)
            gsub(/:any/, "", p)
            gsub(/[ \t]/, "", p)
            if (p != "") print p
        }
    }'
}

install_deb_deps() {
    if [ "$DRY_RUN" = 1 ]; then apt_install "<Depends of $DEB>"; return; fi
    deps=$(dpkg-deb -f "$1" Depends | deb_depends_packages | tr '\n' ' ')
    # shellcheck disable=SC2086
    # fontconfig (font picker, fc-list) and hicolor-icon-theme (icon fallback) are Recommends in the .deb but the doctor FAILs without them
    apt_install $deps fontconfig hicolor-icon-theme
}

build_checkout() {
    run git clone --depth 1 --branch "$REF" "$REPO.git" "$TMP/src"
    if [ "$DRY_RUN" = 0 ]; then cd "$TMP/src"; fi
    # Same cargo flags as scripts/build-deb: the dev-only canary is not shipped, so it is not built.
    run env CARGO_TARGET_DIR="$TMP/target" cargo build --release --workspace --exclude flamewm-x11-canary --locked --features flamewm-wm-wayland/drm
    # Same capability gate as scripts/build-deb and packaging/arch/PKGBUILD: no Wayland login entry without DRM.
    if [ "$DRY_RUN" = 0 ]; then
        _caps=$("$TMP/target/release/flamewm-wayland" --capabilities 2>/dev/null || :)
        printf '%s\n' "$_caps" | grep -Fxq 'drm_compiled=true' \
            || die "release flamewm-wayland does not report drm_compiled=true from --capabilities; rebuild with the drm feature"
    fi
}

# Copy each source listed in packaging/install-manifest.txt into the staging tree.
stage_checkout() {
    if [ "$DRY_RUN" = 1 ]; then
        say "+ stage the files listed in packaging/install-manifest.txt under $STAGE"
        return
    fi
    mkdir -p "$STAGE"
    while read -r from to; do
        case $from in ''|'#'*) continue ;; esac
        case $from in
            .target/release/*) from=$TMP/target/release/${from#.target/release/} ;;
            *) from=$TMP/src/$from ;;
        esac
        dest=$STAGE/$to
        case $to in
            */) mkdir -p "$dest"; cp -R "$from/." "$dest" ;;
            *) mkdir -p "$(dirname "$dest")"; cp "$from" "$dest" ;;
        esac
    done <"$TMP/src/packaging/install-manifest.txt"
    # The same post-steps as scripts/package: theme packs install under usr/share/icons, not a second copy
    # inside assets, and the bundled cursor theme carries its FlameWM-owned name.
    rm -rf "$STAGE/usr/share/flamewm/assets/themes" "$STAGE/usr/share/flamewm/assets/theme-sources"
    sed -i 's/^Name=Breeze Dark/Name=FlameWM-Breeze-Dark/' "$STAGE/usr/share/icons/FlameWM-Breeze-Dark/index.theme"
    # The Debian PAM stack includes common-auth, which Arch and Fedora do not ship: every unlock would fail there.
    # Their stack is system-auth (packaging/pam.d/flamewm-lock documents the swap).
    if [ "$PM" != apt ]; then
        cp "$TMP/src/packaging/arch/flamewm-lock.pam" "$STAGE/etc/pam.d/flamewm-lock"
    fi
}

# mkdir -p for an install destination while recording only the directories this run creates.
make_dirs() {
    _md_missing=
    _md=$1
    while [ ! -d "$_md" ]; do
        _md_missing="$_md
$_md_missing"
        _md=$(dirname "$_md")
    done
    printf '%s' "$_md_missing" | while IFS= read -r _md; do
        [ -n "$_md" ] || continue
        printf '%s\n' "$_md" >>"$TMP/created-dirs"
        priv mkdir -p "$_md"
    done
}

# refresh_cache MODE DIR CACHE TOOL ARGS...: run TOOL ARGS when TOOL and DIR exist. MODE install: a file
# the tool leaves directly in DIR is new, so it is appended to $TMP/installed and --uninstall removes it.
# MODE remove: run only while CACHE still exists, so removing an install never creates a cache.
# Cache tools are optional and their failures are ignored.
refresh_cache() {
    _rc_mode=$1
    _rc_dir=$2
    _rc_cache=$3
    shift 3
    command -v "$1" >/dev/null 2>&1 || return 0
    [ -d "$_rc_dir" ] || return 0
    if [ "$_rc_mode" = remove ] && [ ! -e "$_rc_cache" ]; then return 0; fi
    if [ "$_rc_mode" = install ]; then
        _rc_before=$(find "$_rc_dir" -maxdepth 1 -type f 2>/dev/null) || :
    fi
    "$@" >/dev/null 2>&1 || :
    if [ "$_rc_mode" = install ]; then
        find "$_rc_dir" -maxdepth 1 -type f 2>/dev/null | while IFS= read -r _rc_f; do
            printf '%s\n' "$_rc_before" | grep -qxF "$_rc_f" || printf '%s\n' "$_rc_f"
        done >>"$TMP/installed"
    fi
}

# Refresh the caches the installed files invalidate ($1: install or remove).
refresh_caches() {
    if [ "$DRY_RUN" = 1 ]; then say "+ refresh the desktop, MIME and icon caches under $PREFIX"; return; fi
    _apps=$PREFIX/share/applications
    _mime=$PREFIX/share/mime
    _assets=$PREFIX/share/flamewm/assets
    refresh_cache "$1" "$_apps" "$_apps/mimeinfo.cache" update-desktop-database -q "$_apps"
    refresh_cache "$1" "$_mime" "$_mime/mime.cache" update-mime-database "$_mime"
    for _theme in "$PREFIX/share/icons/hicolor" "$PREFIX/share/icons/FlameWM-Breeze-Dark" "$PREFIX/share/icons/MacTahoe-dark-cursors"; do
        [ -f "$_theme/index.theme" ] || continue
        refresh_cache "$1" "$_theme" "$_theme/icon-theme.cache" gtk-update-icon-cache -q -t "$_theme"
    done
    # fc-cache writes its cache into the assets directory, which only this install owns: install only.
    if [ "$1" = install ]; then
        refresh_cache install "$_assets" "$_assets" fc-cache -q "$_assets"
    fi
}

# Post-install activation mirrors packaging/debian/postinst: the shared default-apps link and the
# x-session-manager alternative. Anything created here is recorded for --uninstall.
activate() {
    if [ "$DRY_RUN" = 1 ]; then
        say "+ register x-session-manager and link $PREFIX/share/applications/mimeapps.list"
        return
    fi
    _mime_target=$PREFIX/share/flamewm/flamewm-mimeapps.list
    _mime_link=$PREFIX/share/applications/mimeapps.list
    if [ -f "$_mime_target" ]; then
        if [ -e "$_mime_link" ] || [ -L "$_mime_link" ]; then
            # A file or link that is not ours belongs to the user or another package: never replace it.
            [ "$(readlink "$_mime_link" 2>/dev/null)" = "$_mime_target" ] || say "keeping existing $_mime_link"
        elif command -v update-alternatives >/dev/null 2>&1 \
            && update-alternatives --install "$_mime_link" mimeapps.list "$_mime_target" 10 >/dev/null 2>&1; then
            printf '%s\tmimeapps.list\t%s\n' "$_mime_link" "$_mime_target" >>"$TMP/alternatives"
            say "registered $_mime_link (mimeapps.list)"
        else
            # update-alternatives is system-wide (and needs root); a prefix install links directly.
            make_dirs "$(dirname "$_mime_link")"
            priv ln -s "$_mime_target" "$_mime_link"
            printf '%s\n' "$_mime_link" >>"$TMP/installed"
            say "linked $_mime_link -> $_mime_target"
        fi
    fi
    _session_wrapper=$PREFIX/libexec/flamewm/flamewm-session-wrapper
    _session_link=$PREFIX/bin/x-session-manager
    if [ -x "$_session_wrapper" ] && ! { [ -e "$_session_link" ] || [ -L "$_session_link" ]; }; then
        if command -v update-alternatives >/dev/null 2>&1 \
            && update-alternatives --install "$_session_link" x-session-manager "$_session_wrapper" 10 >/dev/null 2>&1; then
            printf '%s\tx-session-manager\t%s\n' "$_session_link" "$_session_wrapper" >>"$TMP/alternatives"
            say "registered $_session_link (x-session-manager)"
        else
            # The alternative is system-wide and needs root. Only a system prefix can be registered, so only suggest one for it.
            case $PREFIX in
                /usr|/usr/local)
                    if command -v update-alternatives >/dev/null 2>&1; then
                        say "x-session-manager not registered; run: sudo update-alternatives --install \"$_session_link\" x-session-manager \"$_session_wrapper\" 10"
                    else
                        say "x-session-manager not registered: update-alternatives is not installed"
                    fi ;;
                *) say "x-session-manager not registered: $PREFIX is not a system prefix, so no system-wide alternative is made" ;;
            esac
        fi
    fi
}

# Remove what an earlier run recorded under PREFIX but this stage no longer writes (an old binary, an old desktop
# entry). Left in place they would keep running after an upgrade, and once dropped from the manifest --uninstall
# could no longer find them. Runs after the copy loop and before activate/refresh_caches, which recreate their links and caches.
remove_stale() {
    : >"$TMP/stale"
    while IFS= read -r _old; do
        case $_old in "$PREFIX"/*) ;; *) continue ;; esac
        grep -qxF "$_old" "$TMP/written" && continue
        printf '%s\n' "$_old" >>"$TMP/stale"
        if [ -f "$_old" ] || [ -L "$_old" ]; then priv rm -f "$_old"; fi
    done <"$TMP/old-manifest"
    if [ -s "$TMP/stale" ]; then
        grep -vxF -f "$TMP/stale" "$TMP/installed" >"$TMP/installed.kept" || :
        mv "$TMP/installed.kept" "$TMP/installed"
    fi
}

# Copy the staging tree under PREFIX and record every written path in the manifest.
install_stage() {
    if [ "$DRY_RUN" = 1 ]; then
        say "+ install every file under $STAGE/usr to $PREFIX and record it in $MANIFEST"
        activate
        return
    fi
    if [ "$PREFIX" != /usr ]; then
        # The session .desktop entries and the dbus portal service hard-code /usr paths; point them at PREFIX.
        _sed_prefix=$(printf '%s' "$PREFIX" | sed 's/[&|\\]/\\&/g')
        run find "$STAGE/usr/share" \( -name '*.desktop' -o -name '*.service' \) -exec sed -i "s|/usr/|$_sed_prefix/|g" {} +
    fi
    find "$STAGE" \( -type f -o -type l \) >"$TMP/files"
    : >"$TMP/installed"
    : >"$TMP/system"
    : >"$TMP/created-dirs"
    : >"$TMP/alternatives"
    : >"$TMP/written"
    # Keep what an earlier run recorded: a reinstall stays removable by --uninstall. remove_stale checks it later.
    : >"$TMP/old-manifest"
    if [ -f "$MANIFEST" ]; then cp "$MANIFEST" "$TMP/old-manifest"; cat "$MANIFEST" >>"$TMP/installed"; fi
    if [ -f "$SYSTEM_MANIFEST" ]; then cat "$SYSTEM_MANIFEST" >>"$TMP/system"; fi
    if [ -f "$DIRS_MANIFEST" ]; then cat "$DIRS_MANIFEST" >>"$TMP/created-dirs"; fi
    if [ -f "$ALT_MANIFEST" ]; then cat "$ALT_MANIFEST" >>"$TMP/alternatives"; fi
    INSTALLING=1
    while IFS= read -r f; do
        rel=${f#"$STAGE"/}
        case $rel in
            usr/*) dst=$PREFIX/${rel#usr/} ;;
            etc/*)
                # System config (e.g. the lock screen PAM stack) is installed whatever the prefix, but only as root.
                if [ "$(id -u)" != 0 ]; then
                    say "WARNING: /$rel NOT installed (system config needs root): run the installer again as root to install it"
                    continue
                fi
                dst=/$rel ;;
            *) continue ;;
        esac
        mode=0644
        [ -x "$f" ] && mode=0755
        dst_exists=0
        if [ -e "$dst" ] || [ -L "$dst" ]; then dst_exists=1; fi
        case $dst in
            /etc/*)
                # Config this install did not create and an earlier run did not record belongs to the user: keep it.
                if [ "$dst_exists" = 1 ] && ! grep -qxF "$dst" "$SYSTEM_MANIFEST" 2>/dev/null; then
                    say "WARNING: $dst already exists and was not installed by FlameWM: left unchanged"
                    continue
                fi ;;
        esac
        make_dirs "$(dirname "$dst")"
        priv install -m "$mode" "$f" "$dst"
        case $dst in
            "$PREFIX"/*)
                printf '%s\n' "$dst" >>"$TMP/written"
                # Record only paths this run created; entries from an earlier run are already in $TMP/installed.
                # An overwritten file that no earlier run recorded is not ours, so --uninstall must leave it.
                if [ "$dst_exists" = 0 ]; then
                    printf '%s\n' "$dst" >>"$TMP/installed"
                elif ! grep -qxF "$dst" "$MANIFEST" 2>/dev/null; then
                    say "replaced existing $dst; it is not recorded, so --uninstall leaves it in place"
                fi ;;
            /etc/*)
                printf '%s\n' "$dst" >>"$TMP/system"
                say "installed $dst (system config; --uninstall removes it)" ;;
        esac
    done <"$TMP/files"
    remove_stale
    activate
    refresh_caches install
    save_manifests
    INSTALLING=0
    say "recorded $(wc -l <"$TMP/installed") files, $(wc -l <"$TMP/system") system files and $(wc -l <"$TMP/created-dirs") directories in $MANIFEST"
}

# Write the manifests from the lists in $TMP. Sorted and de-duplicated; directory order (parents before children)
# is kept for the deepest-first removal.
save_manifests() {
    sort -u "$TMP/installed" -o "$TMP/installed"
    sort -u "$TMP/system" -o "$TMP/system"
    sort -u "$TMP/alternatives" -o "$TMP/alternatives"
    awk '!seen[$0]++' "$TMP/created-dirs" >"$TMP/created-dirs.u" && mv "$TMP/created-dirs.u" "$TMP/created-dirs"
    make_dirs "$(dirname "$MANIFEST")"
    priv install -m 0644 "$TMP/installed" "$MANIFEST"
    priv install -m 0644 "$TMP/system" "$SYSTEM_MANIFEST"
    priv install -m 0644 "$TMP/created-dirs" "$DIRS_MANIFEST"
    priv install -m 0644 "$TMP/alternatives" "$ALT_MANIFEST"
}

# EXIT trap (source installs and releases): an install that stopped part way still records what it wrote, so
# --uninstall can undo it. Then the temporary directory goes.
on_exit() {
    _rc=$?
    if [ "$INSTALLING" = 1 ]; then
        say "install stopped part way: recording what it wrote so --uninstall can remove it"
        save_manifests || :
    fi
    rm -rf "$TMP"
    exit "$_rc"
}

# Stop unless every path listed in FILE is under ROOT and has no '..' component.
check_manifest() {
    [ -f "$1" ] || return 0
    while IFS= read -r path; do
        case $path in *..*) die "refusing to remove $path: manifest entry contains '..'" ;; esac
        case $path in
            "$2"/*) ;;
            *) die "refusing to remove $path: manifest entry is not under $2" ;;
        esac
    done <"$1"
}

# Remove every path listed in FILE, then report any that are still there.
remove_listed() {
    [ -f "$1" ] || return 0
    while IFS= read -r path; do
        # The default-apps link is ours only while it still points at our list: a file the user put there stays.
        if [ "$path" = "$PREFIX/share/applications/mimeapps.list" ] \
            && ! { [ -L "$path" ] && [ "$(readlink "$path")" = "$PREFIX/share/flamewm/flamewm-mimeapps.list" ]; }; then
            continue
        fi
        priv rm -f "$path" || :
        if [ "$DRY_RUN" = 0 ] && { [ -e "$path" ] || [ -L "$path" ]; }; then
            say "could not remove $path"
        fi
    done <"$1"
}

uninstall() {
    [ -f "$MANIFEST" ] || die "no install manifest at $MANIFEST; nothing to remove"
    # As root, a manifest that a non-root user could have written would name files for root to delete: refuse.
    if [ "$(id -u)" = 0 ]; then
        for _m in "$(dirname "$MANIFEST")" "$MANIFEST" "$SYSTEM_MANIFEST" "$DIRS_MANIFEST" "$ALT_MANIFEST"; do
            [ -e "$_m" ] || continue
            [ "$(stat -c %u "$_m")" = 0 ] || die "refusing to uninstall as root: $_m is not owned by root"
        done
    fi
    # /etc entries can only be removed as root. Refuse before removing anything, so their record is kept.
    if [ "$(id -u)" != 0 ] && [ -s "$SYSTEM_MANIFEST" ]; then
        die "$SYSTEM_MANIFEST lists files under /etc; run the uninstall as root: sudo sh install.sh --uninstall --prefix $PREFIX"
    fi
    # Check every manifest before removing anything.
    check_manifest "$MANIFEST" "$PREFIX"
    check_manifest "$SYSTEM_MANIFEST" /etc
    if [ -f "$DIRS_MANIFEST" ]; then
        while IFS= read -r path; do
            case $path in *..*) die "refusing to remove $path: manifest entry contains '..'" ;; esac
            case $path in
                "$PREFIX"|"$PREFIX"/*|/etc|/etc/*) ;;
                # An ancestor of PREFIX that this run created (rmdir below removes it only when empty).
                *) case $PREFIX in
                       "$path"/*) ;;
                       *) die "refusing to remove $path: directory is not under $PREFIX or /etc" ;;
                   esac ;;
            esac
        done <"$DIRS_MANIFEST"
    fi
    if [ -f "$ALT_MANIFEST" ]; then
        while IFS=$TAB read -r _alt_link _alt_name _alt_path; do
            case $_alt_link$_alt_path in *..*) die "refusing to touch $_alt_link: manifest entry contains '..'" ;; esac
            case $_alt_link$_alt_path in
                "$PREFIX"/*) ;;
                *) die "refusing to touch $_alt_link: manifest entry is not under $PREFIX" ;;
            esac
        done <"$ALT_MANIFEST"
    fi

    # Alternatives first: update-alternatives removes the link it manages.
    if [ -f "$ALT_MANIFEST" ] && command -v update-alternatives >/dev/null 2>&1; then
        while IFS=$TAB read -r _alt_link _alt_name _alt_path; do
            priv update-alternatives --remove "$_alt_name" "$_alt_path" 2>/dev/null || :
        done <"$ALT_MANIFEST"
    fi
    remove_listed "$MANIFEST"
    remove_listed "$SYSTEM_MANIFEST"
    # Read the directory list before its manifest goes, then remove directories deepest first.
    # rmdir only removes empty directories, so anything the user put there is kept.
    _dirs=
    if [ -f "$DIRS_MANIFEST" ]; then
        _dirs=$(awk '{ d[NR] = $0 } END { for (i = NR; i >= 1; i--) print d[i] }' "$DIRS_MANIFEST")
    fi
    priv rm -f "$MANIFEST" "$SYSTEM_MANIFEST" "$ALT_MANIFEST" "$DIRS_MANIFEST" || :
    printf '%s\n' "$_dirs" | while IFS= read -r _dir; do
        [ -n "$_dir" ] || continue
        priv rmdir "$_dir" 2>/dev/null || :
    done
    refresh_caches remove
    say "removed the install recorded in $MANIFEST: files, system config, alternatives, empty directories and caches"
}

# confirm PROMPT: ask on /dev/tty unless --yes or --dry-run.
confirm() {
    if [ "$YES" = 1 ] || [ "$DRY_RUN" = 1 ]; then return 0; fi
    printf '%s [y/N] ' "$1" >/dev/tty
    read -r answer </dev/tty || answer=
    case $answer in y|Y|yes|YES) ;; *) die "aborted" ;; esac
}

main() {
    while [ $# -gt 0 ]; do
        case $1 in
            --prefix) [ $# -ge 2 ] || die "--prefix needs a directory"; PREFIX=$2; shift 2 ;;
            --ref) [ $# -ge 2 ] || die "--ref needs a tag or branch"; REF=$2; shift 2 ;;
            --dry-run) DRY_RUN=1; shift ;;
            --uninstall) UNINSTALL=1; shift ;;
            --yes) YES=1; shift ;;
            --allow-unverified) ALLOW_UNVERIFIED=1; shift ;;
            -h|--help) usage; exit 0 ;;
            *) usage >&2; die "unknown argument: $1" ;;
        esac
    done

    detect_distro
    if [ -z "$PREFIX" ]; then
        if [ "$(id -u)" = 0 ]; then
            PREFIX=/usr/local
        else
            PREFIX=$HOME/.local
            say "not root: installing to $PREFIX (use --prefix to change)"
        fi
    fi
    case $PREFIX in /*) ;; *) die "--prefix must be an absolute path" ;; esac
    # Drop trailing slashes: "/usr/" must count as /usr for the dpkg guard below and for every path comparison.
    PREFIX=$(printf '%s\n' "$PREFIX" | sed 's|/*$||')
    [ -n "$PREFIX" ] || die "--prefix / is not supported; choose a directory such as /usr/local"
    MANIFEST=$PREFIX/share/flamewm/installed-files.txt
    SYSTEM_MANIFEST=$PREFIX/share/flamewm/installed-system.txt
    DIRS_MANIFEST=$PREFIX/share/flamewm/installed-dirs.txt
    ALT_MANIFEST=$PREFIX/share/flamewm/installed-alternatives.txt
    # A .deb owns /usr: writing there would overwrite its files, so refuse and point at the package.
    if [ "$PREFIX" = /usr ] && command -v dpkg >/dev/null 2>&1 && dpkg -s flamewm >/dev/null 2>&1; then
        die "flamewm is installed from a package under /usr; use apt to manage it, or choose --prefix /usr/local"
    fi

    # Without a terminal there is nobody to ask, so run as --yes.
    if ! (: </dev/tty) 2>/dev/null; then YES=1; fi

    # Files written by sudo under a home folder are root-owned, and the desktop then cannot read its own
    # config. Refuse that layout instead: install as the user, or to a system prefix.
    user_home=$HOME
    if [ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ]; then
        # sudo keeps HOME pointing at the invoking user on most systems, but not all; read the
        # account's real home instead of assuming /home/<name>.
        sudo_home=$(getent passwd "$SUDO_USER" 2>/dev/null | cut -d: -f6) || sudo_home=
        if [ -n "$sudo_home" ]; then user_home=$sudo_home; fi
    fi
    case $PREFIX in
        "$user_home"|"$user_home"/*)
            if [ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ]; then
                die "refusing to install as root into $PREFIX (the home of $SUDO_USER): files would be root-owned. Run ./install.sh as $SUDO_USER, or use a system --prefix such as /usr/local." ;
            fi ;;
    esac

    probe=$PREFIX
    while [ ! -d "$probe" ]; do probe=$(dirname "$probe"); done
    if [ ! -w "$probe" ]; then
        case $PREFIX in
            "$HOME"|"$HOME"/*)
                die "$PREFIX is not writable by $(id -un), and it is inside your home folder. Sudo would leave root-owned files there. Fix its owner (sudo chown -R \"\$USER\" \"$HOME/.local\") or use --prefix." ;;
        esac
        NEED_SUDO=1
        say "sudo will be used to write under $PREFIX"
    fi

    if [ "$UNINSTALL" = 1 ]; then
        confirm "Remove the FlameWM install recorded under $PREFIX?"
        uninstall
        exit 0
    fi

    if [ -z "$REF" ]; then
        _latest_json=$(curl -fsSL "$API/releases/latest" 2>/dev/null) || _latest_json=
        REF=$(printf '%s\n' "$_latest_json" | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1)
        if [ -z "$REF" ]; then
            die "could not read the latest release tag from $API (network problem, or no release yet). Pass --ref <tag> for a release, or --ref main to build the main branch."
        fi
    fi
    case $REF in -*|*[!A-Za-z0-9._/-]*|'') die "invalid ref: $REF" ;; esac
    DEB=flamewm_${REF#v}_amd64.deb

    if [ "$DRY_RUN" = 1 ]; then
        TMP=${TMPDIR:-/tmp}/flamewm-install.dry-run
    else
        TMP=$(mktemp -d "${TMPDIR:-/tmp}/flamewm-install.XXXXXX")
        trap on_exit EXIT
    fi
    STAGE=$TMP/stage

    if use_release; then
        say "artifact: release ($REF)"
        confirm "Install FlameWM $REF to $PREFIX?"
        need curl "needed to download the release"
        fetch_release
        install_deb_deps "$TMP/$DEB"
        run mkdir -p "$STAGE"
        run dpkg-deb -x "$TMP/$DEB" "$STAGE"
    else
        say "artifact: source ($REF)"
        # The build runs build.rs and proc-macros from the clone; keep that out of root's hands.
        if [ "$(id -u)" = 0 ] && [ "$DRY_RUN" = 0 ]; then
            die "refusing to build as root: run install.sh as your user (sudo is used only for install steps), or use the release .deb"
        fi
        confirm "Install FlameWM $REF to $PREFIX?"
        install_build_deps
        need git "install git"
        need cargo "install Rust with rustup (https://rustup.rs)"
        build_checkout
        stage_checkout
    fi
    install_stage

    case ${PREFIX%/} in
        /usr|/usr/local)
            say "done. Make sure $PREFIX/bin is on PATH; the session appears in your display manager." ;;
        *)
            # Display managers read only the system session directories, so a session under PREFIX is not listed.
            say "done. Make sure $PREFIX/bin is on PATH. Display managers do not list sessions under $PREFIX; start FlameWM with flamewm-startx." ;;
    esac
    say "uninstall with: sh install.sh --uninstall --prefix $PREFIX"
}

main "$@"
