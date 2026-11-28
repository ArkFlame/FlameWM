# r01: lazy CompiledNode decode in render-core codec

Target: lower idle RSS of tier-heavy apps (terminal doc tiers, explorer) by not materialising every CompiledNode at decode.
Evidence so far: `crates/flamewm-render-core/src/codec.rs:166` decodes all `node_count` nodes into one Vec up front.
Step 1 (measurement only, no behaviour change): per-tier decoded node count and bytes (`size_of::<CompiledNode>() * count`) logged under an env gate; report in ## Result.
Step 2 only if step 1 shows >1 MB of nodes never painted on first frame: decode on demand behind the existing CompiledDocument accessors.
Reference: `.vendor/` has no direct analogue; cite the closest lazy-load precedent found (rg `lazy` in .vendor/servo* or similar) before step 2.
Acceptance: byte-identical render output, idle RSS delta reported by scripts/measure-idle.
Workers: no git/cargo.
## Result
