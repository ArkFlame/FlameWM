//! Native boundary guard: ports rules `x11rb-dependency`, `x11rb-symbol` and
//! `renderer-dependency` from `tools/architecture_guard.py`.
//!
//! Usage: `architecture-guard [repo-root]` (default `.`).
//!
//! The rules apply to product crates only: every crate under `crates/*` except
//! the `OWNER_CRATES` native/render owners, exactly as `product_manifests` does.
//! - `x11rb-dependency`: a manifest may not list `x11rb` in a dependencies table.
//! - `renderer-dependency`: a manifest may not depend on `flamewm-render-core`
//!   or `flamewm-render-x11`.
//! - `x11rb-symbol`: a source file under the crate's `src/` may not mention the
//!   `x11rb::` path, the Python guard's `\bx11rb::` regex.
//! `renderer-symbol` stays in the Python guard: its regex needs the Rust comment
//! stripper, not the plain scans used here.
//! Ratified entries in `docs/ARCHITECTURE_EXCEPTIONS.toml` suppress a violation
//! only on an exact `(path, capability)` match, as `load_exceptions` does.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Canonical native/render owners; their manifests are not product manifests.
const OWNER_CRATES: &[&str] = &[
    "flamewm-render-compiler",
    "flamewm-render-core",
    "flamewm-render-x11",
    "flamewm-ui-x11",
    "flamewm-wm-x11",
    "flamewm-wm-wayland",
];

/// Rules this binary reports; `renderer-symbol` is not ported yet.
const RULES: &[&str] = &[
    "x11rb-dependency",
    "x11rb-symbol",
    "renderer-dependency",
    "raw-ffi-boundary",
];

/// Dependency names a product manifest may not list, as `FORBIDDEN_DEPENDENCIES`.
const FORBIDDEN_DEPENDENCIES: &[&str] = &["flamewm-render-core", "flamewm-render-x11"];

fn main() -> ExitCode {
    let root = std::env::args().nth(1).unwrap_or_else(|| ".".to_string());
    let root = PathBuf::from(root);
    if !root.is_dir() {
        eprintln!("ERROR root is not a directory: {}", root.display());
        return ExitCode::from(2);
    }

    let crates_dir = root.join("crates");
    let mut entries: Vec<PathBuf> = match fs::read_dir(&crates_dir) {
        Ok(entries) => entries.flatten().map(|entry| entry.path()).collect(),
        Err(error) => {
            eprintln!("ERROR cannot read {}: {error}", crates_dir.display());
            return ExitCode::from(2);
        }
    };
    entries.sort();
    let exceptions = load_exceptions(&root);

    let mut violated = false;
    for crate_dir in entries {
        let manifest_path = crate_dir.join("Cargo.toml");
        if !manifest_path.is_file() {
            continue;
        }
        let manifest = match fs::read_to_string(&manifest_path) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("ERROR cannot read {}: {error}", manifest_path.display());
                return ExitCode::from(2);
            }
        };
        if OWNER_CRATES.contains(&package_name(&manifest).as_str()) {
            continue;
        }
        let path = relative(&root, &manifest_path);
        let dependencies = dependency_names(&manifest);
        if dependencies
            .iter()
            .any(|name| name == "x11rb" || name.starts_with("x11rb-"))
        {
            report(&exceptions, &mut violated, "x11rb-dependency", &path);
        }
        if dependencies
            .iter()
            .any(|name| FORBIDDEN_DEPENDENCIES.contains(&name.as_str()))
        {
            report(&exceptions, &mut violated, "renderer-dependency", &path);
        }
        for source in rust_sources(&crate_dir.join("src")) {
            let text = match fs::read_to_string(&source) {
                Ok(text) => text,
                Err(error) => {
                    eprintln!("ERROR cannot read {}: {error}", source.display());
                    return ExitCode::from(2);
                }
            };
            let source_path = relative(&root, &source);
            if mentions_x11rb(&text) {
                report(&exceptions, &mut violated, "x11rb-symbol", &source_path);
            }
            if mentions_raw_ffi(&text) {
                report(&exceptions, &mut violated, "raw-ffi-boundary", &source_path);
            }
        }
    }

    if violated {
        ExitCode::FAILURE
    } else {
        for rule in RULES {
            println!("OK {rule}");
        }
        ExitCode::SUCCESS
    }
}

/// Reports `(path, rule)` unless a ratified exception covers that exact pair.
fn report(exceptions: &[Exception], violated: &mut bool, rule: &str, path: &str) {
    if exceptions
        .iter()
        .any(|entry| entry.path == path && entry.capability == rule)
    {
        return;
    }
    *violated = true;
    println!("VIOLATION {rule} {path}");
}

/// One ratified `[[exception]]` entry, reduced to its matching key.
struct Exception {
    path: String,
    capability: String,
}

#[derive(Default)]
struct PendingException {
    path: Option<String>,
    capability: Option<String>,
    canonical_target: Option<String>,
    remove_by: Option<String>,
}

/// Ratified `(path, capability)` pairs the Python guard would accept.
///
/// Mirrors `load_exceptions`: an entry only counts when `path`, `capability`
/// and `canonical_target` are present, `path` is an exact relative path, and
/// `remove_by` is a `MAJOR.MINOR.PATCH` deadline above the workspace version.
fn load_exceptions(root: &Path) -> Vec<Exception> {
    let file = root.join("docs/ARCHITECTURE_EXCEPTIONS.toml");
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(_) => return Vec::new(),
    };
    let version = match workspace_version(root) {
        Some(version) => version,
        None => return Vec::new(),
    };

    let mut exceptions = Vec::new();
    let mut pending = PendingException::default();
    let mut in_exception = false;
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        if let Some(header) = table_header(line) {
            if in_exception {
                push_exception(&pending, version, &mut exceptions);
                pending = PendingException::default();
            }
            in_exception = header.eq_ignore_ascii_case("exception");
            continue;
        }
        if !in_exception {
            continue;
        }
        if let Some((key, value)) = split_key_value(line) {
            let value = unquote(value);
            match key {
                "path" => pending.path = Some(value),
                "capability" => pending.capability = Some(value),
                "canonical_target" => pending.canonical_target = Some(value),
                "remove_by" => pending.remove_by = Some(value),
                _ => {}
            }
        }
    }
    if in_exception {
        push_exception(&pending, version, &mut exceptions);
    }
    exceptions
}

fn push_exception(
    pending: &PendingException,
    version: (u32, u32, u32),
    exceptions: &mut Vec<Exception>,
) {
    let (Some(path), Some(capability), Some(canonical_target)) = (
        &pending.path,
        &pending.capability,
        &pending.canonical_target,
    ) else {
        return;
    };
    let deadline = pending
        .remove_by
        .as_deref()
        .and_then(|text| parse_version(text, false));
    let Some(remove_by) = deadline else {
        return;
    };
    if capability.is_empty() || canonical_target.is_empty() || !is_exact_relative(path) {
        return;
    }
    if remove_by <= version {
        return;
    }
    exceptions.push(Exception {
        path: path.clone(),
        capability: capability.clone(),
    });
}

/// True for a relative path with no wildcard characters, as `load_exceptions` checks.
fn is_exact_relative(path: &str) -> bool {
    !path.is_empty() && !Path::new(path).is_absolute() && !path.contains(['*', '?', '[', ']'])
}

/// `[workspace.package] version` from the root `Cargo.toml`, the value `scripts/version` prints.
fn workspace_version(root: &Path) -> Option<(u32, u32, u32)> {
    let manifest = fs::read_to_string(root.join("Cargo.toml")).ok()?;
    let mut in_package = false;
    for raw in manifest.lines() {
        let line = strip_comment(raw).trim();
        if let Some(header) = table_header(line) {
            in_package = header.eq_ignore_ascii_case("workspace.package");
            continue;
        }
        if in_package {
            if let Some((key, value)) = split_key_value(line) {
                if key == "version" {
                    return parse_version(&unquote(value), true);
                }
            }
        }
    }
    None
}

/// `MAJOR.MINOR.PATCH` as a comparable tuple; a prerelease suffix is allowed
/// only where the workspace version permits one.
fn parse_version(text: &str, allow_suffix: bool) -> Option<(u32, u32, u32)> {
    let core = if allow_suffix {
        text.split(['-', '+']).next().unwrap_or(text)
    } else {
        text
    };
    let mut parts = core.split('.');
    let mut numbers = [0u32; 3];
    for number in numbers.iter_mut() {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        if part.len() > 1 && part.starts_with('0') {
            return None;
        }
        *number = part.parse().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some((numbers[0], numbers[1], numbers[2]))
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Reads `[package] name = "..."` from a manifest without a TOML dependency.
fn package_name(manifest: &str) -> String {
    let mut in_package = false;
    for raw in manifest.lines() {
        let line = strip_comment(raw).trim();
        if let Some(header) = table_header(line) {
            in_package = header.eq_ignore_ascii_case("package");
            continue;
        }
        if in_package {
            if let Some((key, value)) = split_key_value(line) {
                if key == "name" {
                    return unquote(value);
                }
            }
        }
    }
    String::new()
}

/// Which dependency table the current manifest line belongs to.
#[derive(Clone, Copy)]
enum DependencyMode {
    None,
    /// Inside a dependency table body: each key names a dependency.
    Table,
    /// Inside `[dependencies.NAME]`, at this `names` index: it may rename itself.
    Key(usize),
}

/// The kind of table a manifest header opens.
enum Header {
    /// `[dependencies]` or `[target.<cfg>.dependencies]`: its body names dependencies.
    Table,
    /// `[dependencies.NAME]` or `[target.<cfg>.dependencies.NAME]`.
    Named(String),
    Other,
}

/// Names a product manifest depends on, as `dependency_names` reads them: every
/// key of `dependencies`, `dev-dependencies` and `build-dependencies`, including
/// the target-specific tables, with a `package = "..."` rename applied.
fn dependency_names(manifest: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut mode = DependencyMode::None;
    for raw in manifest.lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(header) = table_header(line) {
            let segments: Vec<String> = header.split('.').map(unquote).collect();
            mode = match classify_header(&segments) {
                Header::Table => DependencyMode::Table,
                Header::Named(name) => {
                    names.push(name);
                    DependencyMode::Key(names.len() - 1)
                }
                Header::Other => DependencyMode::None,
            };
            continue;
        }
        let Some((key, value)) = split_key_value(line) else {
            continue;
        };
        let key = unquote(key);
        match mode {
            DependencyMode::None => {}
            DependencyMode::Key(index) => {
                if key == "package" {
                    names[index] = unquote(value);
                }
            }
            DependencyMode::Table => names.push(table_entry_name(&key, value)),
        }
    }
    names
}

/// The dependency a line of a dependency table configures, with its `package` rename applied.
/// A dotted key (`x11rb.workspace = true`, `foo.package = "x11rb"`) names the dependency before the
/// first dot, as TOML parsers read it.
fn table_entry_name(key: &str, value: &str) -> String {
    match key.split_once('.') {
        Some((_, "package")) => unquote(value),
        Some((name, _)) => name.trim().to_owned(),
        None => inline_package(value).unwrap_or_else(|| key.to_owned()),
    }
}

/// Accepts only the dependency tables a TOML parser would read as dependencies.
fn classify_header(segments: &[String]) -> Header {
    let count = segments.len();
    let Some(last) = segments.last() else {
        return Header::Other;
    };
    let scoped = count == 1 || segments[0].eq_ignore_ascii_case("target");
    if is_dependency_section(last) {
        return if scoped { Header::Table } else { Header::Other };
    }
    let parent_is_section = count >= 2 && is_dependency_section(&segments[count - 2]);
    let parent_is_scoped = count == 2 || (count > 2 && segments[0].eq_ignore_ascii_case("target"));
    if parent_is_section && parent_is_scoped {
        Header::Named(last.clone())
    } else {
        Header::Other
    }
}

/// The three dependency tables the Python guard reads.
fn is_dependency_section(segment: &str) -> bool {
    ["dependencies", "dev-dependencies", "build-dependencies"]
        .iter()
        .any(|section| segment.eq_ignore_ascii_case(*section))
}

/// The `package = "..."` rename inside an inline dependency table.
fn inline_package(value: &str) -> Option<String> {
    let table = value.trim().strip_prefix('{')?.strip_suffix('}')?;
    table
        .split(',')
        .filter_map(|entry| split_key_value(entry.trim()))
        .find(|(key, _)| unquote(key) == "package")
        .map(|(_, rename)| unquote(rename))
}

/// Every `*.rs` file under a crate's `src/`, sorted for stable output.
fn rust_sources(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    collect_rust_sources(dir, &mut found);
    found.sort();
    found
}

fn collect_rust_sources(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.is_dir() {
            collect_rust_sources(&path, found);
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("rs") {
            found.push(path);
        }
    }
}

/// True when `text` matches the Python guard's `RAW_FFI_SOURCE` regex:
/// `extern\s+"C"`, `std::os::raw`, `\b(?:libc|libloading)::`, or
/// `\b(?:dlopen|dlsym)\s*\(`. Scanned by hand; no regex crate.
fn mentions_raw_ffi(text: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let glued_before = |start: usize| text[..start].chars().next_back().is_some_and(is_word);
    // `extern\s+"C"`: any whitespace run between the keyword and the literal.
    for (offset, _) in text.match_indices("extern") {
        let rest = text[offset + "extern".len()..].trim_start();
        let spaced = rest.len() < text[offset + "extern".len()..].len();
        if spaced && rest.starts_with("\"C\"") {
            return true;
        }
    }
    if text.contains("std::os::raw") {
        return true;
    }
    for name in ["libc::", "libloading::"] {
        if text
            .match_indices(name)
            .any(|(offset, _)| !glued_before(offset))
        {
            return true;
        }
    }
    for name in ["dlopen", "dlsym"] {
        for (offset, _) in text.match_indices(name) {
            if glued_before(offset) {
                continue;
            }
            if text[offset + name.len()..].trim_start().starts_with('(') {
                return true;
            }
        }
    }
    false
}

/// True when `text` mentions the `x11rb` crate path: the Python guard's
/// `\bx11rb::` regex, scanned by hand so no regex crate is needed. A match glued
/// to an identifier (`myx11rb::`) is not a mention of the crate.
fn mentions_x11rb(text: &str) -> bool {
    const NEEDLE: &str = "x11rb::";
    let mut search_from = 0;
    while let Some(offset) = text[search_from..].find(NEEDLE) {
        let start = search_from + offset;
        let glued = text[..start]
            .chars()
            .next_back()
            .is_some_and(|previous| previous.is_alphanumeric() || previous == '_');
        if !glued {
            return true;
        }
        search_from = start + NEEDLE.len();
    }
    false
}

/// Strips a trailing `#` comment that is not inside a quoted string.
fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quote = None;
    for (index, &byte) in bytes.iter().enumerate() {
        match byte {
            b'"' | b'\'' => {
                if quote == Some(byte) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(byte);
                }
            }
            b'#' if quote.is_none() => return &line[..index],
            _ => {}
        }
    }
    line
}

/// Returns the dotted segments of a `[table]` or `[[table]]` header line.
fn table_header(line: &str) -> Option<&str> {
    let trimmed = line.strip_prefix('[')?.strip_suffix(']')?;
    Some(trimmed.trim_matches(['[', ']']).trim())
}

/// Splits `key = value` at the first `=` outside a quoted key.
fn split_key_value(line: &str) -> Option<(&str, &str)> {
    let index = line.find('=')?;
    let key = line[..index].trim();
    if key.is_empty() {
        return None;
    }
    Some((key, line[index + 1..].trim()))
}

fn unquote(value: &str) -> String {
    value.trim().trim_matches(['"', '\'']).to_string()
}
