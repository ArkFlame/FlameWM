# shellcheck shell=bash
# Sourced by scripts/lint and scripts/check-changed; not executable on its own.
# Puts the nightly toolchain first on PATH. Selection order:
#   1. FLAMEWM_TOOLCHAIN_BIN=<dir containing cargo/rustc/rustfmt/clippy-driver>
#   2. rustup toolchain nightly, if installed
#   3. system cargo (prints a warning; results may differ from CI)
# Usage: flamewm_select_toolchain <tool-name-for-messages>
flamewm_select_toolchain() {
  local who="$1"
  if [ -n "${FLAMEWM_TOOLCHAIN_BIN:-}" ]; then
    [ -x "$FLAMEWM_TOOLCHAIN_BIN/cargo" ] || { echo "$who: no cargo in FLAMEWM_TOOLCHAIN_BIN=$FLAMEWM_TOOLCHAIN_BIN" >&2; return 1; }
    export PATH="$FLAMEWM_TOOLCHAIN_BIN:$PATH"
  elif command -v rustup >/dev/null 2>&1 && rustup which --toolchain nightly cargo >/dev/null 2>&1; then
    PATH="$(dirname "$(rustup which --toolchain nightly cargo)"):$PATH"
    export PATH
  else
    echo "$who: WARNING Rust nightly not found; using system toolchain ($(cargo --version))" >&2
  fi
}
