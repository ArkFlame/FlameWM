//! Prefix modes of the search box. `>` or `/` lists commands, `@` lists folder scopes, and any
//! other text searches files. A `/` starts a command only when nothing follows it or the word after
//! it matches a command, so an absolute path such as `/usr/bin` still searches files.

use std::path::Path;
use std::sync::OnceLock;

/// One entry of the command list. `id` is what the window matches on to run the command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
}

pub const COMMANDS: [CommandSpec; 6] = [
    CommandSpec {
        id: "help",
        label: "Show shortcuts",
        hint: "F1",
    },
    CommandSpec {
        id: "duplicates",
        label: "Find duplicate files",
        hint: "",
    },
    CommandSpec {
        id: "setup",
        label: "Index setup",
        hint: "",
    },
    CommandSpec {
        id: "grid",
        label: "Toggle grid view",
        hint: "Ctrl G",
    },
    CommandSpec {
        id: "home",
        label: "Open home folder",
        hint: "",
    },
    CommandSpec {
        id: "clear",
        label: "Clear search",
        hint: "",
    },
];

/// Folders offered by the `@` menu, when they exist under the home folder.
const SCOPE_FOLDERS: [&str; 7] = [
    "Desktop",
    "Documents",
    "Downloads",
    "Music",
    "Pictures",
    "Videos",
    "Projects",
];

/// One `@` scope choice: its label and the query text it writes into the search box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Files,
    Commands(String),
    Scopes(String),
}

/// Mode for the raw search text, with the filter the prefix leaves after it (lowercase, trimmed).
#[must_use]
pub fn mode(query: &str) -> Mode {
    if let Some(rest) = query.strip_prefix('>') {
        return Mode::Commands(filter_text(rest));
    }
    if let Some(rest) = query.strip_prefix('/')
        && (rest.is_empty() || !command_matches(&filter_text(rest)).is_empty())
    {
        return Mode::Commands(filter_text(rest));
    }
    if let Some(rest) = query.strip_prefix('@') {
        return Mode::Scopes(filter_text(rest));
    }
    Mode::Files
}

fn filter_text(rest: &str) -> String {
    rest.trim().to_lowercase()
}

/// Lowercase labels, index-aligned with `COMMANDS`, built once instead of per paint row.
fn lower_labels() -> &'static [String] {
    static LABELS: OnceLock<Vec<String>> = OnceLock::new();
    LABELS.get_or_init(|| {
        COMMANDS
            .iter()
            .map(|command| command.label.to_lowercase())
            .collect()
    })
}

/// `label` must already be lowercase.
fn matches_all(label: &str, filter: &str) -> bool {
    filter.split_whitespace().all(|term| label.contains(term))
}

/// Commands whose label contains every word of `filter`, in list order.
#[must_use]
pub fn command_matches(filter: &str) -> Vec<&'static CommandSpec> {
    COMMANDS
        .iter()
        .zip(lower_labels())
        .filter(|(_, label)| matches_all(label, filter))
        .map(|(command, _)| command)
        .collect()
}

/// The `position`-th command matching `filter`, without collecting every match. The command
/// palette asks for one row at a time while painting, so building the whole list per row was
/// repeat work and an allocation per row.
#[must_use]
pub fn command_at(filter: &str, position: usize) -> Option<&'static CommandSpec> {
    COMMANDS
        .iter()
        .zip(lower_labels())
        .filter(|(_, label)| matches_all(label, filter))
        .nth(position)
        .map(|(command, _)| command)
}

/// How long a folder-existence answer is reused. `@` mode asks on every paint and key; a stat per
/// folder each time can block on a stalled mount, and a folder created while the box is open
/// still shows up within this window.
const SCOPE_FOLDER_TTL: std::time::Duration = std::time::Duration::from_secs(2);

/// The entries of [`SCOPE_FOLDERS`] that are directories under `home`, checked at most once per
/// [`SCOPE_FOLDER_TTL`] for the same `home`.
fn existing_scope_folders(home: &str) -> Vec<&'static str> {
    thread_local! {
        static CACHE: std::cell::RefCell<Option<(String, std::time::Instant, Vec<&'static str>)>> =
            const { std::cell::RefCell::new(None) };
    }
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((cached_home, at, folders)) = cache.as_ref()
            && cached_home == home
            && at.elapsed() < SCOPE_FOLDER_TTL
        {
            return folders.clone();
        }
        let folders: Vec<&'static str> = SCOPE_FOLDERS
            .into_iter()
            .filter(|folder| Path::new(home).join(folder).is_dir())
            .collect();
        *cache = Some((home.to_owned(), std::time::Instant::now(), folders.clone()));
        folders
    })
}

/// Scope choices for `home` whose label contains every word of `filter`.
#[must_use]
pub fn scope_choices(home: &str, filter: &str) -> Vec<Choice> {
    let mut all = vec![
        Choice {
            label: "Everything".to_owned(),
            query: String::new(),
        },
        Choice {
            label: "Home".to_owned(),
            query: "in:~ ".to_owned(),
        },
    ];
    for folder in existing_scope_folders(home) {
        all.push(Choice {
            label: folder.to_owned(),
            query: format!("in:~/{folder} "),
        });
    }
    all.into_iter()
        // `matches_all` takes a lowercase label (ce650c196); folder names keep their case.
        .filter(|choice| matches_all(&choice.label.to_lowercase(), filter))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_pick_the_mode_and_leave_the_filter() {
        assert_eq!(mode("> Show"), Mode::Commands("show".to_owned()));
        assert_eq!(mode("/dup"), Mode::Commands("dup".to_owned()));
        assert_eq!(mode("/"), Mode::Commands(String::new()));
        assert_eq!(mode("@ doc"), Mode::Scopes("doc".to_owned()));
        assert_eq!(mode("report"), Mode::Files);
        assert_eq!(mode("/usr/bin"), Mode::Files);
        assert_eq!(mode("/usr"), Mode::Files);
    }

    #[test]
    fn command_filter_needs_every_word() {
        let all = command_matches("");
        assert_eq!(all.len(), COMMANDS.len());
        let grid: Vec<&str> = command_matches("grid view").iter().map(|c| c.id).collect();
        assert_eq!(grid, ["grid"]);
        assert_eq!(command_matches("grid nonsense").len(), 0);
    }

    #[test]
    fn scope_choices_write_home_relative_query_text() {
        let home = std::env::temp_dir().join(format!("flamewm-palette-{}", std::process::id()));
        std::fs::create_dir_all(home.join("Documents")).expect("temp home");
        let home_text = home.to_string_lossy().into_owned();
        let all = scope_choices(&home_text, "");
        assert_eq!(all[0].query, "");
        assert_eq!(all[1].query, "in:~ ");
        let docs = scope_choices(&home_text, "docu");
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].query, "in:~/Documents ");
        // Folders that do not exist are not offered.
        assert_eq!(scope_choices(&home_text, "music").len(), 0);
        let _ = std::fs::remove_dir_all(&home);
    }
}
