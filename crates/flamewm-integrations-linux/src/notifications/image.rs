//! Notification image hint validation, decoding and icon downscaling.

use dbus::arg::messageitem::MessageItem;

use super::*;

/// Image hint caps, checked from the `(iiibiiay)` header before any pixel bytes are read.
/// Rejects non-8-bit or non RGB/RGBA data, edges over `MAX_IMAGE_EDGE`, a rowstride or byte
/// count that does not match the declared size, and payloads over `MAX_IMAGE_BYTES`.
#[must_use]
pub fn image_data_within_caps(
    width: i32,
    height: i32,
    rowstride: i32,
    bits_per_sample: i32,
    channels: i32,
    byte_len: usize,
) -> bool {
    if !(1..=MAX_IMAGE_EDGE).contains(&width) || !(1..=MAX_IMAGE_EDGE).contains(&height) {
        return false;
    }
    if bits_per_sample != 8 || !matches!(channels, 3 | 4) {
        return false;
    }
    let (Ok(width), Ok(height), Ok(stride)) = (
        usize::try_from(width),
        usize::try_from(height),
        usize::try_from(rowstride),
    ) else {
        return false;
    };
    let min_stride = width * usize::try_from(channels).unwrap_or(4);
    stride >= min_stride && byte_len <= MAX_IMAGE_BYTES && byte_len == stride.saturating_mul(height)
}

/// Validates the `(iiibiiay)` header and payload type before copying any bytes, then
/// downscales. Invalid or oversized images are dropped without an error.
pub(super) fn image_data_hint(value: &MessageItem) -> Option<NotificationImage> {
    let MessageItem::Struct(fields) = value else {
        return None;
    };
    let [
        MessageItem::Int32(width),
        MessageItem::Int32(height),
        MessageItem::Int32(rowstride),
        MessageItem::Bool(_),
        MessageItem::Int32(bits),
        MessageItem::Int32(channels),
        MessageItem::Array(data),
    ] = fields.as_slice()
    else {
        return None;
    };
    if !image_data_within_caps(*width, *height, *rowstride, *bits, *channels, data.len()) {
        return None;
    }
    let bytes = data
        .iter()
        .map(|item| match item {
            MessageItem::Byte(byte) => Some(*byte),
            _ => None,
        })
        .collect::<Option<Vec<u8>>>()?;
    downscale_to_icon(
        u32::try_from(*width).ok()?,
        u32::try_from(*height).ok()?,
        usize::try_from(*channels).ok()?,
        usize::try_from(*rowstride).ok()?,
        &bytes,
    )
}

#[cfg(test)]
mod path_symlink_tests {
    use super::*;

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
            }
        }
        !crc
    }

    fn chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
        out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }

    /// Stored-deflate 1x1 opaque RGBA PNG.
    fn one_pixel_png() -> Vec<u8> {
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::none());
        std::io::Write::write_all(&mut encoder, &[0, 0x80, 0x80, 0x80, 0xff]).unwrap();
        let idat = encoder.finish().unwrap();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        chunk(&mut out, *b"IHDR", &ihdr);
        chunk(&mut out, *b"IDAT", &idat);
        chunk(&mut out, *b"IEND", &[]);
        out
    }

    #[test]
    fn symlinked_png_decodes_while_fifo_dir_and_dangling_links_are_refused() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-nf-image-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let target = dir.join("target.png");
        std::fs::write(&target, one_pixel_png()).unwrap();
        let link = dir.join("linked.png");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let image =
            image_path_hint(link.to_str().unwrap()).expect("symlink to regular png decodes");
        assert_eq!((image.width, image.height), (1, 1));

        let fifo = dir.join("fifo-target.png");
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            fifo.as_path(),
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        )
        .unwrap();
        let fifo_link = dir.join("fifo-link.png");
        std::os::unix::fs::symlink(&fifo, &fifo_link).unwrap();
        assert!(
            image_path_hint(fifo_link.to_str().unwrap()).is_none(),
            "a symlink to a FIFO is refused without blocking"
        );

        let subdir = dir.join("dir-target.png");
        std::fs::create_dir_all(&subdir).unwrap();
        let dir_link = dir.join("dir-link.png");
        std::os::unix::fs::symlink(&subdir, &dir_link).unwrap();
        assert!(
            image_path_hint(dir_link.to_str().unwrap()).is_none(),
            "a symlink to a directory is refused"
        );

        let dangling = dir.join("dangling.png");
        std::os::unix::fs::symlink(dir.join("nowhere.png"), &dangling).unwrap();
        assert!(
            image_path_hint(dangling.to_str().unwrap()).is_none(),
            "an unresolvable link fails closed"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Nearest-neighbour downscale of a validated buffer so that neither edge exceeds
/// `NOTIFICATION_ICON_EDGE`. Output is always RGBA with alpha 255 when the source has none.
#[must_use]
pub fn downscale_to_icon(
    width: u32,
    height: u32,
    channels: usize,
    rowstride: usize,
    data: &[u8],
) -> Option<NotificationImage> {
    if width == 0 || height == 0 || !(3..=4).contains(&channels) {
        return None;
    }
    let step = width.max(height).div_ceil(NOTIFICATION_ICON_EDGE).max(1);
    let out_width = width.div_ceil(step);
    let out_height = height.div_ceil(step);
    let mut rgba = Vec::with_capacity((out_width * out_height * 4) as usize);
    for out_y in 0..out_height {
        let src_y = (out_y * step) as usize;
        for out_x in 0..out_width {
            let offset = src_y * rowstride + (out_x * step) as usize * channels;
            let pixel = data.get(offset..offset + channels)?;
            rgba.extend_from_slice(&[
                pixel[0],
                pixel[1],
                pixel[2],
                if channels == 4 { pixel[3] } else { 255 },
            ]);
        }
    }
    Some(NotificationImage {
        width: out_width,
        height: out_height,
        rgba,
    })
}

/// Decodes an absolute PNG `image-path` (plain path or `file://` URI) into a toast icon. The file
/// must be a regular file within `MAX_IMAGE_PATH_BYTES`, and its IHDR edges must fit
/// `MAX_IMAGE_EDGE`, before pixels are decoded. The result is downscaled once, as `image-data` is.
/// Anything else returns `None`, and the named-icon fallback applies.
pub(super) fn image_path_hint(reference: &str) -> Option<NotificationImage> {
    let reference = reference.trim();
    let path = match reference.strip_prefix("file://") {
        Some(rest) => percent_decode(rest)?,
        None => reference.to_owned(),
    };
    if !path.starts_with('/') || !path.to_ascii_lowercase().ends_with(".png") {
        return None;
    }
    // Symlinks are resolved first, so a legitimately linked icon still decodes. An unresolvable
    // path (missing, dangling, looping) or a resolved target that is not a regular file is refused.
    // O_NONBLOCK stops a FIFO swapped in after this check from blocking the reactor in open(2),
    // and O_NOFOLLOW refuses a symlink swapped in at the resolved final component. The file type
    // is then checked again on the opened descriptor, so the checked object is the one that is read.
    let canonical = std::fs::canonicalize(&path).ok()?;
    if !std::fs::metadata(&canonical).ok()?.is_file() {
        return None;
    }
    let fd = rustix::fs::open(
        canonical.as_path(),
        rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::NONBLOCK
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .ok()?;
    let mut file = std::fs::File::from(fd);
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_IMAGE_PATH_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_IMAGE_PATH_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if u64::try_from(bytes.len()).ok()? > MAX_IMAGE_PATH_BYTES {
        return None;
    }
    // A PNG's IHDR carries big-endian width and height at offsets 16 and 20.
    let header = bytes.get(16..24)?;
    let width = u32::from_be_bytes(header[..4].try_into().ok()?);
    let height = u32::from_be_bytes(header[4..].try_into().ok()?);
    if width == 0 || height == 0 || i64::from(width.max(height)) > i64::from(MAX_IMAGE_EDGE) {
        return None;
    }
    let decoded = flamewm_image_core::png::decode(&bytes).ok()?;
    let stride = usize::try_from(decoded.width).ok()?.checked_mul(4)?;
    downscale_to_icon(decoded.width, decoded.height, 4, stride, &decoded.pixels)
}

/// Decodes `%XX` escapes of a `file://` URI path. Malformed escapes or non-UTF-8 results are
/// rejected.
pub(super) fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}
