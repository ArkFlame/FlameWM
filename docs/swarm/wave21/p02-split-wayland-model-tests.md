# p02-split-wayland-model-tests
STATUS: PARTIAL

Same for crates/flamewm-wm-wayland/src/model/tests.rs (split into model/tests/*.rs by topic, files under 600 lines, pure move, test count unchanged).

Cite a .vendor/ precedent or say none exists. Pure moves keep behavior identical; include_bytes/include_str paths need one more ../ per subdirectory. No visual change. Never run cargo; mark edits UNBUILT.

## Result
- `crates/flamewm-wm-wayland/src/model/tests.rs:1` — Existing test module split by topic; replaced by child module declarations. Risk: test compilation unverified. UNBUILT.
- `crates/flamewm-wm-wayland/src/model/tests/geometry.rs:13` — Geometry tests moved unchanged; 24 tests, 500 lines. Risk: test compilation unverified. UNBUILT.
- `crates/flamewm-wm-wayland/src/model/tests/window_state.rs:13` — Window-state tests moved unchanged; 23 tests, 500 lines. Risk: test compilation unverified. UNBUILT.
- `crates/flamewm-wm-wayland/src/model/tests/shortcuts_workspaces.rs:13` — Shortcut/workspace tests moved unchanged; 19 tests, 428 lines. Risk: test compilation unverified. UNBUILT.
- `.vendor/` — No relevant precedent exists for this test-file organization. Change: none. Risk: none identified.

PARTIAL: The split is complete; static checks found 66 tests across three files, each under 600 lines, and no include macros. Build and test verification were excluded, so all edits remain UNBUILT.
