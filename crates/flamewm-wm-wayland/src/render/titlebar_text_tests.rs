//! Titlebar title text at the output's device scale. The glyphs are the title font rasterised at
//! device pixels and the bar is drawn 1:1, so each test checks pixels, not source text. Every test
//! also writes its bar as a PNG under `$CARGO_TARGET_DIR/titlebar-shots/` for a human to look at.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::utils::Transform;

use super::titlebar::{ChromeBuffer, Decorations, chrome_pixels_device, device_bar_size};
use crate::chrome_buttons::Feedback;
use crate::model::TITLEBAR_HEIGHT;

const W: i32 = 480;
const TITLE: &str = "Terminal - ~/projects/flamewm";
/// Background the PNGs are composited over, so translucent edges show as they would on a dark desktop.
const BACKGROUND: [u8; 3] = [0x20, 0x22, 0x26];
const IBM_PLEX: &str = "/usr/share/fonts/truetype/ibm-plex/IBMPlexSans-Regular.ttf";
const NOTO: &str = "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf";

fn lock() -> std::sync::MutexGuard<'static, ()> {
    crate::render::GLASS_STATICS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn install_font() {
    let candidates = [Path::new(IBM_PLEX), Path::new(NOTO)];
    let path = candidates
        .iter()
        .find(|path| path.exists())
        .expect("a titlebar test font is installed under /usr/share/fonts");
    crate::font::install_for_test(path).expect("the test font parses");
}

/// Band of the bar that holds the centred title: its middle half, clear of the controls.
fn title_band(w: usize) -> (usize, usize) {
    (w / 4, 3 * w / 4)
}

/// Distinct premultiplied ARGB values inside the title band. Anti-aliased glyphs produce many
/// intermediate values; a 1-bit bitmap produces only the background, ink and shadow.
fn title_colours(pixels: &[u8], w: usize, h: usize) -> usize {
    let (x0, x1) = title_band(w);
    let mut seen = HashSet::new();
    for y in 0..h {
        for x in x0..x1 {
            let at = (y * w + x) * 4;
            seen.insert([pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]);
        }
    }
    seen.len()
}

/// Premultiplied ARGB composited over [`BACKGROUND`] as RGB.
fn over_background(pixels: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(pixels.len() / 4 * 3);
    for px in pixels.chunks_exact(4) {
        let inv = 255 - u32::from(px[3]);
        for (index, channel) in [px[2], px[1], px[0]].into_iter().enumerate() {
            let bg = u32::from(BACKGROUND[index]);
            rgb.push((u32::from(channel) + (bg * inv + 127) / 255).min(255) as u8);
        }
    }
    rgb
}

/// Nearest-neighbour crop of `rgb` (`w` pixels wide) magnified by `zoom`.
fn zoomed_crop(
    rgb: &[u8],
    w: usize,
    (x0, y0, cw, ch): (usize, usize, usize, usize),
    zoom: usize,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(cw * ch * zoom * zoom * 3);
    for y in 0..ch * zoom {
        for x in 0..cw * zoom {
            let at = ((y0 + y / zoom) * w + x0 + x / zoom) * 3;
            out.extend_from_slice(&rgb[at..at + 3]);
        }
    }
    out
}

fn shot_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("titlebar-shots")
}

fn encode_png(path: &Path, rgb: &[u8], w: usize, h: usize) {
    let file = std::fs::File::create(path).expect("the shot file is created");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(rgb))
        .expect("the shot encodes");
}

/// Writes `<name>.png` (the whole bar at 1:1) and `<name>-title.png` (the title band at 4x, nearest
/// neighbour, so each device pixel is visible). Returns the bar path.
fn write_shots(name: &str, pixels: &[u8], w: usize, h: usize) -> PathBuf {
    let dir = shot_dir();
    std::fs::create_dir_all(&dir).expect("the shot directory is created");
    let rgb = over_background(pixels);
    let bar = dir.join(format!("{name}.png"));
    encode_png(&bar, &rgb, w, h);
    let (x0, x1) = title_band(w);
    let band_h = h.min(TITLEBAR_HEIGHT as usize * 2);
    let crop = zoomed_crop(&rgb, w, (x0, 0, x1 - x0, band_h), 4);
    encode_png(
        &dir.join(format!("{name}-title.png")),
        &crop,
        (x1 - x0) * 4,
        band_h * 4,
    );
    bar
}

fn bar_pixels(scale: f64) -> (Vec<u8>, usize, usize) {
    let (w, h) = device_bar_size(W, scale);
    let pixels = chrome_pixels_device(W, true, false, false, Feedback::default(), TITLE, scale);
    assert_eq!(
        pixels.len(),
        w * h * 4,
        "the bar is exactly its device size"
    );
    (pixels, w, h)
}

#[test]
fn title_text_is_rasterised_at_device_pixels_for_every_output_scale() {
    let _guard = lock();
    install_font();
    for (scale, name) in [
        (1.0, "titlebar-1.00-ibm-plex"),
        (1.25, "titlebar-1.25-ibm-plex"),
        (2.0, "titlebar-2.00-ibm-plex"),
    ] {
        let (pixels, w, h) = bar_pixels(scale);
        assert_eq!(
            w,
            (f64::from(W) * scale).round() as usize,
            "scale {scale}: width is whole device pixels"
        );
        assert_eq!(
            h,
            (f64::from(TITLEBAR_HEIGHT) * scale).round() as usize,
            "scale {scale}: height is whole device pixels"
        );
        // Anti-aliased outline text, not a 1-bit bitmap: many distinct colours across the title.
        let colours = title_colours(&pixels, w, h);
        assert!(
            colours >= 24,
            "scale {scale}: title has {colours} distinct colours, expected anti-aliased glyphs"
        );
        write_shots(name, &pixels, w, h);
    }
}

#[test]
fn a_bar_painted_before_the_font_loads_shows_the_bitmap_fallback() {
    // This is the state a titlebar paints while the font search runs. Before the fix, cached bars kept
    // it after the font was ready; this test pins the fallback so the PNG shows what users saw.
    let _guard = lock();
    crate::font::absent_for_test();
    let (pixels, w, h) = bar_pixels(1.25);
    let colours = title_colours(&pixels, w, h);
    assert!(
        colours <= 4,
        "the bitmap fallback has {colours} colours in the title band"
    );
    write_shots("titlebar-1.25-bitmap-fallback", &pixels, w, h);
}

#[test]
fn the_font_loading_drops_bars_painted_with_the_fallback() {
    let _guard = lock();
    crate::font::absent_for_test();
    let (pixels, w, h) = bar_pixels(1.25);
    let mut decorations = Decorations::default();
    decorations.parts.insert(
        1,
        ChromeBuffer {
            origin: (0, 0),
            width: W,
            scale: 1.25,
            active: true,
            maximized: false,
            rounded: false,
            feedback: Feedback::default(),
            title: TITLE.to_owned(),
            buffer: MemoryRenderBuffer::from_slice(
                &pixels,
                Fourcc::Argb8888,
                (w as i32, h as i32),
                1,
                Transform::Normal,
                None,
            ),
            desktop: Default::default(),
        },
    );
    install_font();
    decorations.invalidate_bars();
    assert!(
        decorations.parts.is_empty(),
        "a bar rasterised before the font was ready must not outlive the font becoming ready"
    );
}
