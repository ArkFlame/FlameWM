# L49 shared-owner audio capability request

## Source evidence

- `crates/flamewm-integrations-linux/src/pulse.rs` collects endpoint `SinkInfo` and `SourceInfo` into `AudioEndpointSnapshot` using only identity, name/description, volume, mute, and default state (`sink_endpoint`, `source_endpoint`). No route/profile fields or selection operation are present.
- `crates/flamewm-api/src/system.rs` defines `AudioEndpointSnapshot` with those same fields only; the helper protocol's endpoint record transports only those fields.
- `crates/flamewm-shell/src/taskbar/status/audio.rs` and the active `ui/shell/audio.html` have no profile picker or meter demand action. The source tree has no audio meter/test support path.

## Required shared changes

1. Extend the authoritative `flamewm-api` audio endpoint DTO with stable, backend-provided selectable route/profile identities and labels plus active identity; represent unsupported/unavailable separately from an empty supported list.
2. In `flamewm-integrations-linux` Pulse owner, populate choices and active value only from real PulseAudio/PipeWire-exposed backend data, and implement generation/identity-checked asynchronous selection. Carry these fields through `audio_protocol.rs` and the helper; consume through shell snapshot/projection and Devices UI.
3. Define a typed meter-demand lifecycle in the owning helper/controller contract and expose level data only when the mixer is visible and demanded. Add backend sampling only where supported by existing API; stop/ignore samples when demand ends and on disconnect. Wire the UI demand transitions without synthetic values.

## Ownership boundary

This unit can update audio protocol fields, `flamewm-shell/src/taskbar/status/audio.rs`, and `projection/audio.rs`, but not the API DTO, Pulse backend owner, helper lifecycle, or UI template. Those owners must land the contract and backend support first; do not infer route/profile behavior from endpoint names or synthesize meter data.
