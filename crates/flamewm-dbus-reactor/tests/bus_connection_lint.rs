//! Lint: every D-Bus connection is opened through `flamewm-dbus-reactor` (`BusPump::connect` or
//! `BusPump::connect_address`). Those constructors enable watch tracking and verify the fd before a
//! pump exists, so a `watch()` that unwraps missing state cannot be reached from outside the reactor.
//!
//! Why a lint and not a type: the bug was a documented `dbus` crate invariant (`set_watch_enabled`
//! must run before `watch()`), not something the Rust type system can see. The rule is therefore
//! enforced by scanning the source. Exceptions are exact paths and must shrink; a stale exception (the
//! violation is gone) fails the test so the list cannot silently rot.
//!
//! See `docs/RELIABILITY-AUDIT-DBUS.md` for the audit that motivated this.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The only crate allowed to touch the raw `dbus` channel and blocking-connection APIs.
const OWNER_PREFIX: &str = "crates/flamewm-dbus-reactor/";

/// Tokens that open or drive a raw connection. Matched on code lines only (comments are skipped).
const FORBIDDEN_TOKENS: &[(&str, &str)] = &[
    (
        "get_private(",
        "private bus connection (Channel::get_private)",
    ),
    (
        "open_private(",
        "private bus connection (Channel::open_private)",
    ),
    ("new_private(", "private bus connection"),
    (
        "set_watch_enabled(",
        "watch tracking toggled outside the reactor",
    ),
    ("watch_fds(", "raw watch list read outside the reactor"),
    ("Connection::new_session(", "blocking session connection"),
    ("Connection::new_system(", "blocking system connection"),
    (
        "dbus::channel",
        "dbus::channel types imported outside the reactor",
    ),
    (
        "dbus::blocking",
        "dbus blocking connection outside the reactor",
    ),
];

/// Pre-existing violations that belong to crates this rule was added in front of. Each entry must
/// still violate; when it stops, delete the entry. Do not add entries for new code: route it through
/// `BusPump` instead.
const LEGACY_EXCEPTIONS: &[(&str, &str)] = &[
    (
        "crates/flamewm-wm-wayland/src/logind/system.rs",
        "SystemBus owns a raw dbus Channel and calls Channel::watch; migrate it onto BusPump (wayland owner).",
    ),
    (
        "crates/flamewm-wm-wayland/src/logind/tests.rs",
        "real_bus test opens Channel::open_private directly; migrate it to BusPump::connect_address (wayland owner).",
    ),
];

/// Returns the rule names a line of Rust source violates. `mentions_dbus` gates the bare `Channel`
/// word check so unrelated `Channel` types elsewhere in the workspace do not trip it.
fn violations_in_line(line: &str, mentions_dbus: bool) -> Vec<&'static str> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") {
        return Vec::new();
    }
    let mut found = Vec::new();
    for (token, why) in FORBIDDEN_TOKENS {
        if line.contains(token) {
            found.push(*why);
        }
    }
    if line.contains("channel") && line.contains(".watch()") {
        found.push("Channel::watch on a raw channel");
    }
    if mentions_dbus && contains_word(line, "Channel") {
        found.push("raw dbus Channel type");
    }
    found
}

fn contains_word(line: &str, word: &str) -> bool {
    line.match_indices(word).any(|(at, _)| {
        let before = line[..at].chars().next_back();
        let after = line[at + word.len()..].chars().next();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Violations for a whole file, as `(line number, rule)`.
fn violations_in_file(text: &str) -> Vec<(usize, &'static str)> {
    let mentions_dbus = text.contains("dbus");
    text.lines()
        .enumerate()
        .flat_map(|(index, line)| {
            violations_in_line(line, mentions_dbus)
                .into_iter()
                .map(move |rule| (index + 1, rule))
        })
        .collect()
}

fn collect_rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let skip = matches!(
                path.file_name().and_then(|name| name.to_str()),
                Some("target" | ".git" | "node_modules")
            );
            if !skip {
                collect_rust_files(&path, out);
            }
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repo root resolves")
}

#[test]
fn rule_flags_raw_connections_and_ignores_comments_and_pumps() {
    assert_ne!(
        violations_in_line("let c = Channel::get_private(BusType::System)?;", true).len(),
        0
    );
    assert_ne!(
        violations_in_line("let c = Channel::open_private(&address)?;", true).len(),
        0
    );
    assert_ne!(
        violations_in_line("c.set_watch_enabled(true);", true).len(),
        0
    );
    assert_ne!(
        violations_in_line("let w = self.conn.channel().watch().fd;", true).len(),
        0
    );
    assert_ne!(
        violations_in_line("use dbus::channel::{BusType, Channel};", true).len(),
        0
    );
    assert_ne!(
        violations_in_line("let c = dbus::blocking::Connection::new_session()?;", true).len(),
        0
    );
    assert_ne!(
        violations_in_line("let c = dbus::blocking::Connection::new_system()?;", true).len(),
        0
    );
    assert!(
        violations_in_line("// Channel::watch unwraps; see the reactor.", true).is_empty(),
        "comments are not code"
    );
    assert!(
        violations_in_line("let w = pump.watch();", true).is_empty(),
        "BusPump::watch is the approved accessor"
    );
    assert!(
        violations_in_line("let t = Channel::new();", false).is_empty(),
        "a bare Channel type without dbus in the file is not a bus connection"
    );
    assert_eq!(
        violations_in_file("fn f() {\n    pump.watch();\n}\n").len(),
        0
    );
}

#[test]
fn direct_bus_connections_stay_inside_the_reactor() {
    let root = repo_root();
    let mut files = Vec::new();
    collect_rust_files(&root.join("crates"), &mut files);
    assert!(!files.is_empty(), "the lint must see the workspace sources");

    let mut offenders: Vec<String> = Vec::new();
    let mut still_violating: BTreeSet<&str> = BTreeSet::new();
    for file in files {
        let rel = file
            .strip_prefix(&root)
            .expect("path under repo root")
            .to_string_lossy()
            .replace('\\', "/");
        if rel.starts_with(OWNER_PREFIX) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        let found = violations_in_file(&text);
        if found.is_empty() {
            continue;
        }
        if let Some((path, _)) = LEGACY_EXCEPTIONS.iter().find(|(path, _)| *path == rel) {
            still_violating.insert(path);
            continue;
        }
        for (line, rule) in found {
            offenders.push(format!("{rel}:{line}: {rule}"));
        }
    }

    assert!(
        offenders.is_empty(),
        "direct D-Bus connections outside flamewm-dbus-reactor; use BusPump::connect or \
         BusPump::connect_address:\n{}",
        offenders.join("\n")
    );

    let stale: Vec<&str> = LEGACY_EXCEPTIONS
        .iter()
        .map(|(path, _)| *path)
        .filter(|path| !still_violating.contains(path))
        .collect();
    assert!(
        stale.is_empty(),
        "stale LEGACY_EXCEPTIONS entries (the violation is gone, delete them): {stale:?}"
    );
}
