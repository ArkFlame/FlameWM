//! File-name completion for the word being typed. When that word is a path prefix (`./fl`, `~/Dow`, `/usr/sh`) or the
//! command takes file arguments (`sudo apt install fl`), the best entry in the shell's working directory is suggested
//! ahead of the command history. Directory listings are cached and re-read only when the directory's mtime changes;
//! nothing watches the filesystem and nothing polls.
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::suggest::History;

/// Entries read per directory. A directory past this shows only its first entries, which keeps one listing bounded.
const MAX_ENTRIES: usize = 2000;
/// Directory listings kept at once. Past this the cache is cleared, so memory stays bounded.
const MAX_CACHED_DIRS: usize = 16;

/// Commands whose arguments are usually file names, so a plain word after them is completed from the directory.
const FILE_COMMANDS: [&str; 20] = [
    "apt", "apt-get", "aptitude", "dpkg", "cp", "mv", "rm", "ln", "cat", "less", "more", "head",
    "tail", "vim", "nvim", "nano", "tar", "unzip", "chmod", "source",
];

/// The word under the cursor: its text as typed (without an opening quote) and that quote, if any.
#[derive(Debug, PartialEq, Eq)]
pub struct Word<'a> {
    pub text: &'a str,
    pub quote: Option<char>,
}

/// The last word of `line` when the line does not end in whitespace. A line ending in a space starts a new word, which
/// has no prefix yet.
#[must_use]
pub fn current_word(line: &str) -> Option<Word<'_>> {
    // Whitespace inside quotes belongs to the word; outside quotes it starts a new one.
    let mut start = 0;
    let mut open: Option<char> = None;
    for (at, c) in line.char_indices() {
        match open {
            Some(quote) if c == quote => open = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => open = Some(c),
            None if c.is_whitespace() => start = at + c.len_utf8(),
            None => {}
        }
    }
    let token = &line[start..];
    match token.chars().next() {
        // An opening quote at the token start: the word is what follows it, and only while the quote is still open.
        Some(quote @ ('"' | '\'')) => open.map(|_| Word {
            text: &token[1..],
            quote: Some(quote),
        }),
        Some(_) if open.is_none() => Some(Word {
            text: token,
            quote: None,
        }),
        _ => None,
    }
}

/// Escapes the characters a POSIX shell would split or expand, so a file name inserted as typed text runs as one word.
#[must_use]
pub fn escape_unquoted(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for c in name.chars() {
        if c.is_ascii()
            && !(c.is_ascii_alphanumeric()
                || matches!(c, '/' | '.' | '_' | '-' | '+' | ',' | ':' | '@' | '%' | '='))
        {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Prefixes that run another command, so `sudo apt install fl` completes like `apt install fl`.
const WRAPPERS: [&str; 7] = ["sudo", "doas", "env", "command", "nice", "nohup", "time"];

/// `NAME=value` before a command.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

/// The command `line` runs, past any wrapper, assignment or option before it, and whether a word follows it. A line
/// whose command is its last word has no arguments yet, so that word is the command being typed.
fn command_word(line: &str) -> Option<(&str, bool)> {
    let mut words = line
        .split_whitespace()
        .skip_while(|word| WRAPPERS.contains(word) || word.starts_with('-') || is_assignment(word));
    let command = words.next()?;
    Some((command, words.next().is_some()))
}

/// Whether `line` runs a command that takes file arguments and has at least one argument typed.
fn takes_files(line: &str) -> bool {
    command_word(line)
        .is_some_and(|(command, has_args)| has_args && FILE_COMMANDS.contains(&command))
}

fn wants_package(line: &str) -> bool {
    command_word(line)
        .is_some_and(|(command, _)| matches!(command, "apt" | "apt-get" | "aptitude" | "dpkg"))
}

struct Entry {
    name: String,
    is_dir: bool,
}

struct Listing {
    mtime: Option<SystemTime>,
    entries: Vec<Entry>,
}

/// Caches directory listings and answers completion lookups from them.
#[derive(Default)]
pub struct PathSuggester {
    dirs: HashMap<PathBuf, Listing>,
}

impl PathSuggester {
    /// The completed text of `word` (as typed, path prefix included), or `None` when no entry starts with it.
    /// Matches are case-sensitive: the suggestion must extend what the user typed.
    pub fn complete(&mut self, cwd: &Path, line: &str, word: &Word<'_>) -> Option<String> {
        let text = word.text;
        if !(text.contains('/')
            || text.starts_with('.')
            || text.starts_with('~')
            || takes_files(line))
        {
            return None;
        }
        let (dir_text, prefix) = text
            .rfind('/')
            .map_or(("", text), |at| text.split_at(at + 1));
        let dir = resolve(cwd, dir_text)?;
        let package = wants_package(line);
        let listing = self.listing(&dir);
        let best = listing
            .entries
            .iter()
            .filter(|entry| {
                entry.name.starts_with(prefix)
                    && (prefix.starts_with('.') || !entry.name.starts_with('.'))
            })
            .max_by(|a, b| {
                let deb = |e: &Entry| package && e.name.ends_with(".deb");
                deb(a)
                    .cmp(&deb(b))
                    .then_with(|| natural_cmp(&a.name, &b.name))
                    // Only names that tie in natural order (`rel01`, `rel1`) reach the mtime, so stats stay rare.
                    .then_with(|| modified_at(&dir, &a.name).cmp(&modified_at(&dir, &b.name)))
            })?;
        let slash = if best.is_dir { "/" } else { "" };
        let full = format!("{dir_text}{}{slash}", best.name);
        (full.len() > text.len()).then_some(full)
    }

    /// The cached listing of `dir`, re-read when the directory's mtime differs from the cached one.
    fn listing(&mut self, dir: &Path) -> &Listing {
        let mtime = fs::metadata(dir).and_then(|meta| meta.modified()).ok();
        let fresh = mtime.is_some()
            && self
                .dirs
                .get(dir)
                .is_some_and(|cached| cached.mtime == mtime);
        if !fresh {
            if self.dirs.len() >= MAX_CACHED_DIRS && !self.dirs.contains_key(dir) {
                self.dirs.clear();
            }
            self.dirs.insert(
                dir.to_path_buf(),
                Listing {
                    mtime,
                    entries: read_entries(dir),
                },
            );
        }
        &self.dirs[dir]
    }

    /// Number of directory listings currently cached.
    #[must_use]
    pub fn cached_dirs(&self) -> usize {
        self.dirs.len()
    }
}

/// The directory a word's path part names, relative to the shell's working directory.
fn resolve(cwd: &Path, dir_text: &str) -> Option<PathBuf> {
    if dir_text.is_empty() {
        return Some(cwd.to_path_buf());
    }
    if let Some(rest) = dir_text.strip_prefix("~/") {
        return std::env::var_os("HOME").map(|home| PathBuf::from(home).join(rest));
    }
    if dir_text == "~/" {
        return std::env::var_os("HOME").map(PathBuf::from);
    }
    Some(cwd.join(dir_text))
}

fn read_entries(dir: &Path) -> Vec<Entry> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    read.take(MAX_ENTRIES)
        .filter_map(|item| {
            let item = item.ok()?;
            let name = item.file_name().into_string().ok()?;
            // An accepted suggestion is sent to the child as typed bytes, and escaping does not neutralise a control
            // character: a newline would submit the line and an escape or ^C would reach the program. Such names are
            // never offered, as `drop_text` never pastes them.
            if name.chars().any(char::is_control) {
                return None;
            }
            // The file type comes from the directory read itself; only a symlink needs a stat, to see whether it
            // points at a directory. A symlink to a directory completes with a slash too.
            let is_dir = match item.file_type() {
                Ok(kind) if kind.is_dir() => true,
                Ok(kind) if kind.is_symlink() => item.path().is_dir(),
                _ => false,
            };
            Some(Entry { name, is_dir })
        })
        .collect()
}

/// Modification time of `dir/name`, read only when a name tie needs it. Unreadable entries sort as oldest.
fn modified_at(dir: &Path, name: &str) -> SystemTime {
    fs::symlink_metadata(dir.join(name))
        .and_then(|meta| meta.modified())
        .unwrap_or(UNIX_EPOCH)
}

/// Orders names so `pkg_0.2.10` sorts after `pkg_0.2.9`: runs of digits compare by value, the rest byte by byte.
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    loop {
        match (a.first(), b.first()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let (run_a, rest_a) = split_digits(a);
                let (run_b, rest_b) = split_digits(b);
                let (num_a, num_b) = (trim_zeros(run_a), trim_zeros(run_b));
                let order = num_a.len().cmp(&num_b.len()).then_with(|| num_a.cmp(num_b));
                if order != Ordering::Equal {
                    return order;
                }
                a = rest_a;
                b = rest_b;
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(y);
                }
                a = &a[1..];
                b = &b[1..];
            }
        }
    }
}

fn split_digits(text: &[u8]) -> (&[u8], &[u8]) {
    let end = text.iter().take_while(|byte| byte.is_ascii_digit()).count();
    text.split_at(end)
}

fn trim_zeros(digits: &[u8]) -> &[u8] {
    let start = digits.iter().take_while(|&&byte| byte == b'0').count();
    &digits[start..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order_compares_version_numbers_by_value() {
        assert_eq!(
            natural_cmp("flame_0.2.10.deb", "flame_0.2.9.deb"),
            Ordering::Greater
        );
        assert_eq!(natural_cmp("a01", "a1"), Ordering::Equal);
        assert_eq!(natural_cmp("a", "ab"), Ordering::Less);
    }

    #[test]
    fn current_word_is_the_token_being_typed() {
        assert_eq!(
            current_word("sudo apt install ./fl"),
            Some(Word {
                text: "./fl",
                quote: None
            })
        );
        assert_eq!(current_word("sudo apt "), None);
        assert_eq!(
            current_word("cat \"./my fi"),
            Some(Word {
                text: "./my fi",
                quote: Some('"')
            })
        );
    }

    #[test]
    fn escaping_keeps_plain_names_and_escapes_spaces() {
        assert_eq!(escape_unquoted("flame_0.2.65.deb"), "flame_0.2.65.deb");
        assert_eq!(escape_unquoted("my file.deb"), "my\\ file.deb");
    }

    #[test]
    fn file_commands_are_found_past_wrappers_and_assignments() {
        assert_eq!(command_word("sudo apt install fl"), Some(("apt", true)));
        assert_eq!(command_word("LANG=C sudo cat fl"), Some(("cat", true)));
        assert_eq!(command_word("sudo apt"), Some(("apt", false)));
        assert_eq!(command_word("sudo"), None);
        assert!(takes_files("sudo apt install fl"));
        assert!(!takes_files("sudo apt"));
        assert!(!takes_files("sudo fl"));
    }
}

/// Suggestion state for the focused line: the file or history suffix shown as the ghost, and the input it was computed
/// for. Typing that continues the shown suffix trims it without recomputing. Anything else (a deletion, a diverging
/// key, a space that starts a new word, another pane, an Enter, a new working directory) recomputes.
#[derive(Default)]
pub struct Completion {
    paths: PathSuggester,
    pane: u64,
    base: String,
    suffix: String,
    valid: bool,
    recomputes: u64,
}

impl Completion {
    /// Drops the cached suffix; the next lookup recomputes. Called on Enter and Ctrl+C, which end the line.
    pub fn invalidate(&mut self) {
        self.valid = false;
    }

    /// Full recomputations since the window opened (a test counts these to prove typing is trimmed, not recomputed).
    #[must_use]
    pub fn recomputes(&self) -> u64 {
        self.recomputes
    }

    /// Number of directory listings cached for file completion.
    #[must_use]
    pub fn cached_dirs(&self) -> usize {
        self.paths.cached_dirs()
    }

    /// The suffix that completes `input` in `pane`: a file name from the working directory when the current word is a
    /// path or file argument, else the most used history command. Empty when nothing extends the input.
    pub fn suffix(
        &mut self,
        pane: u64,
        input: &str,
        cwd: impl FnOnce() -> Option<PathBuf>,
        history: &History,
    ) -> &str {
        if self.valid && self.pane == pane && input.starts_with(self.base.as_str()) {
            let extra = &input[self.base.len()..];
            if extra.is_empty() {
                return &self.suffix;
            }
            if !extra.contains(char::is_whitespace) && self.suffix.starts_with(extra) {
                self.suffix.drain(..extra.len());
                self.base.push_str(extra);
                return &self.suffix;
            }
            // Nothing shown: a longer prefix matches no more than the shorter one did, unless the extension can make the
            // word a path (`/`, `.`, `~`) or end it (whitespace, quotes). Only then recompute.
            if self.suffix.is_empty()
                && !extra.contains(|c: char| {
                    c.is_whitespace() || matches!(c, '/' | '.' | '~' | '"' | '\'')
                })
            {
                self.base.push_str(extra);
                return &self.suffix;
            }
        }
        self.recomputes += 1;
        self.suffix = self.compute(input, cwd, history);
        self.base.clear();
        self.base.push_str(input);
        self.pane = pane;
        self.valid = true;
        &self.suffix
    }

    fn compute(
        &mut self,
        input: &str,
        cwd: impl FnOnce() -> Option<PathBuf>,
        history: &History,
    ) -> String {
        if let Some(word) = current_word(input)
            && let Some(cwd) = cwd()
            && let Some(full) = self.paths.complete(&cwd, input, &word)
        {
            let rest = &full[word.text.len()..];
            let suffix = if let Some(quote) = word.quote {
                Some(format!("{rest}{quote}"))
            } else {
                let escaped = escape_unquoted(&full);
                escaped.strip_prefix(word.text).map(str::to_owned)
            };
            if let Some(suffix) = suffix.filter(|suffix| !suffix.is_empty()) {
                return suffix;
            }
        }
        history.suggest(input).unwrap_or_default().to_owned()
    }
}

#[cfg(test)]
mod completion_tests {
    use super::*;
    use std::time::Instant;

    /// A fresh directory with a few package and text files, named per test so parallel tests never share one.
    fn dir_with(name: &str, files: &[&str]) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("flamewm-complete-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for file in files {
            fs::write(dir.join(file), b"").unwrap();
        }
        dir
    }

    fn empty_history() -> History {
        History::open(None, &[])
    }

    /// Types `line` one character at a time, asking for the ghost after each key, and returns the suffix shown at the end.
    fn type_through(
        completion: &mut Completion,
        history: &History,
        cwd: &Path,
        line: &str,
    ) -> String {
        let mut typed = String::new();
        let mut shown = String::new();
        for c in line.chars() {
            typed.push(c);
            shown = completion
                .suffix(1, &typed, || Some(cwd.to_path_buf()), history)
                .to_owned();
        }
        shown
    }

    #[test]
    fn package_file_in_the_cwd_is_suggested_ahead_of_history() {
        let dir = dir_with(
            "deb",
            &["flame_0.2.64.deb", "flame_0.2.65.deb", "notes.txt"],
        );
        let history = empty_history();
        let mut completion = Completion::default();
        let suffix = completion.suffix(1, "sudo apt install ./fl", || Some(dir.clone()), &history);
        assert_eq!(
            suffix, "ame_0.2.65.deb",
            "newest version wins by natural order"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_argument_after_sudo_completes_from_the_cwd() {
        let dir = dir_with("sudo", &["flame_0.2.65.deb", "notes.txt"]);
        let history = empty_history();
        let mut completion = Completion::default();
        let suffix = completion.suffix(1, "sudo apt install fl", || Some(dir.clone()), &history);
        assert_eq!(suffix, "ame_0.2.65.deb");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_natural_name_tie_picks_the_newer_file() {
        // `rel01` and `rel1` tie in natural order, so the modification time decides, in either direction.
        let dir = dir_with("tie", &["rel01", "rel1"]);
        let old = UNIX_EPOCH + std::time::Duration::from_secs(1_000);
        let new = UNIX_EPOCH + std::time::Duration::from_secs(2_000);
        let set = |name: &str, when: SystemTime| {
            fs::File::options()
                .write(true)
                .open(dir.join(name))
                .unwrap()
                .set_modified(when)
                .unwrap();
        };
        let word = Word {
            text: "./rel",
            quote: None,
        };
        let mut paths = PathSuggester::default();
        set("rel01", old);
        set("rel1", new);
        assert_eq!(
            paths.complete(&dir, "cat ./rel", &word).as_deref(),
            Some("./rel1")
        );
        set("rel01", new);
        set("rel1", old);
        // Rewriting file mtimes leaves the directory mtime alone, so the cached listing is reused; the tie-break stats
        // the entries at compare time, so the new times still decide.
        assert_eq!(
            paths.complete(&dir, "cat ./rel", &word).as_deref(),
            Some("./rel01")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_with_spaces_are_escaped_when_completed_unquoted() {
        let dir = dir_with("space", &["my file.deb"]);
        let history = empty_history();
        let mut completion = Completion::default();
        let suffix = completion.suffix(1, "sudo apt install ./my", || Some(dir.clone()), &history);
        assert_eq!(suffix, "\\ file.deb");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_with_control_characters_are_never_offered() {
        // The suffix is written to the child as typed bytes on Tab, so a newline or escape in a name must not be offered.
        let dir = dir_with("control", &["c\nd"]);
        let history = empty_history();
        let mut completion = Completion::default();
        let suffix = completion.suffix(1, "cat c", || Some(dir.clone()), &history);
        assert_eq!(suffix, "");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn quoted_word_completes_with_the_closing_quote() {
        let dir = dir_with("quote", &["my file.deb"]);
        let history = empty_history();
        let mut completion = Completion::default();
        let suffix = completion.suffix(1, "cat \"./my", || Some(dir.clone()), &history);
        assert_eq!(suffix, " file.deb\"");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Typing a suggestion letter by letter trims it: one recomputation for the whole word, none per keystroke.
    #[test]
    fn typing_a_shown_suggestion_does_not_recompute() {
        let dir = dir_with("trim", &["flame_0.2.65.deb", "other.txt"]);
        let history = empty_history();
        let mut completion = Completion::default();
        // The suggestion appears on "./fl"; from there every key continues the shown suffix.
        let mut typed = String::from("sudo apt install ./fl");
        let first = completion
            .suffix(1, &typed, || Some(dir.clone()), &history)
            .to_owned();
        assert_eq!(first, "ame_0.2.65.deb");
        assert_eq!(completion.recomputes(), 1);
        let mut shown = String::new();
        for c in "ame_0.2".chars() {
            typed.push(c);
            shown = completion
                .suffix(1, &typed, || Some(dir.clone()), &history)
                .to_owned();
        }
        assert_eq!(shown, ".65.deb");
        assert_eq!(
            completion.recomputes(),
            1,
            "typing the shown suggestion never recomputes"
        );
        // A diverging key recomputes; a space starts a new word and recomputes too.
        completion.suffix(
            1,
            "sudo apt install ./flame_0.2x",
            || Some(dir.clone()),
            &history,
        );
        assert_eq!(completion.recomputes(), 2);
        completion.suffix(
            1,
            "sudo apt install ./flame_0.2x ",
            || Some(dir.clone()),
            &history,
        );
        assert_eq!(completion.recomputes(), 3);
        // A deletion is a divergence from the cached base too.
        completion.suffix(
            1,
            "sudo apt install ./flame_0.",
            || Some(dir.clone()),
            &history,
        );
        assert_eq!(completion.recomputes(), 4);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enter_invalidates_so_a_new_directory_is_read() {
        let first = dir_with("cwd-a", &["alpha.deb"]);
        let second = dir_with("cwd-b", &["alpha-two.deb"]);
        let history = empty_history();
        let mut completion = Completion::default();
        assert_eq!(
            completion.suffix(
                1,
                "sudo apt install ./alpha",
                || Some(first.clone()),
                &history
            ),
            ".deb"
        );
        completion.invalidate();
        assert_eq!(
            completion.suffix(
                1,
                "sudo apt install ./alpha",
                || Some(second.clone()),
                &history
            ),
            "-two.deb"
        );
        let _ = fs::remove_dir_all(&first);
        let _ = fs::remove_dir_all(&second);
    }

    /// Scoped cost measurement: one 20-character word typed through a 300-entry directory. Printed, not asserted.
    #[test]
    fn keystroke_cost_is_measured_on_a_busy_directory() {
        let names: Vec<String> = (0..300).map(|i| format!("pkg_{i:04}.deb")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let dir = dir_with("busy", &refs);
        let history = empty_history();
        let mut completion = Completion::default();
        let start = Instant::now();
        let line = "sudo apt install ./pkg_0001.de";
        let keys = line.chars().count() as u32;
        let shown = type_through(&mut completion, &history, &dir, line);
        let elapsed = start.elapsed();
        assert!(!shown.is_empty(), "the word still completes");
        eprintln!(
            "completion: {keys} keystrokes, {} recompute(s), {:?} total, {:?} per keystroke, {} cached dir(s)",
            completion.recomputes(),
            elapsed,
            elapsed / keys,
            completion.cached_dirs()
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
