V21-DONE
# L267-hunt-switcher

## Ownership
May edit crates/flamewm-shell/src/switcher.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in crates/flamewm-shell/src/switcher.rs. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index/arithmetic, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: FlameWM source-first; Rust systems; no-adhoc-scripts; lean-code. Read `AGENTS.md`,
  `scripts/version` (contents only; execution is forbidden by Python restriction),
  `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, V21 handoff sections 3–12,
  `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, and
  `docs/ARCHITECTURE.md`. Workspace version from `Cargo.toml`: 0.2.48.
- `crates/flamewm-shell/src/switcher.rs:117-123`: `Rect::new(i32::MAX, 0, 100, 100)` with
  a 1x1 card overflowed x-centering; placement now computes in i64 and clamps to Rect coordinates.
- `crates/flamewm-shell/src/switcher.rs:322-327`: a thumbnail with `width = height = u32::MAX`
  overflowed u64 while computing RGBA byte length; checked multiplication rejects it.
- `crates/flamewm-shell/src/switcher.rs:653-666`: 20 entries with `selected = usize::MAX`
  placed highlight past rendered rows; it now clamps to the last available entry.
- Vendor reference: none consulted; the defects were direct arithmetic/indexing issues in the
  assigned live source and needed no behavior precedent.

## Completion

- Status: landed.
- Files changed:
  - `crates/flamewm-shell/src/switcher.rs` — guard placement arithmetic, thumbnail byte-size
    arithmetic, and out-of-range selection highlight.
  - `docs/fusion/v21-units/L267-hunt-switcher.md` — record source evidence and completion.
- Blockers: no source-only blockers; compilation and all verification are prohibited.
- Next worst problems found: none established in the bounded inspection.
- Future acceptance observations: exercise extreme output coordinates, maximal thumbnail
  dimensions with short buffers, and selections beyond/at the end of entry lists; verify valid
  centered placement, no malformed image, and highlight remains within visible rows.
