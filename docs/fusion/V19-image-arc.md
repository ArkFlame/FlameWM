# V19 image_rgba8_shared: Arc pass-through

Owner: `crates/flamewm-ui-document/src/template.rs` (source-only review, no build run).

## Finding

The production path already shares the buffer. The copy the task describes lives only in
the trait default.

- `UiDocumentAccess::image_rgba8_shared` default (template.rs ~200-218) does
  `Vec::clone(&pixels)` and then calls `image_rgba8` with an owned `RuntimeImage`.
  This copy is only reached by implementors that do not override the method.
- `UiDocument` and `UiDocumentView` both get the override through
  `document_access_methods!()` (template.rs ~494-503), which calls
  `replace_rgba8_shared` (template.rs ~746-756). That forwards the `Arc<Vec<u8>>` to
  `RuntimeDocument::replace_image_for_node_shared` (render-core `model/document.rs` ~589),
  which stores the Arc without copying.
- The inherent `image_rgba8` path (`replace_rgba8`) wraps the owned Vec with `Arc::new`
  inside `replace_image_for_node`, which is the one copy-free move of a fresh Vec.

## Mechanism (already in place)

- Caller passes `Arc<Vec<u8>>`, clone of the Arc is a refcount bump only.
- `validate_dimensions` reads `pixels.len()` through `Deref`, no copy.
- Unchanged detection in render-core `document.rs` ~619-624: same width, height and source,
  then `Arc::ptr_eq(&entry.rgba8, &rgba8) || entry.rgba8 == rgba8`. The content compare runs
  only when the lengths match, because `Vec` equality checks length first.

## Why the trait default was not changed

`RuntimeImage.pixels` is an owned `Vec<u8>`, and `image_rgba8` takes that type. Removing
the copy in the default needs `RuntimeImage.pixels` to become `Arc<Vec<u8>>`. That change
breaks every `image_rgba8` caller across the workspace, which is outside this owner's path.
Tests and wrappers that rely on the default still copy, which is acceptable.

## Caller changes needed

None for correctness. Optional follow-up for a later unit that owns the callers:

- `crates/flamewm-explorer/src/app/projection.rs:882` passes a `pixels` value; confirm it is
  an `Arc<Vec<u8>>` (or wrap it once) so it reaches the shared path.
- Wrappers that forward `image_rgba8_shared` (`flamewm-shell/src/test_recorder.rs:56`,
  `flamewm-settings/src/nodes.rs:113`) already override and forward the Arc. No change.
- Other test doubles without an override (for example the `FakeDoc` impls) use the copying
  default. Acceptable in tests.

## Risks

- Any new `UiDocumentAccess` implementor that forgets to override the method silently
  copies per call. A per-implementor override check would be a follow-up.
- Shared Arcs keep the old raster alive until the node's override is replaced or cleared
  (`image_reset`).

Status: DONE (no code edit required in template.rs; the copy-free path is verified by reading)
