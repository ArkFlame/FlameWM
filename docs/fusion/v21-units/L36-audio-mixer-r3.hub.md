# L36 shared-owner handoff

The unit needs audio snapshot revision serialized end to end. Update the
`crates/flamewm-integrations-linux/src/audio_protocol.rs` `snapshot` record
from seven to eight fields by appending `revision`, decode it into
`AudioSnapshot.revision`, and update the protocol's canonical fixtures and
compatibility handling. Current taskbar memoization keys `visible_rows` by
this revision, tab, and scroll offset; publishing snapshots with a default or
reused revision can return stale rows.

The current `AudioEndpointSnapshot` only exposes endpoint identity, label,
volume, mute, and default state. It has no profile/route choices or active
profile, and the current Pulse controller snapshot boundary does not supply
them. Extend the authoritative backend model and helper protocol with
per-endpoint available routes/profiles and active profile, then expose a typed
selection action through the existing audio helper/controller path. Project
the picker only for Devices rows using the existing `audio-slot-N` identity;
do not create another backend worker or infer choices from endpoint names.
Reference is `docs/fusion/V21-UI-REFERENCE.html`, line 19: device row includes
a routes/options affordance; its values and actions are explicitly mock data.

The active template `ui/shell/audio.html` has no meter/test control or demand
signal. Add a typed visibility/demand lifecycle before sampling, stop sampling
when hidden or undemanded, and expose only real backend level/test support.
Do not add a synthetic meter.
