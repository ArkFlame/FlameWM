//! Launcher rows that answer or act without a file: arithmetic and unit conversion, application
//! ranking with frecency, and a few system actions. Pure logic; the window paints and runs it.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use flamewm_api::applications::DesktopApplication;
use flamewm_api::session::{SessionAction, SessionCapabilities};
use flamewm_control_core::{ControlRequest, ControlResponse};
use flamewm_control_dbus::ControlClient;
use flamewm_dbus_reactor::BusKind;

/// Longest wait for the session capabilities; a silent bus leaves logout hidden.
const CAPABILITY_TIMEOUT: Duration = Duration::from_secs(2);
/// Longest wait for a session action to be accepted.
const ACTION_TIMEOUT: Duration = Duration::from_secs(5);

/// Applications shown above the file results.
pub const APP_SLOTS: usize = 6;
/// Frecency rows kept on disk; the least recently used are dropped.
const FRECENCY_LIMIT: usize = 512;
/// Largest frecency file read; a bigger one is ignored as if it were absent.
const MAX_FRECENCY_BYTES: u64 = 1024 * 1024;
/// Longest id kept in the frecency table, so the saved file stays under the 256 KiB read bound.
const MAX_FRECENCY_ID_BYTES: usize = 400;
/// Longest input the calculator reads, which also bounds its recursion depth.
const MAX_CALC_CHARS: usize = 128;
const DAY: i64 = 86_400;
const WEEK: i64 = 7 * DAY;

/// A calculator answer: the trimmed input and the formatted result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub input: String,
    pub result: String,
}

/// Evaluates `input` as arithmetic (`2+2*3`, `(1+2)^3`) or a unit conversion (`5km in mi`).
#[must_use]
pub fn calculate(input: &str) -> Option<Answer> {
    let text = input.trim();
    if text.is_empty() || text.chars().count() > MAX_CALC_CHARS {
        return None;
    }
    let result = convert(text).or_else(|| arithmetic(text))?;
    Some(Answer {
        input: text.to_owned(),
        result,
    })
}

fn arithmetic(text: &str) -> Option<String> {
    // An operator must follow the first character, so a bare "-5" or "42" is not arithmetic.
    let rest = text.get(1..)?;
    if !rest.bytes().any(|b| b"+-*/^%".contains(&b)) || !text.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut parser = Parser {
        chars: text.chars().filter(|c| !c.is_whitespace()).collect(),
        pos: 0,
    };
    let value = parser.expr()?;
    if parser.pos != parser.chars.len() {
        return None;
    }
    format_number(value)
}

/// Recursive descent over `+ - * / % ^`, parentheses and unary signs; `^` binds right-to-left.
struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn expr(&mut self) -> Option<f64> {
        let mut value = self.term()?;
        while let Some(op @ ('+' | '-')) = self.peek() {
            self.pos += 1;
            let rhs = self.term()?;
            value = if op == '+' { value + rhs } else { value - rhs };
        }
        Some(value)
    }

    fn term(&mut self) -> Option<f64> {
        let mut value = self.unary()?;
        while let Some(op @ ('*' | '/' | '%')) = self.peek() {
            self.pos += 1;
            let rhs = self.unary()?;
            value = match op {
                '*' => value * rhs,
                _ if rhs == 0.0 => return None,
                '/' => value / rhs,
                _ => value % rhs,
            };
        }
        Some(value)
    }

    fn power(&mut self) -> Option<f64> {
        let base = self.atom()?;
        if self.peek() == Some('^') {
            self.pos += 1;
            // The exponent is a unary expression: right associative and `2^-1` still parses.
            return Some(base.powf(self.unary()?));
        }
        Some(base)
    }

    fn unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some('-') => {
                self.pos += 1;
                Some(-self.unary()?)
            }
            Some('+') => {
                self.pos += 1;
                self.unary()
            }
            // `-2^2` is `-(2^2)`: the sign binds looser than the power.
            _ => self.power(),
        }
    }

    fn atom(&mut self) -> Option<f64> {
        if self.peek() == Some('(') {
            self.pos += 1;
            let value = self.expr()?;
            if self.peek() != Some(')') {
                return None;
            }
            self.pos += 1;
            return Some(value);
        }
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit() || c == '.') {
            self.pos += 1;
        }
        if start == self.pos {
            return None;
        }
        self.chars[start..self.pos]
            .iter()
            .collect::<String>()
            .parse()
            .ok()
    }
}

/// Integers print without a fraction; other values keep up to eight decimals, trailing zeros cut.
fn format_number(value: f64) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    if value == 0.0 {
        return Some("0".to_owned());
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return Some(format!("{value:.0}"));
    }
    let text = format!("{value:.8}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    // A tiny negative keeps its sign through `{:.8}` and rounds to "-0"; print it as plain zero.
    let shown = if trimmed == "-0" { "0" } else { trimmed };
    Some(shown.to_owned())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Length,
    Mass,
    Volume,
    Time,
    Data,
    Temperature,
}

struct Unit {
    label: &'static str,
    aliases: &'static [&'static str],
    kind: Kind,
    /// Multiplier to the kind's base unit (metre, gram, millilitre, second, byte).
    scale: f64,
}

const UNITS: &[Unit] = &[
    Unit {
        label: "mm",
        aliases: &["millimeter", "millimeters", "millimetre", "millimetres"],
        kind: Kind::Length,
        scale: 0.001,
    },
    Unit {
        label: "cm",
        aliases: &["centimeter", "centimeters", "centimetre", "centimetres"],
        kind: Kind::Length,
        scale: 0.01,
    },
    Unit {
        label: "m",
        aliases: &["meter", "meters", "metre", "metres"],
        kind: Kind::Length,
        scale: 1.0,
    },
    Unit {
        label: "km",
        aliases: &["kilometer", "kilometers", "kilometre", "kilometres"],
        kind: Kind::Length,
        scale: 1000.0,
    },
    Unit {
        label: "in",
        aliases: &["inch", "inches"],
        kind: Kind::Length,
        scale: 0.0254,
    },
    Unit {
        label: "ft",
        aliases: &["foot", "feet"],
        kind: Kind::Length,
        scale: 0.3048,
    },
    Unit {
        label: "yd",
        aliases: &["yard", "yards"],
        kind: Kind::Length,
        scale: 0.9144,
    },
    Unit {
        label: "mi",
        aliases: &["mile", "miles"],
        kind: Kind::Length,
        scale: 1609.344,
    },
    Unit {
        label: "mg",
        aliases: &["milligram", "milligrams"],
        kind: Kind::Mass,
        scale: 0.001,
    },
    Unit {
        label: "g",
        aliases: &["gram", "grams"],
        kind: Kind::Mass,
        scale: 1.0,
    },
    Unit {
        label: "kg",
        aliases: &["kilogram", "kilograms"],
        kind: Kind::Mass,
        scale: 1000.0,
    },
    Unit {
        label: "oz",
        aliases: &["ounce", "ounces"],
        kind: Kind::Mass,
        scale: 28.349_523_125,
    },
    Unit {
        label: "lb",
        aliases: &["lbs", "pound", "pounds"],
        kind: Kind::Mass,
        scale: 453.592_37,
    },
    Unit {
        label: "ml",
        aliases: &["milliliter", "milliliters", "millilitre"],
        kind: Kind::Volume,
        scale: 1.0,
    },
    Unit {
        label: "l",
        aliases: &["liter", "liters", "litre", "litres"],
        kind: Kind::Volume,
        scale: 1000.0,
    },
    Unit {
        label: "gal",
        aliases: &["gallon", "gallons"],
        kind: Kind::Volume,
        scale: 3_785.411_784,
    },
    Unit {
        label: "s",
        aliases: &["sec", "secs", "second", "seconds"],
        kind: Kind::Time,
        scale: 1.0,
    },
    Unit {
        label: "min",
        aliases: &["minute", "minutes"],
        kind: Kind::Time,
        scale: 60.0,
    },
    Unit {
        label: "h",
        aliases: &["hr", "hrs", "hour", "hours"],
        kind: Kind::Time,
        scale: 3600.0,
    },
    Unit {
        label: "d",
        aliases: &["day", "days"],
        kind: Kind::Time,
        scale: 86_400.0,
    },
    Unit {
        label: "b",
        aliases: &["byte", "bytes"],
        kind: Kind::Data,
        scale: 1.0,
    },
    Unit {
        label: "kb",
        aliases: &[],
        kind: Kind::Data,
        scale: 1e3,
    },
    Unit {
        label: "mb",
        aliases: &[],
        kind: Kind::Data,
        scale: 1e6,
    },
    Unit {
        label: "gb",
        aliases: &[],
        kind: Kind::Data,
        scale: 1e9,
    },
    Unit {
        label: "tb",
        aliases: &[],
        kind: Kind::Data,
        scale: 1e12,
    },
    Unit {
        label: "kib",
        aliases: &[],
        kind: Kind::Data,
        scale: 1024.0,
    },
    Unit {
        label: "mib",
        aliases: &[],
        kind: Kind::Data,
        scale: 1_048_576.0,
    },
    Unit {
        label: "gib",
        aliases: &[],
        kind: Kind::Data,
        scale: 1_073_741_824.0,
    },
    Unit {
        label: "c",
        aliases: &["celsius"],
        kind: Kind::Temperature,
        scale: 0.0,
    },
    Unit {
        label: "f",
        aliases: &["fahrenheit"],
        kind: Kind::Temperature,
        scale: 0.0,
    },
    Unit {
        label: "k",
        aliases: &["kelvin"],
        kind: Kind::Temperature,
        scale: 0.0,
    },
];

fn unit(word: &str) -> Option<&'static Unit> {
    UNITS
        .iter()
        .find(|unit| unit.label == word || unit.aliases.contains(&word))
}

/// `5km in mi`, `5 km to mi`, or `100c in f`: a number, a unit, `in`/`to`, and a unit of one kind.
fn convert(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    let (number, from, separator, to) = match words.as_slice() {
        [glued, separator, to] => {
            let split = glued.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))?;
            (&glued[..split], &glued[split..], *separator, *to)
        }
        [number, from, separator, to] => (*number, *from, *separator, *to),
        _ => return None,
    };
    if separator != "in" && separator != "to" {
        return None;
    }
    let value: f64 = number.parse().ok()?;
    let (from, to) = (unit(from)?, unit(to)?);
    if from.kind != to.kind {
        return None;
    }
    let converted = if from.kind == Kind::Temperature {
        let celsius = match from.label {
            "f" => (value - 32.0) * 5.0 / 9.0,
            "k" => value - 273.15,
            _ => value,
        };
        match to.label {
            "f" => celsius * 9.0 / 5.0 + 32.0,
            "k" => celsius + 273.15,
            _ => celsius,
        }
    } else {
        value * from.scale / to.scale
    };
    Some(format!("{} {}", format_number(converted)?, to.label))
}

/// Buffers reused across the apps of one ranking. Without them a keystroke allocated three times per
/// app: the lowercased name, the query characters and the subsequence positions.
#[derive(Default)]
struct FuzzyScratch {
    name: String,
    wanted: Vec<char>,
    latest: Vec<Option<usize>>,
}

/// Score of `query` (lowercase) against `name`: prefix, then substring, then in-order subsequence.
#[cfg(test)]
fn fuzzy(name: &str, query: &str) -> Option<i64> {
    fuzzy_with(&mut FuzzyScratch::default(), name, query)
}

/// Score of `query` against `name` over caller-owned buffers, so a ranking over the whole catalog
/// reuses them.
fn fuzzy_with(scratch: &mut FuzzyScratch, name: &str, query: &str) -> Option<i64> {
    lowercase_into(&mut scratch.name, name);
    let name = scratch.name.as_str();
    if let Some(score) = substring_score(name, query) {
        return Some(score);
    }
    subsequence_score(&mut scratch.wanted, &mut scratch.latest, name, query)
}

/// Prefix and substring tiers of [`fuzzy_with`] over an already lowercase `name`.
fn substring_score(name: &str, query: &str) -> Option<i64> {
    if name.starts_with(query) {
        return Some(10_000 - len_i64(name.len()));
    }
    name.find(query).map(|position| 5_000 - len_i64(position))
}

/// Score of the lowercase `word` inside one app field. Fields match by substring only, as the
/// start menu's search does, so scattered letters in a long comment do not match.
fn field_score(scratch: &mut FuzzyScratch, field: &str, word: &str) -> Option<i64> {
    lowercase_into(&mut scratch.name, field);
    substring_score(&scratch.name, word)
}

/// Writes `name` lowercased into `buf`, the same text as `str::to_lowercase`. ASCII folds byte by
/// byte with no temporary String. Other text keeps `to_lowercase`, because its word-final sigma rule
/// is not a per-character fold.
fn lowercase_into(buf: &mut String, name: &str) {
    buf.clear();
    if name.is_ascii() {
        buf.extend(
            name.bytes()
                .map(|byte| char::from(byte.to_ascii_lowercase())),
        );
    } else {
        buf.push_str(&name.to_lowercase());
    }
}

/// Best in-order subsequence score: fewest skipped characters inside the match, then the earliest
/// start. Counts characters, not bytes, and tries every start, so a later start can win over the
/// leftmost greedy match.
fn subsequence_score(
    wanted: &mut Vec<char>,
    latest: &mut Vec<Option<usize>>,
    name: &str,
    query: &str,
) -> Option<i64> {
    wanted.clear();
    wanted.extend(query.chars());
    // `latest[j]`: the latest start of a match of `wanted[..=j]` ending at or before the current char.
    latest.clear();
    latest.resize(wanted.len(), None);
    let mut best: Option<i64> = None;
    for (index, ch) in name.chars().enumerate() {
        // Right to left, so one character never completes two positions of the same match.
        for (j, &want) in wanted.iter().enumerate().rev() {
            if want != ch {
                continue;
            }
            if j == 0 {
                latest[0] = Some(index);
            } else if let Some(start) = latest[j - 1] {
                latest[j] = Some(start);
            }
        }
        if let Some(Some(first)) = latest.last() {
            let gaps = len_i64(index - first + 1).saturating_sub(len_i64(wanted.len()));
            let score = 1_000 - 10 * gaps - len_i64(*first);
            best = Some(best.map_or(score, |b| b.max(score)));
        }
    }
    best
}

fn len_i64(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Use counts and last-use times per desktop ID, persisted as TSV beside the file index.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Frecency {
    uses: HashMap<String, (u32, i64)>,
}

impl Frecency {
    /// Reads `id<TAB>count<TAB>last` rows; malformed rows are skipped and a missing file is empty.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        use std::io::Read;
        // An oversized table is treated like a missing one. The read is bounded itself rather than
        // by a size check first, so a file that grows after the check cannot exhaust memory either.
        let Ok(file) = fs::File::open(path) else {
            return Self::default();
        };
        let mut text = String::new();
        let read = file.take(MAX_FRECENCY_BYTES + 1).read_to_string(&mut text);
        if read.is_err() || text.len() as u64 > MAX_FRECENCY_BYTES {
            return Self::default();
        }
        let uses = text
            .lines()
            .filter_map(|line| {
                let mut parts = line.split('\t');
                let id = parts.next().filter(|id| !id.is_empty())?;
                let count = parts.next()?.parse().ok()?;
                let last = parts.next()?.parse().ok()?;
                Some((id.to_owned(), (count, last)))
            })
            .take(FRECENCY_LIMIT)
            .collect();
        Self { uses }
    }

    /// Starts `load` on its own thread and returns at once; the receiver yields the table when the
    /// file has been read. Precedent: `recent_docs::load_later` (3f754bda) does the same for documents.
    #[must_use]
    pub fn load_later(path: PathBuf) -> Receiver<Self> {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let _ = sender.send(Self::load(&path));
        });
        receiver
    }

    /// Writes the most recently used rows through a temporary file, so a crash keeps the old file.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut rows: Vec<(&String, &(u32, i64))> = self.uses.iter().collect();
        rows.sort_by(|a, b| b.1.1.cmp(&a.1.1).then(a.0.cmp(b.0)));
        let mut text = String::new();
        for (id, (count, last)) in rows.into_iter().take(FRECENCY_LIMIT) {
            let _ = writeln!(text, "{id}\t{count}\t{last}");
        }
        // An unreadable or non-UTF-8 file was loaded as empty; keep its bytes before replacing it.
        flamewm_api::safe_config::quarantine_before_save(path, |_| true)?;
        flamewm_api::safe_config::atomic_write_text(path, &text)
    }

    pub fn record(&mut self, id: &str, now: i64) {
        // 512 rows of at most this id length plus counters stay under the 256 KiB read bound of
        // `quarantine_before_save`; an id with a tab or newline could not round-trip a row anyway.
        if id.len() > MAX_FRECENCY_ID_BYTES || id.contains(['\t', '\n']) {
            return;
        }
        let entry = self.uses.entry(id.to_owned()).or_insert((0, now));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = now;
        if self.uses.len() > FRECENCY_LIMIT
            && let Some(oldest) = self
                .uses
                .iter()
                .min_by(|(left_id, left), (right_id, right)| {
                    left.1.cmp(&right.1).then_with(|| left_id.cmp(right_id))
                })
                .map(|(id, _)| id.clone())
        {
            self.uses.remove(&oldest);
        }
    }

    /// Ranking boost: frequent use adds a little, and use within the last day or week adds more.
    #[must_use]
    pub fn bonus(&self, id: &str, now: i64) -> i64 {
        let Some(&(uses, last)) = self.uses.get(id) else {
            return 0;
        };
        let age = now.saturating_sub(last);
        let recent = if age < DAY {
            300
        } else if age < WEEK {
            150
        } else {
            0
        };
        i64::from(uses.min(20)) * 40 + recent
    }
}

/// Writes frecency tables on a short-lived thread, so a launch never waits on the disk. Each save
/// takes a sequence number; a write that finds a newer one already on disk is skipped, so a slow
/// older thread cannot overwrite a newer table. The lock also keeps two writes from interleaving.
#[derive(Debug, Default)]
pub struct FrecencyWriter {
    next: u64,
    written: Arc<Mutex<u64>>,
}

impl FrecencyWriter {
    /// Saves `frecency` to `path` on a new thread. A failed spawn is reported and the save is dropped.
    pub fn save_later(&mut self, frecency: Frecency, path: PathBuf) {
        self.next += 1;
        let seq = self.next;
        let written = Arc::clone(&self.written);
        let spawned = thread::Builder::new()
            .name("flamewm-finder-frecency".to_owned())
            .spawn(move || {
                if let Err(error) = write_if_newer(&written, seq, &frecency, &path) {
                    eprintln!("flamewm-finder: frecency save failed: {error}");
                }
            });
        if let Err(error) = spawned {
            eprintln!("flamewm-finder: frecency save thread failed: {error}");
        }
    }
}

/// Saves `frecency` unless a save with a higher `seq` has already landed. Returns whether it wrote.
fn write_if_newer(
    written: &Mutex<u64>,
    seq: u64,
    frecency: &Frecency,
    path: &Path,
) -> io::Result<bool> {
    // A poisoned lock only means an earlier writer panicked; the sequence is still valid.
    let mut last = written.lock().unwrap_or_else(PoisonError::into_inner);
    if seq <= *last {
        return Ok(false);
    }
    frecency.save(path)?;
    *last = seq;
    Ok(true)
}

/// Subtracted from a match outside the name, so every name match ranks above it.
const FIELD_PENALTY: i64 = 20_000;

/// Score of one app for `needle` (lowercase, trimmed) split into `words`. The whole needle on the name
/// keeps the name ranking. Otherwise every word must match the name (fuzzy) or another field (substring,
/// as the start menu's search matches fields), and the weakest word sets the score.
fn app_score(
    scratch: &mut FuzzyScratch,
    app: &DesktopApplication,
    needle: &str,
    words: &[&str],
) -> Option<i64> {
    if let Some(score) = fuzzy_with(scratch, &app.name, needle) {
        return Some(score);
    }
    let mut weakest = i64::MAX;
    for &word in words {
        // A lone word is the whole needle, which already failed on the name, so skip the repeat.
        let mut best = if words.len() > 1 {
            fuzzy_with(scratch, &app.name, word)
        } else {
            None
        };
        let fields = std::iter::once(&app.generic_name)
            .chain(std::iter::once(&app.comment))
            .chain(&app.keywords)
            .chain(&app.categories);
        for field in fields {
            if let Some(score) = field_score(scratch, field, word) {
                best = best.max(Some(score - FIELD_PENALTY));
            }
        }
        weakest = weakest.min(best?);
    }
    Some(weakest)
}

/// Indices into `apps` of the best matches for `query`, best first, at most `APP_SLOTS`.
#[must_use]
pub fn rank_apps(
    apps: &[DesktopApplication],
    query: &str,
    frecency: &Frecency,
    now: i64,
) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let words: Vec<&str> = needle.split_whitespace().collect();
    let mut scratch = FuzzyScratch::default();
    let mut scored: Vec<(i64, usize)> = apps
        .iter()
        .enumerate()
        .filter_map(|(index, app)| {
            let base = app_score(&mut scratch, app, &needle, &words)?;
            Some((base + frecency.bonus(app.id.as_str(), now), index))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.truncate(APP_SLOTS);
    scored.into_iter().map(|(_, index)| index).collect()
}

/// How a system action runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Run {
    /// Program and arguments, run as the signed-in user.
    Argv(&'static [&'static str]),
    /// Ends the session through the control bus; shown only when the session allows it.
    Logout,
}

/// A system action the user reaches by typing its name and pressing Enter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemAction {
    pub label: &'static str,
    /// Space-separated words that the query may start with.
    pub words: &'static str,
    pub run: Run,
    /// Ends or suspends the session: Enter opens a Cancel-first sheet, and only its Confirm row runs
    /// the action, so a typed query plus Enter never does it alone.
    pub confirm: bool,
}

pub const ACTIONS: [SystemAction; 3] = [
    SystemAction {
        label: "Lock screen",
        words: "lock screen",
        run: Run::Argv(&["loginctl", "lock-session"]),
        confirm: false,
    },
    SystemAction {
        label: "Suspend",
        words: "suspend sleep",
        run: Run::Argv(&["systemctl", "suspend"]),
        confirm: true,
    },
    SystemAction {
        label: "Log out",
        words: "log logout sign",
        run: Run::Logout,
        confirm: true,
    },
];

/// Actions whose label contains `query` or whose word starts with it; needs two characters.
/// Log out is listed only when `logout_allowed` is set.
#[must_use]
pub fn actions_matching(query: &str, logout_allowed: bool) -> Vec<&'static SystemAction> {
    let needle = query.trim().to_lowercase();
    if needle.chars().count() < 2 {
        return Vec::new();
    }
    ACTIONS
        .iter()
        .filter(|action| logout_allowed || action.run != Run::Logout)
        .filter(|action| {
            action.label.to_lowercase().contains(&needle)
                || action
                    .words
                    .split(' ')
                    .any(|word| word.starts_with(&needle))
        })
        .collect()
}

/// Whether the session allows logout. A missing or silent control bus answers no (fail closed).
#[must_use]
pub fn logout_allowed() -> bool {
    ControlClient::connect(BusKind::Session)
        .ok()
        .and_then(|client| {
            match client
                .call_with_timeout(&ControlRequest::GetSessionCapabilities, CAPABILITY_TIMEOUT)
                .ok()?
            {
                ControlResponse::SessionCapabilities(SessionCapabilities { logout, .. }) => {
                    Some(logout)
                }
                _ => None,
            }
        })
        .unwrap_or(false)
}

/// Starts the action without waiting for it, as the finder does for file openers. Logout runs on
/// its own thread, so a slow control bus never blocks the window.
pub fn run_action(action: &SystemAction) -> io::Result<()> {
    match action.run {
        Run::Argv(argv) => {
            let (program, args) = argv
                .split_first()
                .ok_or_else(|| io::Error::other("system action has no program"))?;
            // Reaped by a waiter thread: a dropped `Child` would stay a zombie until the finder exits.
            let mut command = std::process::Command::new(program);
            command.args(args);
            flamewm_applications::spawn_reaped(&mut command)
                .map(drop)
                .map_err(io::Error::other)
        }
        Run::Logout => thread::Builder::new()
            .name("flamewm-finder-logout".to_owned())
            .spawn(|| {
                let client = ControlClient::connect(BusKind::Session);
                let outcome = client
                    .map_err(|_| "control bus unavailable".to_owned())
                    .and_then(|client| {
                        client
                            .call_with_timeout(
                                &ControlRequest::SessionAction(SessionAction::Logout),
                                ACTION_TIMEOUT,
                            )
                            .map(drop)
                            .map_err(|_| "control call failed".to_owned())
                    });
                if let Err(error) = outcome {
                    eprintln!("flamewm-finder: log out failed: {error}");
                }
            })
            .map(drop),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str) -> DesktopApplication {
        DesktopApplication {
            id: flamewm_api::DesktopAppId::new(id),
            name: name.to_owned(),
            generic_name: String::new(),
            comment: String::new(),
            startup_wm_class: String::new(),
            argv: vec![id.to_owned()],
            keywords: Vec::new(),
            categories: Vec::new(),
            icon_name: String::new(),
        }
    }

    fn calc(input: &str) -> Option<String> {
        calculate(input).map(|answer| answer.result)
    }

    #[test]
    fn arithmetic_follows_precedence_and_associativity() {
        assert_eq!(calc("2+2*3").as_deref(), Some("8"));
        assert_eq!(calc("(1+2)^3").as_deref(), Some("27"));
        assert_eq!(calc("2^3^2").as_deref(), Some("512"));
        assert_eq!(calc("10/4").as_deref(), Some("2.5"));
        assert_eq!(calc("-3 + 5").as_deref(), Some("2"));
        assert_eq!(calc("2^-1").as_deref(), Some("0.5"));
        assert_eq!(calc("7 % 4").as_deref(), Some("3"));
    }

    #[test]
    fn arithmetic_rejects_plain_numbers_words_and_bad_syntax() {
        assert_eq!(calc("42"), None);
        assert_eq!(calc("-5"), None);
        assert_eq!(calc("1/0"), None);
        assert_eq!(calc("2+"), None);
        assert_eq!(calc("(2+3"), None);
        assert_eq!(calc("2+3)"), None);
        assert_eq!(calc("report-2024 draft"), None);
        assert_eq!(calc(""), None);
        assert_eq!(calc(&"(".repeat(MAX_CALC_CHARS + 1)), None);
    }

    #[test]
    fn unit_conversion_handles_each_kind_and_temperature() {
        assert_eq!(calc("5km in mi").as_deref(), Some("3.10685596 mi"));
        assert_eq!(calc("2 h to min").as_deref(), Some("120 min"));
        assert_eq!(calc("1 gib in mib").as_deref(), Some("1024 mib"));
        assert_eq!(calc("100c in f").as_deref(), Some("212 f"));
        assert_eq!(calc("32 f in c").as_deref(), Some("0 c"));
        assert_eq!(calc("0 k in c").as_deref(), Some("-273.15 c"));
        assert_eq!(calc("5 kg in km"), None, "different kinds never convert");
        assert_eq!(calc("5 zz in mi"), None, "unknown units are not answers");
        assert_eq!(calc("5 km of mi"), None, "only in/to connect units");
        assert_eq!(
            calc("-0.000000001 m in km").as_deref(),
            Some("0 km"),
            "a tiny negative rounds to zero without a sign"
        );
    }

    #[test]
    fn fuzzy_prefers_prefix_then_substring_then_subsequence() {
        assert!(fuzzy("Firefox", "fire").unwrap() > fuzzy("Mozilla Firefox", "fire").unwrap());
        assert!(
            fuzzy("Mozilla Firefox", "fire").unwrap() > fuzzy("Fine Reader Xtra", "fire").unwrap()
        );
        assert!(fuzzy("Firefox", "frfx").is_some());
        assert_eq!(fuzzy("Firefox", "xyz"), None);
    }

    #[test]
    fn fuzzy_counts_characters_and_picks_the_tightest_window() {
        // `é` is two bytes: the gap is one skipped character, the same as `axb`.
        assert_eq!(fuzzy("aéb", "ab"), fuzzy("axb", "ab"));
        assert_eq!(fuzzy("axb", "ab"), Some(990));
        // The leftmost `a` gives a gap of 5; the match at `a3 b4 c7` skips only 2.
        assert_eq!(fuzzy("a_xab_bc", "abc"), Some(977));
    }

    #[test]
    fn ranking_uses_frecency_only_to_break_fuzzy_ties() {
        let apps = vec![
            app("alpha.desktop", "Text Editor"),
            app("beta.desktop", "Terminal"),
            app("gamma.desktop", "Tertiary"),
        ];
        let mut frecency = Frecency::default();
        // Two prefix matches tie on score and break by list order; the subsequence match ranks last.
        assert_eq!(rank_apps(&apps, "ter", &frecency, 0), vec![1, 2, 0]);
        frecency.record("gamma.desktop", 1_000);
        frecency.record("gamma.desktop", 1_001);
        let ranked = rank_apps(&apps, "ter", &frecency, 1_002);
        assert_eq!(
            ranked[0], 2,
            "recently used app moves up among equal matches"
        );
        assert_eq!(rank_apps(&apps, "", &frecency, 0).len(), 0);
    }

    #[test]
    fn app_query_words_match_in_any_order_and_other_fields_rank_below_names() {
        let mut browser = app("web.desktop", "Firefox");
        browser.generic_name = "Web Browser".into();
        let apps = vec![
            app("edit.desktop", "Text Editor"),
            browser,
            app("tools.desktop", "Browser Tools"),
        ];
        let frecency = Frecency::default();
        assert_eq!(rank_apps(&apps, "editor text", &frecency, 0), vec![0]);
        assert_eq!(rank_apps(&apps, "text editor", &frecency, 0), vec![0]);
        assert_eq!(rank_apps(&apps, "browser", &frecency, 0), vec![2, 1]);
        assert_eq!(rank_apps(&apps, "editor browser", &frecency, 0).len(), 0);
        // Field matches are substrings only: "xq" is spread over the comment, not contiguous in it.
        let mut noisy = app("noise.desktop", "Notes");
        noisy.comment = "xylophone quartz".into();
        assert_eq!(rank_apps(&[noisy], "xq", &frecency, 0).len(), 0);
    }

    #[test]
    fn reused_buffers_score_like_fresh_ones_and_fold_like_to_lowercase() {
        // Final sigma and dotted capital I are the cases a per-character fold would get wrong.
        let names = [
            "Text Editor",
            "Émile Éditeur",
            "ΟΔΥΣΣΕΥΣ",
            "Straße Tool",
            "Firefox",
            "a_xab_bc",
            "",
            "Terminal",
            "İstanbul",
        ];
        let queries = ["ter", "fire", "abc", "éd", "σ", "ss", "frfx", "xyz", "t"];
        let mut scratch = FuzzyScratch::default();
        for name in names {
            let mut lower = String::from("stale");
            lowercase_into(&mut lower, name);
            assert_eq!(lower, name.to_lowercase());
        }
        for query in queries {
            for name in names {
                assert_eq!(
                    fuzzy_with(&mut scratch, name, query),
                    fuzzy(name, query),
                    "{name:?} against {query:?}"
                );
            }
        }
    }

    #[test]
    fn frecency_round_trips_and_skips_malformed_rows() {
        let dir = std::env::temp_dir().join(format!("finder-frecency-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("frecency.tsv");
        fs::write(&path, "good.desktop\t3\t100\nbroken\nbad\tx\t1\n").unwrap();
        let mut loaded = Frecency::load(&path);
        assert_eq!(loaded.bonus("good.desktop", 100), 3 * 40 + 300);
        assert_eq!(loaded.bonus("broken", 100), 0);
        loaded.record("other.desktop", 50);
        loaded.save(&path).unwrap();
        assert_eq!(Frecency::load(&path), loaded);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stale_frecency_save_never_overwrites_a_newer_one() {
        let dir = std::env::temp_dir().join(format!("finder-frecency-seq-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("frecency.tsv");
        let written = Mutex::new(0);
        let mut newer = Frecency::default();
        newer.record("new.desktop", 10);
        let mut older = Frecency::default();
        older.record("old.desktop", 5);
        assert!(write_if_newer(&written, 2, &newer, &path).unwrap());
        assert!(!write_if_newer(&written, 1, &older, &path).unwrap());
        assert_eq!(Frecency::load(&path), newer);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn frecency_load_later_returns_before_the_file_is_read() {
        // A FIFO with no writer blocks any reader, so a read on the caller's thread would hang here.
        let dir =
            std::env::temp_dir().join(format!("finder-frecency-later-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("frecency.tsv");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let started = std::time::Instant::now();
        let receiver = Frecency::load_later(fifo.clone());
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(
            receiver.recv_timeout(Duration::from_millis(100)).is_err(),
            "the read must wait for the FIFO writer, not finish on the caller"
        );
        let mut writer = fs::OpenOptions::new().write(true).open(&fifo).unwrap();
        std::io::Write::write_all(&mut writer, b"good.desktop\t3\t100\n").unwrap();
        drop(writer);
        let loaded = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(loaded.bonus("good.desktop", 100), 3 * 40 + 300);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn actions_need_two_characters_and_match_words() {
        assert_eq!(actions_matching("s", true).len(), 0);
        assert_eq!(actions_matching("lo", false)[0].label, "Lock screen");
        assert_eq!(actions_matching("sleep", false)[0].label, "Suspend");
        assert_eq!(actions_matching("sus", false)[0].label, "Suspend");
    }

    #[test]
    fn log_out_appears_only_when_the_session_allows_it() {
        assert!(
            actions_matching("log", false)
                .iter()
                .all(|action| action.label != "Log out")
        );
        assert_eq!(actions_matching("log", true)[0].label, "Log out");
        assert_eq!(actions_matching("logout", true)[0].label, "Log out");
        assert_eq!(actions_matching("sign", true)[0].label, "Log out");
        assert_eq!(actions_matching("out", false).len(), 0);
    }

    #[test]
    fn session_ending_actions_need_confirmation_and_lock_does_not() {
        let by_label = |label: &str| ACTIONS.iter().find(|action| action.label == label).unwrap();
        assert!(by_label("Log out").confirm);
        assert!(by_label("Suspend").confirm);
        assert!(!by_label("Lock screen").confirm);
    }

    #[test]
    fn log_out_is_a_control_bus_action_not_a_program() {
        let logout = ACTIONS
            .iter()
            .find(|action| action.label == "Log out")
            .unwrap();
        assert_eq!(logout.run, Run::Logout);
    }
}
