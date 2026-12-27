//! Directory entries and parsers for remote `ls` output.
//!
//! Three dialects are accepted:
//! - `ls -lAn --time-style=+%s` (GNU hosts; numeric owner/group, epoch mtime).
//! - POSIX `ls -lAn` (BSD and macOS hosts, which cannot print an epoch): the date is `Mon DD HH:MM`
//!   or `Mon DD YYYY`, so the row parses with mtime 0 (unknown).
//! - `ls -l` longname style used by sftp servers (`Mon DD HH:MM` / `Mon DD YYYY`).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    pub size: u64,
    /// Unix seconds; 0 when unknown.
    pub mtime: i64,
    /// Permission bits including setuid/setgid/sticky (`0o7777` range).
    pub mode: u32,
    pub link_target: Option<String>,
}

/// Split the next whitespace-delimited token. The returned remainder keeps its leading space.
fn next_field(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start_matches(' ');
    if s.is_empty() {
        return None;
    }
    match s.find(' ') {
        Some(i) => Some((&s[..i], &s[i..])),
        None => Some((s, "")),
    }
}

fn parse_mode(s: &str) -> Option<(Kind, u32)> {
    // GNU ls appends an ACL (`+`), SELinux (`.`) or other xattr (`@`, `*`) marker after the nine
    // permission bits, so a directory under an extended ACL reads `drwx------+`. The marker is not
    // part of the mode: dropping it keeps listing and stat working on ACL-protected trees, where a
    // strict 10-character check rejects every entry.
    let s = s.trim_end_matches(['+', '.', '@', '*']);
    let b = s.as_bytes();
    if b.len() != 10 {
        return None;
    }
    let kind = match b[0] {
        b'-' => Kind::File,
        b'd' => Kind::Dir,
        b'l' => Kind::Symlink,
        _ => Kind::Other,
    };
    let mut mode = 0u32;
    for (idx, bit) in [
        (1, 0o400),
        (2, 0o200),
        (4, 0o40),
        (5, 0o20),
        (7, 0o4),
        (8, 0o2),
    ] {
        if b[idx] != b'-' {
            mode |= bit;
        }
    }
    // Execute slots: `x` plain; `s`/`t` imply execute; `S`/`T` mean no execute.
    for (idx, bit) in [(3, 0o100), (6, 0o10), (9, 0o1)] {
        if matches!(b[idx], b'x' | b's' | b't') {
            mode |= bit;
        }
    }
    if matches!(b[3], b's' | b'S') {
        mode |= 0o4000;
    }
    if matches!(b[6], b's' | b'S') {
        mode |= 0o2000;
    }
    if matches!(b[9], b't' | b'T') {
        mode |= 0o1000;
    }
    Some((kind, mode))
}

/// `listing` rejects names holding a separator; a stat line names the operand path, which the
/// caller replaces with the URL basename, so it is accepted there.
fn build(mode_str: &str, size: u64, mtime: i64, name_raw: &str, listing: bool) -> Option<Entry> {
    let (kind, mode) = parse_mode(mode_str)?;
    // Only symlinks carry a ` -> target` suffix; scanning every file name for it costs time on
    // large listings for nothing.
    let (name, link_target) = if kind == Kind::Symlink {
        // Neither the name nor the target is escaped by `ls` here (the client sends no
        // `--quoting-style` and sets no `QUOTING_STYLE`, so names pass through raw), and either
        // side may itself contain ` -> `: with no known name (unlike the stat path) a fixed
        // first- or last-split is wrong for one of those. But `ls` reports a symlink's size as
        // the byte length of its target, and distinct splits give distinct target lengths, so
        // at most one split can match `size`. Pick that one; when none matches (a server
        // reporting some other size) keep the historical first-split reading.
        //
        // The byte-length proof assumes `name_raw` is the exact `ls` output. Callers that
        // lossy-convert the listing bytes (`String::from_utf8_lossy` in `client.rs`) replace
        // each invalid sequence with U+FFFD (3 bytes), inflating the measured target length:
        // a non-true later split can then spuriously equal `size`. A genuine U+FFFD in a name
        // is indistinguishable from that conversion at this `&str` layer, so suspect rows skip
        // the size match and keep the first-split reading. Their reconstructed `name` also
        // cannot equal the actual non-UTF8 remote name, so opening one fails not-found rather
        // than silently following the link; the residual collision is a distinct remote file
        // literally named with U+FFFD, which only a byte-preserving parse upstream can exclude.
        let mut chosen = None;
        let mut start = 0;
        let lossy_suspect = name_raw.contains('\u{FFFD}');
        if !lossy_suspect {
            while let Some(rel) = name_raw[start..].find(" -> ") {
                let idx = start + rel;
                if name_raw[idx + 4..].len() as u64 == size {
                    chosen = Some(idx);
                    break;
                }
                start = idx + 1;
            }
        }
        match chosen {
            Some(idx) => (&name_raw[..idx], Some(name_raw[idx + 4..].to_string())),
            None => match name_raw.split_once(" -> ") {
                Some((n, t)) => (n, Some(t.to_string())),
                None => (name_raw, None),
            },
        }
    } else {
        (name_raw, None)
    };
    // A basename never holds a separator; one from a hostile listing would escape the directory
    // when joined onto the listed URL (`dir.join(name)`), so the entry is dropped instead.
    if name.is_empty() || name == "." || name == ".." || (listing && name.contains('/')) {
        return None;
    }
    Some(Entry {
        name: name.to_string(),
        kind,
        size,
        mtime,
        mode,
        link_target,
    })
}

/// Parse one line of `ls -lAn --time-style=+%s`, or of POSIX `ls -lAn` on a BSD or macOS host.
#[must_use]
pub fn parse_ls_numeric(line: &str) -> Option<Entry> {
    parse_numeric(line, true)
}

/// Parse the `ls -lAnd` line of a stat. `ls -d` names the operand path, so the name is not
/// checked for separators; the caller replaces it with the URL basename.
#[must_use]
pub fn parse_ls_stat(line: &str) -> Option<Entry> {
    parse_numeric(line, false)
}

/// Shared by the GNU and POSIX row shapes. The sixth field decides: an integer is the GNU epoch;
/// a month name starts the POSIX date (`Mon DD HH:MM` or `Mon DD YYYY`, three fields). A GNU row
/// can never carry a month there, so the two readings do not overlap. Device rows (`14, 2`) fail
/// the size parse and are dropped.
fn parse_numeric(line: &str, listing: bool) -> Option<Entry> {
    let (mode, r) = next_field(line)?;
    let (_links, r) = next_field(r)?;
    let (_uid, r) = next_field(r)?;
    let (_gid, r) = next_field(r)?;
    let (size, r) = next_field(r)?;
    let (when, r) = next_field(r)?;
    let size: u64 = size.parse().ok()?;
    let (mtime, name) = if let Ok(epoch) = when.parse::<i64>() {
        (epoch, r.strip_prefix(' ')?)
    } else {
        // POSIX date: no epoch is printed, so the mtime is unknown (0).
        if !MONTHS.contains(&when) {
            return None;
        }
        let (_day, r) = next_field(r)?;
        let (_time_or_year, r) = next_field(r)?;
        (0, r.strip_prefix(' ')?)
    };
    build(mode, size, mtime, name, listing)
}

/// Parse one sftp-longname line. `now_year` resolves `Mon DD HH:MM` timestamps (UTC).
#[must_use]
pub fn parse_longname(line: &str, now_year: i64) -> Option<Entry> {
    let (mode, r) = next_field(line)?;
    let (_links, r) = next_field(r)?;
    let (_owner, r) = next_field(r)?;
    let (_group, r) = next_field(r)?;
    let (size, r) = next_field(r)?;
    let (month, r) = next_field(r)?;
    let (day, r) = next_field(r)?;
    let (when, r) = next_field(r)?;
    let name = r.strip_prefix(' ')?;
    let month = MONTHS.iter().position(|m| *m == month)? as i64 + 1;
    let day: i64 = day.parse().ok()?;
    let mtime = if let Some((hh, mm)) = when.split_once(':') {
        civil_to_epoch(now_year, month, day, hh.parse().ok()?, mm.parse().ok()?)
    } else {
        civil_to_epoch(when.parse().ok()?, month, day, 0, 0)
    };
    build(mode, size.parse().ok()?, mtime, name, true)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Days-from-civil (Howard Hinnant), UTC.
fn civil_to_epoch(year: i64, month: i64, day: i64, hour: i64, minute: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + hour * 3600 + minute * 60
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numeric_ls_file_dir_and_symlink() {
        let f = parse_ls_numeric("-rw-r--r-- 1 1000 1000 1234 1700000000 notes with spaces.txt")
            .unwrap();
        assert_eq!(f.kind, Kind::File);
        assert_eq!(f.size, 1234);
        assert_eq!(f.mtime, 1_700_000_000);
        assert_eq!(f.mode, 0o644);
        assert_eq!(f.name, "notes with spaces.txt");

        let d = parse_ls_numeric("drwxr-x--- 2 0 0 4096 1700000001 .config").unwrap();
        assert_eq!(d.kind, Kind::Dir);
        assert_eq!(d.mode, 0o750);
        assert_eq!(d.name, ".config");

        let l = parse_ls_numeric("lrwxrwxrwx 1 0 0 7 1700000002 current -> releases/v2").unwrap();
        assert_eq!(l.kind, Kind::Symlink);
        assert_eq!(l.name, "current");
        assert_eq!(l.link_target.as_deref(), Some("releases/v2"));
    }

    #[test]
    fn stat_line_accepts_the_operand_path_as_name() {
        // Regression: `ls -d <path>` names the operand path; the listing guard must not reject it.
        let d = parse_ls_stat("drwxr-xr-x 2 1000 1000 4096 1797858036 /srv/work/new dir").unwrap();
        assert_eq!(d.kind, Kind::Dir);
        assert_eq!(d.name, "/srv/work/new dir");
        assert!(
            parse_ls_numeric("drwxr-xr-x 2 1000 1000 4096 1797858036 /srv/work/new dir").is_none()
        );
    }

    #[test]
    fn rejects_names_with_path_separators() {
        assert!(parse_ls_numeric("-rw-r--r-- 1 0 0 1 1700000000 ../../etc/passwd").is_none());
        assert!(parse_ls_numeric("-rw-r--r-- 1 0 0 1 1700000000 a/b").is_none());
        assert!(parse_ls_numeric("-rw-r--r-- 1 0 0 1 1700000000 ok.txt").is_some());
    }

    #[test]
    fn special_bits_and_padding() {
        let e = parse_ls_numeric("-rwsr-xr-t   1     0     0          0 1700000000 bin").unwrap();
        assert_eq!(e.mode, 0o4000 | 0o1000 | 0o755);
    }

    /// A tree protected by an ACL or `SELinux` label must still list: `ls` appends the marker after
    /// the nine permission bits, and a strict 10-character mode check would reject every entry.
    #[test]
    fn acl_and_xattr_markers_after_the_mode_are_not_part_of_it() {
        for marker in ['+', '.', '@', '*'] {
            let line = format!("drwx------{marker} 2 1000 1000 4096 1700000001 restricted");
            let entry = parse_ls_numeric(&line)
                .unwrap_or_else(|| panic!("mode marker {marker:?} must parse"));
            assert_eq!(entry.kind, Kind::Dir);
            assert_eq!(entry.mode, 0o700);
            assert_eq!(entry.name, "restricted");
        }
        // A mode that is genuinely malformed still has to be rejected.
        assert!(parse_ls_numeric("drwx 2 1000 1000 4096 1700000001 broken").is_none());
    }

    /// POSIX `ls -lAn` (BSD and macOS): `Mon DD HH:MM` or `Mon DD  YYYY`, no epoch, so mtime is 0.
    #[test]
    fn parses_posix_ls_rows_with_unknown_mtime() {
        let f = parse_ls_numeric("-rw-r--r--  1 501 20 1234 Dec 27 10:00 notes with spaces.txt")
            .unwrap();
        assert_eq!(f.kind, Kind::File);
        assert_eq!(f.size, 1234);
        assert_eq!(f.mtime, 0);
        assert_eq!(f.mode, 0o644);
        assert_eq!(f.name, "notes with spaces.txt");

        // Year form pads the day to two columns; the name keeps its inner spaces.
        let d = parse_ls_numeric("drwxr-x---  2 0 0 4096 Mar  3  2019 old dir").unwrap();
        assert_eq!(d.kind, Kind::Dir);
        assert_eq!(d.mode, 0o750);
        assert_eq!(d.mtime, 0);
        assert_eq!(d.name, "old dir");

        let l =
            parse_ls_numeric("lrwxr-xr-x  1 0 0 11 Dec 27 10:00 current -> releases/v2").unwrap();
        assert_eq!(l.kind, Kind::Symlink);
        assert_eq!(l.name, "current");
        assert_eq!(l.link_target.as_deref(), Some("releases/v2"));
    }

    #[test]
    fn posix_rows_keep_leading_dashes_quotes_and_leading_spaces() {
        let dash = parse_ls_numeric("-rw-r--r-- 1 0 0 1 Dec 27 10:00 -rf").unwrap();
        assert_eq!(dash.name, "-rf");
        let quoted = parse_ls_numeric("-rw-r--r-- 1 0 0 3 Dec 27 10:00 it's \"x\".txt").unwrap();
        assert_eq!(quoted.name, "it's \"x\".txt");
        let padded = parse_ls_numeric("-rw-r--r-- 1 0 0 3 Dec 27 10:00  lead").unwrap();
        assert_eq!(padded.name, " lead");
    }

    #[test]
    fn posix_rows_still_reject_separators_and_malformed_dates() {
        assert!(parse_ls_numeric("-rw-r--r-- 1 0 0 1 Dec 27 10:00 ../x").is_none());
        assert!(parse_ls_numeric("-rw-r--r-- 1 0 0 1 Foo 27 10:00 x").is_none());
        // Device rows have `major, minor` in the size columns; they must not shift into a name.
        assert!(parse_ls_numeric("crw-rw-rw- 1 0 0 14, 2 Dec 27 10:00 tty").is_none());
    }

    #[test]
    fn posix_stat_row_names_the_operand_path() {
        let d = parse_ls_stat("drwxr-xr-x 2 0 0 4096 Dec 27 10:00 /srv/new dir").unwrap();
        assert_eq!(d.kind, Kind::Dir);
        assert_eq!(d.name, "/srv/new dir");
        assert_eq!(d.mtime, 0);
    }

    #[test]
    fn gnu_epoch_rows_are_not_read_as_posix() {
        let e = parse_ls_numeric("-rw-r--r-- 1 1000 1000 5 1700000000 Dec").unwrap();
        assert_eq!(e.mtime, 1_700_000_000);
        assert_eq!(e.name, "Dec");
    }

    #[test]
    fn parses_sftp_longname_dialect() {
        let e = parse_longname(
            "-rw-r--r--    1 1000     1000       2048 Oct 22 10:30 readme.md",
            2026,
        )
        .unwrap();
        assert_eq!(e.size, 2048);
        assert_eq!(e.name, "readme.md");
        assert_eq!(e.mtime, civil_to_epoch(2026, 10, 22, 10, 30));
        let old = parse_longname(
            "drwxr-xr-x    2 root     root         4096 Mar  3  2019 old",
            2026,
        )
        .unwrap();
        assert_eq!(old.kind, Kind::Dir);
        assert_eq!(old.mtime, civil_to_epoch(2019, 3, 3, 0, 0));
    }

    #[test]
    fn epoch_known_value() {
        // 2000-01-01T00:00:00Z
        assert_eq!(civil_to_epoch(2000, 1, 1, 0, 0), 946_684_800);
    }
}
