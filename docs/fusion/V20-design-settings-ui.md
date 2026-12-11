# V20 settings and UI design — retry handoff

This is a source-only investigation, not an implementation-ready change set.
Do not apply the sketches below as patches. The V20 scheduler, its authoritative
status owner, and its control integration are not specified by the current
handoff in enough detail to name their actual types, functions, wire encoding,
or authorization hooks. In particular, inventing those names would make the
requested ready-to-apply hunks misleading. Coordinate these interfaces with
the scheduler and control owners before finalizing this document.

Ownership is now decided, not an open question: `PriorityClass` and the
status DTO belong in `flamewm-api`; persisted fields belong in
`flamewm-platform::settings::ProductSettings`; editing semantics belong in
`flamewm-settings-core`; control projection travels through
`flamewm-control-core`, `flamewm-control-wire`, and `flamewm-control-dbus`.
See `V20-scout-wiring.md` and `V20-CHECKPOINT.md`. This decision alone does
not specify the scheduler's status values or its update source.

## Evidence and existing ownership

- `docs/fusion/V20-HANDOFF.md`, sections 1–4: priority weights, protected and
  excluded scopes, fullscreen boost, opt-in quotas, user-disable precedence,
  the required status, and the lock/visibility restrictions are product
  requirements. App identity hints are not authority for process writes.
- `crates/flamewm-platform/src/settings/product.rs` owns `ProductSettings`;
  `crates/flamewm-platform/src/settings/stable.rs` declares the stable settings
  table used for file parsing, serialization, API snapshots, apply and section
  reset. `crates/flamewm-platform/src/settings/load.rs::load_settings` owns the
  load path. Existing `revision` is a snapshot revision, not evidence of a
  settings schema version. A version bump cannot be specified as an increment
  to that revision.
- `crates/flamewm-api/src/settings.rs` defines `SettingValue` and
  `SettingsSnapshot`; values currently support Boolean, Integer, Percent, Rgb,
  and Text, not a list. Any exclusion representation must be validated and
  round-trip through the stable settings table and its public snapshot.
- `crates/flamewm-settings-core/src/lib.rs` owns `SettingsPage`, page
  descriptors, and the settings client. Current pages do not establish an
  existing Performance/Gaming category; adding one needs a navigation and
  layout change rather than assuming an existing panel.
- `crates/flamewm-settings/src/actions.rs`, `view.rs`, and `app_impl_3.rs`
  implement existing settings interactions and presentation;
  `fullscreenScaling` is a display setting, not a GameMode setting.
- `crates/flamewm-control-core/src/lib.rs` owns `ControlRequest` and dispatch;
  `crates/flamewm-control-wire/src/call.rs` and `reply.rs` translate control
  requests and replies. `crates/flamewm-control-dbus/src/lib.rs` contains
  sender-sensitive authorization for existing operations. The control owner
  must establish the appropriate read and mutation authorization for the new
  methods; do not reuse a lease authorization without verifying its scope.
- `crates/flamewm-task-manager/src/sample_gate.rs::SampleGate` already models
  visibility for task-manager sampling. This is a useful integration point,
  but it is not proof that a new scheduler status request is gated or that
  session lock state is available there.

## Proposed product contract

The following names and defaults are a design proposal, not existing schema:

| Setting key | Public value | Default | Meaning |
| --- | --- | --- | --- |
| `adaptivePriorityEnabled` | Boolean | false | Permit adaptive weights. |
| `fullscreenGameModeEnabled` | Boolean | false | Permit fullscreen boost. |
| `gameModeQuotasEnabled` | Boolean | false | Separately opt in to eligible quotas. |
| `gameModeProfile` | Text | `balanced` | `off`, `balanced`, `aggressive`, or `custom`. |
| `gameModeExclusions` | Text | empty | Encoded list of stable application identifiers. |

Disable wins over all profile and automatic choices; quotas cannot apply
without their own opt-in. `off` must not be interpreted as a request to mutate
resource controls. Define actual custom weight and budget fields only against
the scheduler's final typed policy, units, valid ranges and baseline values;
otherwise the Custom profile cannot be implemented safely.

Exclusions must be reversible and bounded: define one canonical application
identifier format and a lossless encoding with limits on count and entry
length, reject invalid or duplicate entries, display validation errors, and
support add/remove with an atomic settings transaction. An untrusted app ID
can match an exclusion conservatively, but must never authorize a process or
resource-unit operation. A shared or unverified scope remains protected even
when an identifier does not match.

The desired status contains a generation, availability and capability states,
active boost application and reason, per-cap-group CPU usage and budget with
units, conflicts, and restore health. Unknown, unsupported, unavailable and
failed restoration must remain distinguishable. Avoid exposing raw PID data as
an identifier. The authoritative owner must return a redacted result while
locked, including on an in-flight request; clients clear cached process data on
lock, hide, disconnect and generation change.

## Migration, live updates and wire requirements

Introduce an explicit persisted schema version only after determining the
parser's treatment of metadata and unknown keys. Treat existing unversioned
files as version 0, supply the safe defaults above without changing unrelated
settings, preserve explicit user values, and make migration idempotent across
save and reload. Reject or preserve newer versions without silently rewriting
them. Both window managers must use the same migration owner. A concrete
version field and migration patch remain blocked on inspecting and agreeing
the full parser and persistence contract.

Settings edits must use the existing settings transaction and revision path;
the scheduler consumes the authoritative committed snapshot, not a separate UI
copy. A disable or newly added exclusion must trigger reconciliation and
restoration, including when a boost is active. Failed restoration remains
visible; do not claim success just because a setting was saved.

Use an explicitly versioned, additive control interface and typed request and
response variants. Older peers must report unsupported rather than accidentally
decode a different payload; newer clients must keep existing settings usable
when status is unavailable. Gate reads and mutations at the server using
verified caller identity and existing policy, not UI-only checks. Reset and
restore must not accept an arbitrary PID or cgroup path from the caller.
Exact method names, wire signatures and version negotiation require agreement
with the control owner.

## Presentation and lifecycle

Add a Performance/Gaming navigation entry and page using the existing settings
page model. Group Adaptive priority and Fullscreen GameMode controls first;
place the quota opt-in under GameMode with an explanation, then profile and
custom controls, exclusions, and reset/restore. Show capabilities, active app
and reason, cap group usage/budget, conflicts and restore health in a status
section. Disable unavailable controls with an explanation instead of silently
pretending they applied.

Do not request status while either the relevant page or task-manager window is
hidden. On becoming visible, request once and subscribe to bounded updates if
the eventual control API supports them; tear down subscriptions and discard
late replies on hide, lock, disconnect or generation change. Never infer that
the task-manager sample gate also gates the settings page. The backend must
enforce lock redaction independently of client behavior.

## Outstanding implementation handoff

Required before producing ready-to-apply Rust hunks: inspect the complete
settings parse/serialize and live-reload paths; establish the scheduler's
policy/status types and event owner; specify custom profile fields and
application identity/encoding; select and verify the control transport's
versioning and authorization boundary; trace actual settings and task-manager
visibility and lock events; then enumerate exact changes and tests for both
window managers. No Rust snippets are claimed ready to apply in this draft.
No build, test, runtime, installation, or Git command was run.

## Retry: concrete additive settings slice

The following is an isolated candidate, not a complete implementation. It
uses the existing stable setting path and intentionally does not claim the
profile, exclusions, per-application settings, live updates, or control
transport are implemented. Apply all three hunks together, not individually.

`crates/flamewm-platform/src/settings/product.rs:60`, after:

```rust
    pub fullscreen_scaling: FullscreenScaling,
```

add:

```rust
    pub adaptive_priority: bool,
    pub fullscreen_gamemode: bool,
    pub hard_quota_opt_in: bool,
```

`crates/flamewm-platform/src/settings/product.rs:338`, after:

```rust
            fullscreen_scaling: FullscreenScaling::Stretch,
```

add:

```rust
            adaptive_priority: false,
            fullscreen_gamemode: false,
            hard_quota_opt_in: false,
```

`crates/flamewm-platform/src/settings/stable.rs:170`, after:

```rust
    (false, windows, "fullscreenScaling", fullscreen_scaling),
```

add:

```rust
    (false, windows, "adaptivePriorityEnabled", adaptive_priority),
    (false, windows, "fullscreenGameModeEnabled", fullscreen_gamemode),
    (false, windows, "gameModeQuotasEnabled", hard_quota_opt_in),
```

These keys follow the proposal above; their `windows` section is provisional,
because the new page's reset boundary has not been decided. Missing keys can
only be called a migration after checking the complete parser and round-trip.
`load.rs:61-69` parses through `ConfigStore` and advances a *snapshot revision*;
it does not establish a schema version. Do not introduce a schema version by
reinterpreting that counter.

For the existing comparison, `fullscreenScaling` is declared and defaulted in
`product.rs:60,338`, registered in `stable.rs:170`, presented in
`flamewm-settings/src/app_impl_3.rs:435`, selected in `actions.rs:719-727`,
and read by the Wayland mirror in
`flamewm-wm-wayland/src/control/mirror.rs:365-366`. It is not a scheduling
setting. This trace does not establish an equivalent X11 application path.
Control requests and replies for `GetWindows` have separate mappings in
`flamewm-control-wire/src/call.rs:10,290` and `reply.rs:23,101`; a status read
and subscription also need the dispatcher, service implementations, signal
mapping, D-Bus interface, lifecycle, privacy, and compatibility reviewed together.

Remaining gaps: exact profile and per-app representation, bounded and lossless
list validation, custom policy values, parser migration and preservation,
both WM reconciliation paths, API status fields and producer, complete
versioned read/subscribe wiring, and settings-core and UI row hunks. None of
the candidate Rust was compiled or tested. This document is still not the
requested ready-to-apply end-to-end design.

## Exclusions editor hunks (UNBUILT, UNTESTED)

Status: `crates/flamewm-settings/src/exclusions_editor.rs` is written but NOT
declared in the module tree yet, so it is not compiled. Bounds come from
`flamewm-platform/src/settings/slots.rs:202-223`: at most 64 ids, each at most
128 bytes, ids valid per `is_valid_dock_app_id` (`slots.rs:259`). The typed
buffer is capped at `EXCLUSIONS_MAX_CHARS = 64 * 129 - 1`. Enter trims and drops
empty entries, joins with commas and calls `apply_text("gameModeExclusions", ..)`.
The platform slot is the single validator (duplicates, count, length, charset);
its message is shown inline. Empty clears the list.

The file owns `ExclusionsDraft`, `exclusions_text`, `apply_exclusions_draft` and
`sync_exclusions`. It mirrors `api_key_text` / `apply_api_key_draft` /
`sync_api_key` (`app_impl_2.rs:266-336`).

Hunks for the reserved files (not applied by the editor agent):

1. `crates/flamewm-settings/src/lib.rs`, module list, between `mod dock_page;`
   and `mod hotkeys;`:
   `mod exclusions_editor;`
2. `crates/flamewm-settings/src/lib.rs`, struct, after `api_key_draft` (line ~145):
   `exclusions_draft: Option<exclusions_editor::ExclusionsDraft>,`
3. `crates/flamewm-settings/src/app_impl_1.rs`, constructor (line ~89), next to
   `api_key_draft: None,`: `exclusions_draft: None,`
4. `crates/flamewm-settings/src/app_impl_1.rs`, key routing (line ~212), after the
   `api_key_draft` branch:
   `if event.action == KEYBOARD_INPUT_ACTION && self.exclusions_draft.is_some() { self.exclusions_text(event.text.as_deref().unwrap_or_default()); return self.settle(document); }`
5. `crates/flamewm-settings/src/app_impl_1.rs`, `keyboard_captured` (line ~636): add
   `|| self.exclusions_draft.is_some()`.
6. `crates/flamewm-settings/src/app_impl_1.rs`, reset block (line ~1276): add
   `ExclusionsFocus` to the matches that keep the draft, and clear
   `exclusions_draft` for any other control, using the same shape as the
   `api_key_draft` block.
7. `crates/flamewm-settings/src/actions.rs` (reserved; apply after the toggle-row
   agent finishes): add variant `ExclusionsFocus` to `SettingsAction` and map the
   page's field control id to it in `parse_action`.
8. `crates/flamewm-settings/src/app_impl_1.rs`, dispatch arm next to
   `SettingsAction::ApiKeyFocus` (line ~1337):
   `SettingsAction::ExclusionsFocus => { if self.exclusions_draft.is_none() { let buffer = self.text_setting("gameModeExclusions").unwrap_or_default(); self.exclusions_draft = Some(exclusions_editor::ExclusionsDraft { buffer, error: None }); } }`
9. `crates/flamewm-settings/src/app_impl_3.rs` (reserved; Performance page
   projection): call `self.sync_exclusions(document)?;` in the page projection, and
   add document nodes `game-mode-exclusions` (focusable text field wired to
   `ExclusionsFocus`) and `game-mode-exclusions-error` (text) in the Performance
   page definition. The node-building location was not inspected in this pass;
   find it with `rg -n "game-mode|gameMode" crates/flamewm-settings/src` first.
10. No change to `flamewm-platform`: the platform slot already validates on write.

Items 2-9 are not applied. No build or test was run.
