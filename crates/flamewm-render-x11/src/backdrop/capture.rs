use super::*;
use flamewm_api::repeat_log::RepeatLog;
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
    use std::os::raw::{c_int, c_uint, c_ulong};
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
    let head = unsafe { &*(image as *const XImageHead) };
    if head.depth != 24 && head.depth != 32 {
        unsafe { XDestroyImage(image) };
        capture_log(&format!("unsupported-depth depth={}", head.depth));
        return Err(format!("backdrop capture unsupported depth {}", head.depth));
    }
    if head.width <= 0 || head.height <= 0 || head.data.is_null() {
        unsafe { XDestroyImage(image) };
        capture_log("invalid-image");
        return Err("backdrop capture produced an invalid XImage".to_string());
    }
    let width_px = head.width as u32;
    let height_px = head.height as u32;
    let (red_mask, green_mask, blue_mask) = channel_masks(
        head.red_mask as u64,
        head.green_mask as u64,
        head.blue_mask as u64,
    );
    // The masks are constant for the whole image: derive each channel's shift and width once
    // instead of inside every pixel's decode.
    let (red, green, blue) = (
        ChannelGeometry::new(red_mask),
        ChannelGeometry::new(green_mask),
        ChannelGeometry::new(blue_mask),
    );
    let byte_order = head.byte_order as u32;
    let bits_per_pixel = head.bits_per_pixel as u32;
    // XImage fields come from the server: a negative stride cast to usize would describe a
    // multi-gigabyte slice over a small allocation, so validate before building any slice.
    if head.bytes_per_line <= 0 || head.data.is_null() {
        unsafe { XDestroyImage(image) };
        capture_log("invalid-stride");
        return Err("backdrop capture produced an invalid XImage stride".to_string());
    }
    let bytes_per_line = head.bytes_per_line as usize;
    let data_len = match bytes_per_line.checked_mul(height_px as usize) {
        Some(len) => len,
        None => {
            unsafe { XDestroyImage(image) };
            capture_log("image-size-overflow");
            return Err("backdrop capture image size overflow".to_string());
        }
    };
    // XImage data is owned by the XImage; copy out row by row honoring
    // bytes_per_line, bits_per_pixel, and server byte order.
    let data = unsafe { std::slice::from_raw_parts(head.data as *const u8, data_len) };
    // Depth 24 is packed 3 bytes per pixel on servers that run a 24-bit framebuffer; 4 bytes only
    // at 32 bpp. Treating 24 bpp as 4 bytes would shift every pixel after the first.
    let bytes_per_pixel = match bits_per_pixel {
        24 => 3usize,
        32 => 4usize,
        _ => {
            unsafe { XDestroyImage(image) };
            capture_log(&format!("unsupported-bpp bpp={bits_per_pixel}"));
            return Err(format!("backdrop capture unsupported bpp {bits_per_pixel}"));
        }
    };
    let row_out_len = (width_px as usize) * 4;
    let out_len = match row_out_len.checked_mul(height_px as usize) {
        Some(len) => len,
        None => {
            unsafe { XDestroyImage(image) };
            capture_log("output-size-overflow");
            return Err("backdrop capture output size overflow".to_string());
        }
    };
    // Both paths below write every byte of the output, so a buffer of the right length is reused
    // with its old contents and needs no zeroing.
    if pixels.len() != out_len {
        pixels.resize(out_len, 0);
    }
    let plain_bgrx = bytes_per_pixel == 4
        && byte_order == 0
        && (red_mask, green_mask, blue_mask) == (0xff_0000, 0xff_00, 0xff)
        && bytes_per_line >= row_out_len
        && data.len() >= bytes_per_line * (height_px as usize - 1) + row_out_len;
    if plain_bgrx {
        for (row, out_row) in pixels.chunks_exact_mut(row_out_len).enumerate() {
            let source = &data[row * bytes_per_line..row * bytes_per_line + row_out_len];
            for (out, pixel) in out_row
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(source.as_chunks::<4>().0.iter())
            {
                out.copy_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
            }
        }
        unsafe { XDestroyImage(image) };
        return Ok((width_px, height_px));
    }
    for (row, out_row) in pixels.chunks_exact_mut(row_out_len).enumerate() {
        let row_base = row.saturating_mul(bytes_per_line);
        for (col, out) in out_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let off = row_base.saturating_add(col.saturating_mul(bytes_per_pixel));
            if off + bytes_per_pixel > data.len() {
                unsafe { XDestroyImage(image) };
                capture_log("short-row");
                return Err("backdrop capture row overrun".to_string());
            }
            let word: u64 = match bytes_per_pixel {
                4 => {
                    let raw = [data[off], data[off + 1], data[off + 2], data[off + 3]];
                    // Server byte order decides word assembly; LSBFirst
                    // (0) vs MSBFirst (1) per XImage.byte_order.
                    if byte_order == 1 {
                        u32::from_be_bytes(raw) as u64
                    } else {
                        u32::from_le_bytes(raw) as u64
                    }
                }
                3 => {
                    // Packed 24-bit: MSBFirst is b0<<16|b1<<8|b2, LSBFirst is b0|b1<<8|b2<<16.
                    let raw = [data[off], data[off + 1], data[off + 2]];
                    if byte_order == 1 {
                        u32::from_be_bytes([0, raw[0], raw[1], raw[2]]) as u64
                    } else {
                        u32::from_le_bytes([raw[0], raw[1], raw[2], 0]) as u64
                    }
                }
                _ => 0,
            };
            out.copy_from_slice(&[red.scale(word), green.scale(word), blue.scale(word), 255]);
        }
    }
    unsafe { XDestroyImage(image) };
    Ok((width_px, height_px))
}
