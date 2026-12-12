V21-DONE
# L78-widget-markup-cache

## Ownership
Sole writer: crates/flamewm-desktop/src/widgets/sync.rs (read mod.rs/sampling.rs custom_needs cache for the pattern). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
L58 follow-up: sync_custom reparses markup via parse_markup and fit_lines each time custom content is redrawn: add a bounded parsed-markup cache per widget keyed by (widget id, template, size), invalidated on template edit, size change and removal; reuse unchanged text when sample values are equal.

## Handoff sections
9 (G01)

## Evidence

- Current path: `crates/flamewm-desktop/src/widgets/sync.rs::sync_custom` parsed and fitted
  markup on each redraw. `render.rs::sync_custom_card` is its caller; the existing
  `WidgetState::sync_key` in `widgets/render.rs` already skips unchanged sample-driven renders.
- `crates/flamewm-widgets-core/src/widget_text.rs`: `Span` and `SpanStyle` are cloneable;
  `fit_lines` caps cached content at `MAX_TEMPLATE_LINES`/`MAX_LINE_SPANS`.
- Reference scan: `.vendor/cosmic-epoch/cosmic-workspaces-epoch/src/widgets/` had no directly
  applicable parsed-markup cache precedent. No external implementation or code was used.

## Delivery

- Status: partial, source-only.
- `crates/flamewm-desktop/src/widgets/sync.rs`: bounded LRU cache for fitted parsed custom
  markup, keyed by widget document ID, template, card width/height, text size, and base style;
  replacing the entry invalidates template, size, and style changes. Capacity is `MAX_WIDGETS`.
- This cache is process-local and lazily initialized. Removed widgets are eventually evicted by
  the fixed capacity; exact immediate removal invalidation requires a shared `WidgetState` cache
  owner and is not available within the assigned sole-writer file.
- Next worst source-confirmed issue: cache hits clone the parsed span tree; a state-owned cache
  passed by reference could avoid that clone and prune removed widget IDs immediately.
- Future acceptance observations: repeated custom-card redraws with unchanged markup use cached
  parsed/fitted content; changing template, geometry, text size, or base style causes a fresh
  parse; removed cards are pruned as soon as cache ownership can observe store membership;
  placeholder values still reflect current samples and wall time.
- Blockers: the assignment confines ownership to `sync.rs`, so cache lifecycle cannot be wired
  to widget removal without a shared-hub change. No build, test, or runtime validation was allowed.
