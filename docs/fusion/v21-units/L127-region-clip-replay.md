V21-OPEN
# L127-region-clip-replay

## Ownership
May edit crates/flamewm-render-x11/src/app/render/paint_region.rs. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Region painter replays the whole command list per clip (see L117 note): cull commands whose bounds do not intersect the clip before replay; keep clip order and push/pop pairing intact.

## Evidence

- Route: `flamewm-source-first`, `flamewm-reference-mining`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts` loaded. Source-first and Rust systems apply; reference mining was checked but no relevant precedent was needed because the assigned behavior already exists in active source.
- Current source: `crates/flamewm-render-x11/src/app/render/paint_region.rs:245-314` bounds-checks each pixel-producing command against the active region before replay, skips non-intersections, and always replays no-pixel commands to preserve command order and clip-stack pairing. Unsupported bounds fail closed. `region_ops` preserves region order and cleanup behavior (`:35-70`).
- No implementation change: the mission is already present in the assigned source; no additional source defect was confirmed that could be safely fixed within this unit. No reference corpus precedent was incorporated.
- Constraints: brief forbids build/check/test/clippy/run/bench, tests, app/session launch, profiling, Python, sleep polling, Git, and installs. Workspace version was not executed because `scripts/version` invokes prohibited Python; no runtime or build claim is made.

## Status

UNVERIFIED — requested culling behavior is implemented; no permitted verification was run, and the unit remains `V21-OPEN`.

## Files changed

- `docs/fusion/v21-units/L127-region-clip-replay.md` — records existing source evidence and verification limits.

## Blockers

- None for source review. No permitted production change was identified without duplicating the existing implementation.

## Next worst problems found

- None confirmed in the assigned file beyond the intentional full command-list scan needed to evaluate per-command bounds; no evidence established a safe indexed alternative within this unit.

## Future acceptance observations

- Per-region command replay should continue to omit pixel-producing commands whose device-space bounds do not intersect that region.
- Clip/no-pixel commands must remain ordered and replayed to preserve push/pop pairing.
- Unknown command bounds must continue to fail closed; region cleanup and destination-clip reset ordering must remain intact.
- Runtime and build acceptance remain for the parent; neither was performed here.
