#[cfg(test)]
mod cases {
    use super::super::*;

    /// Layout width from the process-wide default must equal the scoped Xft measure (the paint
    /// measure) for caret-length prefixes 1..=60. Needs a live display: run with `--ignored`.
    #[test]
    #[ignore = "needs a live X display (DISPLAY)"]
    fn default_measure_matches_scoped_xft_for_caret_prefixes() {
        let (Some(default), Some(scoped_owner)) = (open_default_xft(), open_default_xft()) else {
            panic!("Xft must open on $DISPLAY");
        };
        let mut scoped_slot = scoped_owner.backend.borrow_mut();
        let backend = scoped_slot.as_mut().expect("backend");
        for chars in 1..=60 {
            let text = "M".repeat(chars);
            let scoped = scoped_text_measure(Some(&mut *backend), 1.0, || {
                flamewm_render_core::text_layout::layout_text(
                    &text,
                    13.0,
                    1.0e6,
                    flamewm_render_core::TextWrap::NoWrap,
                    false,
                )
                .lines[0]
                    .width
            });
            let painted = default.measure(None, 13.0, 400, &text);
            assert!(
                (scoped - painted).abs() < 0.01,
                "{chars} chars: {scoped} vs {painted}"
            );
        }
    }

    /// At a fractional output scale, the logical layout width times the scale must equal the device
    /// width paint draws at `round(size * scale)`. Needs a live display: run with `--ignored`.
    #[test]
    #[ignore = "needs a live X display (DISPLAY)"]
    fn scoped_measure_divides_device_width_by_scale() {
        let Some(owner) = open_default_xft() else {
            panic!("Xft must open on $DISPLAY");
        };
        let mut slot = owner.backend.borrow_mut();
        let backend = slot.as_mut().expect("backend");
        let text = "Settings and Explorer";
        for scale in [1.05_f32, 1.25, 1.5, 1.75, 1.95] {
            for size in 9_u8..=16 {
                let size = f32::from(size);
                let logical = scoped_text_measure(Some(&mut *backend), scale, || {
                    flamewm_render_core::text_layout::layout_text(
                        text,
                        size,
                        1.0e6,
                        flamewm_render_core::TextWrap::NoWrap,
                        false,
                    )
                    .lines[0]
                        .width
                });
                // SAFETY: the backend is live on this thread's display for the whole test.
                let device = unsafe { backend.measure_text((size * scale).round(), 400, text).0 };
                assert!(
                    (logical * scale - device).abs() < 0.5,
                    "size {size} scale {scale}: {} vs {device}",
                    logical * scale
                );
            }
        }
    }
}
