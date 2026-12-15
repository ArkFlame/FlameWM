# L184 shared-owner request

`crates/flamewm-terminal/src/app.rs`, `App::apply_session_event`:

- On `SessionEvent::Output`, after `pane.session.feed(&bytes)` mutates the screen, if
  `pane.search` is open, recompute `search.matches` from the updated screen with the
  current query and `match_case`.
- Preserve the active result by match identity when possible; otherwise clamp the
  current index to the new result count (and use index zero when nonempty).
- If the active result changes or disappears, keep the resulting active match visible
  with the existing search reveal behavior; do not reveal for hidden panes unless the
  existing rendering contract requires it.
- Ensure visible output with an open search repaints the affected highlighted rows and
  find bar count. Preserve the existing output buffering/recycle and title update flow.

This file is a parent-owned handoff only. `app.rs` is outside L184's permitted
`crates/flamewm-terminal/src/app/**` ownership; L184 does not implement the request.
