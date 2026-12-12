V21-DONE
# L62-dmabuf-output-teardown

## Ownership
crates/flamewm-wm-wayland dmabuf.rs FeedbackState and output connect/disconnect handling (L34 reported: FeedbackState::output_names has no teardown on output disconnect).

## Mission
Remove per-output feedback/name state on output disconnect and on teardown, bounded, with every caller; scan neighbouring per-output maps for the same leak and fix them.

## Handoff sections
9 (G03)

## Evidence

- Current source: `crates/flamewm-wm-wayland/src/dmabuf.rs` binds names to connector IDs and retains
  per-output pending feedback, holds, slots, primary/hint identities; no disconnect cleanup existed.
- Current teardown: `crates/flamewm-wm-wayland/src/drm/outputs.rs::scan_connectors` removes the
  disconnected surface and already tears down lock/power state; added dmabuf cleanup there.
- Neighboring per-output teardown reviewed: output power registry disconnect and lock-cover removal
  were already called from this path. Import caches are buffer/device keyed, not output keyed.
- Route: FlameWM source-first and Rust systems; no upstream precedent needed for this state cleanup.
- Status: landed.
- Files changed:
  - `crates/flamewm-wm-wayland/src/dmabuf.rs`: remove output-name aliases, pending feedback,
    holds, per-output slot, and primary/hint references on disconnect.
  - `crates/flamewm-wm-wayland/src/drm/outputs.rs`: invoke dmabuf teardown on connector removal.
- Blockers: verification prohibited by the source-only brief.
- Next worst problems found: none confirmed within this teardown path.
- Future acceptance observations: disconnect an output with pending and active scanout feedback;
  verify state returns to the default feedback and a same-name replug binds only new state.
