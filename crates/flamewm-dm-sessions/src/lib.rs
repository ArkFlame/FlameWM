//! Session discovery for the FlameDM greeter.
//!
//! Reads XDG desktop entries from `wayland-sessions` and `xsessions` directories.
//! Std-only. The first directory that provides an id wins (XDG override rule).
//! NOT COMPILED YET.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SessionKind {
    Wayland,
    X11,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// File stem, the key used for "remember last session".
    pub id: String,
    pub name: String,
    /// argv with desktop-entry field codes (%f, %U, ...) removed.
    pub exec: Vec<String>,
    /// Raw `DesktopNames=` value (semicolon-separated, as the spec writes it); empty when absent.
    pub desktop_names: String,
    pub kind: SessionKind,
}

/// Standard roots. Order matters: earlier roots override later ones for the same id.
pub fn default_roots() -> Vec<(PathBuf, SessionKind)> {
    vec![
        (
            PathBuf::from("/usr/local/share/wayland-sessions"),
            SessionKind::Wayland,
        ),
        (
            PathBuf::from("/usr/share/wayland-sessions"),
            SessionKind::Wayland,
        ),
        (
            PathBuf::from("/usr/local/share/xsessions"),
            SessionKind::X11,
        ),
        (PathBuf::from("/usr/share/xsessions"), SessionKind::X11),
    ]
}

/// Lists sessions: Wayland before X11, then by name. Hidden and NoDisplay entries are skipped.
pub fn discover(roots: &[(PathBuf, SessionKind)]) -> Vec<Session> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (dir, kind) in roots {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        files.sort();
        for path in files {
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            if let Some(session) = parse_desktop_entry(&text, &id, *kind) {
                out.push(session);
            }
        }
    }
    out.sort_by(|a, b| (a.kind, &a.name, &a.id).cmp(&(b.kind, &b.name, &b.id)));
    out
}

/// Parses the `[Desktop Entry]` group. Returns `None` when the entry must not be offered.
pub fn parse_desktop_entry(text: &str, id: &str, kind: SessionKind) -> Option<Session> {
    let mut in_group = false;
    let (mut name, mut exec, mut try_exec) = (None, None, None);
    let (mut hidden, mut no_display, mut entry_type) = (false, false, None);
    let mut desktop_names = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_group = line == "[Desktop Entry]";
            continue;
        }
        if !in_group || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        // Localised keys like Name[de] are ignored: the unlocalised value is the stable one.
        match key {
            "Name" => name = Some(value.to_owned()),
            "Exec" => exec = Some(value.to_owned()),
            "TryExec" => try_exec = Some(value.to_owned()),
            "Hidden" => hidden = value == "true",
            "NoDisplay" => no_display = value == "true",
            "Type" => entry_type = Some(value.to_owned()),
            "DesktopNames" => desktop_names = value.trim().to_owned(),
            _ => {}
        }
    }
    if hidden || no_display {
        return None;
    }
    if entry_type.as_deref().is_some_and(|t| t != "Application") {
        return None;
    }
    if let Some(bin) = try_exec.as_deref() {
        if !program_exists(bin) {
            return None;
        }
    }
    let exec = parse_exec(&exec?);
    if exec.is_empty() {
        return None;
    }
    Some(Session {
        id: id.to_owned(),
        name: name?,
        exec,
        desktop_names,
        kind,
    })
}

/// Splits an Exec value into argv: double-quoted words with `\` escapes, then drops field codes.
/// `%%` becomes a literal `%`. Field codes alone as an argument are removed.
pub fn parse_exec(value: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let (mut in_word, mut in_quotes) = (false, false);
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if !in_quotes => {
                in_quotes = true;
                in_word = true;
            }
            '"' => in_quotes = false,
            '\\' if in_quotes => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            c if c.is_whitespace() && !in_quotes => {
                if in_word {
                    args.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            '%' => match chars.next() {
                Some('%') => {
                    cur.push('%');
                    in_word = true;
                }
                // Field codes (%f %F %u %U %d %D %n %N %i %c %k %v %m) are dropped.
                Some(_) => in_word = true,
                None => {}
            },
            c => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        args.push(cur);
    }
    args.retain(|a| !a.is_empty());
    args
}

/// True when `bin` is an absolute executable file, or a name found on `PATH`.
pub fn program_exists(bin: &str) -> bool {
    if bin.starts_with('/') {
        return is_executable(Path::new(bin));
    }
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| is_executable(&dir.join(bin))))
}

/// A regular file with at least one execute bit set. Symlinks are followed, as a shell would.
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_field_codes_and_keeps_percent_literal() {
        assert_eq!(
            parse_exec("startplasma-wayland %u --title \"100%% done\""),
            vec!["startplasma-wayland", "--title", "100% done"]
        );
    }

    #[test]
    fn quoted_words_keep_spaces() {
        assert_eq!(
            parse_exec(r#""/opt/my app/run" --x"#),
            vec!["/opt/my app/run", "--x"]
        );
    }

    #[test]
    fn skips_hidden_nodisplay_and_other_groups() {
        let hidden = "[Desktop Entry]\nName=A\nExec=a\nHidden=true\n";
        assert!(parse_desktop_entry(hidden, "a", SessionKind::Wayland).is_none());
        let nodisp = "[Desktop Entry]\nName=B\nExec=b\nNoDisplay=true\n";
        assert!(parse_desktop_entry(nodisp, "b", SessionKind::Wayland).is_none());
        let other = "[Desktop Action x]\nName=Nope\n[Desktop Entry]\nName=C\nExec=c\n";
        let s = parse_desktop_entry(other, "c", SessionKind::X11).unwrap();
        assert_eq!((s.name.as_str(), s.kind), ("C", SessionKind::X11));
    }

    #[test]
    fn missing_tryexec_hides_entry() {
        let text = "[Desktop Entry]\nName=D\nExec=d\nTryExec=/nonexistent/flamedm-test-bin\n";
        assert!(parse_desktop_entry(text, "d", SessionKind::Wayland).is_none());
    }
}
