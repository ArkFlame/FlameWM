# i03-split-ui-document-template
STATUS: DONE

Split crates/flamewm-ui-document/src/template.rs (1334 lines).

Target: measured `wc -l` shrink of the named file by at least 30% via whole-responsibility moves into sibling modules (facade keeps pub API); tests move with their code. Cite a .vendor/ precedent for the facade pattern (e.g. .vendor/smithay-master/src/desktop/wayland/popup/mod.rs).

## Result

STARTED

Precedent: `.vendor/smithay-master/src/desktop/wayland/popup/mod.rs` declares `mod grab; mod manager;` and keeps its public surface with `pub use grab::*; pub use manager::*;` — a thin facade whose whole responsibilities live in sibling modules. Applied the same shape here.

| file:line | finding | change | risk |
| --- | --- | --- | --- |
| `crates/flamewm-ui-document/src/template.rs:795` | Inline `#[cfg(test)] mod tests { ... }` occupied 795-1334 (539 lines, ~40% of the file); the test-only `rounded_rect_mask_spans` helper at 734-767 belonged to the two mask tests at 1058-1083. | **UNBUILT** — removed the inline test module and mask helper; added `#[cfg(test)] mod tests;` at 760-761. Facade retains all pub API (`UiDocument`, `UiDocumentView`, `UiColor`, `RuntimeImage`, `UiDocumentAccess`, `UiTemplate`, `decode_document`, `KeyboardCapture`); `lib.rs` re-exports untouched. | Low: mechanical move only; facade nonblank content hash-identical to the original. Build and tests not run (forbidden in this pass). |
| `crates/flamewm-ui-document/src/template/tests.rs:1` | `mod tests;` declared in `template.rs` resolves to `src/template/tests.rs`, so a child module keeps `use super::*` access to private items. | **UNBUILT** — created the child module with `use super::*;`, the moved `rounded_rect_mask_spans` helper, and all 17 `#[test]` functions. | Low: `rg` found no references to the moved helper outside `template.rs`; bodies are byte-identical apart from hoisting `use super::*;` to line 1. |

Measured: `wc -l template.rs` 1334 -> 761, a 42.9% shrink (target >= 30%). Test count 17 before and after; nonblank content diff shows only the import hoist. No behavior, style or visual change.

PARTIAL — the split is complete and mechanically verified (42.9% shrink, 17/17 tests preserved, facade API unchanged), but this worker pass forbids builds and tests, so every edit above is UNBUILT; the orchestrator must compile and run `cargo test -p flamewm-ui-document` before merge.
