V21-OPEN
# L146-widgets-idle

## Ownership
May edit crates/flamewm-desktop/src/widgets/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Desktop widgets: no timers when a widget is hidden/covered or its data is unchanged; one shared tick source.

## Evidence

- `Cargo.toml:5-8`: workspace is 0.2.48, Rust 2024, MSRV 1.89. `scripts/version` was read but not run because it invokes Python, which this brief forbids.
- `crates/flamewm-desktop/src/widgets/sampling.rs:46-140`: one `arm` pass derives only the needed wall-clock, stat, and uptime deadlines and arms the shared `WakeDeadline` to their minimum. With no matching widget, the corresponding deadline is `None`.
- `crates/flamewm-desktop/src/widgets/lifecycle.rs:54-119`: covered/game-mode obscuring clears deadlines and the wake; resume samples and synchronizes once. Polling exits while obscured and does nothing before a due deadline.
- `crates/flamewm-desktop/src/widgets/render.rs:139-285`: obscured sync is skipped; unchanged sync keys return before document writes; sample/time changes update only affected cards.
- `crates/flamewm-desktop/src/widgets/samples.rs:76-85, 145-193`: sample generation changes only when drawn values change; periodic history sampling still advances visible graphs.
- `.vendor/LingmoOS-main/core32/applets/digital-clock/package/contents/ui/DigitalClock.qml:1-25`: inspected the local digital-clock reference; it did not establish an applicable improvement to this Rust sampling/lifecycle path. Revision and license were not established; no reference code was used.
- Route: FlameWM source-first, Rust systems, semantic modularization, reference mining; also loaded lean-code and no-adhoc-scripts. Scope owner is `crates/flamewm-desktop/src/widgets/**`. No architecture exception or dependency change is needed.

## Outcome

- Status: partial (source review complete; no production change justified).
- Files changed:
  - `docs/fusion/v21-units/L146-widgets-idle.md` — records the source evidence, outcome, blockers, and future acceptance observations.
- Blockers: no source-confirmed defect in the assigned mission was found. The existing implementation already gates deadlines by live widget needs, shares one wake deadline, suspends while obscured, and avoids sync writes for unchanged content. The brief forbids verification, so build/runtime behavior remains unverified.
- Next worst source-confirmed problem found: none within the owned widget paths. The four-second procfs sampling and history advancement are required to keep visible live statistics/graphs current; reducing that cadence would violate the visible-cadence constraint.
- Future acceptance observations (not tests): confirm by direct runtime evidence that widgets cease scheduling while covered/game-mode obscured, resume with one fresh sample, and keep visible clock/stat/graph updates at their configured cadence; unchanged sampled values should not cause a document repaint, while changed graph history should.

## Source-only recheck

- Status: partial; no useful production change was justified, so `V21-OPEN` remains.
- Files changed: `docs/fusion/v21-units/L146-widgets-idle.md` — records this source-only recheck.
- Current source reconfirmed the shared minimum-deadline wake in `sampling.rs:46-140`, visibility suspension/resume and due-only poll in `lifecycle.rs:50-119`, and unchanged-key short-circuit in `render.rs:139-190`. Sampling is derived from actual widget kinds/placeholders; history remains updated at the needed cadence.
- Scope review found no source-confirmed worse idle-cost defect in `crates/flamewm-desktop/src/widgets/**`. The procfs sampling cadence and visible graph history must not be reduced. The local DigitalClock reference was inspected at `.vendor/LingmoOS-main/core32/applets/digital-clock/package/contents/ui/DigitalClock.qml`; it supplies no applicable Rust sampling mechanism. Revision/license provenance is unresolved; no reference code was used.
- Blockers: runtime/build verification is forbidden by this brief. `scripts/version` is a Python wrapper, so it was read but not run.
- Next worst problem found: none source-confirmed within owned paths.
- Future acceptance observations (not tests): fresh runtime evidence should confirm no widget wake while covered, a single fresh resume sample, visible cadence preservation, and no document write for unchanged rendered values.
