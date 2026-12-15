V21-DONE
# L411 complete SetDefaultOutput wiring (finish uncommitted L402 work)

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Do NOT revert or rewrite the existing uncommitted L402 edits (api AudioDefaultOutputAction, SystemAction::SetDefaultOutput, audio-helper, audio_protocol, audio_helper.rs, pulse.rs, shell audio.rs/audio_input.rs/projection/audio.rs, ui/shell/audio.html). Complete every site the new variant needs.

## Mission
SystemAction::SetDefaultOutput(AudioDefaultOutputAction{endpoint_id,generation,server_generation}) was added but not handled everywhere. rg every exhaustive match / handler of SystemAction::SetMute and add the sibling arm: crates/flamewm-control-wire/src/action.rs (decode near line 163 and encode near 358; follow the SetMute field encoding exactly, optional tests untouched), crates/flamewm-platform/src/system.rs (validate arm near 215 and the audio-action list near 812: reject unknown endpoint ids / stale generation like SetMute), crates/flamewm-control-core/src/mutations.rs (near 85), crates/flamewm-wm-wayland/src/control/service.rs (near 152: call the audio backend like set_mute), and verify crates/flamewm-integrations-linux/src/pulse.rs set_default_output compiles against its callers (check signature and that PulseAudio set-default-sink is issued by sink index/name resolved from endpoint_id). Also grep tests that build exhaustive matches on SystemAction. Append Status, changed paths, next to this file; V21-DONE only if every site is handled.

## Outcome

- Status: landed (source-only; compilation and tests are forbidden by this brief).
- Changed paths:
  - `crates/flamewm-control-wire/src/action.rs` — added SetDefaultOutput decode/encode including endpoint and both generation fields.
  - `crates/flamewm-platform/src/system.rs` — validates current audio generations and requires a present sink endpoint; includes the action in the audio revision-fence bypass.
  - `crates/flamewm-control-core/src/mutations.rs` — retries only while both audio generations still match.
  - `crates/flamewm-wm-wayland/src/control/service.rs` — forwards to the existing audio helper and reports an unavailable helper.
  - `docs/fusion/v21-units/L411-default-output-wiring.md` — recorded completion evidence and deferred acceptance.
- Blockers: compile/link and test verification are explicitly prohibited; Rust method compatibility remains unverified.
- Next worst source-confirmed problem: the existing audio wire round-trip fixture covers volume and mute but not SetDefaultOutput; no test was added per the task brief and test prohibition.
- Future acceptance observations: round-trip SetDefaultOutput endpoint/generation/server-generation/revision fields; reject stale generations and absent/non-sink IDs; confirm X11 and Wayland each route selection to PulseAudio's default-sink operation and observe resulting snapshot/default marker.
- Evidence: current PulseAudio implementation resolves `endpoint_id` to a sink snapshot's name and issues `set_default_sink`; X11 calls `set_default_output`, and the audio-helper adapter delegates to its backend. Source search found no additional exhaustive SetMute handler requiring this sibling arm; tests found only action construction, not exhaustive matches.
