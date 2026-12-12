# L120 shared-hub request

Owned landing done by this unit: `audio.slot.<n>.boost` row action, per-row slider
cap helpers (`row_is_input`, `row_max_percent`, `row_slider_spec`,
`boost_request`), allocation-free Devices ordering and count helpers in
`crates/flamewm-shell/src/taskbar/status/audio.rs`, host routing in
`crates/flamewm-shell/src/quick_controls/host/audio_input.rs`, and the
`audio-slot-<n>-boost` control in `ui/shell/audio.html`. The items below are in
shared files owned by other units/parent and must be applied there.

## 1. Mixer projection uses the per-row cap

File: `crates/flamewm-shell/src/projection/audio.rs`, inside `project_audio_full`
(currently `let spec = settings.slider_spec(row.volume_percent);`, around line 121).

Requested change:

```rust
let spec = crate::taskbar::status::audio::row_slider_spec(settings, row, row.volume_percent);
```

Why: input (source) rows now carry the full explicit boost range
(`MAX_VOLUME_PERCENT`) while output rows keep the raise-maximum setting, so the
fill/thumb/`aria-valuemax` and the pointer/keyboard routing share one cap
formula. `audio_projection_digest` needs no field change: it already hashes
`settings.raise_maximum` and each row's `id` and `volume_percent`, which fully
determine the per-row cap.

Also in the same loop, after the mute icon visibility block, gate the new boost
control to input rows so it matches the mission (input device boost):

```rust
slot_id.truncate(base);
slot_id.push_str("-boost");
document.visible(&slot_id, is_input)?;
```

`is_input` is already computed in that loop (`row.id.starts_with("endpoint:source:")`);
it should call `crate::taskbar::status::audio::row_is_input(row)` instead of the
inline prefix test so there is one owner of the identity rule.

## 2. In-process popup row step and boost use the same cap

File: `crates/flamewm-shell/src/app/control.rs`, around lines 585-605. The
`up`/`down` branch uses `self.audio_settings.max_percent()` and
`clamp_percent`, and has no `boost` arm, while `ui/shell/audio.html` is shared by
this in-process popup and the quick-controls helper. Requested change: compute
`let cap = flamewm_shell::taskbar::status::audio::row_max_percent(self.audio_settings, &row);`,
use `.min(cap)` for both directions, and add the same explicit boost arm:

```rust
"boost" => flamewm_shell::taskbar::status::audio::boost_request(&snapshot.system, &row),
```

Without this, the boost control exists in this popup but does nothing, and the
same input row steps to 150 in the quick-controls popup but stops at 100 here.

## 3. Per-app output routing backend contract

The mission asks for a per-app output routing menu action, but no audio request
can move a stream today: `AudioRequest` is only `Get | Volume | Mute`
(`crates/flamewm-integrations-linux/src/audio_protocol.rs`), `AudioTarget` has no
route payload, and `flamewm-audio-helper` owns libpulse. A menu that cannot move
the stream would be a fake control, so the shell UI must wait for this chain.
Requested minimal contract:

1. `flamewm-api` (`src/system.rs`):

   ```rust
   #[derive(Debug, Clone, Copy, PartialEq, Eq)]
   pub struct AudioRouteAction {
       pub stream_id: u32,
       pub endpoint_id: u32,
       pub endpoint_kind: AudioEndpointKind,
       pub generation: u64,
       pub server_generation: u64,
   }
   ```

   plus `SystemAction::SetAudioRoute(AudioRouteAction)`.

2. `flamewm-control-wire` (`src/action.rs`): encode/decode member
   `SetAudioRoute` with `[U32 stream_id, U32 endpoint_id, String endpoint_kind,
   U64 generation, U64 server_generation, U64 expected_revision]`, reusing
   `audio_endpoint_kind_name` for the kind token.

3. `flamewm-platform` (`src/system.rs`): validate the audio generation pair like
   `SetVolume`, require the stream id and the endpoint id/kind to exist in the
   current snapshot, then call the audio helper's route method.

4. `flamewm-integrations-linux` (`src/audio_protocol.rs`, `src/audio_helper.rs`):
   request line `route stream:<id> <sink|source>:<id> <generation> <server_generation>`,
   parsed into `AudioRequest::Route(AudioRouteAction)`; helper client
   `set_route`.

5. `flamewm-audio-helper`: add `Backend::move_stream(&self, action)` with a
   `serve` arm that reconciles after the write, and implement it with
   `pa_context_move_sink_input_by_index` for playback streams and
   `pa_context_move_source_output_by_index` for recording streams (sink and
   source indexes are separate namespaces, hence `endpoint_kind`).

6. Shell UI after the chain lands: the Applications row gets a route action that
   opens a list of output endpoints from `snapshot.audio.endpoints()` filtered to
   `AudioEndpointKind::Sink`; each entry is `audio.slot.<n>.route.<endpoint-id>`,
   resolved by the host into `SetAudioRoute` with the stream id of the projected
   row and the current audio generations. Recording streams route to
   `Source` endpoints. No entry is shown when the stream or target list is
   missing.

No `.vendor` reference for a mixer was present in this checkout (`plasma-pa` is
not part of `plasma-desktop`/`plasma-workspace`), so no upstream code was copied.
