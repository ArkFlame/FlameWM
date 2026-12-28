use super::*;
use flamewm_api::repeat_log::RepeatLog;
use std::os::raw::{c_int, c_uint, c_ulong};
use std::sync::{Mutex, PoisonError};

/// Last capture diagnostic printed; an unchanged reason stays silent until it changes.
static CAPTURE_LOG: Mutex<RepeatLog> = Mutex::new(RepeatLog::new());

fn capture_log(reason: &str) {
    if CAPTURE_LOG
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .should_emit(reason)
    {
        eprintln!("render.overlay.capture reason={reason}");
    }
}

/// Logs a rejected image and returns the same reason as the error.
fn reject(reason: String) -> String {
    capture_log(&reason);
    reason
}

/// Straight RGBA8 capture plus the server format it was decoded from.
#[derive(Debug, Clone)]
pub struct BackdropCapture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Precomputed shift/width of one channel mask. A capture decodes every pixel with the same
/// masks, so deriving the bit geometry once per channel keeps it out of the pixel loop.
#[derive(Clone, Copy)]
struct ChannelGeometry {
    mask: u64,
    shift: u32,
    width: u32,
}

impl ChannelGeometry {
    fn new(mask: u64) -> Self {
        Self {
            mask,
            shift: super::decode::mask_shift(mask),
            width: super::decode::mask_width(mask),
        }
    }

    fn scale(self, value: u64) -> u8 {
        if self.width == 0 {
            return 0;
        }
        let field = (value & self.mask) >> self.shift;
        if self.width >= 8 {
            (field >> (self.width - 8)) as u8
        } else {
            ((field * 255) / ((1u64 << self.width) - 1)) as u8
        }
    }
}

/// Validated geometry of one captured XImage. Every size is checked before a pixel is read.
struct ImageLayout {
    width: u32,
    height: u32,
    /// Bytes per scanline as the server laid it out.
    bytes_per_line: usize,
    /// 3 for packed 24-bit pixels, 4 for 32-bit pixels.
    bytes_per_pixel: usize,
    /// `XImage.byte_order`: 0 is LSBFirst, 1 is MSBFirst.
    byte_order: u32,
    /// Channel masks after the default fallback in `channel_masks`.
    masks: (u64, u64, u64),
    /// Source bytes the image occupies: `bytes_per_line * height`.
    data_len: usize,
    /// RGBA8 output bytes: `width * height * 4`.
    out_len: usize,
}

impl ImageLayout {
    fn from_head(head: &XImageHead) -> Result<Self, String> {
        if head.depth != 24 && head.depth != 32 {
            return Err(format!("backdrop capture unsupported depth {}", head.depth));
        }
        if head.width <= 0 || head.height <= 0 {
            return Err("backdrop capture produced an invalid XImage".to_string());
        }
        // XImage fields come from the server: a negative stride cast to usize would describe a
        // multi-gigabyte slice over a small allocation, so validate before any slice is built.
        if head.bytes_per_line <= 0 {
            return Err("backdrop capture produced an invalid XImage stride".to_string());
        }
        let width = head.width as u32;
        let height = head.height as u32;
        let bytes_per_line = head.bytes_per_line as usize;
        let data_len = bytes_per_line
            .checked_mul(height as usize)
            .ok_or_else(|| "backdrop capture image size overflow".to_string())?;
        // Depth 24 is packed 3 bytes per pixel on servers that run a 24-bit framebuffer; 4 bytes
        // only at 32 bpp. Treating 24 bpp as 4 bytes would shift every pixel after the first.
        let bytes_per_pixel = match head.bits_per_pixel {
            24 => 3,
            32 => 4,
            bits => return Err(format!("backdrop capture unsupported bpp {bits}")),
        };
        let out_len = (width as usize)
            .checked_mul(4)
            .and_then(|row| row.checked_mul(height as usize))
            .ok_or_else(|| "backdrop capture output size overflow".to_string())?;
        Ok(Self {
            width,
            height,
            bytes_per_line,
            bytes_per_pixel,
            byte_order: head.byte_order as u32,
            masks: channel_masks(
                head.red_mask as u64,
                head.green_mask as u64,
                head.blue_mask as u64,
            ),
            data_len,
            out_len,
        })
    }

    /// Assembles one pixel's bytes into a word in server byte order. Packed 24-bit pixels are three
    /// bytes with no padding.
    #[inline]
    fn pixel_word(&self, bytes: &[u8]) -> u64 {
        let msb = self.byte_order == 1;
        let word = match (bytes.len(), msb) {
            (4, true) => u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            (4, false) => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            (3, true) => u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]),
            (3, false) => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0]),
            _ => 0,
        };
        u64::from(word)
    }

    /// Writes the RGBA8 pixels of `data` into `pixels`, resized to `out_len`.
    fn decode(&self, data: &[u8], pixels: &mut Vec<u8>) -> Result<(), String> {
        let row_out_len = self.width as usize * 4;
        // Both paths write every byte of the output, so a buffer of the right length is reused with
        // its old contents and needs no zeroing.
        if pixels.len() != self.out_len {
            pixels.resize(self.out_len, 0);
        }
        let (red_mask, green_mask, blue_mask) = self.masks;
        let plain_bgrx = self.bytes_per_pixel == 4
            && self.byte_order == 0
            && (red_mask, green_mask, blue_mask) == (0xff_0000, 0xff_00, 0xff)
            && self.bytes_per_line >= row_out_len
            && data.len() >= self.bytes_per_line * (self.height as usize - 1) + row_out_len;
        if plain_bgrx {
            for (row, out_row) in pixels.chunks_exact_mut(row_out_len).enumerate() {
                let start = row * self.bytes_per_line;
                let source = &data[start..start + row_out_len];
                for (out, pixel) in out_row
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(source.as_chunks::<4>().0.iter())
                {
                    out.copy_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
                }
            }
            return Ok(());
        }
        let red = ChannelGeometry::new(red_mask);
        let green = ChannelGeometry::new(green_mask);
        let blue = ChannelGeometry::new(blue_mask);
        for (row, out_row) in pixels.chunks_exact_mut(row_out_len).enumerate() {
            let row_base = row.saturating_mul(self.bytes_per_line);
            for (col, out) in out_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let off = row_base.saturating_add(col.saturating_mul(self.bytes_per_pixel));
                let end = off.saturating_add(self.bytes_per_pixel);
                let Some(bytes) = data.get(off..end) else {
                    return Err("backdrop capture row overrun".to_string());
                };
                let word = self.pixel_word(bytes);
                out.copy_from_slice(&[
                    red.scale(word),
                    green.scale(word),
                    blue.scale(word),
                    255,
                ]);
            }
        }
        Ok(())
    }
}

/// Decodes an XImage from `XGetImage` or a shared segment into straight RGBA8. The caller keeps
/// ownership of `image`; nothing is freed here.
fn decode_ximage(image: *mut XImage, pixels: &mut Vec<u8>) -> Result<(u32, u32), String> {
    // SAFETY: `image` is a live XImage; XImageHead is its public prefix layout (see xlib.rs).
    let head = unsafe { &*(image as *const XImageHead) };
    if head.data.is_null() {
        return Err(reject(
            "backdrop capture produced an invalid XImage".to_string(),
        ));
    }
    let layout = ImageLayout::from_head(head).map_err(reject)?;
    // SAFETY: the server laid out `data_len` bytes at `data` (checked by `from_head`), and the image
    // keeps them alive for the duration of this call.
    let data = unsafe { std::slice::from_raw_parts(head.data as *const u8, layout.data_len) };
    layout.decode(data, pixels).map_err(reject)?;
    Ok((layout.width, layout.height))
}

/// XGetImage of any window or pixmap drawable (`rect` is drawable-local),
/// decoded to straight RGBA8 with the live server masks.
pub(crate) fn capture_drawable_rect(
    display: *mut Display,
    drawable: u64,
    rect: (i32, i32, u32, u32),
) -> Result<BackdropCapture, String> {
    let mut pixels = Vec::new();
    let (width, height) = capture_drawable_rect_into(display, drawable, rect, &mut pixels)?;
    Ok(BackdropCapture {
        width,
        height,
        pixels,
    })
}

/// [`capture_drawable_rect`] into `pixels`, reusing its allocation. A caller that captures the same
/// rect on every check keeps one buffer, so its pages are not faulted in again each time. Returns the
/// captured `(width, height)`; on success `pixels` holds `width * height` RGBA8 pixels, and on error
/// its contents are unspecified.
pub(crate) fn capture_drawable_rect_into(
    display: *mut Display,
    drawable: u64,
    rect: (i32, i32, u32, u32),
    pixels: &mut Vec<u8>,
) -> Result<(u32, u32), String> {
    let (x, y, width, height) = rect;
    if width == 0 || height == 0 {
        return Err("backdrop capture: empty rect".to_string());
    }
    if display.is_null() || drawable == 0 {
        return Err("backdrop capture: no display/root".to_string());
    }
    // XGetImage answers NULL with a BadMatch for any rect that leaves the drawable; reject that
    // here so the caller falls back quietly instead of raising an X error.
    let (mut root, mut gx, mut gy) = (0 as c_ulong, 0 as c_int, 0 as c_int);
    let (mut dw, mut dh, mut border, mut depth) =
        (0 as c_uint, 0 as c_uint, 0 as c_uint, 0 as c_uint);
    let known = unsafe {
        crate::xlib_ext::XGetGeometry(
            display,
            drawable as c_ulong,
            &mut root,
            &mut gx,
            &mut gy,
            &mut dw,
            &mut dh,
            &mut border,
            &mut depth,
        )
    } != 0;
    if known
        && (x < 0
            || y < 0
            || i64::from(x) + i64::from(width) > i64::from(dw)
            || i64::from(y) + i64::from(height) > i64::from(dh))
    {
        return Err(format!(
            "backdrop capture rect {rect:?} outside drawable {dw}x{dh}"
        ));
    }
    let image = unsafe {
        XGetImage(
            display,
            drawable as c_ulong,
            x as c_int,
            y as c_int,
            width,
            height,
            c_ulong::MAX,
            ZPIXMAP,
        )
    };
    if image.is_null() {
        capture_log("xgetimage-null");
        return Err("backdrop capture unsupported (XGetImage returned NULL)".to_string());
    }
    let result = decode_ximage(image, pixels);
    // SAFETY: `image` came from XGetImage and is not used after this call.
    unsafe { XDestroyImage(image) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(
        depth: c_int,
        bits_per_pixel: c_int,
        bytes_per_line: c_int,
        width: c_int,
        height: c_int,
        byte_order: c_int,
        masks: (c_ulong, c_ulong, c_ulong),
    ) -> XImageHead {
        XImageHead {
            width,
            height,
            xoffset: 0,
            format: ZPIXMAP,
            data: std::ptr::null_mut(),
            byte_order,
            bitmap_unit: 32,
            bitmap_bit_order: 0,
            bitmap_pad: 32,
            depth,
            bytes_per_line,
            bits_per_pixel,
            red_mask: masks.0,
            green_mask: masks.1,
            blue_mask: masks.2,
        }
    }

    const BGRX: (c_ulong, c_ulong, c_ulong) = (0xff_0000, 0xff_00, 0xff);

    #[test]
    fn lsb_32_bit_rows_copy_bgrx_channels() {
        let layout = ImageLayout::from_head(&head(24, 32, 8, 2, 1, 0, BGRX)).unwrap();
        let data = [0x10, 0x20, 0x30, 0, 0x40, 0x50, 0x60, 0];
        let mut pixels = Vec::new();
        layout.decode(&data, &mut pixels).unwrap();
        assert_eq!(pixels, [0x30, 0x20, 0x10, 255, 0x60, 0x50, 0x40, 255]);
    }

    #[test]
    fn msb_packed_24_bit_reads_three_bytes_per_pixel() {
        let layout = ImageLayout::from_head(&head(24, 24, 8, 2, 1, 1, BGRX)).unwrap();
        let data = [0xaa, 0xbb, 0xcc, 0x01, 0x02, 0x03, 0, 0];
        let mut pixels = Vec::new();
        layout.decode(&data, &mut pixels).unwrap();
        assert_eq!(pixels, [0xaa, 0xbb, 0xcc, 255, 0x01, 0x02, 0x03, 255]);
    }

    #[test]
    fn lsb_packed_24_bit_reads_little_endian_words() {
        let layout = ImageLayout::from_head(&head(24, 24, 8, 2, 1, 0, BGRX)).unwrap();
        let data = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0, 0];
        let mut pixels = Vec::new();
        layout.decode(&data, &mut pixels).unwrap();
        assert_eq!(pixels, [0x30, 0x20, 0x10, 255, 0x60, 0x50, 0x40, 255]);
    }

    #[test]
    fn short_source_is_an_overrun_not_a_panic() {
        let layout = ImageLayout::from_head(&head(24, 32, 8, 2, 1, 0, BGRX)).unwrap();
        let mut pixels = Vec::new();
        assert!(layout.decode(&[0; 4], &mut pixels).is_err());
    }

    #[test]
    fn zero_masks_fall_back_to_bgrx() {
        let layout = ImageLayout::from_head(&head(24, 32, 8, 2, 1, 0, (0, 0, 0))).unwrap();
        assert_eq!(layout.masks, BGRX);
    }

    #[test]
    fn rejects_layouts_it_cannot_decode() {
        assert!(ImageLayout::from_head(&head(16, 32, 8, 2, 1, 0, BGRX)).is_err());
        assert!(ImageLayout::from_head(&head(24, 16, 8, 2, 1, 0, BGRX)).is_err());
        assert!(ImageLayout::from_head(&head(24, 32, 0, 2, 1, 0, BGRX)).is_err());
        assert!(ImageLayout::from_head(&head(24, 32, 8, 0, 1, 0, BGRX)).is_err());
    }
}
