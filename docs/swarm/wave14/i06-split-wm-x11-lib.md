# i06-split-wm-x11-lib
STATUS: DONE

Split crates/flamewm-wm-x11/src/lib.rs (still ~1343 lines after h05); move whole responsibilities out.

Target: measured `wc -l` shrink of the named file by at least 30% via whole-responsibility moves into sibling modules (facade keeps pub API); tests move with their code. Cite a .vendor/ precedent for the facade pattern (e.g. .vendor/smithay-master/src/desktop/wayland/popup/mod.rs).

## Result

- `crates/flamewm-wm-x11/src/ports.rs` (new, 496 lines): finding — `lib.rs` owned the window-snapshot logic plus all six port impls (`WindowPort`, `WorkspacePort`, `InputPort`, `ApplicationPort`, `SessionPort`, `ShortcutPort`) and the process-wide shortcut-grab state; change — moved each whole responsibility verbatim into a sibling module using `use super::*` (the same facade pattern already used by `display.rs`), keeping the facade's shared property helpers and pure derivation functions that the three test modules exercise; risk — UNBUILT (visibility and lint outcome unverified without cargo).
- `crates/flamewm-wm-x11/src/lib.rs:393-400`: finding — the 484-line block of moved responsibilities remained in the facade; change — replaced it with `mod ports;` and `pub(crate) use ports::{log_committed_startup_shortcuts, shortcut_action_for_key};` so `crate::shortcut_action_for_key` (wm/raw_keys.rs, wm/events.rs) and `use crate::log_committed_startup_shortcuts` (runtime/mod.rs) keep resolving, and so `display.rs`/`ports.rs` still reach the facade's imports through `use super::*`; risk — UNBUILT.
- `wc -l crates/flamewm-wm-x11/src/lib.rs`: finding — 899 lines before the split; change — 423 lines after, a measured 476-line (52.9%) shrink, above the 30% target; risk — UNBUILT (measurement only, no compile run).

Precedent for the facade pattern: `.vendor/smithay-master/src/desktop/wayland/popup/mod.rs:1-5` declares `mod grab; mod manager;` then `pub use grab::*; pub use manager::*;`, keeping submodule ownership while re-exporting the public API — mirrored here by `mod ports;` plus the crate-visible `pub(crate) use` re-exports. Tests were not relocated: `application_identity_tests.rs`, `output_derivation_tests.rs` and `restore_state_tests.rs` all exercise helpers (`parse_wm_class`, `window_application_id`, `single_output_root_geometry`, `RESTORE_REMOVED_STATES`) deliberately left in the facade, so tests stayed with their code.

PASS — the named file shrank 899 → 423 lines (52.9%) via whole-responsibility moves into a sibling module with `use super::*` and a re-export facade; visuals untouched (pure code move) and no gate loosened, but all edits are UNBUILT because this worker may not run cargo or builds.
