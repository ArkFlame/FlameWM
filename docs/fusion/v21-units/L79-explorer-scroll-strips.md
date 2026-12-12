V21-OPEN
# L79-explorer-scroll-strips

## Ownership
Sole writer: crates/flamewm-explorer/src/app/{projection.rs,scroll*.rs,view*.rs} (not lib.rs, not thumbs.rs). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
Explorer E02: wheel/scrollbar scroll must project only newly exposed rows and move retained rows, not re-project the whole viewport; confirm by reading projection.rs row slot reuse, then land the incremental path (row identity keyed by path+size+mtime) and keep marquee and rubber-band exact.

## Handoff sections
9 (E01, E02)

## Evidence
- Route loaded: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `no-adhoc-scripts`; source-only constraints honored. Workspace version read from `Cargo.toml`: 0.2.48 (did not execute `scripts/version`).
- Contract/source: `docs/fusion/V21-HANDOFF.md` sections 9–12; `projection.rs` `project`/`project_rows` and `project_rows_positions`; `scroll.rs` `sync_scroll`/`set_origin`/`scrollbar_event`; callers in `main.rs` scroll event and wake closures; row identity labels currently cached per fixed slot in `ROW_LABELS`; hit testing uses the same fixed-slot `row_slot_index` in `input.rs` and `navigation.rs`.
- Reference search: `.vendor/cosmic-epoch` contains scrollable COSMIC UI usage (`xdg-desktop-portal-cosmic/src/screencast_dialog.rs`), but no relevant retained-row slot/recycling implementation was established. Repository revision and license for that file were not established; no precedent adapted.
- Attempted local slot-to-index reuse was reverted: the active document rows and `ROW_LABELS`/thumbnail bindings are slot-owned, while retained rows' identity shifts across slots. Swapping visible slots without a coherent permutation of every row child and all hit-test ownership would risk stale icon/rename/selection state. A correct ring-buffer implementation also requires coordinated hit-test mapping beyond the narrow owner set; therefore no production change is safe in this pass.
- Blocker: safe incremental scrolling requires establishing one canonical slot-to-absolute-index mapping shared by projection, hit-testing, marquee selection, and thumbnail ownership, then moving complete row slot contents while preserving clipping and rubber-band damage. Current owned source does not provide a reusable row-node/content swap primitive.
- Status: blocked; no source files changed. Next worst issue: full row projection still walks/rebinds each fixed row after scroll-origin changes. Future acceptance: scroll wheel and scrollbar expose only newly entering row identities keyed by path+size+mtime, retained rows move without content re-projection, selection/marquee/rubber-band and thumbnails remain exact, and slot reuse is consistent with hit-testing.

## Evidence
