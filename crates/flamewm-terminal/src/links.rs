//! URL detection on one screen row and opening a URL with `xdg-open`.
//!
//! Only `http`, `https` and `file` links are recognised or opened. A link is a run of non-space cells
//! that starts at a scheme boundary. Trailing sentence punctuation is not part of the link, and a closing
//! bracket is kept only when the link has its matching opener.

use std::io;
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};

const SCHEMES: [&str; 3] = ["https://", "http://", "file://"];

/// Half-open char range `start..end` of one link within a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub start: usize,
    pub end: usize,
}

fn is_link_char(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '\0' | '<' | '>' | '"' | '`')
}

/// Trims sentence punctuation from the end, and any closing bracket that has no opener in the link.
fn trim_end(chars: &[char], start: usize, mut end: usize) -> usize {
    // Per kind (`)`, `]`, `}`): closers minus openers in chars[start..end], kept as a running tally
    // and decremented as each closer is trimmed. Rescanning the body per closer was quadratic on a
    // long run of `)` (every mouse move over the row calls this).
    let mut surplus = [0_isize; 3];
    for &c in &chars[start..end] {
        match c {
            ')' => surplus[0] += 1,
            '(' => surplus[0] -= 1,
            ']' => surplus[1] += 1,
            '[' => surplus[1] -= 1,
            '}' => surplus[2] += 1,
            '{' => surplus[2] -= 1,
            _ => {}
        }
    }
    while end > start {
        let last = chars[end - 1];
        let kind = match last {
            ')' => Some(0),
            ']' => Some(1),
            '}' => Some(2),
            _ => None,
        };
        let unbalanced = match kind {
            Some(kind) => surplus[kind] > 0,
            None => matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '\''),
        };
        if !unbalanced {
            break;
        }
        if let Some(kind) = kind {
            surplus[kind] -= 1;
        }
        end -= 1;
    }
    end
}

/// Every link on one row, in order. A scheme must not follow a letter, digit or `_`.
#[must_use]
pub fn links_in(row: &[char]) -> Vec<Link> {
    let lower: Vec<char> = row.iter().map(char::to_ascii_lowercase).collect();
    let mut links = Vec::new();
    let mut col = 0;
    while col < row.len() {
        let boundary = col == 0 || !(row[col - 1].is_alphanumeric() || row[col - 1] == '_');
        let scheme = boundary
            .then(|| SCHEMES.iter().find(|s| starts_with(&lower, col, s)))
            .flatten();
        let Some(scheme) = scheme else {
            col += 1;
            continue;
        };
        let mut end = col + scheme.len();
        while end < row.len() && is_link_char(row[end]) {
            end += 1;
        }
        let end = trim_end(row, col, end);
        if end > col + scheme.len() {
            links.push(Link { start: col, end });
            col = end;
        } else {
            col += scheme.len();
        }
    }
    links
}

fn starts_with(haystack: &[char], at: usize, needle: &str) -> bool {
    let mut chars = needle.chars();
    haystack[at..]
        .iter()
        .take(needle.len())
        .zip(chars.by_ref())
        .all(|(&h, n)| h == n)
        && haystack.len() - at >= needle.len()
}

/// The link covering `col`, as text.
#[must_use]
pub fn link_at(row: &[char], col: usize) -> Option<String> {
    links_in(row)
        .into_iter()
        .find(|link| (link.start..link.end).contains(&col))
        .map(|link| row[link.start..link.end].iter().collect())
}

/// Only these schemes are opened. The check runs before any process is started.
#[must_use]
pub fn is_openable(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    SCHEMES
        .iter()
        .any(|s| lower.starts_with(s) && lower.len() > s.len())
        && !url.chars().any(char::is_whitespace)
}

/// Opens `url` with `xdg-open`, detached. The URL is one argument, never passed through a shell, and the
/// child is reaped on the shared reaper instead of a thread per click.
pub fn open(url: &str) -> io::Result<()> {
    if !is_openable(url) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not an openable link",
        ));
    }
    let child = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    reap(child);
    Ok(())
}

/// Hands a detached child to the one reaper thread, so launching a link costs a channel send instead of
/// a thread spawn. Without a reaper (thread creation failed) the child still gets its own waiter.
fn reap(child: Child) {
    match reaper() {
        Some(children) => {
            if let Err(mpsc::SendError(child)) = children.send(child) {
                wait_on_own_thread(child);
            }
        }
        None => wait_on_own_thread(child),
    }
}

fn wait_on_own_thread(mut child: Child) {
    // A refused waiter thread must not panic the window that opened the link. The child is left
    // to init, which reaps it when this process exits.
    let _ = std::thread::Builder::new()
        .name("flamewm-terminal-wait".into())
        .spawn(move || {
            let _ = child.wait();
        });
}

/// The shared reaper, created on the first opened link; `None` when its thread cannot start.
fn reaper() -> Option<&'static Sender<Child>> {
    static REAPER: OnceLock<Option<Sender<Child>>> = OnceLock::new();
    REAPER
        .get_or_init(|| {
            let (children, queue) = mpsc::channel::<Child>();
            std::thread::Builder::new()
                .name("flamewm-terminal-reap".into())
                .spawn(move || {
                    for mut child in queue {
                        let _ = child.wait();
                    }
                })
                .ok()
                .map(|_| children)
        })
        .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str) -> Vec<char> {
        text.chars().collect()
    }

    fn found(text: &str) -> Vec<String> {
        let chars = row(text);
        links_in(&chars)
            .into_iter()
            .map(|l| chars[l.start..l.end].iter().collect())
            .collect()
    }

    #[test]
    fn detects_http_https_and_file_links() {
        assert_eq!(
            found("see https://example.com/a?b=1 now"),
            vec!["https://example.com/a?b=1"]
        );
        assert_eq!(found("http://x.org"), vec!["http://x.org"]);
        assert_eq!(found("open file:///tmp/a.txt"), vec!["file:///tmp/a.txt"]);
    }

    #[test]
    fn trailing_punctuation_is_not_part_of_the_link() {
        assert_eq!(found("Go to https://a.b/c."), vec!["https://a.b/c"]);
        assert_eq!(found("(https://a.b/c), next"), vec!["https://a.b/c"]);
        assert_eq!(found("really https://a.b?"), vec!["https://a.b"]);
    }

    #[test]
    fn balanced_brackets_stay_inside_the_link() {
        assert_eq!(
            found("see https://en.wikipedia.org/wiki/Rust_(programming_language)"),
            vec!["https://en.wikipedia.org/wiki/Rust_(programming_language)"]
        );
        assert_eq!(found("[https://a.b/x]"), vec!["https://a.b/x"]);
    }

    #[test]
    fn schemes_inside_words_and_bare_schemes_are_not_links() {
        assert!(found("xhttps://a.b").is_empty(), "letter before the scheme");
        assert!(found("https://").is_empty(), "scheme with no host");
        assert!(
            found("ftp://a.b mailto:x@y").is_empty(),
            "other schemes are not detected"
        );
    }

    #[test]
    fn several_links_on_one_row() {
        assert_eq!(
            found("a https://one.x b http://two.y"),
            vec!["https://one.x", "http://two.y"]
        );
    }

    #[test]
    fn link_at_maps_a_clicked_column_to_its_link() {
        let chars = row("go https://a.b now");
        assert_eq!(link_at(&chars, 3), Some("https://a.b".to_owned()));
        assert_eq!(link_at(&chars, 10), Some("https://a.b".to_owned()));
        assert_eq!(link_at(&chars, 0), None, "outside the link");
        assert_eq!(link_at(&chars, 14), None, "the space after the link");
        assert_eq!(
            link_at(&chars, 13),
            Some("https://a.b".to_owned()),
            "last link column"
        );
    }

    #[test]
    fn only_web_and_file_links_are_openable() {
        assert!(is_openable("https://a.b"));
        assert!(is_openable("HTTP://a.b"));
        assert!(is_openable("file:///etc/hosts"));
        assert!(!is_openable("javascript:alert(1)"));
        assert!(!is_openable("--help"));
        assert!(!is_openable("https://"));
        assert!(!is_openable("https://a b"));
        assert!(
            open("--option").is_err(),
            "rejected before any process starts"
        );
    }
}
