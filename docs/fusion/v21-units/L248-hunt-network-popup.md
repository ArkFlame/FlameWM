V21-DONE
# L248-hunt-network-popup

## Ownership
May edit crates/flamewm-shell/src/taskbar/status/network.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in network popup state and row mapping. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: FlameWM source-first, Rust systems, and reference-mining skills loaded. Read the workspace
  governance, V21 handoff sections 3–12, architecture, and this unit contract.
- Active source and callers inspected: `crates/flamewm-shell/src/taskbar/status/network.rs`,
  `crates/flamewm-shell/src/projection/network.rs`,
  `crates/flamewm-shell/src/quick_controls/host/network_keys.rs`,
  `crates/flamewm-shell/src/app/control.rs`,
  `crates/flamewm-shell-core/src/status.rs`, and
  `crates/flamewm-ui-core/src/virtual_list.rs`.
- Reference check: no `.vendor/**` tree or Plasma network implementation was available locally;
  no external precedent was used.

## Landed

Status: landed.

- `crates/flamewm-shell/src/taskbar/status/network.rs` — reject popup disconnect when the active
  NetworkManager connection is wired; with `kind = Wired` and nonempty `active_path`, the old
  branch emitted unqualified `SystemAction::Disconnect`, which deactivates that wired connection.
- `crates/flamewm-shell/src/taskbar/status/network.rs` — reject a connect activation when its AP
  path has become the active AP; a stale row activation otherwise requests a redundant reconnect.

- `crates/flamewm-shell/src/taskbar/status/network.rs` — avoid building a heap vector of every
  matching AP in `project_visible_rows` (lines 84–128); the 10,000-AP input case previously
  allocated 10,000 references to return only the visible window.
- `crates/flamewm-shell/src/taskbar/status/network.rs` — reject contradictory scan+disconnect
  requests (lines 293–295); both flags true previously silently emitted a scan action.
- `crates/flamewm-shell/src/taskbar/status/network.rs` — reject scan and AP-connect actions while
  Wi-Fi is disabled or hardware-blocked (lines 296–308); stale requests after a radio-off/block
  state previously produced actions despite the popup hiding/disabling those controls.

## Blockers and next worst problems found

- No source-only blocker. The existing `known_path_maps_to_revision_fenced_connect` fixture leaves
  `wifi_enabled` false; its future observation must set Wi-Fi enabled before expecting a connect
  action. No tests were authored or run.
- Shared-hub issue recorded in `L248-hunt-network-popup.hub.md`: `app/control.rs` resolves
  `network.connect.<n>` from unfiltered, first-page `popover_view` rows, but rendering uses the
  current filter and scroll offset. Parent must wire canonical popup state into row resolution.
- Next worst problem: query/scroll-consistent action resolution remains blocked on that shared
  caller/state boundary; the hub request gives the exact integration needed.

## Future acceptance observations (not tests)

- Confirm a large AP snapshot projects only visible cloned rows without allocating a full-size
  intermediary collection.
- Confirm contradictory radio actions and actions against disabled/hardware-blocked Wi-Fi produce
  no request, while available Wi-Fi actions remain revision-fenced.
- Confirm a wired active connection cannot be deactivated by the Wi-Fi popup, and activation of
  the currently connected AP does not request another connection.
- Extend the action-resolution contract to use the same filtered/scrolled AP identity as the
  rendered slot before accepting a row activation.

## Session completion

Status: partial (useful production fixes landed; the third newly found defect needs parent-owned
caller/state integration).

- `crates/flamewm-shell/src/taskbar/status/network.rs` — prevent wired disconnects and duplicate
  connection requests for an AP that is already active.
- `docs/fusion/v21-units/L248-hunt-network-popup.hub.md` — request exact parent-owned repair for
  filtered/scrolled row activation identity.
- Blocker: `app/control.rs` and the canonical popup scroll-state owner are outside this unit's
  source ownership; exact integration is in the hub note.
- Next worst problem: action slot resolution can target a different AP than the filtered/scrolled
  rendered row until the parent applies the hub request.
- Future acceptance observations: the disconnect control must not issue an action for a wired
  connection; activation of the connected AP must return no request; after parent integration,
  filtered/scrolled slots must resolve to the exact rendered AP path with revision fencing.
