#!/usr/bin/env bash
# Deterministic tests for the Wayland session keyring block (scripts/flamewm-wayland-session,
# BEGIN/END session-keyring): provider choice, output parser, gnome-keyring start and askpass choice.
# No wallet and no secret is read. Every binary is a stub in a temporary directory, the probe
# directories point at temporary directories, and the shipped block and run_bounded/log are loaded from
# the script itself (log is replaced by a file writer so the output stays quiet).
# Usage: bash scripts/tests/session-keyring.sh     Tail: SUMMARY checks=<n> passed=<n> failed=<n>
set -uo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
WAY="$ROOT/scripts/flamewm-wayland-session"
checks=0; passed=0; failed=0
check() { checks=$((checks + 1)); if [[ "$2" == 0 ]]; then passed=$((passed + 1)); printf 'ok   %s\n' "$1"; else failed=$((failed + 1)); printf 'FAIL %s\n' "$1"; fi; }

TMP=$(mktemp -d) || exit 2
trap 'rm -rf -- "$TMP"' EXIT
mkdir -p "$TMP/bin" "$TMP/svc" "$TMP/fake" "$TMP/empty" "$TMP/run" "$TMP/coreutils"
chmod 700 "$TMP/run"
# PATH without any gnome-keyring-daemon, but with the tools the block and the stubs need: head, timeout and rm
# (the block removes its temporary output), and bash for the stub shebang (`#!/usr/bin/env bash` must resolve).
for tool in head timeout rm bash; do ln -s "$(command -v "$tool")" "$TMP/coreutils/$tool"; done
NOKEYRING_PATH="$TMP/coreutils"

bash -n "$WAY"; check "flamewm-wayland-session passes bash -n" $?

# Loads the shipped keyring block, plus run_bounded (shipped) and a quiet log.
eval "$(sed -n '/^run_bounded() {/,/^}/p' "$WAY")"
log() { printf '%s\n' "$*" >> "$TMP/log"; }
export FLAMEWM_KEYRING_BIN_DIR="$TMP/bin" FLAMEWM_KEYRING_SERVICE_DIR="$TMP/svc"
body="$(sed -n '/^# BEGIN session-keyring/,/^# END session-keyring/p' "$WAY")"
[[ -n "$body" ]] || { printf 'FAIL cannot extract session-keyring block from %s\n' "$WAY"; exit 2; }
eval "$body"

# Stub gnome-keyring-daemon: records its arguments and prints the variables chosen by FAKE_MODE.
cat > "$TMP/fake/gnome-keyring-daemon" <<'STUB'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "$FAKE_LOG"
case "${FAKE_MODE:-ok}" in
    ok) printf 'GNOME_KEYRING_CONTROL=/run/fake/keyring\nGPG_AGENT_INFO=/run/fake/keyring/gpg:77:1\nSSH_AUTH_SOCK=/run/fake/keyring/ssh\nSSH_AGENT_PID=77\n' ;;
    relative) printf 'SSH_AUTH_SOCK=relative/ssh\n' ;;
    fail) exit 1 ;;
esac
STUB
chmod +x "$TMP/fake/gnome-keyring-daemon"
printf '#!/usr/bin/env bash\n' > "$TMP/fake/ssh-askpass"; chmod +x "$TMP/fake/ssh-askpass"
FAKE_LOG="$TMP/invoked"; export FAKE_LOG

# ---- keyring_provider ---------------------------------------------------------------------------
provider() { # desktop kde-version -> provider, with PATH holding no gnome-keyring-daemon
    ( export PATH="$NOKEYRING_PATH"; keyring_provider "$1" "$2" )
}
got="$(provider "" "")"; [[ "$got" == absent ]]; check "no KWallet and no gnome-keyring -> absent ($got)" $?
got="$(PATH="$TMP/fake:$NOKEYRING_PATH" keyring_provider "" "")"
[[ "$got" == gnome ]]; check "gnome-keyring-daemon on PATH, no KWallet -> gnome ($got)" $?
touch "$TMP/bin/kwalletd6"
got="$(PATH="$TMP/fake:$NOKEYRING_PATH" keyring_provider "" "")"
[[ "$got" == kwallet:6 ]]; check "kwalletd6 installed beats gnome-keyring ($got)" $?
rm -f "$TMP/bin/kwalletd6"; touch "$TMP/bin/kwalletd5"
got="$(provider "" "")"; [[ "$got" == kwallet:5 ]]; check "kwalletd5 installed -> kwallet:5 ($got)" $?
touch "$TMP/bin/kwalletd6"
got="$(provider "" "")"; [[ "$got" == kwallet:6 ]]; check "both generations installed -> kwallet:6 ($got)" $?
rm -f "$TMP/bin/kwalletd5" "$TMP/bin/kwalletd6"
printf 'Exec=/usr/bin/kwalletd6\n' > "$TMP/svc/org.kde.kwalletd5.service"
got="$(provider "" "")"
[[ "$got" == absent ]]; check "kwalletd5 service launching kwalletd6 is not a kwalletd5 install ($got)" $?
printf 'Exec=/usr/bin/kwalletd6\n' > "$TMP/svc/org.kde.kwalletd6.service"
got="$(provider "" "")"; [[ "$got" == kwallet:6 ]]; check "kwalletd6 service launching kwalletd6 -> kwallet:6 ($got)" $?
rm -f "$TMP/svc/"*.service
got="$(provider "ubuntu:KDE" "5")"; [[ "$got" == kwallet:5 ]]; check "inherited KDE identity with version 5 -> kwallet:5 ($got)" $?
got="$(provider "FlameWM" "5")"; [[ "$got" == absent ]]; check "a leftover KDE_SESSION_VERSION without a KDE desktop is ignored ($got)" $?

# ---- keyring_parse ------------------------------------------------------------------------------
parse() { printf '%b' "$1" > "$TMP/parse.in"; keyring_parse "$TMP/parse.in"; }
out="$(parse 'GNOME_KEYRING_CONTROL=/run/k\nGPG_AGENT_INFO=/run/k/gpg:12:1\nSSH_AUTH_SOCK=/run/k/ssh\nSSH_AGENT_PID=12\n')"
[[ $? == 0 && "$(printf '%s\n' "$out" | wc -l | tr -d ' ')" == 4 ]]; check "valid four-line environment is accepted" $?
parse 'SSH_AUTH_SOCK=relative\n' >/dev/null; [[ $? == 1 ]]; check "relative SSH_AUTH_SOCK is rejected" $?
parse 'SSH_AUTH_SOCK=/a\nSSH_AUTH_SOCK=/b\n' >/dev/null; [[ $? == 1 ]]; check "duplicate key is rejected" $?
parse 'LD_PRELOAD=/x\n' >/dev/null; [[ $? == 1 ]]; check "key outside the contract is rejected" $?
parse 'SSH_AGENT_PID=0\n' >/dev/null; [[ $? == 1 ]]; check "SSH_AGENT_PID of zero is rejected" $?
parse 'SSH_AGENT_PID=99999999999\n' >/dev/null; [[ $? == 1 ]]; check "SSH_AGENT_PID beyond u32 is rejected" $?
parse 'GPG_AGENT_INFO=/run/k/gpg:12\n' >/dev/null; [[ $? == 1 ]]; check "GPG_AGENT_INFO without a protocol field is rejected" $?
parse '=/run/k\n' >/dev/null; [[ $? == 1 ]]; check "line with an empty key is rejected without an error" $?
parse 'SSH_AUTH_SOCK=/a\tb\n' >/dev/null; [[ $? == 1 ]]; check "control character in a value is rejected" $?
parse '' >/dev/null; [[ $? == 0 ]]; check "empty output parses to no variables" $?

# ---- keyring_start_session ----------------------------------------------------------------------
start() { # desktop kde-version mode, prints the exported SSH_AUTH_SOCK after the call
    : > "$TMP/invoked"
    (
        unset SSH_AUTH_SOCK SSH_AGENT_PID GNOME_KEYRING_CONTROL GPG_AGENT_INFO
        export PATH="$TMP/fake:$NOKEYRING_PATH" FAKE_MODE="$3" XDG_RUNTIME_DIR="$TMP/run"
        keyring_start_session "$1" "$2"
        printf 'SOCK=%s CTRL=%s PID=%s\n' "${SSH_AUTH_SOCK:-}" "${GNOME_KEYRING_CONTROL:-}" "${SSH_AGENT_PID:-}"
    )
}
out="$(start "" "" ok)"
[[ "$out" == "SOCK=/run/fake/keyring/ssh CTRL=/run/fake/keyring PID=77" ]]; check "gnome provider exports the daemon variables ($out)" $?
grep -qx -- '--start --components=pkcs11,secrets,ssh' "$TMP/invoked"; check "daemon is started with the X11 arguments" $?
ls "$TMP/run" | grep -q '^flamewm-keyring\.'; [[ $? == 1 ]]; check "temporary daemon output is removed" $?
out="$(start "" "" fail)"
[[ "$out" == "SOCK= CTRL= PID=" ]]; check "failing daemon exports nothing and does not fail the call ($out)" $?
out="$(start "" "" relative)"
[[ "$out" == "SOCK= CTRL= PID=" ]]; check "daemon output outside the contract exports nothing ($out)" $?
touch "$TMP/bin/kwalletd6"
out="$(start "" "" ok)"
[[ "$out" == "SOCK= CTRL= PID=" && ! -s "$TMP/invoked" ]]; check "KWallet provider never starts gnome-keyring-daemon" $?
rm -f "$TMP/bin/kwalletd6"
(
    unset SSH_AUTH_SOCK; export PATH="$TMP/fake:$NOKEYRING_PATH" XDG_RUNTIME_DIR="$TMP/no-such-dir"
    keyring_start_session "" "" >/dev/null
    [[ -z "${SSH_AUTH_SOCK:-}" ]]
)
check "missing runtime directory skips the start" $?

# ---- keyring_export_askpass ---------------------------------------------------------------------
askpass() { # PATH-prefix preset-value -> SSH_ASKPASS after the call
    (
        unset SSH_ASKPASS
        export PATH="$1"
        [[ -n "$2" ]] && export SSH_ASKPASS="$2"
        keyring_export_askpass
        printf '%s' "${SSH_ASKPASS:-}"
    )
}
got="$(askpass "$TMP/fake:$TMP/empty" "")"
[[ "$got" == "$TMP/fake/ssh-askpass" ]]; check "executable ssh-askpass on PATH is exported ($got)" $?
got="$(askpass "$TMP/fake:$TMP/empty" "/opt/mine/askpass")"
[[ "$got" == "/opt/mine/askpass" ]]; check "a user-set SSH_ASKPASS is kept ($got)" $?
got="$(askpass "$TMP/empty" "")"
[[ -z "$got" ]]; check "no confirmed askpass leaves SSH_ASKPASS unset ($got)" $?

printf 'SUMMARY checks=%d passed=%d failed=%d\n' "$checks" "$passed" "$failed"
[[ "$failed" == 0 ]]
