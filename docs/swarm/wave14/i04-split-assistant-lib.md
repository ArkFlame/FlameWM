# i04-split-assistant-lib
STATUS: DONE

Split crates/flamewm-assistant/src/lib.rs (1330 lines).

Target: measured `wc -l` shrink of the named file by at least 30% via whole-responsibility moves into sibling modules (facade keeps pub API); tests move with their code. Cite a .vendor/ precedent for the facade pattern (e.g. .vendor/smithay-master/src/desktop/wayland/popup/mod.rs).

## Result

| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-assistant/src/lib.rs:7,14,19-22` | Facade still owned the whole file; public entry points must stay here. | Added `mod host;`, `mod render;` and `use host::{...}`; `run`, `run_popover`, `popover_anchor` and the `pub mod`s remain untouched. | UNBUILT — child `use super::*` shadows facade re-imports locally; benign. |
| `crates/flamewm-assistant/src/lib.rs:322` | `menu_rows` was private, but the render sibling needs it. | Widened to `pub(crate) fn menu_rows` only; no signature/body change. | UNBUILT — crate-internal visibility only. |
| `crates/flamewm-assistant/src/host.rs:11-192` (from `lib.rs:61-63,68-109,167-169,960-1058,1216-1237`) | Worker bus, chat job, proxy probe, wake pipe, settings lookups, state dir and window backdrop were in the facade. | Moved verbatim into the `host` sibling; `pub(crate)` added only where the facade calls in (`Msg`, `Bus`, `send`, `centred`, `flag`, `api_key_setting`, `fallback_models`, `state_dir`, `window_backdrop`, `turn_job`, `drain`, `nonblocking_pair`). | UNBUILT — import/visibility wiring needs the orchestrator build. |
| `crates/flamewm-assistant/src/render.rs:9-170` (from `lib.rs:778-958`) | All document writes and text formatting lived in the facade. | Moved verbatim into the `render` sibling; `paint` is `pub(crate)`, other paint methods and helpers stay private. No painting statement edited. | UNBUILT — visuals must stay pixel-identical; no values or predicates changed. |
| `crates/flamewm-assistant/src/host.rs:203-253`, `render.rs:173-217` | Tests lived in one `lib.rs` module far from the code they exercise. | Moved each test with its code (`cancelled_proxy_probe`, `api_key`, `speech_flags`, `fallback_list` to `host`; `blank_text`, both `accent`, `pretty_model`, `model_label` to `render`); `lib.rs` test module removed. | UNBUILT — no test body changed. |
| `crates/flamewm-assistant/src/lib.rs` (`wc -l`) | 1330 lines before. | 895 lines after (−435, −32.7%); whole-responsibility moves, facade keeps public API. Precedent: `.vendor/smithay-master/src/desktop/wayland/popup/mod.rs:1-4` (`mod grab; mod manager; pub use grab::*; pub use manager::*;`). | UNBUILT — shrink measured with `wc -l`; build/tests left to orchestrator. |

PASS — the named file shrank by 435 lines (32.7%, above the 30% target) through two whole-responsibility moves behind the unchanged public facade, with tests moved with their code and every painting statement copied verbatim. All six rows are marked UNBUILT because the shared-checkout brief forbids `git`, `cargo`, builds and tests; residual risk is limited to import and `pub(crate)` wiring, which the orchestrator build will confirm.
