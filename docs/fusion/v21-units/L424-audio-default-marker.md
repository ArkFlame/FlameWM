V21-DONE
# L424 volume popup device default marker

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles, coalescing, or change existing feature semantics; never change constants or strings asserted by existing tests (rg tests first); never discard error text; when adding an enum variant or struct field rg EVERY exhaustive match/struct literal/import and update it. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit; reuse existing tokens/classes. Do not refactor without behavior change. If the feature already exists say where (file:line) and pick the nearest missing sub-feature. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
ui/shell/audio.html + crates/flamewm-shell/src/projection/audio.rs: the default output row must show a clear default marker (check icon or label) distinct from the new star set-default button, driven by endpoint.is_default. Verify existing and add only what is missing.

## Evidence

- `crates/flamewm-shell/src/taskbar/status/audio.rs:555-575`: `RowSource::from_endpoint` maps `endpoint.is_default` to `selected`.
- `crates/flamewm-shell/src/projection/audio.rs:126-139`: projection appends visible ` · Default` to selected endpoint labels; the separate star action is visible only for non-default output sinks.
- `ui/shell/audio.html:26,59,71,83,95`: the set-default star has its own button and action, separate from the row label.
- No relevant audio-device marker precedent was identified in the inspected `.vendor` search results; no external precedent informed implementation.

## Status

- Status: partial — the requested default-output marker is already present and correctly data-driven; no source defect to fix without adding a redundant marker.
- Files changed: this unit record only — records source evidence and why no production change was warranted.
- Blockers: none; task outcome exists in current source.
- Next worst problem found: none source-confirmed within this marker path.
- Future acceptance observations (not tests): confirm the default output label is perceptibly distinct from the star action in both supported backends, and follows default-device changes.
- Hot path reviewed: `RowSource::from_endpoint`, `project_audio_full`, `audio_projection_digest`, and the existing Devices-tab projection assertions.
- Verification: source inspection only. No build or tests run, as required.
