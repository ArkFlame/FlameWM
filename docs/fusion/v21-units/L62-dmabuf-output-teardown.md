V21-OPEN
# L62-dmabuf-output-teardown

## Ownership
crates/flamewm-wm-wayland dmabuf.rs FeedbackState and output connect/disconnect handling (L34 reported: FeedbackState::output_names has no teardown on output disconnect).

## Mission
Remove per-output feedback/name state on output disconnect and on teardown, bounded, with every caller; scan neighbouring per-output maps for the same leak and fix them.

## Handoff sections
9 (G03)

## Evidence
