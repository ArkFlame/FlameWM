# V19 shell signal dirty audit

Scope: `ShellRuntime::mark_signal` (`crates/flamewm-shell/src/runtime/state.rs`) and the
`ShellLoop::note_signal` dispatch (`crates/flamewm-shell/src/app/ipc.rs`). Source-only audit; no build or test was run.

## Mechanism

Every snapshot signal is compared against the value the shell already holds before any dirty flag
is set. The comparison is a full `PartialEq` on the payload, including the payload's own `revision`
or `generation` fields. This means:

- An identical payload is a no-op: no clone, no dirty flag, no repaint.
- Any field change that is visible (battery percent, volume, mute, rate, CPU, network strength) makes
  the payload unequal and sets the dirty flag. Nothing visible is filtered out.
- The first delivery always differs from the default/bootstrap snapshot, so first-delivery behaviour is preserved.

The source side already applies the same gate, so an unchanged host state normally never reaches the bus:

- `crates/flamewm-wm-wayland/src/control/publish.rs`: `publish_system` returns early when
  `host.system_revision()` equals the last published revision, then `replace_if_changed` compares the full
  snapshot before emitting `SystemSnapshotChanged` and `SystemChanged`.
- `crates/flamewm-shell/src/app/settings.rs`: `snapshot_needs_apply` skips a settings snapshot unless its
  revision is not older and it differs from the cache.

## Signal decisions

| Signal | Shell handling | Gate | Decision |
| --- | --- | --- | --- |
| `WindowsSnapshotChanged` | `mark_signal` sets `snapshot.windows`, `dirty.windows` | `windows != snapshot.windows` (ignores its `revision`) | Keep. Equal list is a no-op. |
| `WorkspacesSnapshotChanged` | sets `workspaces`, `dirty.workspaces` | `Option<snapshot>` full equality | Keep. |
| `PanelsSnapshotChanged` | sets `panels`, `dirty.panels` | full equality incl. `revision` | Keep. |
| `DisplaysSnapshotChanged` | sets `displays`, `dirty.panels` | full equality | Keep. Output scale drift needs the panel path. |
| `SystemSnapshotChanged` | sets `system`, `dirty.system` | full equality incl. `revision` | Keep. Network, power (percent, state, `power_rate_mw`, `cpu_percent`), audio (volume, mute), bluetooth, media and brightness are all projected, so no field is ignored. `power_rate_mw` and `cpu_percent` are shown in the battery menu (`projection/panel.rs`), so filtering them would hide visible changes. |
| `SystemChanged` (legacy revision) | ignored | n/a | Keep ignored. The snapshot signal carries the data. |
| `WindowsChanged`, `WorkspacesChanged`, `PanelsChanged` (legacy revision) | ignored | n/a | Keep ignored. |
| `SettingsSnapshotChanged` | `note_signal` calls `apply_settings_snapshot` | `snapshot_needs_apply` (revision not older AND differs) | Keep. Already deduped. |
| `WindowSwitcherChanged` | replaces `switcher`, resolves thumbs, no dirty flag | `switcher_applied: Option<AppliedSwitcher>` raw equality on the delivered `open`, `immediate`, `selected` and `entries` (thumb pixels included) | Gated. An equal repeat of the last delivered signal returns before thumb resolution and the frame hand-off, so `switcher` is not set and nothing repaints. `AppliedSwitcher` is written on every delivered change, including `open: false`, so a reopen with identical entries differs from the closed record and applies. The record is never cleared locally: the controller hides only on a delivered `open: false` frame (`SwitcherController::apply`), so a taken frame and the record cannot disagree about visibility. Cost: each applied change clones the entries (pixels included) into the record, one extra copy per change. |
| `StartMenuToggleRequested`, `LauncherToggleRequested`, `ClipboardHistoryRequested` | queue one control | n/a | Keep. Each request is a discrete action. |

Signals not handled by `mark_signal` and therefore never dirty the shell (`_ => {}`): `SettingsChanged`,
`TopologyChanged`, `DisplayTransactionChanged`, `ShortcutsChanged`, `WeatherFeedChanged`. This audit did
not trace where these are consumed; they are outside `mark_signal`'s dirty path.

## Clock, minute ticks

No `ControlSignal` variant carries a clock value (the `PanelsSnapshot` and `SystemSnapshot` fields
have no time field), so clock ticks never reach `mark_signal`. Clock repaint is therefore not affected by
this change. The timer path that drives it was not audited here.

## Risks

- The gate depends on the publisher not bumping `revision` for unchanged content. `publish_system` reads
  `system_revision()`; if that counter moves without a payload change, the shell still sees one
  `SystemSnapshotChanged` per bump, with the payload equal, and skips it. The equality on the payload
  side therefore still holds. The only cost is one deep compare per bump.
- `power_rate_mw` changes on every power poll while charging or discharging. That is a real visible
  change in the battery menu, so it marks `system` dirty. Reducing it would need a visibility check in the battery popover (not done).
- No runtime check was run. The statements above come from reading code, not from a frame capture.

## Status

No code change was needed in `mark_signal` or `note_signal`: the required equality gates already exist on
both the source and shell side. The only new file is this document.
