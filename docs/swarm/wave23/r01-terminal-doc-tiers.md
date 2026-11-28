# r01-terminal-doc-tiers
STATUS: OPEN

Target: shrink flamewm-terminal's release binary (14,385,136 B at opt-level s) by cutting the pre-baked UI documents (~0.7 + 2.3 + 6.9 MB, crates/flamewm-terminal/build.rs:46-65, src/pool.rs:14-25, src/main.rs). Read-only FEASIBILITY STUDY: no edits outside this file.
Questions to answer with file:line evidence:
1. Is tier N's document structurally a prefix/repeat of tier N-1 (same per-slot node shape, only slot count differs)? Show the evidence from build.rs.
2. Could the doc be generated at runtime from a small template (one slot node + count) instead of embedding bytes? Cost: decode times are 2/9/23 ms per tier, so runtime generation must stay in that budget. Name the exact fn that would build it and whether flamewm-render-compiler would have to become a runtime dependency (check Cargo.toml; a new runtime dep is a cost).
3. Could the three tiers share one embedded document with the unused slots left unallocated (lazy run-node allocation)? Say what pool.rs would need.
4. Give the smallest change you recommend with estimated bytes saved (compute from the embedded sizes, e.g. via the build.rs output sizes), and the exact risk to resize/paint behavior.
Precedent: cite a .vendor/ file or say none exists. Never run cargo/git/python.

## Result
