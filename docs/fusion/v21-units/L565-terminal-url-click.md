V21-OPEN
# L565 terminal url click open

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings. Write the exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no real gap exists, record exactly what you read and leave V21-OPEN. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: if Ctrl+click on a URL in the grid opens it via the existing launcher/xdg-open facade is missing, implement: detect http(s):// token under the clicked cell using the existing word-select helpers; reuse any existing open-url facade (rg open_url, xdg-open).

## Source evidence

- `crates/flamewm-terminal/src/app/pointer.rs:81-95`: `link_at` maps the visible pane line to characters and calls `crate::links::link_at`.
- `crates/flamewm-terminal/src/app/pointer.rs:246-255`: an in-pane primary Ctrl+press resolves the URL, calls `crate::links::open`, consumes the event, and leaves selection untouched.
- `crates/flamewm-terminal/src/links.rs:12-13, 51-79, 91-108`: link scanning recognizes `http://` and `https://` (also `file://`), extracts the token covering the clicked column, trims sentence punctuation, and validates openable schemes.
- `crates/flamewm-terminal/src/links.rs:110-127`: `open` invokes `xdg-open` with the URL as a single argument, without a shell, and hands the child to the shared reaper.
- `crates/flamewm-terminal/src/main.rs:265-269`: controller action events reach `app.pointer`.
- `crates/flamewm-terminal/src/app/selection.rs:179-189, 192-207`: existing word-selection helpers are separate; the already-present URL scanner does not depend on them.

Status: partial — no production change; the requested Ctrl+click HTTP(S) behavior is already present in the live source. No code defect was found in the bounded hot path.
Files changed:
- `docs/fusion/v21-units/L565-terminal-url-click.md` — records source evidence and this unit outcome.
Blockers: none. No source edit was justified.
Next worst problems found: none established within the six-file read bound.
Future acceptance observations (not tests): verify Ctrl+click opens the complete HTTP(S) token and preserves selection; check URL punctuation and unsupported schemes do not launch; confirm the child is reaped without blocking the UI.
