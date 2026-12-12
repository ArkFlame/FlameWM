V21-DONE
# L06-audio-mixer

## Ownership
Audio and quick controls (crates/flamewm-audio*, quick_controls audio, audio helper).

## Mission
Volume popup Devices|Applications: outputs/inputs with default marker, mute, route/profile, stable stream identity per app, slider coalescing (immediate local preview, latest value + exact final ack, stale generation rejected), demand-gated meter/test, conservative boost, correct percent typing, BT profile handoff with L03. Keep existing hotkeys and per-app taskbar actions in sync.

## Handoff sections
5, 11 (A01-A04)

## Evidence

- Loaded routes: `flamewm-source-first`, `flamewm-rust-systems`, and `no-adhoc-scripts`; handoff sections 5 and 11 (A01-A04).
- Current source inspected: `crates/flamewm-shell/src/quick_controls/host/audio_input.rs`, `host/helper_events.rs`, `host/projection.rs`, `projection/audio.rs`, `taskbar/status/audio.rs`, and `ui/shell/audio.html`.
- Existing audio rows already carry endpoint `selected` state, but audio projection omitted it from both the rendered row and projection digest. The template has a reusable row label and requires no new control or dependency.
- Reference-first check: no local `.vendor/**/plasma-pa/**` files were found; no upstream source was copied or consulted.

## Status: landed

- `crates/flamewm-shell/src/projection/audio.rs` — render the authoritative default endpoint marker and include selection changes in the retained projection digest.
- Blockers: no source blocker. Compilation and tests are prohibited by this task.
- Next worst source-confirmed problems: slider pointer writes are coalesced, but the displayed thumb/value follows backend snapshots rather than an explicit local preview; route/profile selection and live meters are not projected in the current audio template.
- Future acceptance observations (not tests): default output/input markers follow external default-device changes; stable refreshes do not rewrite rows; changed selection redraws the row; long labels remain legible; slider drag preview remains immediate and the final released value is reconciled to backend acknowledgement.
