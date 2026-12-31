# Source me: `. "$(dirname "$0")/env.sh"` (scripts/dev/*.sh do this).
# Shared Cargo defaults for shared, loaded machines. Every value can be overridden from the caller.
#   FLAME_TARGET_DIR  shared target dir (default: one dir for all workers, so deps build once)
#   CARGO_BUILD_JOBS  default 2
#   RUST_TEST_THREADS default 2
#   RUSTFLAGS         mold link flag, only when mold is on PATH and the caller set no RUSTFLAGS
#                     (CARGO_ENCODED_RUSTFLAGS counts as set). Packaging does not source this file.
export CARGO_TARGET_DIR="${FLAME_TARGET_DIR:-${CARGO_TARGET_DIR:-/run/media/linsaftw/SDD/target-shared}}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
export RUST_TEST_THREADS="${RUST_TEST_THREADS:-2}"
# mold speeds up dev links (CI sets the same flag in .github/workflows/ci.yml).
# Unset RUSTFLAGS only: a caller's own flags always win, and a missing mold leaves cargo's default linker.
if [[ -z "${RUSTFLAGS+x}" && -z "${CARGO_ENCODED_RUSTFLAGS+x}" ]] && command -v mold >/dev/null 2>&1; then
    export RUSTFLAGS="-C link-arg=-fuse-ld=mold"
fi
# Cargo commands run under low CPU and IO priority so they do not starve the desktop or other workers.
FLAME_NICE=(nice -n 10)
if command -v ionice >/dev/null 2>&1; then FLAME_NICE+=(ionice -c3); fi
export FLAME_NICE
. "$(dirname "${BASH_SOURCE[0]}")/../lib/cargo-lock.sh"
flamewm_cargo_lock_acquire
