//! Session discovery for the FlameDM greeter.
//!
//! Reads XDG desktop entries from `wayland-sessions` and `xsessions` directories.
//! Desktop Entry string escapes and `Exec` quoting come from `flamewm-session-core`, the single owner.
//! The first directory that provides an id wins (XDG override rule).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use flamewm_session_core::{tokenize_exec, unescape_string_value};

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
            // The spec requires UTF-8; a stray legacy byte must not hide the whole session.
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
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
            "Name" => name = Some(unescape_string_value(value)),
            "Exec" => exec = Some(value.to_owned()),
            "TryExec" => try_exec = Some(unescape_string_value(value)),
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
    let exec = parse_exec(&exec?)?;
    Some(Session {
        id: id.to_owned(),
        name: name?,
        exec,
        desktop_names,
        kind,
    })
}

/// Splits an Exec value into argv. String escapes are decoded first, then the shared Exec
/// quoting is applied. `%%` becomes a literal `%`; field codes (`%f`, `%U`, ...) are dropped.
/// Returns `None` when the value is malformed or leaves no arguments.
fn parse_exec(raw: &str) -> Option<Vec<String>> {
    let argv = tokenize_exec(&unescape_string_value(raw)).ok()?;
    let args: Vec<String> = argv
        .iter()
        .map(|arg| strip_field_codes(arg))
        .filter(|arg| !arg.is_empty())
        .collect();
    (!args.is_empty()).then_some(args)
}

/// Expands `%%` to `%` and removes every other `%` sequence, which is a field code.
fn strip_field_codes(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len());
    let mut chars = arg.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
        } else if let Some('%') = chars.next() {
            out.push('%');
        }
    }
    out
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
            Some(vec![
                "startplasma-wayland".to_owned(),
                "--title".to_owned(),
                "100% done".to_owned(),
            ])
        );
    }

    #[test]
    fn quoted_words_keep_spaces() {
        assert_eq!(
            parse_exec(r#""/opt/my app/run" --x"#),
            Some(vec!["/opt/my app/run".to_owned(), "--x".to_owned()])
        );
    }

    #[test]
    fn string_escapes_are_decoded_before_exec_quoting() {
        // `\\` decodes to one backslash, `\"` survives the string step and is unescaped by the quoting.
        let argv = parse_exec(r#"app "C:\\tmp\\x" "say \"hi\"" 100%% %U"#);
        assert_eq!(
            argv,
            Some(vec![
                "app".to_owned(),
                r"C:\tmp\x".to_owned(),
                r#"say "hi""#.to_owned(),
                "100%".to_owned(),
            ])
        );
        let via_helpers = tokenize_exec(&unescape_string_value(r#"app "C:\\tmp\\x""#)).unwrap();
        assert_eq!(via_helpers, vec!["app".to_owned(), r"C:\tmp\x".to_owned()]);
    }

    #[test]
    fn exec_with_only_field_codes_is_rejected() {
        assert_eq!(parse_exec("%u %F"), None);
    }

    #[test]
    fn existing_try_exec_path_resolves() {
        let exe = std::env::current_exe().expect("test binary path");
        let text = format!(
            "[Desktop Entry]\nName=F\nExec=f\nTryExec={}\n",
            exe.display()
        );
        assert!(parse_desktop_entry(&text, "f", SessionKind::Wayland).is_some());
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

    #[test]
    fn a_non_utf8_byte_keeps_the_session() {
        let dir = std::env::temp_dir().join(format!("flamedm-sessions-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        fs::write(
            dir.join("legacy.desktop"),
            b"[Desktop Entry]\nName=Caf\xE9\nExec=legacy\n",
        )
        .expect("write desktop entry");
        let found = discover(&[(dir.clone(), SessionKind::Wayland)]);
        fs::remove_dir_all(&dir).ok();
        assert_eq!(found.len(), 1, "the session is still offered");
        assert_eq!(found[0].id, "legacy");
        assert_eq!(found[0].name, "Caf\u{FFFD}");
    }

    #[test]
    fn name_string_escapes_are_decoded() {
        let text = "[Desktop Entry]\nName=Plasma\\sWayland\nExec=p\n";
        let s = parse_desktop_entry(text, "p", SessionKind::Wayland).unwrap();
        assert_eq!(s.name, "Plasma Wayland");
    }
}
