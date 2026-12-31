//! `FlameGreet` export: copies a user's allowlisted lock settings and lock/wallpaper images into the
//! export directory the greeter reads. This runs as root, so every input is treated as hostile.
//! Spec: FlameDM/security/SETTINGS-EXPORT.md (D03).

pub mod pixels;
mod reencode;
mod safe_fs;
#[cfg(test)]
mod testutil;

use std::ffi::OsStr;
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};

pub use reencode::{Reencoder, SandboxedReencoder};

pub const EXPORT_DIR: &str = "/var/lib/flamedm/export";
pub const HOME_ROOT: &str = "/home";
pub const DECODER_PATH: &str = "/usr/lib/flamedm/flamegreet-decode";
pub const MAX_REQUEST_BYTES: u64 = 64 * 1024;

const LOCK_FILE: &str = "lock.toml";
const LOCK_IMAGE: &str = "lock-background.png";
const WALLPAPER_IMAGE: &str = "wallpaper.png";
/// (request key, exported file name). These are the only image keys.
const IMAGE_KEYS: [(&str, &str); 2] = [
    ("lockBackgroundCustom", LOCK_IMAGE),
    ("wallpaper", WALLPAPER_IMAGE),
];
/// Where `FlameWM` writes the request, relative to the user's home directory.
const REQUEST_REL: [&str; 5] = [
    ".local",
    "state",
    "flamewm",
    "greeter-export",
    "request.toml",
];

#[derive(Debug)]
pub enum ExportError {
    /// An input failed a check. Nothing derived from it was written.
    Refused(String),
    Io(io::Error),
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(why) => write!(f, "refused: {why}"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

impl std::error::Error for ExportError {}

impl From<io::Error> for ExportError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

pub(crate) fn refuse<T>(why: impl Into<String>) -> Result<T, ExportError> {
    Err(ExportError::Refused(why.into()))
}

pub struct Config<'a> {
    /// Parent of the user home directories (`/home` in production).
    pub home_root: PathBuf,
    pub export_dir: PathBuf,
    /// Required owner of the export directory: root in production.
    pub export_owner: u32,
    pub reencoder: &'a dyn Reencoder,
}

#[derive(Debug, Default)]
pub struct Report {
    /// File names written to the export directory, images first, `lock.toml` last.
    pub published: Vec<&'static str>,
    /// Request keys that were unknown or invalid. Their values are not reported.
    pub dropped_keys: Vec<String>,
    /// `key: reason` for each image that was not exported.
    pub refused_images: Vec<String>,
}

/// Exports the request at `request` (`<home_root>/<user>/.local/state/flamewm/greeter-export/request.toml`).
/// Anything that fails a check is refused, and the previous export stays in place for a malformed
/// request. A refused image is reported and removed from the export, so a stale image never survives
/// a change of setting.
pub fn export(request: &Path, cfg: &Config<'_>) -> Result<Report, ExportError> {
    if !cfg.home_root.is_absolute() {
        return refuse("home root is not absolute");
    }
    let (user, rest) = request_parts(request, &cfg.home_root)?;
    safe_fs::check_export_dir(&cfg.export_dir, cfg.export_owner)?;

    // The home directory's owner is the user's identity. The request file must match it.
    let anchor = safe_fs::open_anchor(&cfg.home_root)?;
    let (home, owner) = safe_fs::open_home(&anchor, user)?;
    let request_file = safe_fs::open_file(&home, &rest, owner)?;
    let raw = safe_fs::read_capped(&request_file, MAX_REQUEST_BYTES)?;
    let text = std::str::from_utf8(&raw)
        .map_err(|_| ExportError::Refused("request is not UTF-8".into()))?;
    let table = text
        .parse::<toml::Table>()
        .map_err(|_| ExportError::Refused("malformed request".into()))?;

    let mut report = Report::default();
    let user_dir = cfg.home_root.join(user);

    let mut settings = toml::Table::new();
    for (key, value) in &table {
        if let Some(valid) = allowed_setting(key, value) {
            settings.insert(key.clone(), valid);
        } else if !IMAGE_KEYS.iter().any(|&(k, _)| k == key.as_str()) {
            report.dropped_keys.push(key.clone());
        }
    }

    let mut images: Vec<(&'static str, Vec<u8>)> = Vec::new();
    for &(key, file) in &IMAGE_KEYS {
        let Some(value) = table.get(key) else {
            continue;
        };
        match export_image(&home, owner, &user_dir, value, cfg.reencoder) {
            Ok(png) => images.push((file, png)),
            Err(e) => report.refused_images.push(format!("{key}: {e}")),
        }
    }
    if images.iter().any(|(file, _)| *file == LOCK_IMAGE) {
        settings.insert("lockBackgroundCustom".to_owned(), string(LOCK_IMAGE));
    }
    let lock_toml = toml::to_string(&settings)
        .map_err(|_| ExportError::Refused("cannot encode settings".into()))?;

    // Remove images that are no longer requested or were refused. Then publish the images, and
    // lock.toml last, so the settings never name an image that is not there yet.
    for (_, file) in IMAGE_KEYS {
        if !images.iter().any(|(f, _)| *f == file) {
            safe_fs::remove_if_exists(&cfg.export_dir.join(file))?;
        }
    }
    for (file, png) in &images {
        safe_fs::publish(&cfg.export_dir, file, png)?;
        report.published.push(*file);
    }
    safe_fs::publish(&cfg.export_dir, LOCK_FILE, lock_toml.as_bytes())?;
    report.published.push(LOCK_FILE);
    Ok(report)
}

/// Removes everything in the export directory. Used when the user disables the login-screen export.
pub fn clear(cfg: &Config<'_>) -> Result<(), ExportError> {
    safe_fs::check_export_dir(&cfg.export_dir, cfg.export_owner)?;
    safe_fs::clear_dir(&cfg.export_dir)
}

/// Splits the request path into the user's name and the path below their home. Any path that is not
/// the fixed request location under `home_root` is refused before the filesystem is touched.
fn request_parts<'p>(
    request: &'p Path,
    home_root: &Path,
) -> Result<(&'p OsStr, Vec<&'p OsStr>), ExportError> {
    let rel = request
        .strip_prefix(home_root)
        .map_err(|_| ExportError::Refused("request is outside the home directories".into()))?;
    let parts = normal_parts(rel)?;
    let (user, rest) = parts
        .split_first()
        .ok_or_else(|| ExportError::Refused("request path has no user".into()))?;
    let tail_ok = rest.len() == REQUEST_REL.len()
        && rest
            .iter()
            .zip(REQUEST_REL)
            .all(|(a, b)| *a == OsStr::new(b));
    if !tail_ok {
        return refuse("request path is not the greeter-export request");
    }
    Ok((*user, rest.to_vec()))
}

/// Returns the components of a relative path. Anything other than a plain name (`..`, root,
/// prefix) is refused.
fn normal_parts(path: &Path) -> Result<Vec<&OsStr>, ExportError> {
    path.components()
        .map(|c| match c {
            Component::Normal(name) => Ok(name),
            _ => refuse("path has a non-normal component"),
        })
        .collect()
}

fn export_image(
    home: &std::os::fd::OwnedFd,
    owner: u32,
    user_dir: &Path,
    value: &toml::Value,
    reencoder: &dyn Reencoder,
) -> Result<Vec<u8>, ExportError> {
    let Some(text) = value.as_str() else {
        return refuse("not a path");
    };
    let path = Path::new(text);
    if !path.is_absolute() {
        return refuse("path is not absolute");
    }
    let rel = path
        .strip_prefix(user_dir)
        .map_err(|_| ExportError::Refused("path is outside the user's home".into()))?;
    let parts = normal_parts(rel)?;
    if parts.is_empty() {
        return refuse("path names the home directory");
    }
    let file = safe_fs::open_file(home, &parts, owner)?;
    let source = safe_fs::read_capped(&file, pixels::MAX_IMAGE_BYTES)?;
    pixels::check_source(&source)?;
    let png = reencoder.to_png(&source, pixels::OUT_MAX_W, pixels::OUT_MAX_H)?;
    pixels::check_output(&png)?;
    Ok(png)
}

/// Returns the value to write to `lock.toml`, or `None` if the key is not allowlisted or is invalid.
fn allowed_setting(key: &str, value: &toml::Value) -> Option<toml::Value> {
    match key {
        // Provisional: D01 confirms the real enum from the FlameWM lock source.
        "lockBackgroundMode" => value.as_str().filter(|s| is_ident(s)).map(string),
        "lockBackgroundColor" => value.as_str().filter(|s| is_colour(s)).map(string),
        "accent" => value
            .as_str()
            .filter(|s| is_colour(s) || is_ident(s))
            .map(string),
        "keyboardLayout" => value.as_str().filter(|s| is_layout(s)).map(string),
        "fontFamily" => value.as_str().filter(|s| is_font(s)).map(string),
        "fontSizeOffset" => value
            .as_integer()
            .filter(|n| (-4..=8).contains(n))
            .map(toml::Value::Integer),
        _ => None,
    }
}

fn string(s: &str) -> toml::Value {
    toml::Value::String(s.to_owned())
}

/// Lowercase identifier: `[a-z][a-z0-9_-]{0,31}`.
fn is_ident(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'_')
}

/// `#rrggbb`.
fn is_colour(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 7 && b[0] == b'#' && b[1..].iter().all(u8::is_ascii_hexdigit)
}

/// `^[a-z]{2,3}(_[A-Z]{2})?$`.
fn is_layout(s: &str) -> bool {
    let (lang, region) = match s.split_once('_') {
        Some((lang, region)) => (lang, Some(region)),
        None => (s, None),
    };
    (2..=3).contains(&lang.len())
        && lang.bytes().all(|c| c.is_ascii_lowercase())
        && region.is_none_or(|r| r.len() == 2 && r.bytes().all(|c| c.is_ascii_uppercase()))
}

/// 1 to 64 printable ASCII characters, no `/`.
fn is_font(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| (0x20..=0x7e).contains(&c) && c != b'/')
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    use super::testutil::{FakeReencoder, Scratch, uid_of, write_mode};
    use super::*;

    struct Fixture {
        _root: Scratch,
        home_root: PathBuf,
        home: PathBuf,
        export: PathBuf,
        owner: u32,
    }

    fn fixture(name: &str) -> Fixture {
        let root = Scratch::new(name);
        let home_root = root.0.join("homes");
        let home = home_root.join("alice");
        let export = root.0.join("export");
        crate::testutil::mkdir_private(&home.join(".local/state/flamewm/greeter-export"));
        crate::testutil::mkdir_private(&home.join("Pictures"));
        crate::testutil::mkdir_private(&export);
        let owner = uid_of(&export);
        Fixture {
            _root: root,
            home_root,
            home,
            export,
            owner,
        }
    }

    fn request_path(f: &Fixture) -> PathBuf {
        f.home
            .join(".local/state/flamewm/greeter-export/request.toml")
    }

    fn put_request(f: &Fixture, body: &str) {
        write_mode(&request_path(f), body.as_bytes(), 0o600);
    }

    fn config<'a>(f: &Fixture, reencoder: &'a dyn Reencoder) -> Config<'a> {
        Config {
            home_root: f.home_root.clone(),
            export_dir: f.export.clone(),
            export_owner: f.owner,
            reencoder,
        }
    }

    fn run(f: &Fixture) -> Result<Report, ExportError> {
        let fake = FakeReencoder;
        export(&request_path(f), &config(f, &fake))
    }

    #[test]
    fn request_path_must_be_the_greeter_request() {
        let root = Path::new("/home");
        assert!(request_parts(Path::new("/etc/passwd"), root).is_err());
        assert!(request_parts(Path::new("../../../etc/shadow"), root).is_err());
        assert!(
            request_parts(
                Path::new("/home/alice/../bob/.local/state/flamewm/greeter-export/request.toml"),
                root
            )
            .is_err()
        );
        assert!(
            request_parts(
                Path::new("/home/alice/.local/state/flamewm/greeter-export/other.toml"),
                root
            )
            .is_err()
        );
        let (user, rest) = request_parts(
            Path::new("/home/alice/.local/state/flamewm/greeter-export/request.toml"),
            root,
        )
        .unwrap();
        assert_eq!(user, OsStr::new("alice"));
        assert_eq!(rest.len(), 5);
    }

    #[test]
    fn exports_allowlisted_keys_and_drops_the_rest() {
        let f = fixture("allow");
        write_mode(
            &f.home.join("Pictures/lock.png"),
            &pixels::minimal_png(64, 64, &[]),
            0o644,
        );
        put_request(
            &f,
            &format!(
                "lockBackgroundMode = \"breeze\"\n\
                 lockBackgroundColor = \"#1a2B3c\"\n\
                 accent = \"blue\"\n\
                 keyboardLayout = \"en_US\"\n\
                 fontFamily = \"Noto Sans\"\n\
                 fontSizeOffset = 2\n\
                 weatherLocation = \"Paris\"\n\
                 autoLocationEnabled = true\n\
                 lockBackgroundCustom = \"{}\"\n",
                f.home.join("Pictures/lock.png").display()
            ),
        );
        let report = run(&f).unwrap();
        let lock = fs::read_to_string(f.export.join("lock.toml")).unwrap();
        assert!(lock.contains("lockBackgroundMode = \"breeze\""));
        assert!(lock.contains("fontSizeOffset = 2"));
        assert!(lock.contains("lockBackgroundCustom = \"lock-background.png\""));
        assert!(!lock.contains("weatherLocation"));
        assert!(!lock.contains("autoLocationEnabled"));
        assert!(f.export.join("lock-background.png").is_file());
        assert!(!f.export.join("wallpaper.png").exists());
        assert!(report.dropped_keys.iter().any(|k| k == "weatherLocation"));
        assert_eq!(report.refused_images.len(), 0);
    }

    #[test]
    fn symlinked_image_is_refused_and_nothing_is_written() {
        let f = fixture("symlink");
        write_mode(
            &f.home.join("Pictures/real.png"),
            &pixels::minimal_png(64, 64, &[]),
            0o644,
        );
        symlink(
            f.home.join("Pictures/real.png"),
            f.home.join("Pictures/link.png"),
        )
        .unwrap();
        put_request(
            &f,
            &format!(
                "wallpaper = \"{}\"\n",
                f.home.join("Pictures/link.png").display()
            ),
        );
        let report = run(&f).unwrap();
        assert_eq!(report.refused_images.len(), 1);
        assert!(!f.export.join("wallpaper.png").exists());
        assert!(f.export.join("lock.toml").is_file());
    }

    #[test]
    fn hard_linked_image_is_refused() {
        let f = fixture("hardlink");
        let real = f.home.join("Pictures/real.png");
        write_mode(&real, &pixels::minimal_png(64, 64, &[]), 0o644);
        fs::hard_link(&real, f.home.join("Pictures/link.png")).unwrap();
        put_request(
            &f,
            &format!(
                "wallpaper = \"{}\"\n",
                f.home.join("Pictures/link.png").display()
            ),
        );
        let report = run(&f).unwrap();
        assert_eq!(report.refused_images.len(), 1);
        assert!(!f.export.join("wallpaper.png").exists());
    }

    #[test]
    fn group_writable_image_is_refused() {
        let f = fixture("groupw");
        let img = f.home.join("Pictures/w.png");
        write_mode(&img, &pixels::minimal_png(64, 64, &[]), 0o664);
        put_request(&f, &format!("wallpaper = \"{}\"\n", img.display()));
        let report = run(&f).unwrap();
        assert_eq!(report.refused_images.len(), 1);
        assert!(!f.export.join("wallpaper.png").exists());
    }

    #[test]
    fn non_image_bytes_named_png_are_refused() {
        let f = fixture("notimg");
        let img = f.home.join("Pictures/fake.png");
        write_mode(&img, b"#!/bin/sh\necho pwned\n", 0o644);
        put_request(&f, &format!("wallpaper = \"{}\"\n", img.display()));
        let report = run(&f).unwrap();
        assert_eq!(report.refused_images.len(), 1);
        assert!(!f.export.join("wallpaper.png").exists());
    }

    #[test]
    fn image_outside_the_home_is_refused_without_reading_it() {
        let f = fixture("outside");
        put_request(&f, "wallpaper = \"/etc/passwd\"\n");
        let report = run(&f).unwrap();
        assert_eq!(report.refused_images.len(), 1);
        assert!(!f.export.join("wallpaper.png").exists());
    }

    #[test]
    fn symlinked_request_is_refused() {
        let f = fixture("reqlink");
        let real = f.home.join("elsewhere.toml");
        write_mode(&real, b"fontSizeOffset = 1\n", 0o600);
        symlink(&real, request_path(&f)).unwrap();
        assert!(run(&f).is_err());
        assert!(!f.export.join("lock.toml").exists());
    }

    #[test]
    fn malformed_request_keeps_the_previous_export() {
        let f = fixture("malformed");
        fs::write(f.export.join("lock.toml"), "lockBackgroundMode = \"old\"\n").unwrap();
        put_request(&f, "this = = not toml");
        assert!(run(&f).is_err());
        assert_eq!(
            fs::read_to_string(f.export.join("lock.toml")).unwrap(),
            "lockBackgroundMode = \"old\"\n"
        );
    }

    #[test]
    fn clearing_a_setting_removes_its_old_image() {
        let f = fixture("stale");
        let img = f.home.join("Pictures/w.png");
        write_mode(&img, &pixels::minimal_png(64, 64, &[]), 0o644);
        put_request(&f, &format!("wallpaper = \"{}\"\n", img.display()));
        run(&f).unwrap();
        assert!(f.export.join("wallpaper.png").is_file());
        put_request(&f, "accent = \"blue\"\n");
        run(&f).unwrap();
        assert!(!f.export.join("wallpaper.png").exists());
    }

    #[test]
    fn invalid_values_are_dropped() {
        let f = fixture("invalid");
        put_request(
            &f,
            "lockBackgroundColor = \"red\"\nfontFamily = \"a/b\"\nfontSizeOffset = 99\nkeyboardLayout = \"EN\"\n",
        );
        let report = run(&f).unwrap();
        let lock = fs::read_to_string(f.export.join("lock.toml")).unwrap();
        assert!(!lock.contains("lockBackgroundColor"));
        assert!(!lock.contains("fontFamily"));
        assert!(!lock.contains("fontSizeOffset"));
        assert!(!lock.contains("keyboardLayout"));
        assert_eq!(report.dropped_keys.len(), 4);
    }

    #[test]
    fn clear_empties_the_export_directory() {
        let f = fixture("clear");
        put_request(&f, "accent = \"blue\"\n");
        run(&f).unwrap();
        let fake = FakeReencoder;
        clear(&config(&f, &fake)).unwrap();
        assert_eq!(fs::read_dir(&f.export).unwrap().count(), 0);
    }

    #[test]
    fn export_directory_must_be_a_real_directory() {
        let f = fixture("exportlink");
        let other = f.home_root.join("other");
        crate::testutil::mkdir_private(&other);
        let link = f.home_root.join("link");
        symlink(&other, &link).unwrap();
        let fake = FakeReencoder;
        let cfg = Config {
            home_root: f.home_root.clone(),
            export_dir: link,
            export_owner: f.owner,
            reencoder: &fake,
        };
        assert!(clear(&cfg).is_err());
    }
}
