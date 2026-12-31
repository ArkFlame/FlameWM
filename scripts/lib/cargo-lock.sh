# Shared host-wide serialization for every script that invokes Cargo.
# Source this file, then call flamewm_cargo_lock_acquire before any Cargo command.
flamewm_cargo_lock_acquire() {
  [ "${FLAMEWM_CARGO_LOCK_HELD:-0}" = 1 ] && return 0
  local lock="${FLAMEWM_CARGO_LOCK:-/tmp/opencode/flamewm-cargo.lock}"
  mkdir -p "$(dirname "$lock")"
  exec 200>"$lock"
  if ! flock -n 200; then
    echo "waiting for build lock" >&2
    flock 200
  fi
  export FLAMEWM_CARGO_LOCK_HELD=1
  # This shell alone holds the lock: a test child that outlives Cargo (an xmessage
  # window, a daemon) would otherwise keep fd 200 and block every later build.
  cargo() { command cargo "$@" 200>&-; }
}
