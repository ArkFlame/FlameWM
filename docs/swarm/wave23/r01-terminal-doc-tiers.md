# r01-terminal-doc-tiers
STATUS: DONE

Target: shrink flamewm-terminal's release binary (14,385,136 B at opt-level s) by cutting the pre-baked UI documents (~0.7 + 2.3 + 6.9 MB, crates/flamewm-terminal/build.rs:46-65, src/pool.rs:14-25, src/main.rs). Read-only FEASIBILITY STUDY: no edits outside this file.
Questions to answer with file:line evidence:
1. Is tier N's document structurally a prefix/repeat of tier N-1 (same per-slot node shape, only slot count differs)? Show the evidence from build.rs.
2. Could the doc be generated at runtime from a small template (one slot node + count) instead of embedding bytes? Cost: decode times are 2/9/23 ms per tier, so runtime generation must stay in that budget. Name the exact fn that would build it and whether flamewm-render-compiler would have to become a runtime dependency (check Cargo.toml; a new runtime dep is a cost).
3. Could the three tiers share one embedded document with the unused slots left unallocated (lazy run-node allocation)? Say what pool.rs would need.
4. Give the smallest change you recommend with estimated bytes saved (compute from the embedded sizes, e.g. via the build.rs output sizes), and the exact risk to resize/paint behavior.
Precedent: cite a .vendor/ file or say none exists. Never run cargo/git/python.

## Result
STARTED

| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `crates/flamewm-terminal/build.rs:46-63`; `src/pool.rs:14-24` | Each tier compiles a `span.run` with a text placeholder for every `(row, slot)`; each row uses identical node shape, but row/run counts both increase and nested row-first ordering means higher tiers are not strict byte/node prefixes. | No production change (UNBUILT). | Treating them as prefixes would misaddress row/slot IDs. |
| `crates/flamewm-render-compiler/src/compile.rs:48-58`; `crates/flamewm-terminal/Cargo.toml:24-25` | Runtime generation could call `compile_str(html, css, CompileOptions::default())` (with an inline template and CSS), but it compiles a document, not just a slot; measured build-time decode figures are 2/9/23 ms and do not establish runtime compile time. The compiler is build-only today and would need to move to runtime dependencies. | No production change (UNBUILT). | Runtime compilation may exceed those budgets and adds compiler code/dependencies to the binary. |
| `crates/flamewm-terminal/src/pool.rs:5,14-24`; `src/main.rs:175-180,252-259`; `crates/flamewm-render-core/src/model/document.rs:60-66` | A shared maximum-tier document cannot have unused run nodes left unallocated: `CompiledDocument` stores a complete `Vec<CompiledNode>`, and resize tier changes currently replace the document. `pool.rs` would need capacity independent of active tier and projection limited to active rows/slots; lazy allocation additionally needs a supported node insertion mechanism. | No production change (UNBUILT). | Keeping the maximum pool active would retain more node state and could alter resize/paint cost and clipping; lazy allocation is not available through the current document shape. |
| `crates/flamewm-terminal/build.rs:46-65`; `src/main.rs:29-35,175-177`; `src/pool.rs:14-24` | Smallest recommendation: embed only the largest tier and use it for all sizes, removing the two smaller embeds. Estimated saving is about 3.0 MB from the brief's approximate 0.7 + 2.3 MB tiers; exact generated `.rwr` lengths were unavailable without building. | No production change; recommendation only (UNBUILT). | Resize no longer swaps to a smaller document; the maximum 96×192 pool remains resident and projected/painted, potentially increasing work at small sizes. |
| `.vendor/` | No vendor precedent found (the checkout contains no `.vendor` files). | No change (UNBUILT). | No upstream precedent was available. |

PARTIAL — Feasibility findings are recorded, but exact embedded byte lengths and runtime compile timing are unverified because builds are prohibited by the brief. No production files were changed; all findings and recommendations are UNBUILT.
