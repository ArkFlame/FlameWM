V21-OPEN
# L158-shell-popup-open-cost

## Ownership
May edit crates/flamewm-shell/src/app/popups.rs and quick_controls/**. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Quick-control popup open: avoid rebuilding the whole template per open; reuse retained nodes; first paint within one frame.

## Evidence

- `crates/flamewm-shell/src/quick_controls/host/surfaces.rs:49-67,114-135`: each
  quick-control kind is created lazily once, its compiled artifact is decoded only
  during that first creation, and the resulting surface handle is retained. Reopening
  does not rebuild the template.
- `crates/flamewm-shell/src/quick_controls/host/open_request.rs:19-30,64-67` and
  `crates/flamewm-shell/src/quick_controls/host/projection.rs:3-139`: each open
  refreshes the retained document from the current snapshot before fitting and showing
  it. This is needed for state changes that occur while the popup is closed; no
  reliable per-surface freshness key is available in this unit's owned paths.
- `crates/flamewm-shell/src/quick_controls/popup.rs:97-103`: presentation forces a
  full repaint because a hidden same-size surface may retain a stale backbuffer.
  Removing it without renderer-state evidence risks presenting stale content.
- `.vendor` contains no matching local `Task.qml` result; no applicable upstream
  precedent was established for popup template reuse.
- Route evidence: source-first, Rust systems, semantic modularization,
  reference mining, and performance proof loaded. Version is `0.2.48` from
  `Cargo.toml`; `scripts/version` was not executed because it invokes prohibited
  Python. Git state was not inspected because this brief forbids Git.

## Status

Partial: no production code changed because the named template-rebuild cost is
already avoided, and the remaining open-time projection/full repaint cannot safely
be removed using an unproven freshness key or retained-pixel assumption. Current
source also confirms system-event projection is already gated by the open popup kind
and relevant domain comparisons; no safe additional production change is established.

Files changed:

- `docs/fusion/v21-units/L158-shell-popup-open-cost.md` — record source evidence,
  current disposition, and deferred acceptance observations.

Blockers: source-only constraints prohibit runtime timing; the assigned paths do not
provide a reliable freshness generation for skipping snapshot projection.

Next worst source-confirmed problem: `project_snapshot` rebuilds a minimal
`ShellSnapshot` and reprojects the complete popup document on every open, including
all network/audio rows. Determine whether typed snapshot revisions can safely gate
per-surface projection before changing that path.

Additional source evidence: `crates/flamewm-shell/src/quick_controls/host/tick.rs:176-219`
compares only fields consumed by the open surface before system-event reprojection and
uses `SystemSnapshot::revision` to avoid deep equality on normal revision changes.
This optimization does not cover reopen, where freshness still requires projecting
the current snapshot.

Future acceptance observations (not tests): reopen each popup after backend changes
while closed and confirm displayed state is current; first-open and reopen paint
within one frame; no stale same-size backbuffer after close/reopen. Nothing was
compiled or tested.
