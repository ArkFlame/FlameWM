# r01: lazy CompiledNode decode in render-core codec

Target: lower idle RSS of tier-heavy apps (terminal doc tiers, explorer) by not materialising every CompiledNode at decode.
Evidence so far: `crates/flamewm-render-core/src/codec.rs:166` decodes all `node_count` nodes into one Vec up front.
Step 1 (measurement only, no behaviour change): per-tier decoded node count and bytes (`size_of::<CompiledNode>() * count`) logged under an env gate; report in ## Result.
Step 2 only if step 1 shows >1 MB of nodes never painted on first frame: decode on demand behind the existing CompiledDocument accessors.
Reference: `.vendor/` has no direct analogue; cite the closest lazy-load precedent found (rg `lazy` in .vendor/servo* or similar) before step 2.
Acceptance: byte-identical render output, idle RSS delta reported by scripts/measure-idle.
Workers: no git/cargo.
## Result

STATUS: DONE (orchestrator measured; worker stalled twice and was aborted)
Step 1 measurement, .rwr headers in the release OUT_DIRs (nodes = u32 at byte 28; decoded bytes ESTIMATED at 140 B/CompiledNode from the struct layout, not measured):
| doc | file B | nodes | est. decoded B |
| terminal-2 | 7,213,612 | 36,866 | ~5.2 MB |
| terminal-1 | 2,402,636 | 12,290 | ~1.7 MB |
| desktop | 4,783,628 | 5,359 | ~0.75 MB |
| terminal-0 | 750,428 | 3,842 | ~0.54 MB |
| settings | 9,315,976 | 3,430 | ~0.48 MB |
| explorer | 405,412 | 1,374 | ~0.19 MB |
Finding: only terminal tiers exceed 1 MB of decoded nodes, and round 19 already rejected a tier cut (tiers are not prefixes). Strings are already borrowed from the static bytes (`decode_static`) and styles are Arc-shared, so the node Vec is the only eager cost. Step 2 (lazy decode) is NOT justified for any non-terminal doc; for terminal it needs a per-tier measured RSS (scripts/measure-idle with each tier) before any recode.
next: measure real RSS of the terminal at tier 2 vs tier 0 (measured, not estimated) before deciding.
