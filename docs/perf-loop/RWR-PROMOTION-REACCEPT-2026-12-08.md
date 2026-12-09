# RWR promotion pins re-accepted (2026-12-08)

Scope: `tools/verify_rwr_promotion.py` pins and this note only. No Rust source edits, no Cargo run.

## Evidence base

- Signed reference corpus: `.vendor/RustWebRender-0.0.9/MANIFEST.sha256` verified with
  `sha256sum -c MANIFEST.sha256` (exit 0).
- Previous acceptance: `e4123c085` (2026-11-14). Current source: HEAD `a81410ba3` (0.2.14,
  2026-12-08).
- Every old owner/item hash was recomputed from `e4123c085:<path>` and matched the old pin, so the
  reported mismatches are genuine post-acceptance source drift, not stale or corrupt pins.
- Each change below was read with `git diff e4123c085..HEAD -- <path>`; the accepted `delta`/`reason`
  strings describe the actual diff. Non-pinned owners still use the full token-identity comparison.

## Re-accepted file pins

| Owner | Change reviewed since `e4123c085` |
| --- | --- |
| `crates/flamewm-render-core/src/lib.rs` | One additive `pub use glyphs::SharedBuffers;` re-export. |
| `crates/flamewm-render-core/src/codec.rs` | `std::collections::HashMap` replaced by `crate::hash::FastMap`; `chunks_exact(3)` replaced by `as_chunks::<3>().0`. Wire format and decode semantics unchanged. |
| `crates/flamewm-render-compiler/src/compile.rs` | `cache_key`/`compile_parsed` fold `fnv1a64(&bytes)` and `fnv1a64(&asset.pixels)` into the fingerprint input instead of appending whole image buffers. |
| `crates/flamewm-render-compiler/src/css.rs` | `strip_comments`/`split_top_level` borrow via `Cow`/`&str`; pseudo variants are collected first and declarations moved only for the final rule. Specificity, order and nesting unchanged. |
| `crates/flamewm-render-compiler/src/html.rs` | `Cow` borrowing in `decode_entities`/`collapse_whitespace` plus `needs_collapsing`; one buffer for `<style>` text; ownership taken only at storage boundaries. |
| `crates/flamewm-render-x11/src/xft.rs` | Added `XftCharExistsFn`/`char_exists`, `named_fonts`, `fallback_faces`/`fallback_for`, bounded advance-measure cache (4096 entries, 256-byte keys) and `mod fallback`. Existing text-mask/clip/dynamic-Xft mechanics retained. |
| `crates/flamewm-render-x11/src/xrender.rs` | `SOLID_PICTURE_CAP=64` with flush, `destination_clip` invalidated on drawable replacement, shared `composite_fill`, new cache-cap test. Premultiplied solid/PictOpOver behavior retained. |

## Re-accepted item pins

- `pub struct X11Config` in `crates/flamewm-render-x11/src/config.rs`: added
  `file_drag_hover_only: bool` (hover-only XDND target). The signed 0.0.9 reference struct has only
  `width`, `height`, `title`; accepted FlameWM fields remain.
- `impl Default for X11Config` in the same file: `file_drag_hover_only: false`; the impl moved below
  the `SurfaceConfig` items with its other defaults unchanged.

Item bodies were hashed exactly as the gate extracts them (line start through matching closing brace,
no trailing newline); the old extraction was reproduced at `e4123c085` to confirm the method.

## Stale structural anchor, not a pin weakening

`_NET_WM_WINDOW_TYPE` is a FlameWM-added EWMH seam, absent from the signed 0.0.9 corpus. It moved
verbatim from `app/mod.rs` into `app/window_properties.rs` in `c2daa30e0` (`git show c2daa30e0 -- ...`
shows the same role mapping, atom intern and `replace_property` call, with `pub(super)` visibility).
The gate now requires both the current `app/mod.rs` call site
`set_window_role(display, window, config.role);` and the current implementation line in
`app/window_properties.rs`: `let property = intern_atom(display, "_NET_WM_WINDOW_TYPE");`.
No pin or gate check was removed.
