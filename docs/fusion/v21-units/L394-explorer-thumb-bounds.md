V21-OPEN
# L394 explorer thumbnail decode bound

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never change constants or strings asserted by existing tests (rg tests first), never discard error text, update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/workers.rs: thumbnail/icon decode must be bounded (max pixel dimensions and max input bytes) and run off the UI thread; find the decode call and add the missing bounds with a skip result.

## Status: partial — no source change

- Files changed: none in production. This unit file records the source review only.
- Findings: the requested mechanism already exists in `crates/flamewm-explorer/src/thumbs.rs`: `open_source` rejects non-files and inputs over `MAX_SOURCE_BYTES` and wraps the handle in `Take`; `thumbnail_from_file` probes dimensions before decode and skips pixel counts above `MAX_SOURCE_PIXELS`; `decode_canvas` enforces the pixel limit again. `render_thumbnail_while` maps rejected inputs to `ThumbRender::None`. `crates/flamewm-explorer/src/main.rs` starts `thumb_worker` on a named thread, and `workers.rs::thumb_worker` calls `render_thumbnail_while`.
- Functions read: `jpeg_dimensions`, `webp_dimensions`, `probe_dimensions`, `thumbnail_from_bytes_while`, `decode_canvas`, `open_source`, `read_prefix`, `read_rest`, `thumbnail_from_file`, `render_thumbnail`, `render_thumbnail_while`, and `thumb_worker`; also the `main.rs` worker spawn and existing oversized/failure fixtures in `thumbs/tests/mod.rs`.
- Blockers: none; the brief's acceptance behavior is already present, so no production change can be justified.
- Next worst source-confirmed problems found: none evaluated; staying within this unit.
- Future acceptance observations (not tests): retain bounded reads for files that grow or are replaced after metadata inspection; reject oversized dimensions before decoder allocation; rejected/corrupt sources yield the existing type-icon fallback; decode stays off the UI thread.
- Reference evidence: no applicable `.vendor` thumbnail-decoding precedent was identified; no upstream code was used.
- Verification: source inspection only. No code was compiled or tested, per brief.
