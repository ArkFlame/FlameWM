V21-DONE
# L402 mixer devices applications tabs

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles or coalescing; never change constants or strings asserted by existing tests (rg tests first); never discard error text; update every struct literal when adding a field. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit and reuse existing tokens/classes only. If the feature already exists, say exactly where (file:line) and pick the nearest missing sub-feature instead. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell volume popup + ui/shell volume html: verify Devices|Applications tabs exist with per-app rows (volume, mute). If missing, add the tab switch (action volume.tab.devices/apps) and projection using existing row tokens. If present, implement default-output switch row per device.

Status: landed (source-only; unverified).

Files changed:
- `crates/flamewm-api/src/system.rs` — typed default-output selection action.
- `crates/flamewm-integrations-linux/src/audio_protocol.rs` — helper request encoding and parsing.
- `crates/flamewm-integrations-linux/src/audio_helper.rs` — enqueue default-output requests.
- `crates/flamewm-audio-helper/src/session.rs` — dispatch action through backend contract.
- `crates/flamewm-audio-helper/src/main.rs` — delegate to PulseAudio adapter.
- `crates/flamewm-integrations-linux/src/pulse.rs` — validate endpoint generations and request default sink.
- `crates/flamewm-wm-x11/src/runtime/mod.rs` — route action to audio helper.
- `crates/flamewm-integrations-linux/src/lib.rs` — explicitly reject unsupported D-Bus path.
- `crates/flamewm-shell/src/taskbar/status/audio.rs` — build default-output request for a non-default sink.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs` — dispatch projected row action.
- `crates/flamewm-shell/src/projection/audio.rs` — show selection control for eligible device rows.
- `ui/shell/audio.html` — add per-row output selector, including slot 1 required by projection.
- `.agents/runtime/L402.evidence.md` — implementation evidence and future acceptance notes.

Blockers: no compilation, tests, or runtime checks permitted; static integration review cannot establish compile or behavior correctness.

Next worst problems found: verify the new default-output action and template/projection integration; UI control styling is minimal.

Future acceptance observations: exercise every visible output row, including slot 1, confirm unavailable/stale IDs are rejected, and verify snapshots reflect the selected default sink after the helper callback.
