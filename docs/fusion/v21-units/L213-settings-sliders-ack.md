V21-OPEN
# L213-settings-sliders-ack

## Ownership
May edit crates/flamewm-settings/src/sliders.rs and app_impl_*.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Settings sliders: send value on release plus throttled drags, show pending state until ack, revert on error; cite file:line.

## Evidence

## Status: partial

- No production code changed: the current implementation already has throttled drag writes, an unconditional trailing release write, preview retention while writes are pending, acknowledgement reconciliation, and rollback/resync on failure (`crates/flamewm-settings/src/app_impl_1.rs:324-420,423-487,492-590`).
- The worker owns its control connection, batches queued writes and returns each outcome to the UI thread (`crates/flamewm-settings/src/control.rs:129-199`); runtime starts it (`crates/flamewm-settings/src/runtime.rs:24`), and background polling applies replies (`crates/flamewm-settings/src/app_impl_1.rs:885-923`).
- Slider preview is projected on every motion while authoritative writes are coalesced; final release cannot be throttled (`crates/flamewm-settings/src/app_impl_1.rs:343-362,396-420,423-475`). Acknowledgements remove only exact key/value matches; failed writes refresh authoritative settings and surface the error (`crates/flamewm-settings/src/app_impl_1.rs:541-590`).
- Files changed: `docs/fusion/v21-units/L213-settings-sliders-ack.md` — records source findings and verification limits.
- Blockers: no source-confirmed defect in the assigned mechanism to repair. No runtime/build verification is permitted. `scripts/version` invokes Python, which is forbidden; workspace version was not executed. `.vendor/**` lookup returned no local reference files.
- Next worst source-confirmed problem: none established within this narrow assignment; verify the pending/rejection visuals in both backends during the future authorized mixer/settings acceptance pass.
- Future acceptance observations: drag visibly previews immediately; intermediate writes are coalesced; release sends the final value once; pending preview remains until the matching acknowledgement; rejected values restore authoritative state and show an error; external updates and stale acknowledgements do not leave pending state stuck.
