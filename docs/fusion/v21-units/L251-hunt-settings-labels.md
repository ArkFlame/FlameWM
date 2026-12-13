V21-PARTIAL
# L251-hunt-settings-labels

## Ownership
May edit crates/flamewm-settings/src/labels.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in settings label/format helpers. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Status: PARTIAL / OPEN. No edits to `labels.rs`: source review substantiated only one defect, and the brief requires three concrete defects rather than speculative fixes.
- Scope/callers: `crates/flamewm-settings/src/labels.rs` (whole file); refresh label flows to display-mode rows (`app_impl_3.rs:851`) and output summary (`app_impl_2.rs:1139`). `DisplayMode.refresh_millihz` is signed (`crates/flamewm-api/src/display.rs:4-9`); X11 display projection uses zero for invalid timing (`crates/flamewm-x11-desktop/src/shared.rs:132`).
- Substantiated defect: `labels.rs:17-22`, input `59999` produces `60.00 Hz` because two-decimal rounding displays a rate above 59.995 Hz as 60 Hz, which falsely suggests a whole-Hz rate while `60_000` is specially rendered as `60 Hz`. Preserve precise millihertz or explicitly show that the value is approximate; no safe choice is implied by existing code, so left unchanged.
- Other helpers (`font_size_label`, path basename labels, API-key masking) showed no concrete defect from their callers and available contracts. No other failing input was substantiated; three-fix requirement remains blocked rather than guessed.
- Reference-first: `.vendor` search found no relevant settings-label precedent; only unrelated refresh-rate definitions. No vendor behavior adopted.
- Route: source-first and Rust-systems skills loaded; reference-mining loaded for the reference search. No tests/build/git commands run, per source-only constraints.
