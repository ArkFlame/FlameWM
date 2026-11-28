# i05-split-shell-core-lib
STATUS: DONE

Split crates/flamewm-shell-core/src/lib.rs (1322 lines).

Target: measured `wc -l` shrink of the named file by at least 30% via whole-responsibility moves into sibling modules (facade keeps pub API); tests move with their code. Cite a .vendor/ precedent for the facade pattern (e.g. .vendor/smithay-master/src/desktop/wayland/popup/mod.rs).

## Result

| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-shell-core/src/calendar.rs:1` | Calendar responsibility (`CalendarMonth`, `CalendarCell`, `CalendarGrid`, Gregorian helpers, pub `shift_month`) lived at `lib.rs:267-347,360-424`; `wifi_icon` correctly left with status views. | Moved the whole block plus its 6 tests into a new sibling module; source copied verbatim from the root. | UNBUILT — root re-export must keep `flamewm_shell_core::{shift_month, Calendar*}` paths live. |
| `crates/flamewm-shell-core/src/tasks.rs:1` | Task projection responsibility (`TaskVisualState`, `task_visual_states*`, `TaskClickAction`, `task_click_action`) lived at `lib.rs:608-732`. | Moved the whole block plus its 9 `task_output` tests into a new sibling module; `use super::super::*` now resolves to the tasks module. | UNBUILT — nested test module path change needs compiler confirmation. |
| `crates/flamewm-shell-core/src/lib.rs:17-18,30-33` | Root had no facade and still imported 9 names used only by the moved code. | Added `mod calendar; mod tasks;` and `pub use calendar::*; pub use tasks::*;`, pruned 9 names that were only used by the moved code across 5 import statements; kept `wifi_icon` and all other responsibilities in place. | UNBUILT — glob re-export name collisions checked statically (none), not compiled. |

Precedent: `.vendor/smithay-master/src/desktop/wayland/popup/mod.rs` declares `mod grab; mod manager;` then `pub use grab::*; pub use manager::*;` — the same facade keeps the module's public API stable while implementation moves. Measurement: `wc -l` of `lib.rs` went 1322 -> 721 (601 lines, 45.5% shrink, target >= 30%). Test inventory preserved: 36 total (21 root + 6 calendar + 9 tasks). No production behavior or pixel-affecting constant changed; no files outside this unit's ownership were reformatted.

PASS — both whole responsibilities and their tests are in sibling modules, the crate-root public API is preserved through the facade, and the measured shrink exceeds the target; all three edits are marked UNBUILT because the brief forbids `cargo`/builds, so compile, clippy and test execution are deferred to the orchestrator.
