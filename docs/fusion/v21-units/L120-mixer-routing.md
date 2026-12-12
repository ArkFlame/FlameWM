V21-DONE
# L120-mixer-routing

## Ownership
May edit crates/flamewm-shell/src/quick_controls/**, taskbar/status/audio.rs, ui/shell/audio.html. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert or rewrite code already committed by others (git log -p the file first). If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Mixer Devices|Applications: per-app output routing menu action and input device mute/boost rows wired through existing audio helper requests; no fake controls.

## Evidence

- Read `docs/fusion/V21-HANDOFF.md` sections 3-12 (section 5 mixer, section 11
  A01-A04), `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md` and `.opencode/ROUTES.md`;
  workspace version 0.2.48 comes from `Cargo.toml` because `scripts/version`
  needs python3, which this task forbids. Routed skills applied:
  `flamewm-source-first`, `flamewm-rust-systems`, `no-adhoc-scripts`.
- Current source scanned: `crates/flamewm-shell/src/taskbar/status/audio.rs`,
  `quick_controls/host.rs`, `quick_controls/host/{audio_input,helper_events,projection,snapshot}.rs`,
  `quick_controls/{popup,protocol,supervisor}.rs`, `projection/audio.rs`,
  `app/control.rs`, `ui/shell/audio.html`, `flamewm-api/src/system.rs`,
  `flamewm-integrations-linux/src/{audio_protocol,audio_helper}.rs`,
  `flamewm-audio-helper/src/{main,session}.rs`.
- Existing state: rows already carry stable endpoint/stream ids, default marker,
  mute and a capped slider; `audio.slot.<n>.up|down|mute` and the battery-card
  `input.up|down|mute` are wired to `SetVolume`/`SetMute`. Input rows had the same
  100% cap as outputs unless the global "raise maximum" switch was on, and there
  was no boost control.
- Reference-first: `.vendor` has no `plasma-pa` (it is not part of the local
  `plasma-desktop`/`plasma-workspace` archives), so no upstream mixer source,
  revision or license was consulted or copied.

## Status: landed (partial)

- Landed: per-row cap owner for input devices (`MAX_VOLUME_PERCENT` for sources,
  the raise-maximum setting for everything else), used by pointer, keyboard,
  `up`/`down` and the new `audio.slot.<n>.boost` action, plus the boost control in
  the audio template. Devices ordering and row counting no longer allocate or
  sort a pointer vector.
- Routing menu not landed: no audio request can move a stream today, so a menu
  would be a fake control. The exact backend contract and the follow-up shell UI
  are in `L120-mixer-routing.hub.md`.

## Files changed

- `crates/flamewm-shell/src/taskbar/status/audio.rs` - `AUDIO_BOOST_STEP`,
  `row_is_input`, `row_max_percent`, `row_slider_spec`, `boost_request`,
  allocation-free `ordered_endpoints`/`tab_row_count` shared by `tab_rows` and
  `visible_rows`.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs` - per-row cap in
  pointer/key/step routing, boost command, count without materializing rows.
- `ui/shell/audio.html` - per-row boost button (`audio.slot.<n>.boost`) and style.
- `docs/fusion/v21-units/L120-mixer-routing.hub.md` - projection cap/visibility,
  in-process popup boost arm, and the per-app routing backend contract.
- `docs/fusion/v21-units/L120-mixer-routing.md` - this record.

## Blockers

- Per-app output routing needs the cross-crate request chain described in the
  hub file (api action, wire encode, platform dispatch, helper protocol and
  libpulse move); none of those crates are owned by this unit.
- The slider fill/thumb for boosted input rows still uses the global cap until
  the hub projection change is applied; host routing already uses the row cap.

## Next worst problems found

- The in-process tray popup pages audio rows with `AUDIO_SLOT_COUNT = 3` while
  the template renders four rows (`AUDIO_POPUP_ROWS = 4`); the default endpoint
  can land on a page that the four-row viewport would already show. Changing it
  touches pinned unit tests, so it is not changed here.
- `app/control.rs` duplicates the host audio command match instead of sharing
  one row-command owner, which is how the boost arm and the cap can drift.
- The audio template has no route/profile selector or live level meter; both
  need backend data the current snapshot does not expose.

## Future acceptance observations (not tests)

- An input row drags/keys to 150% while an output row still stops at the
  raise-maximum setting; the boost button steps 10% and stops at 150.
- Repeated wheel ticks and popup refreshes allocate no endpoint vector and
  preserve default-output, other-output, input order.
- After the hub lands: app rows offer only real output sinks, the menu moves the
  stream, and the moved stream reports the new endpoint; no boost button on
  output rows and no dead boost in the in-process popup.
- Nothing was compiled or tested: this task forbids cargo/rustc and test runs.
