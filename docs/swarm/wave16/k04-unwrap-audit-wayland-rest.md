# k04-unwrap-audit-wayland-rest
STATUS: PARTIAL

rg non-test unwrap()/expect( in crates/flamewm-wm-wayland/src (state/, render/, drm/) and crates/flamewm-render-x11/src; fix up to 10 reachable from runtime input, each with a test.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change.

## Result
| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-render-x11/src/app/scroll.rs:776` | Search exposed `.expect("edit run text")`; runtime reachability and invariant were not confirmed. | None; production edits and tests were not safe without inspecting full owning function and test contract. UNBUILT | Candidate panic remains. |
| `crates/flamewm-render-x11/src/config.rs:463,468,495`; `crates/flamewm-render-x11/src/backdrop.rs:276`; `crates/flamewm-render-x11/src/lamp.rs:466` | Search surfaced unwrap locations, but complete matches and reachable input paths were not reliably available for classification. | None. UNBUILT | Other reported unwraps may be unreachable/test-only or input-reachable. |
| `.vendor/` | No concrete precedent path was available from the bounded reference search. | None. UNBUILT | Precedent requirement unmet. |

PARTIAL: Began the audit, but could not safely identify and verify a production fix plus regression test from the evidence available. No production behavior or visuals changed; no build or tests were run per brief. Follow-up must inspect complete candidate functions/tests and locate a concrete vendor precedent before editing.
