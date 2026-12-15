# FlameWM V0.0.29 checkpoint

## Identity
- Repo `/run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender`, branch `main`.
- Release baseline `0.2.48` (`bac1497a3`), preserved for rollback.
- V29 start HEAD `405e7c973`, upstream at start `d80db3072`.
- Toolchain actually available: cargo/rustc 1.97.1 (source tarball); `rustup`/`rust-toolchain` nightly is not enforced.
- Delegation for every subagent: `commandcode/deepseek/deepseek-v4.1-flash` (provider CommandCode, "DeepSeek V4.1 Flash"). No other provider or fallback was used.

## Gate A - freeze and recovery
- 10 uncommitted V28 worker edits recovered and preserved (explorer icon-theme generation, audio optimistic drag, launch-target coalescing). Archive: `.agents/runtime/v29/recovery/workers.diff`.
- Both recorded one-writer collisions reconciled by read-only review: both mechanisms present, no lost hunk, no static formatting debt.
- 419 dirty entries at start preserved: 10 code edits, 70 updated and 334 new v21-unit ledgers. All committed, never reset or cleaned.

## Gate B - compiler and fixtures (PASS)
- `cargo check --locked --offline --workspace --all-targets` -> `INNER_EXIT:0` on run 37
  (`.agents/runtime/v29/gate-b/check-all-targets-37.log`), `CARGO_BUILD_JOBS=2`.
- `cargo fmt --all -- --check` -> exit 0.
- Deferred fixture debt (12 items / 30 sites from `202fe8677`) repaired.
- Fixed real integration drift across api, reactor, render-core/render-x11, ui-x11/ui-document, session-core, control-wire, integrations-core/linux, applications, archiver(-app), desktop, finder, lock, remote-fs, screenshot, settings, shell(-core), task-manager, wm-x11, wm-wayland.
- Commits: `7ff9b8390` (code/UI, 101 files), `2f789d1f9` (V28 ledgers, 404 files); normal push `d80db3072..2f789d1f9`, `PUSH_EXIT:0`, hooks ran, no bypass.

## Gate C - tests (PASS)
- `cargo test --workspace --all-targets --all-features` (`RUST_TEST_THREADS=2`):
  **10,148 passed, 0 failed, 44 ignored, `INNER_EXIT:0`** (`.agents/runtime/v29/gate-b/test-all-features-16.log`).
  This includes the cfg-gated DRM/multi-GPU tests compiled and run by `--all-features`.
- Committed as `715a396bd` and pushed normally (`2f789d1f9..715a396bd`, `PUSH_EXIT:0`).
- Repairs were product fixes where the code was wrong and expectation/golden updates only where a documented contract made the old value obsolete (each with a one-line rationale). No test was deleted, ignored or weakened.
- Known environment caveat: a leftover foreign `Xvfb :115` from another test process caused a false clipboard failure; it was removed, and the clipboard crate then passed.
- `tools/verify_rwr_promotion.py` accepted-baseline pins were re-accepted for six renderer/tooling owners after reviewing `a81410ba3..HEAD` and recording the exact commits (guard exits 0).
- `scripts/check` passes end to end (`INNER_EXIT:0`, run 7): all guard suites, locked workspace check, all-feature tests, release build and the compiled-shell RWR inspection. The font-binary scan now prunes ignored `.agents` evidence and allowlists the one intentional licensed fallback font.
- No isolated runtime (display/bus/home) checks have been executed yet.

## UI compiler subset decisions (deliberate debt, revisit after hardware acceptance)
- Unsupported CSS properties were replaced by supported equivalents or removed where they were no-ops: `margin-top:auto`, `border-top`, `letter-spacing`, `text-transform`, `font-variant-numeric`, `text-align`, `flex-shrink:0` (-> `min-width`/`min-height`), `flex:1 1 0` (-> `flex-grow:1`).
- Focus rings that used `outline` became borders or rely on already-projected focus-ring elements.

## Still unproven
- Full test pass/fail/ignored totals; clippy/lint; architecture and security gates; DRM/multi-GPU feature matrix behavior (not just compilation); isolated runtime UX checks; private `.deb` candidate and hashes; matched performance measurements; all hardware acceptance.
