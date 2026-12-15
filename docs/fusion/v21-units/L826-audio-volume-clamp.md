V21-DONE
# L826 audio-helper volume clamp

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol, trait bound and import exists, and guard every arithmetic. No builds/tests/git. Smallest coherent change (under ~30 changed lines, 2 files max). Do NOT change signatures/return types of any fn, rewrite working code paths, tested comparators, constants, existing key semantics; do NOT edit ui/*.html pinned by the render-compiler; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing and why it is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-audio-helper: verify volume set requests are clamped to the allowed max (boost limit) before sending to the backend; add clamp at the handler only if missing.

## Evidence before implementation
- `crates/flamewm-audio-helper/src/session.rs:83-98` parses volume requests and currently drops values above `MAX_VOLUME_PERCENT` without sending them to the backend. This means the helper handler rejects rather than clamps the requested level.
- `crates/flamewm-api/src/system.rs:3-7,410-415` defines the shared 150-percent bound and a mutable `u8` volume field, so applying `.min(MAX_VOLUME_PERCENT)` preserves the action identity/generations and keeps the percent within the existing boost cap.
- `crates/flamewm-integrations-linux/src/pulse.rs:1209-1221` also clamps at the PulseAudio conversion boundary, but that backend guard does not fulfill the helper-handler contract.
- Reference scan: no local `.vendor` files were found (`.vendor/**/*`); no upstream precedent was used.

## Completion
- Status: landed (source-only; unverified).
- Files changed:
  - `crates/flamewm-audio-helper/src/session.rs` — clamp parsed volume requests to the shared maximum before dispatching to the backend.
  - `docs/fusion/v21-units/L826-audio-volume-clamp.md` — record source evidence, status, and future acceptance observations.
- Blockers: compilation and tests are prohibited by the task brief; formatter was not run.
- Next worst source-confirmed problems found: none within this bounded audio-helper clamp task.
- Future acceptance observations (not tests): submit a request above 150 percent and observe that the backend receives 150 percent; confirm requests at or below the maximum retain their exact requested percent and continue to reconcile the backend snapshot.
