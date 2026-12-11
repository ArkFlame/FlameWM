# V17 handoff (morning integration, recovery, package delivery)

Build/test ban LIFTED by the user. Goal: compile, fix, verify and deliver a new .deb to /run/media/linsaftw/KINGSTON/ (0.2.44 and 0.2.45 artifacts there are preserved, never overwritten). Delivery first; no new refactors before the package.

Provenance: overnight branch wip/overnight-v15, V16 baseline 6e972fff6 (248 commits to V16 tip 6d0b4a399). Safety ref: branch wip/v16-night-snapshot-6d0b4a399. The remote has NO wip/overnight-v15 ref (ls-remote heads: claude/damage-scoping, claude/task-manager-quantise, coder/start-menu-weather-tray, docs/read-d2-audit, main, perf/render-x11-presenter-2). Workspace version already 0.2.46 in Cargo.toml (verify tags/artifacts before bumping).
Sequence: cargo fmt --all once (commit 44a08373c, 112 files), cargo check --workspace --all-targets (jobs=2), all-features/DRM/multi-gpu matrix, fix, tests, clippy -D warnings, package via scripts/build-deb (jammy glibc 2.35), copy + sha256 to KINGSTON. Safe defaults only: async fence, pacing, overlay scanout, GAMMA_LUT, tile damage stay opt-in. Watchdog (V16-240..247) and XSync idle (V16-241/245) are high risk: ship only if the idle soak is acceptable, else revert to the 1 Hz timer / polling.
Hooks: .githooks/pre-push runs cargo fmt --check then `python3 -I tools/architecture_guard.py` (repo-owned, sanctioned; not ad-hoc). No --no-verify.
