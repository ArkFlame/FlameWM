V21-OPEN
# L641 terminal ctrl-click url open

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits or message rewording of existing text; only edit templates the code actually loads. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 8 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: Ctrl+click on a URL in the grid should open it. Check whether a URL detector exists (rg 'https?://', url, hyperlink, osc 8). If a detector or OSC8 link storage exists, wire Ctrl+click in the mouse handler to open via the existing launch/xdg-open helper used elsewhere in the repo (rg xdg-open). If no detector exists, implement a small bounded scan of the clicked row only (no per-frame work).

## Evidence
- `crates/flamewm-terminal/src/links.rs:53-78` detects URLs from a single row; `:91-98` returns the URL at a column; `:112-127` validates and opens it with `xdg-open` as one argument.
- `crates/flamewm-terminal/src/app/pointer.rs:81-95` maps pane-local clicked coordinates to a visible row and URL. `:246-255` handles Ctrl+primary-press on an inside-grid URL, calls the opener, consumes the click, and preserves selection.
- `crates/flamewm-terminal/src/main.rs:268` routes controller action events to `app.pointer`.
- The requested behavior is already wired in current production source; no source defect in this unit was found. No production code changed.

## Status
Partial — mission already satisfied by existing implementation; left `V21-OPEN` because no useful production change was identified.

Files changed:
- `docs/fusion/v21-units/L641-terminal-url-click.md` — recorded current-source evidence and outcome.

Blockers: None. No reference mining was needed because no implementation was invented.

Next worst source-confirmed problem: None established within this bounded terminal URL-click path.

Future acceptance observations: Ctrl+primary-click a URL in the visible terminal grid; confirm it launches through `xdg-open`, does not alter selection, and clicks outside a recognized URL retain normal terminal behavior.
