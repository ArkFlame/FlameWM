//! Scaling path for content whose size differs from the output (G31). Pure policy: no DRM handles.
//!
//! Three outcomes, each one resampling stage at most:
//! - `Native`: content equals the output. No resampling, scanout-eligible.
//! - `PlaneScale`: the primary/overlay plane scales source to destination. Only when the plane
//!   exposes scaling AND the rectangle covers the whole output (a letterbox would need a composed
//!   background). Still scanout-eligible; the atomic `TEST_ONLY` commit has the final word.
//! - `GpuOnePass`: one textured draw in the composition path into `Rect`. Integer aspect samples
//!   nearest, the others sample linear. Never a second stage.
//!
//! Upstream: cosmic-comp `src/backend/kms` keeps the overlay plane for fullscreen scanout only
//! when the plane geometry matches the output; jay `src/gfx_api.rs` vetoes direct scanout for any
//! scaled or transformed buffer (`DirectScanoutError`). Both are read-only references in `.vendor/`.

// Nothing calls into this module until the integrator hunk in docs/fusion/hunks/g19-drm.md lands.
#![allow(dead_code)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Size {
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Aspect {
    /// Fill the output; the aspect ratio may change.
    Stretch,
    /// Largest rectangle with the content aspect ratio, centred (letterbox or pillarbox).
    Fit,
    /// Whole-number multiple of the content size, centred. Falls back to `Fit` when no multiple fits.
    Integer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScaleFacts {
    pub aspect: Aspect,
    /// The plane exposes source-to-destination scaling (queried from the plane properties).
    pub plane_scaling: bool,
    /// Identity transform, no mirroring.
    pub normal_transform: bool,
    /// Opaque buffer with no backdrop or blur (see `opaque_candidate` in `mod.rs`).
    pub opaque: bool,
    /// No colour post-processing and no zoom that would need the composed path anyway.
    pub unfiltered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScalePath {
    Native,
    PlaneScale(Rect),
    GpuOnePass(Rect),
    Reject(&'static str),
}

/// Destination rectangle for `content` on `output`. `None` when either size is empty.
pub(crate) fn fit_rect(content: Size, output: Size, aspect: Aspect) -> Option<Rect> {
    if content.w == 0 || content.h == 0 || output.w == 0 || output.h == 0 {
        return None;
    }
    let (w, h) = match aspect {
        Aspect::Stretch => (output.w, output.h),
        Aspect::Fit => fit_dims(content, output),
        Aspect::Integer => {
            let k = (output.w / content.w).min(output.h / content.h);
            if k == 0 {
                fit_dims(content, output)
            } else {
                (content.w * k, content.h * k)
            }
        }
    };
    Some(Rect {
        x: (output.w - w) / 2,
        y: (output.h - h) / 2,
        w,
        h,
    })
}

/// Largest size with the content aspect ratio that fits `output`. Uses u64 products so no
/// intermediate overflows; the result never exceeds `output` on either axis.
fn fit_dims(content: Size, output: Size) -> (u32, u32) {
    let (cw, ch) = (u64::from(content.w), u64::from(content.h));
    let (ow, oh) = (u64::from(output.w), u64::from(output.h));
    let (w, h) = if cw * oh <= ch * ow {
        (cw * oh / ch, oh)
    } else {
        (ow, ch * ow / cw)
    };
    (
        u32::try_from(w).unwrap_or(output.w),
        u32::try_from(h).unwrap_or(output.h),
    )
}

/// Chooses the single resampling stage for `content` on `output`.
pub(crate) fn scale_path(content: Size, output: Size, facts: ScaleFacts) -> ScalePath {
    let Some(rect) = fit_rect(content, output, facts.aspect) else {
        return ScalePath::Reject("empty_size");
    };
    if content == output {
        return ScalePath::Native;
    }
    if !facts.normal_transform {
        return ScalePath::Reject("transform_or_mirror");
    }
    if !facts.opaque {
        return ScalePath::Reject("translucent");
    }
    if !facts.unfiltered {
        return ScalePath::Reject("colour_postprocess");
    }
    let covers_output = rect.w == output.w && rect.h == output.h;
    if facts.plane_scaling && covers_output {
        ScalePath::PlaneScale(rect)
    } else {
        ScalePath::GpuOnePass(rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FHD: Size = Size { w: 1920, h: 1080 };
    const LOW: Size = Size { w: 640, h: 480 };

    fn facts(aspect: Aspect, plane_scaling: bool) -> ScaleFacts {
        ScaleFacts {
            aspect,
            plane_scaling,
            normal_transform: true,
            opaque: true,
            unfiltered: true,
        }
    }

    #[test]
    fn empty_sizes_have_no_rect() {
        assert_eq!(fit_rect(Size { w: 0, h: 480 }, FHD, Aspect::Fit), None);
        assert_eq!(fit_rect(LOW, Size { w: 1920, h: 0 }, Aspect::Stretch), None);
    }

    #[test]
    fn stretch_fills_the_output() {
        assert_eq!(
            fit_rect(LOW, FHD, Aspect::Stretch),
            Some(Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080
            })
        );
    }

    #[test]
    fn fit_keeps_the_aspect_ratio_and_centres() {
        // 4:3 content on 16:9: height bound, 1440x1080 centred with 240 px pillarbox.
        assert_eq!(
            fit_rect(LOW, FHD, Aspect::Fit),
            Some(Rect {
                x: 240,
                y: 0,
                w: 1440,
                h: 1080
            })
        );
        // 16:9 content on 4:3 output: width bound.
        assert_eq!(
            fit_rect(FHD, Size { w: 640, h: 480 }, Aspect::Fit),
            Some(Rect {
                x: 0,
                y: 60,
                w: 640,
                h: 360
            })
        );
    }

    #[test]
    fn integer_uses_the_largest_whole_multiple() {
        // 640x480 x2 = 1280x960 fits 1920x1080; centred offsets (320, 60).
        assert_eq!(
            fit_rect(LOW, FHD, Aspect::Integer),
            Some(Rect {
                x: 320,
                y: 60,
                w: 1280,
                h: 960
            })
        );
    }

    #[test]
    fn integer_falls_back_to_fit_when_no_multiple_fits() {
        let big = Size { w: 4000, h: 3000 };
        assert_eq!(
            fit_rect(big, FHD, Aspect::Integer),
            fit_rect(big, FHD, Aspect::Fit)
        );
    }

    #[test]
    fn same_size_is_native_with_no_resampling() {
        assert_eq!(
            scale_path(FHD, FHD, facts(Aspect::Stretch, true)),
            ScalePath::Native
        );
    }

    #[test]
    fn lower_res_stretch_uses_the_plane_when_the_plane_scales() {
        assert_eq!(
            scale_path(LOW, FHD, facts(Aspect::Stretch, true)),
            ScalePath::PlaneScale(Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080
            })
        );
    }

    #[test]
    fn letterboxed_content_is_composed_in_one_pass_even_when_the_plane_scales() {
        assert_eq!(
            scale_path(LOW, FHD, facts(Aspect::Fit, true)),
            ScalePath::GpuOnePass(Rect {
                x: 240,
                y: 0,
                w: 1440,
                h: 1080
            })
        );
    }

    #[test]
    fn without_plane_scaling_lower_res_is_one_gpu_pass() {
        assert_eq!(
            scale_path(LOW, FHD, facts(Aspect::Stretch, false)),
            ScalePath::GpuOnePass(Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080
            })
        );
    }

    #[test]
    fn transform_translucent_and_postprocess_reject_resampling_paths() {
        let rotated = ScaleFacts {
            normal_transform: false,
            ..facts(Aspect::Stretch, true)
        };
        assert_eq!(
            scale_path(LOW, FHD, rotated),
            ScalePath::Reject("transform_or_mirror")
        );
        let translucent = ScaleFacts {
            opaque: false,
            ..facts(Aspect::Stretch, true)
        };
        assert_eq!(
            scale_path(LOW, FHD, translucent),
            ScalePath::Reject("translucent")
        );
        let filtered = ScaleFacts {
            unfiltered: false,
            ..facts(Aspect::Stretch, true)
        };
        assert_eq!(
            scale_path(LOW, FHD, filtered),
            ScalePath::Reject("colour_postprocess")
        );
    }

    #[test]
    fn empty_content_is_rejected_before_any_policy() {
        assert_eq!(
            scale_path(Size { w: 0, h: 0 }, FHD, facts(Aspect::Fit, true)),
            ScalePath::Reject("empty_size")
        );
    }

    #[test]
    fn fit_dims_never_exceed_the_output() {
        for (cw, ch) in [(1, 1000), (1000, 1), (7, 3), (1920, 1081)] {
            let (w, h) = fit_dims(Size { w: cw, h: ch }, FHD);
            assert!(w <= FHD.w && h <= FHD.h, "{cw}x{ch} -> {w}x{h}");
        }
    }
}

/// Plane scaling capability (G31). `scaling_filter_present` is the answer from a plane property
/// read (`SCALING_FILTER` on the primary plane). `None` means no read happened: smithay's
/// `PlaneInfo` lists formats, zpos and size hints only, so the capability is unknown and defaults
/// to "no", which keeps the composed `GpuOnePass` path.
pub(crate) fn plane_scaling_from_props(scaling_filter_present: Option<bool>) -> bool {
    scaling_filter_present.unwrap_or(false)
}

#[cfg(test)]
mod plane_capability_tests {
    use super::*;

    const OUT: Size = Size { w: 2560, h: 1440 };
    const LOW: Size = Size { w: 1280, h: 720 };

    fn facts(plane_scaling: bool) -> ScaleFacts {
        ScaleFacts {
            aspect: Aspect::Stretch,
            plane_scaling,
            normal_transform: true,
            opaque: true,
            unfiltered: true,
        }
    }

    #[test]
    fn unknown_plane_capability_defaults_to_gpu_one_pass() {
        let capable = plane_scaling_from_props(None);
        assert!(!capable);
        assert_eq!(
            scale_path(LOW, OUT, facts(capable)),
            ScalePath::GpuOnePass(Rect {
                x: 0,
                y: 0,
                w: 2560,
                h: 1440
            })
        );
    }

    #[test]
    fn advertised_plane_scaling_takes_the_plane_for_full_coverage() {
        assert!(plane_scaling_from_props(Some(true)));
        assert!(matches!(
            scale_path(LOW, OUT, facts(plane_scaling_from_props(Some(true)))),
            ScalePath::PlaneScale(_)
        ));
    }

    #[test]
    fn equal_size_is_native_regardless_of_capability() {
        assert_eq!(scale_path(OUT, OUT, facts(false)), ScalePath::Native);
    }
}
