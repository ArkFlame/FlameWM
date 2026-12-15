# L241 shared-hub request

The assigned path `crates/flamewm-shell/src/audio_host.rs` does not exist in this
checkout. The audio host is split across `quick_controls/host/{audio_input,helper_events,tick,projection,snapshot,run}.rs`
(owned by the mixer units) and `taskbar/status/audio.rs` / `projection/audio.rs`
(owned by other units). This unit cannot edit those paths, so the three
source-confirmed defects found by a read-only hunt are delivered here as exact
changes for the parent to apply and reconcile with the owning units.

Anchors are from the shared checkout at the time of writing; the files were
being edited concurrently, so re-anchor by the quoted context, not by line
number. All snippets are Rust 2024, no new dependency, no new public API surface
outside `pub(crate)`.

## 1. A drag retargets another row after a stream/endpoint refresh

Files: `crates/flamewm-shell/src/quick_controls/host/snapshot.rs`,
`crates/flamewm-shell/src/quick_controls/host/helper_events.rs`,
`crates/flamewm-shell/src/quick_controls/host/audio_input.rs`.

`audio_drag_slot: Option<usize>` is the only drag identity. Every motion event
re-resolves the row by slot (`audio_pointer_request` -> `visible_rows(..).nth(slot)`),
so when a stream starts/stops or an endpoint is unplugged during a drag, the
write goes to whichever row now occupies that slot. The handoff requires the
active drag identity to survive stream list changes and an invalid device to
cancel safely.

### snapshot.rs

After `pub audio_drag_slot: Option<usize>,` add:

```rust
    /// Stable id of the row captured at press; a list refresh cannot retarget the drag.
    pub audio_drag_id: Option<String>,
```

and after `audio_drag_slot: None,` in `QuickControlSnapshot::new` add:

```rust
            audio_drag_id: None,
```

### audio_input.rs

Extract the per-row mapping and add identity-based drag resolution (the current
`audio_pointer_request` body is the tail of the first function):

```rust
/// Stable id of the row at `slot` in the visible window, captured at press so a
/// list refresh cannot retarget the drag to a different row.
pub(crate) fn audio_row_id(snapshot: &QuickControlSnapshot, slot: usize) -> Option<String> {
    crate::taskbar::status::audio::visible_rows(
        &snapshot.system.audio,
        snapshot.audio_tab,
        snapshot.audio_scroll_offset,
    )
    .into_iter()
    .nth(slot)
    .map(|row| row.id)
}

/// Pointer x on the dragged row, resolved by the identity captured at press.
/// `None` when the row left the visible window: the caller cancels the drag
/// instead of writing another row's slider.
pub(crate) fn audio_drag_request(
    snapshot: &QuickControlSnapshot,
    x: f32,
) -> Option<ControlRequest> {
    let id = snapshot.audio_drag_id.as_deref()?;
    let rows = crate::taskbar::status::audio::visible_rows(
        &snapshot.system.audio,
        snapshot.audio_tab,
        snapshot.audio_scroll_offset,
    );
    let row = rows.iter().find(|row| row.id == id)?;
    audio_pointer_request_for_row(snapshot, row, x)
}

/// Pointer x on the slider track -> snapped percent under the row's own cap.
pub(crate) fn audio_pointer_request(
    snapshot: &QuickControlSnapshot,
    slot: usize,
    x: f32,
) -> Option<ControlRequest> {
    let row = crate::taskbar::status::audio::visible_rows(
        &snapshot.system.audio,
        snapshot.audio_tab,
        snapshot.audio_scroll_offset,
    )
    .into_iter()
    .nth(slot)?;
    audio_pointer_request_for_row(snapshot, &row, x)
}

fn audio_pointer_request_for_row(
    snapshot: &QuickControlSnapshot,
    row: &crate::taskbar::status::audio::RowSource,
    x: f32,
) -> Option<ControlRequest> {
    use crate::taskbar::status::audio::{AUDIO_THUMB_SIZE, AUDIO_TRACK_WIDTH, AUDIO_TRACK_X};
    let spec = crate::taskbar::status::audio::row_slider_spec(
        snapshot.audio_settings,
        row,
        row.volume_percent,
    );
    // The knob centre travels inside the track: pointer at knob centre reads back its value.
    let value = flamewm_ui_core::range::RangeState::value_from_pointer(
        spec,
        AUDIO_TRACK_X + AUDIO_THUMB_SIZE / 2.0,
        AUDIO_TRACK_WIDTH - AUDIO_THUMB_SIZE,
        x,
    );
    crate::taskbar::status::audio::system_action_for_row(
        &snapshot.system,
        &row.id,
        Some(value.round() as u8),
        None,
    )
}
```

### helper_events.rs

`audio_drag_flush` ends the drag as well as sending the held value, so every
close path clears the identity:

```rust
    if let Some(request) = snapshot.audio_drag_pending.take() {
        snapshot.audio_drag_sent_at = Some(std::time::Instant::now());
        crate::control_actions::enqueue_action(dispatcher, request);
    }
    // A flush ends the drag: never keep the grabbed row across a close or release.
    snapshot.audio_drag_slot = None;
    snapshot.audio_drag_id = None;
```

Press captures the identity:

```rust
            if let Some((slot, "set")) = audio_slot_command(action) {
                let id = audio_row_id(snapshot, slot);
                snapshot.audio_drag_slot = Some(slot);
                snapshot.audio_drag_id = id;
                let request = audio_pointer_request(snapshot, slot, event.action.x);
                audio_drag_write(snapshot, dispatcher, request);
            }
```

Motion resolves by identity and cancels when the row is gone:

```rust
        ActionPhase::Motion => {
            if snapshot.audio_drag_slot.is_some() {
                // Resolve the pressed row by identity: a stream/endpoint refresh that
                // reorders the list must not move another row's slider.
                match audio_drag_request(snapshot, event.action.x) {
                    Some(request) => audio_drag_write(snapshot, dispatcher, request),
                    None => audio_drag_flush(snapshot, dispatcher),
                }
            }
        }
```

Failing input: two application streams A and B; press A's slider, a new stream
starts and sorts above A, then move the pointer. Before: the motion writes B's
volume. After: A keeps receiving the drag, and if A leaves the window the drag
ends without touching any other row.

## 2. Switching the audio tab keeps a stale focus ring and key base

File: `crates/flamewm-shell/src/quick_controls/host/projection.rs`,
`select_audio_tab`.

`select_network_tab` clears `network_focus`, but `select_audio_tab` only resets
the tab and the scroll offset. `audio_focus_slot` and `audio_key_base` name a row
by slot, so after a tab switch they point at a different row.

```rust
    let changed = snapshot.audio_tab != tab
        || snapshot.audio_scroll_offset != 0
        || snapshot.audio_focus_slot.is_some();
    snapshot.audio_tab = tab;
    snapshot.audio_scroll_offset = 0;
    // Focus names a row by slot; the row under it changes with the tab.
    snapshot.audio_focus_slot = None;
    snapshot.audio_key_base = None;
    changed
```

Failing input: Tab twice onto the second Devices row, click Applications, press
Up. Before: the second application stream's volume changes and the ring paints
on it. After: the first Up only focuses row 0.

## 3. A key repeat steps from a stale target after an external change

Files: `crates/flamewm-shell/src/quick_controls/host/snapshot.rs`,
`crates/flamewm-shell/src/quick_controls/host/audio_input.rs`.

`audio_key_base: Option<(String, u8)>` keeps the last requested percent while
the row id matches, without checking that the projection still shows the value
the step started from. An external volume change that already reached the
projection is ignored by the next key press.

### snapshot.rs

```rust
    /// Row id, projected percent at request time and requested percent of the last
    /// key-driven slider step; cleared with the focus.
    pub audio_key_base: Option<(String, u8, u8)>,
```

### audio_input.rs

At the end of `audio_key_request`:

```rust
    // The projected row lags the request by one helper round trip; the next key steps from
    // here only while the projection still shows the value this step started from.
    snapshot.audio_key_base = Some((row.id, row.volume_percent, percent));
```

`key_base`:

```rust
/// Value a key press steps from: the last keyed target for the same row while the projection
/// still shows the value that step started from, else the projected volume. A repeat before
/// the helper publishes the new level must not re-apply the same step, but an external change
/// that already reached the projection must win over the stale target.
pub(crate) fn key_base(last: Option<&(String, u8, u8)>, row_id: &str, projected: u8) -> u8 {
    match last {
        Some((id, from, percent)) if id == row_id && *from == projected => *percent,
        _ => projected,
    }
}
```

The matching test becomes:

```rust
    #[test]
    fn repeats_step_from_the_last_keyed_target_until_the_row_publishes() {
        // Stale projection (50) with a pending keyed target (52) on the same row: step from 52.
        let last = ("endpoint:sink:1".to_owned(), 50, 52);
        assert_eq!(key_base(Some(&last), "endpoint:sink:1", 50), 52);
        // Another row, or no pending target, falls back to the projected volume.
        assert_eq!(key_base(Some(&last), "endpoint:sink:2", 30), 30);
        assert_eq!(key_base(None, "endpoint:sink:1", 50), 50);
        // An external change already reached the projection: it wins over the stale target.
        assert_eq!(key_base(Some(&last), "endpoint:sink:1", 20), 20);
    }
```

Failing input: a stream at 50%, Up (target 51), an external app sets it to 20 and
the snapshot arrives, Up again. Before: 52. After: 21.

## Not requested here

`projection/audio.rs` still uses `settings.slider_spec(row.volume_percent)` and
an inline `row.id.starts_with("endpoint:source:")` instead of
`row_slider_spec`/`row_is_input`; that exact change is already requested by
`L120-mixer-routing.hub.md` item 1 and is not duplicated here.
