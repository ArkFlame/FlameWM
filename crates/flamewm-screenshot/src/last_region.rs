//! The last confirmed `--region` rectangle, remembered between runs for `--last-region`.
//!
//! The rectangle is stored in root space together with the layout it was confirmed on, so a changed
//! monitor arrangement or density never reuses it silently. The file lives under
//! `$XDG_STATE_HOME/flamewm`, or `~/.local/state/flamewm` when that variable is unset or relative.

use crate::capture::Rect;
use crate::outputs::Grid;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const HEADER: &str = "flamewm-last-region 1";
const FILE_NAME: &str = "screenshot-last-region";

/// A confirmed rectangle in root space, with the layout (canvas rectangle and its pixel size) it
/// was confirmed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stored {
    pub rect: Rect,
    pub layout: Grid,
}

/// The state file for the given environment values, or `None` without a usable home directory. A
/// relative or empty `HOME` is not a home directory: joining it would write the file under the
/// working directory, where a later run from elsewhere never looks.
#[must_use]
pub fn path_from(state_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let home = home.map(Path::new).filter(|path| path.is_absolute());
    let base = match state_home.map(Path::new).filter(|path| path.is_absolute()) {
        Some(base) => base.to_path_buf(),
        None => home?.join(".local/state"),
    };
    Some(base.join("flamewm").join(FILE_NAME))
}

/// The state file in the current environment.
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    path_from(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// The layout of a capture: the desktop grid when screencopy provided one, otherwise the X11 root.
#[must_use]
pub fn layout_of(grid: Option<Grid>, root: Rect) -> Grid {
    grid.unwrap_or(Grid {
        rect: root,
        px: (root.w, root.h),
    })
}

/// The stored rectangle when it was confirmed on exactly this layout and still lies inside it. The
/// capture may then skip the overlay.
#[must_use]
pub fn reusable(stored: Stored, layout: Grid) -> Option<Rect> {
    (stored.layout == layout && layout.rect.intersect(stored.rect) == Some(stored.rect))
        .then_some(stored.rect)
}

/// The stored rectangle clipped to the current layout, to pre-fill the overlay when it cannot be
/// reused. `None` when it lies entirely outside the layout.
#[must_use]
pub fn prefill(stored: Stored, layout: Grid) -> Option<Rect> {
    layout.rect.intersect(stored.rect)
}

fn encode(stored: Stored) -> String {
    let (r, l) = (stored.rect, stored.layout);
    format!(
        "{HEADER}\n{} {} {} {}\n{} {} {} {} {} {}\n",
        r.x, r.y, r.w, r.h, l.rect.x, l.rect.y, l.rect.w, l.rect.h, l.px.0, l.px.1
    )
}

/// Exactly `N` whitespace-separated integers, or `None`.
fn numbers<const N: usize>(line: &str) -> Option<[i64; N]> {
    let mut out = [0_i64; N];
    let mut parts = line.split_ascii_whitespace();
    for slot in &mut out {
        *slot = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// Parses the state file. Another version, a missing or extra line, or any out-of-range number reads
/// as no stored region.
#[must_use]
pub fn decode(text: &str) -> Option<Stored> {
    let mut lines = text.lines();
    if lines.next()? != HEADER {
        return None;
    }
    let rect = numbers::<4>(lines.next()?)?;
    let layout = numbers::<6>(lines.next()?)?;
    if lines.next().is_some() {
        return None;
    }
    Some(Stored {
        rect: Rect {
            x: i32::try_from(rect[0]).ok()?,
            y: i32::try_from(rect[1]).ok()?,
            w: u32::try_from(rect[2]).ok()?,
            h: u32::try_from(rect[3]).ok()?,
        },
        layout: Grid {
            rect: Rect {
                x: i32::try_from(layout[0]).ok()?,
                y: i32::try_from(layout[1]).ok()?,
                w: u32::try_from(layout[2]).ok()?,
                h: u32::try_from(layout[3]).ok()?,
            },
            px: (
                u32::try_from(layout[4]).ok()?,
                u32::try_from(layout[5]).ok()?,
            ),
        },
    })
}

/// The stored region, or `None` when there is no readable file.
#[must_use]
pub fn load(path: &Path) -> Option<Stored> {
    decode(&fs::read_to_string(path).ok()?)
}

/// Writes the region atomically: a private temporary file in the same directory, then a rename, so
/// a reader sees either the old file or the new one. The file is created mode 0600.
pub fn save(path: &Path, stored: Stored) -> Result<(), String> {
    let dir = path.parent().ok_or("state path has no directory")?;
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = dir.join(format!(".{FILE_NAME}.{}.tmp", std::process::id()));
    let written = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(encode(stored).as_bytes())?;
        file.sync_all()
    })();
    if let Err(error) = written.and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("{}: {error}", path.display()));
    }
    // The rename lives in the directory: sync it too, or a crash can roll the directory back to the
    // previous region. The new file is already in place, so a failed sync is not reported as a loss.
    if let Ok(directory) = fs::File::open(dir) {
        let _ = directory.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two outputs side by side, the left one at a negative origin, at density 1.
    const LAYOUT: Grid = Grid {
        rect: Rect {
            x: -1920,
            y: 0,
            w: 3840,
            h: 1080,
        },
        px: (3840, 1080),
    };

    fn stored(x: i32, y: i32, w: u32, h: u32) -> Stored {
        Stored {
            rect: Rect { x, y, w, h },
            layout: LAYOUT,
        }
    }

    #[test]
    fn stored_region_round_trips_through_the_file_format() {
        let original = stored(-100, 20, 300, 200);
        assert_eq!(decode(&encode(original)), Some(original));
    }

    #[test]
    fn decode_rejects_other_versions_and_malformed_files() {
        let good = encode(stored(0, 0, 10, 10));
        assert!(decode(&good).is_some());
        assert_eq!(
            decode(&good.replace("flamewm-last-region 1", "flamewm-last-region 2")),
            None
        );
        assert_eq!(decode(&format!("{good}extra\n")), None);
        assert_eq!(decode("flamewm-last-region 1\n0 0 10\n"), None);
        assert_eq!(
            decode("flamewm-last-region 1\n0 0 -10 10\n0 0 1 1 1 1\n"),
            None
        );
        assert_eq!(decode(""), None);
    }

    #[test]
    fn reuse_needs_the_same_layout_and_a_rect_inside_it() {
        let region = stored(100, 100, 300, 200);
        assert_eq!(reusable(region, LAYOUT), Some(region.rect));
        let denser = Grid {
            px: (7680, 2160),
            ..LAYOUT
        };
        assert_eq!(reusable(region, denser), None);
        assert_eq!(reusable(stored(1900, 100, 300, 200), LAYOUT), None);
    }

    #[test]
    fn prefill_clips_to_the_layout_and_drops_what_is_outside() {
        // The layout spans x -1920..1920 and y 0..1080: this rectangle sticks out on the right and bottom.
        let partly_out = stored(1800, 1000, 300, 200);
        assert_eq!(
            prefill(partly_out, LAYOUT),
            Some(Rect {
                x: 1800,
                y: 1000,
                w: 120,
                h: 80
            })
        );
        assert_eq!(prefill(stored(9000, 9000, 10, 10), LAYOUT), None);
    }

    #[test]
    fn state_path_prefers_an_absolute_state_home() {
        let absolute = path_from(Some(OsStr::new("/state")), Some(OsStr::new("/home/u")));
        assert_eq!(
            absolute,
            Some(PathBuf::from("/state/flamewm/screenshot-last-region"))
        );
        let relative = path_from(Some(OsStr::new("state")), Some(OsStr::new("/home/u")));
        assert_eq!(
            relative,
            Some(PathBuf::from(
                "/home/u/.local/state/flamewm/screenshot-last-region"
            ))
        );
        assert_eq!(path_from(None, None), None);
        assert_eq!(path_from(None, Some(OsStr::new(""))), None);
        assert_eq!(path_from(None, Some(OsStr::new("home/u"))), None);
        // A usable XDG_STATE_HOME does not need a home at all.
        assert_eq!(
            path_from(Some(OsStr::new("/state")), Some(OsStr::new(""))),
            Some(PathBuf::from("/state/flamewm/screenshot-last-region"))
        );
    }

    #[test]
    fn save_then_load_returns_the_same_region_in_a_private_file() {
        let dir = std::env::temp_dir().join(format!(
            "flamewm-last-region-test-{}-{}",
            std::process::id(),
            flamewm_api::clock::unix_nanos()
        ));
        let path = dir.join(FILE_NAME);
        let region = stored(5, 6, 7, 8);
        save(&path, region).expect("save");
        assert_eq!(load(&path), Some(region));
        // The temporary file is renamed away, so the directory holds only the region file.
        let entries: Vec<std::ffi::OsString> = fs::read_dir(&dir)
            .expect("read dir")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from(FILE_NAME)]);
        let mode = fs::metadata(&path).expect("metadata").permissions();
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&mode) & 0o077, 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
