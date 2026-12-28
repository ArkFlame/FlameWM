//! Start menu icon and slide projection.

use std::cell::RefCell;
use std::io::Read;
use std::time::SystemTime;

use super::*;
use flamewm_api::motion::motion_scale;

/// Identity of a custom Start icon file. Re-projection decodes the raster again only when the
/// path or the file's length/modification time changed.
#[derive(Clone, PartialEq, Eq)]
struct StartIconKey {
    path: String,
    len: u64,
    modified: Option<SystemTime>,
}

thread_local! {
    /// Last decoded custom Start icon (25x25 RGBA), so accent/theme settings projections reuse it
    /// instead of blocking the UI thread on another file read and decode.
    static START_ICON_CACHE: RefCell<Option<(StartIconKey, RuntimeImage)>> =
        const { RefCell::new(None) };
}

/// `showAllProgramsByDefault`: whether Start opens in All Programs. Missing snapshot or key is off.
#[must_use]
pub fn start_show_all_by_default(snapshot: Option<&SettingsSnapshot>) -> bool {
    snapshot.is_some_and(|snapshot| bool_setting(snapshot, "showAllProgramsByDefault", false))
}

/// `start.showAllProgramsButton`: show the All Programs / Back to categories row.
#[must_use]
pub fn start_show_all_programs_button(snapshot: Option<&SettingsSnapshot>) -> bool {
    snapshot.is_some_and(|snapshot| {
        bool_setting(
            snapshot,
            flamewm_api::settings::START_SHOW_ALL_PROGRAMS_BUTTON_KEY,
            flamewm_api::settings::START_SHOW_ALL_PROGRAMS_BUTTON_DEFAULT,
        )
    })
}

/// `start.startInAllPrograms`: Start opens directly in the flat All Programs list.
#[must_use]
pub fn start_in_all_programs(snapshot: Option<&SettingsSnapshot>) -> bool {
    snapshot.is_some_and(|snapshot| {
        bool_setting(
            snapshot,
            flamewm_api::settings::START_START_IN_ALL_PROGRAMS_KEY,
            flamewm_api::settings::START_START_IN_ALL_PROGRAMS_DEFAULT,
        )
    })
}

/// `start.showSearchBox`: keep the search field visible before the first keystroke.
#[must_use]
pub fn start_show_search_box(snapshot: Option<&SettingsSnapshot>) -> bool {
    snapshot.is_some_and(|snapshot| {
        bool_setting(
            snapshot,
            flamewm_api::settings::START_SHOW_SEARCH_BOX_KEY,
            flamewm_api::settings::START_SHOW_SEARCH_BOX_DEFAULT,
        )
    })
}

/// `start.confirmSessionActions`: Log Out, Restart and Shut Down from Start wait for a confirm
/// strip. A missing snapshot or key keeps the on default.
#[must_use]
pub fn start_confirm_session_actions(snapshot: Option<&SettingsSnapshot>) -> bool {
    snapshot.is_none_or(|snapshot| {
        bool_setting(
            snapshot,
            flamewm_api::settings::START_CONFIRM_SESSION_ACTIONS_KEY,
            flamewm_api::settings::START_CONFIRM_SESSION_ACTIONS_DEFAULT,
        )
    })
}

/// Configured Start icon path (`customStartIcon`). `None` keeps the default `FlameWM` glyph.
#[must_use]
pub fn custom_start_icon(snapshot: &SettingsSnapshot) -> Option<String> {
    let path = text_setting(snapshot, "customStartIcon", "");
    (!path.trim().is_empty()).then_some(path)
}

/// Applies the configured Start icon to the panel. `None`, or a path that fails
/// to load, keeps the packaged default `flamewm-start.svg` already in the template.
pub(super) fn project_start_icon(
    document: &mut impl UiDocumentAccess,
    path: Option<String>,
) -> Result<(), String> {
    // Clearing (or a path that no longer loads) drops any previously applied custom raster.
    match path.as_deref().and_then(|path| load_start_icon(path).ok()) {
        Some(image) => document.image_rgba8(START_ICON_ID, image),
        None => document.image_reset(START_ICON_ID),
    }
}

/// Decodes a custom Start icon to a `START_ICON_SIZE` square RGBA raster through
/// the shared image core, which enforces the format and pixel limits.
pub(super) fn load_start_icon(path: &str) -> Result<RuntimeImage, String> {
    let path = std::path::Path::new(path);
    let format = ImageSourceFormat::from_extension(path)
        .ok_or_else(|| format!("unsupported start icon format: {}", path.display()))?;
    let (file, metadata) = open_start_icon(path)?;
    let key = StartIconKey {
        path: path.display().to_string(),
        len: metadata.len(),
        modified: metadata.modified().ok(),
    };
    if let Some(cached) = START_ICON_CACHE.with(|cache| match cache.borrow().as_ref() {
        Some((cached_key, image)) if *cached_key == key => Some(image.clone()),
        _ => None,
    }) {
        return Ok(cached);
    }
    let bytes = read_capped(file)?;
    // A custom Start icon is an icon: SVG takes the themeable-icon scheme, other formats decode as-is.
    let image = if matches!(format, ImageSourceFormat::Svg) {
        flamewm_image_core::svg::render_icon(&bytes, START_ICON_SIZE, START_ICON_SIZE)?
    } else {
        decode_bytes_at(
            &bytes,
            format,
            START_ICON_SIZE,
            START_ICON_SIZE,
            ScaleFilter::Area,
        )?
    };
    let image = RuntimeImage {
        source: path.display().to_string(),
        width: image.width,
        height: image.height,
        pixels: image.pixels,
    };
    START_ICON_CACHE.with(|cache| {
        *cache.borrow_mut() = Some((key, image.clone()));
    });
    Ok(image)
}

/// Opens a Start icon without ever blocking on what it names. `O_NONBLOCK` makes `open` return
/// immediately for a FIFO or device with no writer, and `fstat` on the descriptor then refuses
/// anything that is not a regular file. Symlinks are followed, so a link to a regular file works.
fn open_start_icon(path: &std::path::Path) -> Result<(std::fs::File, std::fs::Metadata), String> {
    let fd = rustix::fs::open(
        path,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .map_err(|error| std::io::Error::from(error).to_string())?;
    let file = std::fs::File::from(fd);
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.file_type().is_file() {
        return Err(format!(
            "start icon is not a regular file: {}",
            path.display()
        ));
    }
    if metadata.len() > MAX_START_ICON_BYTES {
        return Err(format!("start icon exceeds {MAX_START_ICON_BYTES} bytes"));
    }
    Ok((file, metadata))
}

/// Reads at most `MAX_START_ICON_BYTES` bytes. The `take` guard catches a file that grew after
/// the `fstat` in [`open_start_icon`].
fn read_capped(reader: impl std::io::Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_START_ICON_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_START_ICON_BYTES {
        return Err(format!("start icon exceeds {MAX_START_ICON_BYTES} bytes"));
    }
    Ok(bytes)
}

/// Start presentation for the panel edge hosting Start. `start_button` is the Start button's root
/// device rect `(x, y, width, height)`, which Magic Lamp folds into. `None` keeps the immediate
/// show: animations disabled, `none`, an unknown style, or Magic Lamp before the button has layout.
#[must_use]
pub fn start_slide(
    snapshot: &SettingsSnapshot,
    edge: PanelEdge,
    start_button: Option<(i32, i32, u32, u32)>,
) -> Option<SlideConfig> {
    let speed = motion_scale(snapshot);
    if speed == 0
        || !bool_setting(snapshot, "animationsEnabled", true)
        || !bool_setting(snapshot, "startAnimationEnabled", true)
    {
        return None;
    }
    let edge = match edge {
        PanelEdge::Bottom => SlideEdge::Bottom,
        PanelEdge::Top => SlideEdge::Top,
        PanelEdge::Left => SlideEdge::Left,
        PanelEdge::Right => SlideEdge::Right,
    };
    match text_setting(snapshot, "startAnimation", DEFAULT_START_ANIMATION).as_str() {
        "slide" | "slide-up" => Some(SlideConfig::slide(edge, speed)),
        "fade" => Some(SlideConfig::fade(edge, speed)),
        "magic-lamp" => start_button.map(|target| SlideConfig::lamp(edge, speed, target)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::mpsc;
    use std::time::{Duration, UNIX_EPOCH};

    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "flamewm-start-icon-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    #[test]
    fn fifo_named_png_is_refused_without_blocking() {
        let dir = scratch_dir("fifo");
        let fifo = dir.join("icon.png");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("run mkfifo");
        assert!(status.success());

        let (tx, rx) = mpsc::channel();
        let target = fifo.display().to_string();
        std::thread::spawn(move || {
            let _ = tx.send(load_start_icon(&target).map(|_| ()));
        });
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("load_start_icon must return promptly for a FIFO");
        let error = result.expect_err("a FIFO is not a Start icon");
        assert!(
            error.contains("not a regular file"),
            "unexpected error: {error}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn regular_file_and_symlink_to_it_are_read() {
        let dir = scratch_dir("regular");
        let target = dir.join("real.png");
        std::fs::File::create(&target)
            .and_then(|mut file| file.write_all(b"hello"))
            .expect("write regular file");
        let link = dir.join("link.png");
        std::os::unix::fs::symlink(&target, &link).expect("create symlink");

        for path in [&target, &link] {
            let (file, metadata) = open_start_icon(path).expect("open regular icon");
            assert!(metadata.file_type().is_file());
            assert_eq!(read_capped(file).expect("read regular icon"), b"hello");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversize_file_is_refused_by_fstat() {
        let dir = scratch_dir("oversize");
        let big = dir.join("big.png");
        std::fs::File::create(&big)
            .and_then(|file| file.set_len(MAX_START_ICON_BYTES + 1))
            .expect("create oversize file");
        let error = open_start_icon(&big).expect_err("oversize icon must be refused");
        assert!(error.contains("exceeds"), "unexpected error: {error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reader_growing_past_cap_is_refused() {
        let at_cap = vec![0u8; MAX_START_ICON_BYTES as usize];
        assert_eq!(
            read_capped(&at_cap[..])
                .expect("exact cap is allowed")
                .len(),
            at_cap.len()
        );
        let over = vec![0u8; MAX_START_ICON_BYTES as usize + 1];
        assert!(read_capped(&over[..]).is_err());
    }
}
