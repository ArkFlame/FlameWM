//! Installed font families for the Fonts page.
//!
//! The list comes from `fc-list : family` (fontconfig sees `/usr/share/fonts`, `/usr/local/share/fonts`,
//! `~/.local/share/fonts` under `XDG_DATA_HOME`, `~/.fonts` and every directory the fontconfig
//! configuration adds). When `fc-list` is missing, fails or times out, the font directories are scanned
//! by file name instead. The built-in defaults and the current value are always part of the list, so the
//! page never shows an empty picker and never loses the family that is in use.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Families offered even on a machine with no fontconfig.
pub(crate) const DEFAULT_FAMILIES: [&str; 3] = ["IBM Plex Sans", "Noto Sans", "DejaVu Sans"];

const FC_LIST_LIMIT: Duration = Duration::from_secs(3);
const FONT_EXTENSIONS: [&str; 5] = ["ttf", "otf", "ttc", "otc", "pfb"];
const MAX_SCAN_DEPTH: usize = 8;
const MAX_SCAN_FILES: usize = 20_000;

/// Parses `fc-list : family` output: one line per face, `Family[,Alt family]`, with `\,` `\-` `\\` escapes.
/// Only the first (primary) name of a line is kept; the alternates are localized aliases of the same face.
pub(crate) fn parse_fc_list(output: &str) -> Vec<String> {
    let mut families = Vec::new();
    for line in output.lines() {
        let mut name = String::new();
        let mut chars = line.chars();
        while let Some(character) = chars.next() {
            match character {
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        name.push(escaped);
                    }
                }
                ',' => break,
                other => name.push(other),
            }
        }
        let name = name.trim();
        if !name.is_empty() {
            families.push(name.to_owned());
        }
    }
    families
}

/// A family name from a font file name: `DejaVuSans-Bold.ttf` -> `DejaVuSans`. A last resort only: the real
/// family may differ (`DejaVu Sans`), so these names are used when fontconfig is unavailable.
pub(crate) fn family_from_file_name(file_name: &str) -> Option<String> {
    let path = Path::new(file_name);
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if !FONT_EXTENSIONS.contains(&extension.as_str()) {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let base = stem.split(['-', '_']).next().unwrap_or(stem).trim();
    (!base.is_empty()).then(|| base.to_owned())
}

/// Font directories fontconfig would use by default, resolved from the given environment values.
pub(crate) fn font_directories(home: Option<&Path>, xdg_data_home: Option<&Path>) -> Vec<PathBuf> {
    let mut directories = vec![
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
    ];
    if let Some(data_home) = xdg_data_home.filter(|path| path.is_absolute()) {
        directories.push(data_home.join("fonts"));
    } else if let Some(home) = home {
        directories.push(home.join(".local/share/fonts"));
    }
    if let Some(home) = home {
        directories.push(home.join(".fonts"));
    }
    directories
}

/// Recursive file-name scan of `directories`, bounded in depth and file count.
pub(crate) fn scan_font_directories(directories: &[PathBuf]) -> Vec<String> {
    let mut families = Vec::new();
    let mut seen = 0usize;
    let mut pending: Vec<(PathBuf, usize)> =
        directories.iter().map(|path| (path.clone(), 0)).collect();
    while let Some((directory, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_SCAN_FILES {
                return families;
            }
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if depth < MAX_SCAN_DEPTH {
                    pending.push((path, depth + 1));
                }
            } else if let Some(family) = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(family_from_file_name)
            {
                families.push(family);
            }
        }
    }
    families
}

/// Merges, drops hidden and blank names, de-duplicates case-insensitively (first spelling wins) and sorts
/// case-insensitively. `current` and the defaults are always included.
pub(crate) fn merge_families(found: Vec<String>, current: &str) -> Vec<String> {
    let mut by_key: BTreeMap<String, String> = BTreeMap::new();
    let extras = DEFAULT_FAMILIES
        .iter()
        .map(|name| (*name).to_owned())
        .chain([current.to_owned()]);
    for name in found.into_iter().chain(extras) {
        let name = name.trim().to_owned();
        if name.is_empty() || name.starts_with('.') {
            continue;
        }
        by_key.entry(name.to_lowercase()).or_insert(name);
    }
    by_key.into_values().collect()
}

/// `fc-list : family` with a deadline; `None` when it is missing, fails or does not finish in time.
fn run_fc_list(limit: Duration) -> Option<String> {
    let mut child = Command::new("fc-list")
        .arg(": family")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return reader.join().ok(),
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// The picker list. Fontconfig first; a file-name scan when it gives nothing.
pub(crate) fn installed_families(current: &str) -> Vec<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let mut found = run_fc_list(FC_LIST_LIMIT)
        .map(|text| parse_fc_list(&text))
        .unwrap_or_default();
    if found.is_empty() {
        found = scan_font_directories(&font_directories(home.as_deref(), data_home.as_deref()));
    }
    merge_families(found, current)
}

/// The family after (`step = 1`) or before (`step = -1`) `current`, wrapping. A current value that is not in
/// the list starts from the first entry going forward and the last going back.
pub(crate) fn step_family<'a>(families: &'a [String], current: &str, step: i8) -> Option<&'a str> {
    if families.is_empty() {
        return None;
    }
    let length = families.len();
    let index = families
        .iter()
        .position(|name| name.eq_ignore_ascii_case(current))
        .map(|index| {
            if step >= 0 {
                (index + 1) % length
            } else {
                (index + length - 1) % length
            }
        })
        .unwrap_or(if step >= 0 { 0 } else { length - 1 });
    families.get(index).map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_primary_names_and_escapes() {
        let text = "DejaVu Sans,DejaVu Sans Light\nNoto Sans CJK JP,Noto Sans CJK JP Bold\n\nFoo\\, Bar\n  \nIBM Plex Sans\n";
        assert_eq!(
            parse_fc_list(text),
            [
                "DejaVu Sans",
                "Noto Sans CJK JP",
                "Foo, Bar",
                "IBM Plex Sans"
            ]
        );
    }

    #[test]
    fn merge_dedupes_case_insensitively_sorts_and_drops_hidden() {
        let found = vec![
            "zeta".to_owned(),
            "Alpha".to_owned(),
            "alpha".to_owned(),
            ".Hidden".to_owned(),
            "  ".to_owned(),
        ];
        let merged = merge_families(found, "Mine Custom");
        assert_eq!(
            merged,
            [
                "Alpha",
                "DejaVu Sans",
                "IBM Plex Sans",
                "Mine Custom",
                "Noto Sans",
                "zeta"
            ]
        );
    }

    #[test]
    fn current_value_survives_when_not_installed() {
        assert!(merge_families(Vec::new(), "Not Installed").contains(&"Not Installed".to_owned()));
    }

    #[test]
    fn step_wraps_both_ways_and_handles_unknown_current() {
        let list = vec!["A".to_owned(), "B".to_owned(), "C".to_owned()];
        assert_eq!(step_family(&list, "a", 1), Some("B"));
        assert_eq!(step_family(&list, "C", 1), Some("A"));
        assert_eq!(step_family(&list, "A", -1), Some("C"));
        assert_eq!(step_family(&list, "B", -1), Some("A"));
        assert_eq!(step_family(&list, "Unknown", 1), Some("A"));
        assert_eq!(step_family(&list, "Unknown", -1), Some("C"));
        assert_eq!(step_family(&[], "A", 1), None);
    }

    #[test]
    fn file_name_fallback_extracts_base_families() {
        assert_eq!(
            family_from_file_name("DejaVuSans-Bold.ttf").as_deref(),
            Some("DejaVuSans")
        );
        assert_eq!(
            family_from_file_name("Fira_Code.OTF").as_deref(),
            Some("Fira")
        );
        assert_eq!(family_from_file_name("README.txt"), None);
    }

    #[test]
    fn user_font_directories_follow_home_and_xdg_data_home() {
        let home = Path::new("/home/u");
        let default = font_directories(Some(home), None);
        assert!(default.contains(&PathBuf::from("/usr/share/fonts")));
        assert!(default.contains(&PathBuf::from("/usr/local/share/fonts")));
        assert!(default.contains(&PathBuf::from("/home/u/.local/share/fonts")));
        assert!(default.contains(&PathBuf::from("/home/u/.fonts")));
        let custom = font_directories(Some(home), Some(Path::new("/data")));
        assert!(custom.contains(&PathBuf::from("/data/fonts")));
        assert!(!custom.contains(&PathBuf::from("/home/u/.local/share/fonts")));
        assert!(custom.contains(&PathBuf::from("/home/u/.fonts")));
    }

    #[test]
    fn scan_lists_fonts_in_dot_fonts_and_local_share_recursively() {
        let root = std::env::temp_dir().join(format!("flamewm-fonts-{}", std::process::id()));
        let dot_fonts = root.join(".fonts");
        let local = root.join(".local/share/fonts/nested/deeper");
        std::fs::create_dir_all(&dot_fonts).unwrap();
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(dot_fonts.join("HomeDotFont-Regular.ttf"), b"x").unwrap();
        std::fs::write(local.join("LocalShareFont-Bold.otf"), b"x").unwrap();
        std::fs::write(local.join("notes.txt"), b"x").unwrap();
        let directories = font_directories(Some(&root), None);
        let families = merge_families(scan_font_directories(&directories), "");
        assert!(families.contains(&"HomeDotFont".to_owned()), "{families:?}");
        assert!(
            families.contains(&"LocalShareFont".to_owned()),
            "{families:?}"
        );
        assert!(!families.iter().any(|name| name == "notes"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
