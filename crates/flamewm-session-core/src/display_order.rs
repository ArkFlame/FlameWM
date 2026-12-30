//! Reader for the legacy left-to-right monitor order and the shared preference file helpers.
//! No X11 dependency, no KDE config modification. Writes belong to
//! [`super::display_layout`], which stores the v3 layouts in the same file.
//!
//! Legacy format v2 is one line, `order=A,B,C`. Format v1 (`left=A` / `right=B`, two
//! outputs) still reads as `[A, B]`, so a preference saved before v2 keeps working.
use std::collections::BTreeSet;
use std::path::PathBuf;

/// Upper bound on remembered outputs, so a corrupt file cannot make restore unbounded.
pub const MAX_OUTPUTS: usize = 16;

pub fn preference_path() -> Option<PathBuf> {
    let root = flamewm_api::paths::XdgDirs::from_env()
        .config_dir()?
        .to_path_buf();
    Some(root.join("flamewm").join("display-order"))
}

/// Connector names originate in the physical RandR snapshot. Refuse whitespace
/// and punctuation that could make future parsers interpret more than one name.
pub fn connector_safe(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn order_is_valid(names: &[String]) -> bool {
    (2..=MAX_OUTPUTS).contains(&names.len())
        && names.iter().all(|name| connector_safe(name))
        && names.iter().collect::<BTreeSet<_>>().len() == names.len()
}

pub fn parse_order(text: &str) -> Option<Vec<String>> {
    // Blank lines separate nothing here: a leading blank or CRLF line must not hide the record.
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next()?;
    let names: Vec<String> = if let Some(list) = first.strip_prefix("order=") {
        if lines.next().is_some() {
            return None;
        }
        list.split(',').map(str::to_owned).collect()
    } else {
        // v1 two-output format, kept readable for upgrades.
        let left = first.strip_prefix("left=")?;
        let right = lines.next()?.strip_prefix("right=")?;
        if lines.next().is_some() {
            return None;
        }
        vec![left.to_owned(), right.to_owned()]
    };
    order_is_valid(&names).then_some(names)
}

/// Capped preference read: a corrupt or hostile file cannot make a restore allocate without
/// bound. `limit` is the largest accepted file; the layout store passes its own bound.
pub(crate) fn read_preference(limit: u64) -> Option<String> {
    read_capped(&preference_path()?, limit)
}

/// `O_NONBLOCK` so a FIFO planted at the path cannot park `open(2)` until a writer appears; the
/// type check runs on the opened handle, so only regular files are read.
fn read_capped(path: &std::path::Path, limit: u64) -> Option<String> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 <= limit).then_some(text)
}

/// Atomically replaces `dest` with `text`: a unique temporary in the same directory, a flush
/// before the rename and a directory flush after it.
/// An existing destination symlink is never followed.
pub(crate) fn write_preference_atomic(dest: &std::path::Path, text: &str) -> Result<(), String> {
    let parent = dest.parent().ok_or("invalid config directory")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    flamewm_api::safe_config::replace_file_bytes(
        dest,
        text.as_bytes(),
        flamewm_api::safe_config::FileMode::Create(0o600),
        flamewm_api::safe_config::Durability::FileAndDir,
    )
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn v1_two_output_records_still_read() {
        assert_eq!(
            parse_order("left=DP-1\nright=HDMI-1\n"),
            Some(names(&["DP-1", "HDMI-1"]))
        );
    }

    #[test]
    fn v2_ordered_list_round_trips_and_keeps_order() {
        assert_eq!(
            parse_order("order=DP-1,HDMI-1,eDP-1\n"),
            Some(names(&["DP-1", "HDMI-1", "eDP-1"]))
        );
    }

    #[test]
    fn invalid_records_are_rejected() {
        for invalid in [
            "left=HDMI-1\nright=HDMI-1\n",
            "left=x;rm\nright=DP-1\n",
            "left=A\nright=B\nextra=x",
            "left=A\n",
            "order=A\n",
            "order=A,A\n",
            "order=A,,B\n",
            "order=A,B\nextra=x",
            "order=A B,C\n",
        ] {
            assert!(parse_order(invalid).is_none(), "accepted {invalid:?}");
        }
    }

    #[test]
    fn oversized_order_is_rejected() {
        let many: Vec<String> = (0..=MAX_OUTPUTS).map(|i| format!("OUT-{i}")).collect();
        assert!(!order_is_valid(&many));
        assert!(order_is_valid(&many[..MAX_OUTPUTS]));
    }

    #[test]
    fn legacy_order_with_leading_blank_or_crlf_still_reads() {
        assert_eq!(
            parse_order("\norder=DP-1,HDMI-1\n"),
            Some(names(&["DP-1", "HDMI-1"]))
        );
        assert_eq!(
            parse_order("\r\norder=DP-1,HDMI-1\r\n"),
            Some(names(&["DP-1", "HDMI-1"]))
        );
    }

    #[test]
    fn fifo_preference_is_skipped_without_blocking() {
        let dir = std::env::temp_dir().join(format!("flamewm-fifo-pref-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("display-order");
        let _ = std::fs::remove_file(&fifo);
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        )
        .unwrap();
        // Run on a thread so a regression fails the test instead of hanging the run.
        let (tx, rx) = std::sync::mpsc::channel();
        let probe = fifo.clone();
        std::thread::spawn(move || {
            let _ = tx.send(read_capped(&probe, 4096));
        });
        let read = rx.recv_timeout(std::time::Duration::from_secs(10));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(read, Ok(None));
    }
}
