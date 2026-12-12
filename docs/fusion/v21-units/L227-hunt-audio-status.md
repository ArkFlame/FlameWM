V21-OPEN
# L227-hunt-audio-status

## Ownership
May edit crates/flamewm-shell/src/taskbar/status/audio.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in taskbar status audio.rs (slider mapping, boost, row ordering, mute). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Route: audio mixer/status defect hunt; required skills loaded: `no-adhoc-scripts`, `flamewm-source-first`, `flamewm-rust-systems`.
- Read contracts: `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` §§3–12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, and this unit.
- Source trace: `crates/flamewm-shell/src/taskbar/status/audio.rs`; callers in `quick_controls/host/audio_input.rs`, `quick_controls/host/helper_events.rs`, and `projection/audio.rs`; template `ui/shell/audio.html`.
- Reference check: `.vendor/**/plasma-pa/**` contained no files; no upstream precedent used.
- Constraint: version script could not be run because it invokes forbidden Python; no Git or verification command was run.
- Defects fixed:
  - `audio.rs:15`: pagination used three rows although the compiled popup provides four (`audio-slot-1..4`); a four-item model was split across a phantom second page. `AUDIO_SLOT_COUNT` now shares `AUDIO_POPUP_ROWS`.
  - `audio.rs:23`: scroll offsets advanced 84px while each CSS row occupies 84px plus an 8px bottom margin; scrolling one row left the prior row's last 8px onscreen while routing/projection had already advanced. Row pitch now includes the margin (92px).
  - `audio.rs:354-366`: legacy `endpoint:<id>` selected the first matching endpoint, so a source listed before a same-ID sink routed legacy output controls to the microphone. Resolution is now sink-first with source fallback.
- Status: partial (three source-confirmed fixes landed; source-only verification deliberately excluded).
- Files changed:
  - `crates/flamewm-shell/src/taskbar/status/audio.rs` — corrected page capacity, scroll pitch, and legacy duplicate-ID resolution.
  - `docs/fusion/v21-units/L227-hunt-audio-status.md` — recorded route, evidence, defects, and deferred acceptance.
- Blockers: none for source edits; compilation and runtime acceptance are prohibited in this task.
- Next worst problems found: none established within this bounded source review.
- Future acceptance observations (not tests): confirm four-row pagination and aligned row scroll in the popup; verify duplicate sink/source numeric IDs route legacy IDs sink-first; exercise normal and raised-cap sliders, boost, mute and stream/device ordering on X11 and Wayland.
