//! Image cache {pixmap,picture,mask} keyed by {node,asset,revision,w,h,treatment,foreground}.
//! SymbolicForeground premul math: eff_a=round(sa*fa/255),
//! premul=round(fg*eff_a/255). No feature-specific icon branches.
//! Runtime per-node overrides are never keyed by compiled asset_id alone:
//! the node index plus the node-local revision are part of every key.

use std::sync::Once;

use super::color::ChannelMask;
use super::*;
use flamewm_render_core::ImageTreatment;

static MASK_LOG_ONCE: Once = Once::new();

const MAX_IMAGE_CACHE_ENTRIES: usize = 256;
const MAX_IMAGE_CACHE_BYTES: usize = 32 * 1024 * 1024;

fn log_degraded_mask_once(asset_id: u16) {
    MASK_LOG_ONCE.call_once(|| {
        eprintln!(
            "FLAMEWM_RENDER_IMAGE_ALPHA degraded-clip-mask asset={asset_id} reason=xrender-unavailable"
        );
    });
}

/// Creates a ZPIXMAP XImage with zeroed, malloc'd data (XDestroyImage frees it).
/// Returns the image and its data size. Caller must XDestroyImage on success.
pub(crate) unsafe fn create_zeroed_ximage(
    display: *mut Display,
    visual: *mut Visual,
    depth: u32,
    what: &str,
    width: u32,
    height: u32,
) -> Result<(*mut XImage, usize), String> {
    let ximage = unsafe {
        XCreateImage(
            display,
            visual,
            depth,
            ZPIXMAP,
            0,
            ptr::null_mut(),
            width,
            height,
            32,
            0,
        )
    };
    if ximage.is_null() {
        return Err(format!("XCreateImage failed for {what}"));
    }
    let head = unsafe { &mut *(ximage as *mut XImageHead) };
    if head.bytes_per_line <= 0 {
        unsafe { XDestroyImage(ximage) };
        return Err("XCreateImage produced invalid bytes_per_line".to_string());
    }
    let total = match (head.bytes_per_line as usize).checked_mul(height as usize) {
        Some(total) => total,
        None => {
            unsafe { XDestroyImage(ximage) };
            return Err("XImage buffer size overflow".to_string());
        }
    };
    let data = unsafe { malloc(total) };
    if data.is_null() {
        unsafe { XDestroyImage(ximage) };
        return Err(format!("malloc failed for {total}-byte XImage"));
    }
    unsafe { ptr::write_bytes(data as *mut u8, 0, total) };
    head.data = data as *mut _;
    Ok((ximage, total))
}

fn copy_argb32_rows(
    source: &[u32],
    width: usize,
    height: usize,
    stride: usize,
    destination: &mut [u32],
) -> Result<(), String> {
    let expected = width
        .checked_mul(height)
        .ok_or_else(|| "ARGB32 upload size overflow".to_string())?;
    if source.len() != expected {
        return Err(format!(
            "ARGB32 upload has {} words; expected {expected}",
            source.len()
        ));
    }
    let required = stride
        .checked_mul(height)
        .ok_or_else(|| "ARGB32 image stride overflow".to_string())?;
    if stride < width || destination.len() < required {
        return Err("ARGB32 image stride is smaller than its pixel rows".to_string());
    }
    for y in 0..height {
        let dst = y * stride;
        let src = y * width;
        destination[dst..dst + width].copy_from_slice(&source[src..src + width]);
    }
    Ok(())
}

/// XImage byte order is a property of the server, independent of host memory.
fn image_needs_swap(byte_order: i32) -> Result<bool, String> {
    match byte_order {
        0 => Ok(cfg!(target_endian = "big")),    // LSBFirst
        1 => Ok(cfg!(target_endian = "little")), // MSBFirst
        _ => Err("invalid XImage byte order".into()),
    }
}

/// Uploads ARGB32 words into a pixmap using a temporary pixmap-bound GC.
///
/// # Safety
/// `display` must be live, `pixmap` must accept `visual` at depth 32, and the
/// caller must own the pixmap for the duration of this call.
pub(crate) unsafe fn upload_argb32_image(
    display: *mut Display,
    pixmap: Pixmap,
    visual: *mut Visual,
    argb: &[u32],
    width: u32,
    height: u32,
    what: &str,
) -> Result<(), String> {
    unsafe { upload_words_image(display, pixmap, visual, 32, argb, (width, height), what) }
}

/// Uploads 32-bit `0xAARRGGBB` words as an image of `depth` (the alpha byte is ignored at depth 24).
/// The caller checks that the visual's channel layout is the standard one for a depth below 32.
pub(crate) unsafe fn upload_words_image(
    display: *mut Display,
    pixmap: Pixmap,
    visual: *mut Visual,
    depth: u32,
    argb: &[u32],
    size: (u32, u32),
    what: &str,
) -> Result<(), String> {
    unsafe { upload_words_image_at(display, pixmap, visual, depth, argb, (size, (0, 0)), what) }
}

/// [`upload_words_image`] into the pixmap region whose top-left is `region.1` in pixmap pixels.
///
/// A moved or grew backdrop patches only its exposed strips, so the image keeps its own extent and
/// lands at the retained pixmap's offset instead of re-uploading the whole area.
///
/// # Safety
/// Same as [`upload_words_image`]; the region must lie inside the pixmap.
pub(crate) unsafe fn upload_words_image_at(
    display: *mut Display,
    pixmap: Pixmap,
    visual: *mut Visual,
    depth: u32,
    argb: &[u32],
    region: ((u32, u32), (i32, i32)),
    what: &str,
) -> Result<(), String> {
    let (size, at) = region;
    let (width, height) = size;
    if visual.is_null() {
        return Err(format!("{what}: ARGB32 visual is NULL"));
    }
    let (ximage, total) =
        unsafe { create_zeroed_ximage(display, visual, depth, what, width, height)? };
    let head = unsafe { &*(ximage as *const XImageHead) };
    let bytes_per_line = head.bytes_per_line as usize;
    if !bytes_per_line.is_multiple_of(std::mem::size_of::<u32>()) {
        unsafe { XDestroyImage(ximage) };
        return Err(format!("{what}: XImage row stride is not word-aligned"));
    }
    if head.bits_per_pixel != 32
        || head.red_mask != 0x00ff_0000
        || head.green_mask != 0x0000_ff00
        || head.blue_mask != 0xff
    {
        unsafe { XDestroyImage(ximage) };
        return Err(format!("{what}: non-standard channel layout"));
    }
    let swap = match image_needs_swap(head.byte_order) {
        Ok(swap) => swap,
        Err(error) => {
            unsafe { XDestroyImage(ximage) };
            return Err(format!("{what}: {error}"));
        }
    };
    let stride = bytes_per_line / std::mem::size_of::<u32>();
    let raw = unsafe { std::slice::from_raw_parts_mut(head.data as *mut u32, total / 4) };
    if let Err(error) = copy_argb32_rows(argb, width as usize, height as usize, stride, raw) {
        unsafe { XDestroyImage(ximage) };
        return Err(format!("{what}: {error}"));
    }
    if swap {
        for row in raw.chunks_exact_mut(stride).take(height as usize) {
            for word in &mut row[..width as usize] {
                *word = word.swap_bytes();
            }
        }
    }
    let pixmap_gc = unsafe { XCreateGC(display, pixmap, 0, ptr::null_mut()) };
    if pixmap_gc.is_null() {
        unsafe { XDestroyImage(ximage) };
        return Err(format!("XCreateGC failed for {what}"));
    }
    unsafe {
        XPutImage(
            display, pixmap, pixmap_gc, ximage, 0, 0, at.0, at.1, width, height,
        );
        XFreeGC(display, pixmap_gc);
        XDestroyImage(ximage);
    }
    Ok(())
}

/// Upload a fully opaque ARGB32 image into a pixmap matching its X11 target depth.
/// Core X11 cannot blend, and XCopyArea requires source/destination depths to match.
/// The caller checks alpha before reaching this path.
///
/// # Safety
/// `display`, `pixmap`, and the native X11 resources must remain valid during upload.
pub(crate) unsafe fn upload_opaque_argb32_image(
    display: *mut Display,
    screen: i32,
    pixmap: Pixmap,
    depth: u32,
    argb: &[u32],
    width: u32,
    height: u32,
) -> Result<(), String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "opaque X11 upload size overflow".to_string())?;
    if argb.len() != expected || !argb.iter().all(|word| word >> 24 == 255) {
        return Err("core X11 upload requires exactly width*height opaque pixels".to_string());
    }
    let visual = if depth == unsafe { XDefaultDepth(display, screen) } as u32 {
        unsafe { XDefaultVisual(display, screen) }
    } else {
        let mut info: XVisualInfo = unsafe { std::mem::zeroed() };
        if unsafe { XMatchVisualInfo(display, screen, depth as i32, TRUE_COLOR_CLASS, &mut info) }
            == 0
        {
            return Err(format!("no TrueColor visual for core X11 depth {depth}"));
        }
        info.visual
    };
    if visual.is_null() {
        return Err(format!("no usable visual for core X11 depth {depth}"));
    }
    let (ximage, total) = unsafe {
        create_zeroed_ximage(
            display,
            visual,
            depth,
            "core X11 opaque upload",
            width,
            height,
        )?
    };
    let head = unsafe { &*(ximage as *const XImageHead) };
    // The three channel geometries are constant for the whole image: resolve them once.
    let (red, green, blue) = (
        ChannelMask::new(head.red_mask as u64),
        ChannelMask::new(head.green_mask as u64),
        ChannelMask::new(head.blue_mask as u64),
    );
    let color_of = |word: u32| -> u64 {
        red.scale(((word >> 16) & 255) as u8)
            | green.scale(((word >> 8) & 255) as u8)
            | blue.scale((word & 255) as u8)
    };
    let bytes_per_line = head.bytes_per_line as usize;
    // 32-bpp images with a word-aligned stride are written as words straight into the XImage
    // data, the same layout `XPutPixel` produces: native order, byte-swapped when the image's
    // byte order differs. Other depths keep the per-pixel `XPutPixel` path.
    let word_swap = match (head.bits_per_pixel, image_needs_swap(head.byte_order)) {
        (32, Ok(swap)) if bytes_per_line % 4 == 0 && bytes_per_line / 4 >= width as usize => {
            Some(swap)
        }
        _ => None,
    };
    if width > 0 {
        match word_swap {
            Some(swap) => {
                let stride = bytes_per_line / std::mem::size_of::<u32>();
                let raw =
                    unsafe { std::slice::from_raw_parts_mut(head.data as *mut u32, total / 4) };
                for (row_out, row_in) in raw
                    .chunks_mut(stride)
                    .zip(argb.chunks_exact(width as usize))
                {
                    for (out, &word) in row_out[..width as usize].iter_mut().zip(row_in) {
                        let color = color_of(word) as u32;
                        *out = if swap { color.swap_bytes() } else { color };
                    }
                }
            }
            None => {
                for (y, row) in argb.chunks(width as usize).enumerate() {
                    for (x, &word) in row.iter().enumerate() {
                        unsafe { XPutPixel(ximage, x as i32, y as i32, color_of(word) as _) };
                    }
                }
            }
        }
    }
    let gc = unsafe { XCreateGC(display, pixmap, 0, ptr::null_mut()) };
    if gc.is_null() {
        unsafe { XDestroyImage(ximage) };
        return Err("XCreateGC failed for opaque core X11 upload".to_string());
    }
    unsafe {
        XPutImage(display, pixmap, gc, ximage, 0, 0, 0, 0, width, height);
        XFreeGC(display, gc);
        XDestroyImage(ximage);
    }
    Ok(())
}

pub(crate) fn image_cache_key(
    node: u32,
    asset_id: u16,
    width: u32,
    height: u32,
    revision: u64,
    treatment: ImageTreatment,
    fg: Color,
) -> ImageCacheKey {
    let treatment_byte = match treatment {
        ImageTreatment::Original => 0u8,
        ImageTreatment::SymbolicForeground => 1u8,
    };
    ImageCacheKey {
        node,
        asset: asset_id,
        width,
        height,
        revision,
        treatment: treatment_byte,
        fg_r: fg.r,
        fg_g: fg.g,
        fg_b: fg.b,
        fg_a: fg.a,
    }
}

impl X11App {
    fn refresh_image_cache_gauges(&self) {
        let total: usize = self.images.values().map(|image| image.bytes).sum();
        refresh_image_gauge(total as u64);
    }

    pub(super) fn alloc_pixmap(
        &mut self,
        drawable: Drawable,
        width: u32,
        height: u32,
        depth: u32,
    ) -> Result<(Pixmap, usize), String> {
        let (root_w, root_h) = self.root_extent();
        unsafe {
            self.allocator.create_pixmap(
                self.display,
                drawable,
                width,
                height,
                depth,
                root_w,
                root_h,
            )
        }
    }

    pub(super) fn free_pixmap_tracked(&mut self, pixmap: Pixmap, bytes: usize) {
        unsafe { self.allocator.free_pixmap(self.display, pixmap, bytes) };
    }

    unsafe fn evict_node_images(&mut self, key: ImageCacheKey) {
        let stale_keys: Vec<ImageCacheKey> = self
            .images
            .keys()
            .filter(|cached| cached.node == key.node && **cached != key)
            .copied()
            .collect();
        for stale_key in stale_keys {
            if let Some(stale) = self.images.remove(&stale_key) {
                let display = self.display;
                unsafe { free_cached_image(display, &mut self.allocator, stale) };
            }
        }
        self.refresh_image_cache_gauges();
    }

    unsafe fn insert_cached_image(
        &mut self,
        key: ImageCacheKey,
        cached: CachedImage,
    ) -> Result<(), String> {
        if cached.bytes > MAX_IMAGE_CACHE_BYTES {
            let display = self.display;
            unsafe { free_cached_image(display, &mut self.allocator, cached) };
            return Err(format!(
                "image asset {}x{} exceeds {MAX_IMAGE_CACHE_BYTES}-byte cache budget",
                key.width, key.height
            ));
        }
        let entries: Vec<(ImageCacheKey, u64, usize)> = self
            .images
            .iter()
            .map(|(key, image)| (*key, image.last_used, image.bytes))
            .collect();
        let mut cache_bytes = entries.iter().map(|entry| entry.2).sum::<usize>();
        for eviction_key in lru_eviction_plan(
            &entries,
            MAX_IMAGE_CACHE_ENTRIES,
            MAX_IMAGE_CACHE_BYTES,
            cached.bytes,
        ) {
            let Some(evicted) = self.images.remove(&eviction_key) else {
                continue;
            };
            cache_bytes = cache_bytes.saturating_sub(evicted.bytes);
            let display = self.display;
            unsafe { free_cached_image(display, &mut self.allocator, evicted) };
        }
        let total = cache_bytes.saturating_add(cached.bytes);
        self.image_use_clock = self.image_use_clock.saturating_add(1);
        let cached = CachedImage {
            last_used: self.image_use_clock,
            ..cached
        };
        self.images.insert(key, cached);
        // `cache_bytes` already tracks every surviving entry, so the gauge needs no second
        // full scan of the cache after the insert.
        refresh_image_gauge(total as u64);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn image_pixmap(
        &mut self,
        node: u32,
        asset_id: u16,
        pixels: &[u8],
        src_width: u32,
        src_height: u32,
        revision: u64,
        width: u32,
        height: u32,
        treatment: ImageTreatment,
        tint: Option<Color>,
    ) -> Result<CachedImage, String> {
        let fg = tint.unwrap_or(Color {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        });
        let key = image_cache_key(node, asset_id, width, height, revision, treatment, fg);
        self.image_use_clock = self.image_use_clock.saturating_add(1);
        let stamp = self.image_use_clock;
        if let Some(cached) = self.images.get_mut(&key) {
            cached.last_used = stamp;
            return Ok(*cached);
        }
        unsafe { self.evict_node_images(key) };
        if self.xrender.is_some() {
            // True-alpha path: 32-bit TrueColor visual pixmap + XPutImage of
            // ARGB32 words. XCreatePixmap against the (24-bit default) window
            // with depth 32 has no matching visual and XPutImage then dies
            // with BadMatch, so match a 32-bit TrueColor visual explicitly.
            let root = unsafe { XRootWindow(self.display, self.screen) };
            // The 32-bit TrueColor visual is resolved once at startup and never changes for
            // this display; matching it per upload only costs a server round trip.
            if let Some(visual) = self.argb_visual {
                let (pixmap, pix_bytes) = match self.alloc_pixmap(root, width, height, 32) {
                    Ok(created) => created,
                    Err(error) => {
                        return Err(format!("image asset {asset_id}: {error}"));
                    }
                };
                let argb = match treatment {
                    ImageTreatment::Original => {
                        super::original_argb32(pixels, src_width, src_height, width, height, tint)
                    }
                    ImageTreatment::SymbolicForeground => super::symbolic_foreground_argb32(
                        pixels, src_width, src_height, width, height, fg,
                    ),
                };
                if let Err(error) =
                    unsafe { self.upload_argb32_words(pixmap, visual, &argb, width, height) }
                {
                    self.free_pixmap_tracked(pixmap, pix_bytes);
                    return Err(error);
                }
                let cached = CachedImage {
                    pixmap,
                    picture: 1,
                    mask: 0,
                    mask_bytes: 0,
                    bytes: pix_bytes,
                    last_used: 0,
                };
                unsafe { self.insert_cached_image(key, cached) }?;
                return Ok(cached);
            }
            eprintln!(
                "FLAMEWM_RENDER_IMAGE_ALPHA degraded-clip-mask asset={asset_id} reason=no-32bit-visual"
            );
        }
        // Degraded path (no XRender): depth pixmap + 1-bit threshold mask.
        log_degraded_mask_once(asset_id);
        let (pixmap, pix_bytes) =
            match self.alloc_pixmap(self.window, width, height, self.depth as u32) {
                Ok(created) => created,
                Err(error) => return Err(format!("image asset {asset_id}: {error}")),
            };
        if let Err(error) = unsafe {
            self.upload_opaque_fallback(pixmap, pixels, src_width, src_height, width, height)
        } {
            self.free_pixmap_tracked(pixmap, pix_bytes);
            return Err(error);
        }
        let mask = match unsafe {
            self.build_threshold_mask(pixels, src_width, src_height, width, height, asset_id)
        } {
            Ok(mask) => mask,
            Err(error) => {
                self.free_pixmap_tracked(pixmap, pix_bytes);
                return Err(error);
            }
        };
        let mask_bytes = if mask == 0 {
            0
        } else {
            super::native::xresource::pixmap_byte_estimate(width, height, 1)
        };
        let cached = CachedImage {
            pixmap,
            picture: 0,
            mask,
            mask_bytes,
            bytes: pix_bytes.saturating_add(mask_bytes),
            last_used: 0,
        };
        unsafe { self.insert_cached_image(key, cached) }?;
        Ok(cached)
    }

    pub(crate) unsafe fn upload_argb32_words(
        &mut self,
        pixmap: Pixmap,
        visual: *mut Visual,
        argb: &[u32],
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        if visual.is_null() {
            return Err("ARGB32 visual is NULL".to_string());
        }
        unsafe {
            upload_argb32_image(
                self.display,
                pixmap,
                visual,
                argb,
                width,
                height,
                "ARGB32 upload",
            )
        }
    }

    /// Uploads `width * height` `0xAARRGGBB` words into the pixmap region at `at`.
    ///
    /// # Safety
    ///
    /// `pixmap` must be a live 32-bit pixmap on this app's display and the region must lie inside
    /// it.
    pub(crate) unsafe fn upload_argb32_words_at(
        &mut self,
        pixmap: Pixmap,
        visual: *mut Visual,
        argb: &[u32],
        width: u32,
        height: u32,
        at: (i32, i32),
    ) -> Result<(), String> {
        if visual.is_null() {
            return Err("ARGB32 visual is NULL".to_string());
        }
        unsafe {
            upload_words_image_at(
                self.display,
                pixmap,
                visual,
                32,
                argb,
                ((width, height), at),
                "ARGB32 patch",
            )
        }
    }

    pub(crate) unsafe fn upload_opaque_fallback(
        &mut self,
        pixmap: Pixmap,
        pixels: &[u8],
        src_width: u32,
        src_height: u32,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let visual = unsafe { XDefaultVisual(self.display, self.screen) };
        if visual.is_null() {
            return Err("XDefaultVisual returned NULL".to_string());
        }
        let (ximage, _) = unsafe {
            create_zeroed_ximage(
                self.display,
                visual,
                self.depth as u32,
                "image fallback",
                width,
                height,
            )?
        };
        let head = unsafe { &*(ximage as *const XImageHead) };
        // Masks are constant across the image; resolve their bit geometry once, not per pixel.
        let (red, green, blue) = (
            ChannelMask::new(head.red_mask as u64),
            ChannelMask::new(head.green_mask as u64),
            ChannelMask::new(head.blue_mask as u64),
        );
        // The source and destination extents usually match an icon's own size: skip two u64
        // divisions per pixel then, since the scaled index is exactly the identity.
        let same_size = width == src_width && height == src_height;
        for y in 0..height {
            let sy = if same_size {
                y
            } else {
                ((y as u64 * src_height as u64) / height as u64) as u32
            };
            for x in 0..width {
                let sx = if same_size {
                    x
                } else {
                    ((x as u64 * src_width as u64) / width as u64) as u32
                };
                let offset = ((sy as usize * src_width as usize) + sx as usize) * 4;
                let pixel = red.scale(pixels[offset])
                    | green.scale(pixels[offset + 1])
                    | blue.scale(pixels[offset + 2]);
                unsafe { XPutPixel(ximage, x as i32, y as i32, pixel as _) };
            }
        }
        unsafe {
            XPutImage(
                self.display,
                pixmap,
                self.gc,
                ximage,
                0,
                0,
                0,
                0,
                width,
                height,
            )
        };
        unsafe { XDestroyImage(ximage) };
        Ok(())
    }

    unsafe fn build_threshold_mask(
        &mut self,
        pixels: &[u8],
        src_width: u32,
        src_height: u32,
        width: u32,
        height: u32,
        asset_id: u16,
    ) -> Result<Pixmap, String> {
        // Alpha of the destination pixel (x, y), read straight from the source. Same-extent images
        // need no resampling: the scaled index is the identity, so the u64 divisions are skipped.
        // Nothing is buffered per pixel, so a cache miss costs no w*h scratch allocation.
        let same_size = width == src_width && height == src_height;
        let alpha_at = |x: u32, y: u32| -> u8 {
            let (sx, sy) = if same_size {
                (x, y)
            } else {
                (
                    ((x as u64 * src_width as u64) / width as u64) as u32,
                    ((y as u64 * src_height as u64) / height as u64) as u32,
                )
            };
            pixels[((sy as usize * src_width as usize) + sx as usize) * 4 + 3]
        };
        let any_transparent = (0..height).any(|y| (0..width).any(|x| alpha_at(x, y) < 128));
        if !any_transparent {
            return Ok(0);
        }
        let (root_w, root_h) = self.root_extent();
        let (mask, _) = unsafe {
            self.allocator.create_pixmap(
                self.display,
                self.window,
                width,
                height,
                1,
                root_w,
                root_h,
            )
        }
        .map_err(|error| format!("transparency mask asset {asset_id}: {error}"))?;
        let mask_gc = unsafe { XCreateGC(self.display, mask, 0, ptr::null_mut()) };
        if mask_gc.is_null() {
            self.free_pixmap_tracked(
                mask,
                super::native::xresource::pixmap_byte_estimate(width, height, 1),
            );
            return Err(format!(
                "XCreateGC failed for transparency mask asset {asset_id}"
            ));
        }
        unsafe { XSetForeground(self.display, mask_gc, 0) };
        unsafe { XFillRectangle(self.display, mask, mask_gc, 0, 0, width, height) };
        unsafe { XSetForeground(self.display, mask_gc, 1) };
        for y in 0..height {
            let mut x = 0u32;
            while x < width {
                while x < width && alpha_at(x, y) < 128 {
                    x += 1;
                }
                let start = x;
                while x < width && alpha_at(x, y) >= 128 {
                    x += 1;
                }
                if x > start {
                    unsafe {
                        XFillRectangle(
                            self.display,
                            mask,
                            mask_gc,
                            start as i32,
                            y as i32,
                            x - start,
                            1,
                        )
                    };
                }
            }
        }
        unsafe { XFreeGC(self.display, mask_gc) };
        Ok(mask)
    }
}

/// Pure LRU bookkeeping behind `insert_cached_image`, free of X resources. `entries` holds
/// `(key, last_used, bytes)` for every resident image. Returns the keys to evict, least recently
/// used first, until the count is below `max_entries` and `incoming_bytes` fits in `max_bytes`.
/// The incoming entry is not part of `entries`, so it can never be returned.
fn lru_eviction_plan<K: Copy>(
    entries: &[(K, u64, usize)],
    max_entries: usize,
    max_bytes: usize,
    incoming_bytes: usize,
) -> Vec<K> {
    let mut count = entries.len();
    let mut bytes = entries.iter().map(|entry| entry.2).sum::<usize>();
    if count < max_entries && bytes.saturating_add(incoming_bytes) <= max_bytes {
        return Vec::new();
    }
    let mut by_age = entries.to_vec();
    by_age.sort_by_key(|entry| entry.1);
    let mut evict = Vec::new();
    for (key, _, entry_bytes) in by_age {
        if count < max_entries && bytes.saturating_add(incoming_bytes) <= max_bytes {
            break;
        }
        evict.push(key);
        count -= 1;
        bytes = bytes.saturating_sub(entry_bytes);
    }
    evict
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_plan_evicts_oldest_first_until_count_cap_holds() {
        let entries = [(1u32, 40u64, 1usize), (2, 10, 1), (3, 30, 1), (4, 20, 1)];
        // Cap 2 with incoming entry: count must drop below 2, so three evictions in age order.
        assert_eq!(lru_eviction_plan(&entries, 2, usize::MAX, 1), vec![2, 4, 3]);
        // Cap 4: count 4 is not below 4, so exactly the single oldest entry goes.
        assert_eq!(lru_eviction_plan(&entries, 4, usize::MAX, 1), vec![2]);
    }

    #[test]
    fn lru_plan_evicts_until_incoming_bytes_fit_budget() {
        let entries = [(1u32, 1u64, 40usize), (2, 2, 40), (3, 3, 40)];
        // 120 + 50 > 100 evicts key 1 (80 + 50 > 100 still), then key 2 (40 + 50 fits).
        assert_eq!(lru_eviction_plan(&entries, 10, 100, 50), vec![1, 2]);
        // Already fitting: nothing is evicted.
        assert_eq!(lru_eviction_plan(&entries, 10, 200, 50), Vec::<u32>::new());
    }

    #[test]
    fn lru_plan_never_evicts_incoming_entry_even_when_it_alone_exceeds_budget() {
        let entries = [(1u32, 5u64, 10usize), (2, 6, 10)];
        let incoming_key = 9u32;
        // Incoming 150 cannot fit a 100-byte budget even when empty: every resident goes,
        // and the incoming key (absent from `entries`) is never selected.
        let evicted = lru_eviction_plan(&entries, 10, 100, 150);
        assert_eq!(evicted, vec![1, 2]);
        assert!(!evicted.contains(&incoming_key));
    }

    #[test]
    fn cache_budget_admits_one_4k_rgba_surface_and_stays_bounded() {
        let four_k_rgba = 3840usize * 2160 * 4;
        assert!(four_k_rgba <= MAX_IMAGE_CACHE_BYTES);
        const { assert!(MAX_IMAGE_CACHE_BYTES <= 64 * 1024 * 1024) };
        assert!(four_k_rgba * 2 > MAX_IMAGE_CACHE_BYTES);
    }

    #[test]
    fn argb32_row_copy_respects_ximage_stride() {
        let source = [0x1122_3344, 0x5566_7788, 0x99aa_bbcc, 0xddee_ff00];
        let mut destination = [0xdead_beef; 6];

        copy_argb32_rows(&source, 2, 2, 3, &mut destination).unwrap();

        assert_eq!(
            destination,
            [
                0x1122_3344,
                0x5566_7788,
                0xdead_beef,
                0x99aa_bbcc,
                0xddee_ff00,
                0xdead_beef
            ]
        );
    }

    #[test]
    fn argb32_row_copy_rejects_short_source_and_stride() {
        assert!(copy_argb32_rows(&[1, 2, 3], 2, 2, 2, &mut [0; 4]).is_err());
        assert!(copy_argb32_rows(&[1, 2, 3, 4], 2, 2, 1, &mut [0; 2]).is_err());
    }

    #[test]
    fn ximage_byte_order_preserves_argb_channels() {
        for (order, expected) in [(0, [0x33, 0x22, 0x11, 0x80]), (1, [0x80, 0x11, 0x22, 0x33])] {
            let word = 0x8011_2233_u32;
            let encoded = if image_needs_swap(order).unwrap() {
                word.swap_bytes()
            } else {
                word
            };
            assert_eq!(encoded.to_ne_bytes(), expected);
        }
        assert!(image_needs_swap(2).is_err());
    }

    #[test]
    fn ximage_argb_roundtrip_on_test_display() {
        use crate::xlib::{
            XCloseDisplay, XCreatePixmap, XDefaultScreen, XFreePixmap, XGetImage, XOpenDisplay,
            XRootWindow,
        };
        let Some(name) = std::env::var_os("FLAMEWM_TEST_DISPLAY") else {
            return;
        };
        let name = std::ffi::CString::new(name.to_string_lossy().as_bytes()).unwrap();
        // SAFETY: all resources are created and released on this test-only display.
        unsafe {
            let display = XOpenDisplay(name.as_ptr());
            assert!(!display.is_null());
            let screen = XDefaultScreen(display);
            let mut info: XVisualInfo = std::mem::zeroed();
            assert_ne!(
                XMatchVisualInfo(display, screen, 32, TRUE_COLOR_CLASS, &mut info),
                0
            );
            let pixmap = XCreatePixmap(display, XRootWindow(display, screen), 3, 1, 32);
            let colors = [0x8011_2233, 0xffe0_1005, 0xff04_80e1];
            upload_argb32_image(display, pixmap, info.visual, &colors, 3, 1, "test").unwrap();
            let image = XGetImage(display, pixmap, 0, 0, 3, 1, !0, 2);
            assert!(!image.is_null());
            let head = &*(image as *const XImageHead);
            assert_eq!(head.bits_per_pixel, 32);
            let bytes = std::slice::from_raw_parts(head.data.cast::<u8>(), 12);
            let actual: Vec<u32> = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&p| {
                    if head.byte_order == 0 {
                        u32::from_le_bytes(p)
                    } else {
                        u32::from_be_bytes(p)
                    }
                })
                .collect();
            assert_eq!(actual, colors);
            XDestroyImage(image);
            XFreePixmap(display, pixmap);
            XCloseDisplay(display);
        }
    }

    #[test]
    fn argb32_uploader_keeps_caller_error_context() {
        let error = unsafe {
            upload_argb32_image(
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &[],
                1,
                1,
                "external ARGB32 upload",
            )
        }
        .unwrap_err();

        assert_eq!(error, "external ARGB32 upload: ARGB32 visual is NULL");
    }

    #[test]
    fn per_node_overrides_never_collide_on_asset_alone() {
        let fg = Color::rgb(255, 255, 255);
        let a = image_cache_key(0, 0, 10, 10, 1, ImageTreatment::Original, fg);
        let b = image_cache_key(1, 0, 10, 10, 1, ImageTreatment::Original, fg);
        assert_ne!(a, b, "sibling nodes sharing asset must key separately");
        let a2 = image_cache_key(0, 0, 10, 10, 2, ImageTreatment::Original, fg);
        assert_ne!(a, a2, "revision advance must change the key");
        let a_resized = image_cache_key(0, 0, 12, 10, 2, ImageTreatment::Original, fg);
        assert_ne!(a2, a_resized, "size is part of the key");
        let a_tinted = image_cache_key(
            0,
            0,
            12,
            10,
            2,
            ImageTreatment::SymbolicForeground,
            Color::rgb(10, 20, 30),
        );
        assert_ne!(a_resized, a_tinted, "treatment+palette are part of the key");
    }

    #[test]
    fn pixmap_accounting_includes_depth() {
        use super::super::native::xresource::pixmap_byte_estimate;
        assert_eq!(pixmap_byte_estimate(2, 3, 32), 24);
        assert_eq!(pixmap_byte_estimate(2, 3, 1), 6);
    }
}
