use super::*;

/// Colormap pixel cache bound: alpha participates in the key while XAllocColor
/// ignores it, so fades would grow the map one entry per alpha step.
const COLOR_CACHE_CAPACITY: usize = 512;

/// Explicit OpaqueFallback flatten: only used when SurfaceAlphaMode is
/// OpaqueFallback. Composited/shape paths never flatten through black.
pub(crate) fn flatten_opaque_fallback(color: Color) -> Color {
    let alpha = color.a as u16;
    Color::rgb(
        ((color.r as u16 * alpha) / 255) as u8,
        ((color.g as u16 * alpha) / 255) as u8,
        ((color.b as u16 * alpha) / 255) as u8,
    )
}

impl X11App {
    pub(crate) unsafe fn pixel(&mut self, color: Color) -> Result<u64, String> {
        // Retired: normal blend_over_black. Only explicit OpaqueFallback
        // flattens; composited/shape paths never flatten.
        let opaque = if color.a == 255
            || self.alpha_mode == SurfaceAlphaMode::CompositedArgb32
            || self.alpha_mode == SurfaceAlphaMode::ShapeBackedArgb32
        {
            color
        } else {
            flatten_opaque_fallback(color)
        };
        if let Some(pixel) = self.colors.get(&opaque) {
            return Ok(*pixel);
        }
        let mut xcolor = XColor {
            pixel: 0,
            red: u16::from(opaque.r) * 257,
            green: u16::from(opaque.g) * 257,
            blue: u16::from(opaque.b) * 257,
            flags: DO_RED | DO_GREEN | DO_BLUE,
            pad: 0,
        };
        // SAFETY: display and colormap are valid X11 resources owned by this app; xcolor is local.
        if unsafe { XAllocColor(self.display, self.colormap, &mut xcolor) } == 0 {
            return Err(format!(
                "XAllocColor failed for #{:02x}{:02x}{:02x}",
                opaque.r, opaque.g, opaque.b
            ));
        }
        // Evict one entry: a cleared map made every later paint re-issue
        // XAllocColor for colours that were still on screen.
        if self.colors.len() >= COLOR_CACHE_CAPACITY
            && let Some(oldest) = self.colors.keys().next().copied()
        {
            self.colors.remove(&oldest);
        }
        self.colors.insert(opaque, xcolor.pixel as u64);
        Ok(xcolor.pixel as u64)
    }
}
/// One channel mask with its shift and normalized maximum resolved once. Per-pixel loops
/// (image uploads) reuse the same three masks for a whole frame, so deriving the geometry
/// per call wasted a `trailing_zeros` and a shift on every pixel.
#[derive(Clone, Copy)]
pub(crate) struct ChannelMask {
    mask: u64,
    shift: u32,
    max: u64,
}

impl ChannelMask {
    pub(crate) fn new(mask: u64) -> Self {
        if mask == 0 {
            return Self {
                mask,
                shift: 0,
                max: 0,
            };
        }
        let shift = mask.trailing_zeros();
        Self {
            mask,
            shift,
            max: mask >> shift,
        }
    }

    pub(crate) fn scale(self, value: u8) -> u64 {
        if self.mask == 0 {
            return 0;
        }
        let scaled = ((value as u128 * self.max as u128) + 127) / 255;
        ((scaled as u64) << self.shift) & self.mask
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_rgb_into_common_truecolor_masks() {
        let (red, green, blue) = (
            ChannelMask::new(0x00ff_0000),
            ChannelMask::new(0x0000_ff00),
            ChannelMask::new(0x0000_00ff),
        );
        assert_eq!(
            red.scale(0x12) | green.scale(0x34) | blue.scale(0x56),
            0x0012_3456
        );
    }

    #[test]
    fn alpha_blends_over_black() {
        assert_eq!(
            flatten_opaque_fallback(Color {
                r: 200,
                g: 100,
                b: 50,
                a: 128
            }),
            Color::rgb(100, 50, 25)
        );
    }
}
