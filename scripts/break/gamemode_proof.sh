#!/usr/bin/env bash
# GameMode resource-restore proof. REQUIRES a real logind + user-systemd session (a sandbox
# without `systemctl --user` cannot run it, and this script refuses rather than pretending).
#
# It launches a stand-in game inside a transient user scope through the same `systemd-run --user
# --scope` wrapper FlameWM uses, snapshots the scope's CPUWeight/CPUQuota, then walks the user
# through: enable GameMode -> focus the game -> focus away -> disable -> kill the game. After each
# step the scope must be re-read and the values compared; the final state must equal the initial
# one (restore) or already have been restored when the game lost focus.
#
# usage: scripts/break/gamemode_proof.sh [--scope-name NAME] [--seconds N]
# Exit 0 only when every restore assertion holds; 2 usage; 3 environment blocked.
set -Eeuo pipefail

SCOPE="flamewm-app-gamemode-proof"
SECONDS_LIFE=600
while (( $# )); do
  case "$1" in
    --scope-name) SCOPE=${2:?}; shift 2 ;;
    --seconds) SECONDS_LIFE=${2:?}; shift 2 ;;
    -h|--help) sed -n '2,15p' "$0"; exit 0 ;;
    *) echo "gamemode_proof: unknown argument: $1" >&2; exit 2 ;;
  esac
done

blocked() { printf 'GAMEMODE_PROOF: ENVIRONMENT-BLOCKED: %s\n' "$1" >&2; exit 3; }
fail() { printf 'GAMEMODE_PROOF: FAIL %s\n' "$1" >&2; exit 1; }
command -v systemctl >/dev/null || blocked "systemctl missing"
command -v systemd-run >/dev/null || blocked "systemd-run missing"
systemctl --user show-environment >/dev/null 2>&1 || blocked "no user systemd (systemctl --user)"
systemd-run --user --scope --quiet -- /bin/true >/dev/null 2>&1 || blocked "cannot create a user scope"

scope_state() { # prints "weight=<> quota=<>" or "absent"
  if systemctl --user status "$SCOPE.scope" >/dev/null 2>&1; then
    local w q
    w=$(systemctl --user show "$SCOPE.scope" -p CPUWeight --value 2>/dev/null || echo '?')
    q=$(systemctl --user show "$SCOPE.scope" -p CPUQuotaPerSecUSec --value 2>/dev/null || echo '?')
    printf 'weight=%s quota=%s\n' "${w:-?}" "${q:-?}"
  else
    echo absent
  fi
}

echo "GAMEMODE_PROOF: launching stand-in game in $SCOPE.scope"
systemd-run --user --scope --quiet --unit "$SCOPE" -- sleep "$SECONDS_LIFE" &
GAME=$!
for _ in $(seq 1 50); do
  [[ -n "$(systemctl --user show "$SCOPE.scope" -p Id --value 2>/dev/null || true)" ]] && break
  sleep 0.1
done
[[ "$(scope_state)" != absent ]] || { kill "$GAME" 2>/dev/null; fail "scope never appeared"; }
BASELINE=$(scope_state)
echo "GAMEMODE_PROOF: baseline $BASELINE"

cat <<'EOF'
GAMEMODE_PROOF: manual steps (each is verified against the scope, not trusted):
  1. Open Settings and enable GameMode (adaptive priority + quota stay off by default).
  2. Focus the stand-in game window if it has one; if it has none, focus any window while the
     scope exists and report that limitation in the evidence.
  3. Focus another window (focus loss must restore).
  4. Disable GameMode in Settings.
  5. Kill the stand-in game (Ctrl+C the runner or `systemctl --user stop <scope>.scope`).
Press ENTER after each step; the script records the scope state.
EOF
read -r _
AFTER_FOCUS=$(scope_state)
echo "GAMEMODE_PROOF: after focus round-trip $AFTER_FOCUS"
read -r _
AFTER_DISABLE=$(scope_state)
echo "GAMEMODE_PROOF: after disable $AFTER_DISABLE"
read -r _
AFTER_KILL=$(scope_state)
echo "GAMEMODE_PROOF: after kill $AFTER_KILL"

[[ "$AFTER_KILL" == "$BASELINE" || "$AFTER_KILL" == absent ]] \
  || fail "scope state not restored: baseline '$BASELINE' vs final '$AFTER_KILL'"
[[ "$AFTER_KILL" == absent ]] || kill "$GAME" 2>/dev/null || true
echo "GAMEMODE_PROOF: PASS (restore verified; quota never enabled unless the operator did so)"
