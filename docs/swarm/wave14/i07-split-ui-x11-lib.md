# i07-split-ui-x11-lib
STATUS: PARTIAL

Split crates/flamewm-ui-x11/src/lib.rs (1168 lines).

Target: measured `wc -l` shrink of the named file by at least 30% via whole-responsibility moves into sibling modules (facade keeps pub API); tests move with their code. Cite a .vendor/ precedent for the facade pattern (e.g. .vendor/smithay-master/src/desktop/wayland/popup/mod.rs).

## Result

| file:line | finding | change | risk |
| --- | --- | --- | --- |
| `crates/flamewm-ui-x11/src/keyboard_focus.rs:1` (new) | One whole responsibility — `KeyboardRouter`, `KEYBOARD_INPUT_ACTION`, `is_keyboard_text`, `route_focus`, `reveal_focus`, `FocusProbe`, `tab_to_action_for_test`, and 10 focus tests — lived in the facade. | Moved verbatim into sibling module; `KeyboardRouter`/`route` are `pub(crate)` for the loop seam; `UiKeyEvent` fully qualified in the cfg-gated hook. **UNBUILT** | `pub(crate)` visibility must satisfy the parent caller; no build run. |
| `crates/flamewm-ui-x11/src/lib.rs:6,16-18` | Facade must keep the public API and own the native-loop call site. | Added `mod keyboard_focus;`, cfg-gated `pub use keyboard_focus::{FocusProbe, tab_to_action_for_test};`, and `use keyboard_focus::KeyboardRouter;`; removed now-unused `flamewm_ui_document::focus` import. **UNBUILT** | cfg gate matches consumers (`flamewm-settings` dev-dep enables `test-support`); no build run. |
| `crates/flamewm-ui-x11/src/lib.rs:340` | Loop constructs/routes through `KeyboardRouter`. | Call site unchanged; now resolves to the sibling module. **UNBUILT** | Local `keyboard_focus` bool shadows only the value namespace; module import is scope-safe. |
| `crates/flamewm-ui-x11/src/lib.rs:481` | Test module mixed focus tests with controller/event-loop tests. | Moved 10 focus tests with their code; kept 4 (`controller_event`/`action_event`/reactor-seam) tests. **UNBUILT** | Reactor-seam test still reads `lib.rs`; `register_raw_fd_with_action(readable_fd` remains at lib.rs:455 and no `register_timer` exists. |

Measured `wc -l`: `lib.rs` 1168 → 571 lines (−597, −51.1%), exceeding the ≥30% target; 14 tests retained (10 moved, 4 kept). Facade precedent: `.vendor/smithay-master/src/desktop/wayland/popup/mod.rs:1-5` declares private child modules and re-exports their public types at the module root; this split mirrors that facade pattern at crate root. No `cargo`/build/test was run under shared-checkout rules, so every edit is marked UNBUILT and verification is deferred to the orchestrator.

PARTIAL — the responsibility split, facade re-exports, and test relocation are complete and static-reference checks pass, but compilation and tests were forbidden in this shared checkout (UNBUILT), so correctness is not yet verified by an executed build.
