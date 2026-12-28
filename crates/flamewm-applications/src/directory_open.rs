//! Directory opening is a typed `FlameWM` decision. Folders never reach the KDE/XDG
//! opener: the effective `inode/directory` default (user `mimeapps.list` first, then
//! the XDG config/data search order) selects `FlameWM` Explorer or an installed,
//! non-FlameWM desktop entry; any uncertainty selects `FlameWM` Explorer.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use flamewm_api::applications::ApplicationLaunchOptions;
use flamewm_api::{DesktopAppId, FlameError, FlameResult};

use super::{ApplicationCatalog, spawn_with_startup};

pub const FLAMEWM_EXPLORER_ID: &str = "flamewm-explorer.desktop";
const DIRECTORY_MIME: &str = "inode/directory";
const MIMEAPPS_CACHE_LIMIT: usize = 64;

type FileStamp = (SystemTime, u64);
type MimeappsCache = std::cell::RefCell<Vec<(PathBuf, Option<FileStamp>, Option<String>)>>;

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

thread_local! {
    // Calls on one thread share parsed configuration without synchronization; other threads
    // maintain independent bounded caches and validate filesystem stamps on every call.
    static MIMEAPPS_CACHE: MimeappsCache = const { std::cell::RefCell::new(Vec::new()) };
}

/// Resolved owner for a folder open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectoryHandler {
    FlameExplorer,
    /// An installed desktop entry that the user explicitly chose (not `FlameWM` Explorer).
    Desktop(String),
}

/// Side effects of a folder open, injectable for tests.
pub trait DirectorySpawner {
    fn spawn_explorer(&mut self, binary: &Path, directory: &Path) -> FlameResult<()>;
    fn launch_desktop(&mut self, id: &str, directory: &Path) -> FlameResult<()>;
}

/// `mimeapps.list` files in XDG precedence order: user config, config dirs, then
/// the `applications/` subdirectory of the data home and data dirs.
#[must_use]
pub fn mimeapps_search_paths() -> Vec<PathBuf> {
    mimeapps_search_paths_in(&flamewm_api::paths::XdgDirs::from_env())
}

fn mimeapps_search_paths_in(xdg: &flamewm_api::paths::XdgDirs) -> Vec<PathBuf> {
    xdg.config_dir()
        .into_iter()
        .chain(xdg.config_dirs().iter().map(PathBuf::as_path))
        .map(|dir| dir.join("mimeapps.list"))
        .chain(
            xdg.data_search_dirs()
                .into_iter()
                .map(|dir| dir.join("applications/mimeapps.list")),
        )
        .collect()
}

/// Ordered `[Default Applications]` ids for `mime` in one `mimeapps.list` text. Empty when the
/// key is absent or names no id.
#[must_use]
pub fn default_in_mimeapps(content: &str, mime: &str) -> Vec<String> {
    let mut in_defaults = false;
    for line in content.lines().map(str::trim) {
        if line.starts_with('[') {
            in_defaults = line == "[Default Applications]";
            continue;
        }
        if !in_defaults {
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && key.trim() == mime
        {
            return value
                .split(';')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect();
        }
    }
    Vec::new()
}

/// Pure decision: the first mimeapps file that names a directory default decides, and its ids
/// are tried in order. The first installed id wins; `FlameWM` Explorer listed before any other
/// id wins too. Missing, unknown or uninstalled defaults fall back to `FlameWM` Explorer.
#[must_use]
pub fn decide_directory_handler(
    mimeapps_texts: &[Option<String>],
    installed: impl Fn(&str) -> bool,
) -> DirectoryHandler {
    let ids = mimeapps_texts
        .iter()
        .flatten()
        .map(|text| default_in_mimeapps(text, DIRECTORY_MIME))
        .find(|ids| !ids.is_empty())
        .unwrap_or_default();
    for id in &ids {
        if id.as_str() == FLAMEWM_EXPLORER_ID {
            return DirectoryHandler::FlameExplorer;
        }
        if installed(id) {
            return DirectoryHandler::Desktop(id.clone());
        }
    }
    DirectoryHandler::FlameExplorer
}

fn installed_desktop_entry(id: &str) -> bool {
    // Probe the same file-handler catalog `launch_desktop` launches from, not mere
    // file existence: an installed entry whose `Exec` program is missing or
    // non-executable (or whose `TryExec` fails, already filtered by the catalog)
    // must fall back to `FlameWM` Explorer instead of failing the folder open.
    // The catalog view is cached and stamp-validated, so this stays cheap.
    let Ok(catalog) = ApplicationCatalog::discover_file_handlers() else {
        return false;
    };
    catalog.find(&DesktopAppId::new(id)).is_ok_and(|entry| {
        exec_availability_program(&entry.application.argv)
            .is_some_and(|program| super::desktop_entry::try_exec_is_available(Some(&program)))
    })
}

/// Program whose availability decides an `Exec` probe: the real program behind
/// any leading `env` wrapper (`env VAR=value prog`, `env -i prog`, nested
/// `env`), since probing bare `env` would pass whenever `env` exists even if
/// the wrapped program is missing. `None` when `env` wraps no program.
fn exec_availability_program(argv: &[String]) -> Option<String> {
    let mut index = 0;
    while index < argv.len() {
        let program = argv[index].as_str();
        if program.trim().is_empty() {
            return None;
        }
        if program.rsplit('/').next().unwrap_or(program) != "env" {
            return Some(program.to_owned());
        }
        index += 1;
        while index < argv.len() {
            let token = argv[index].as_str();
            if token == "--" {
                index += 1;
                break;
            }
            if is_env_assignment(token) {
                index += 1;
                continue;
            }
            if let Some(long) = token.strip_prefix("--") {
                let (name, attached) = match long.split_once('=') {
                    Some((name, value)) => (name, Some(value)),
                    None => (long, None),
                };
                if name == "split-string" {
                    // The split string's first token, not the following
                    // argv element, is the program (or a further env wrapper).
                    let string = if let Some(value) = attached {
                        value
                    } else {
                        index += 1;
                        argv.get(index)?.as_str()
                    };
                    return split_string_program(string);
                }
                index += 1;
                if attached.is_none() && matches!(name, "unset" | "chdir") {
                    index += 1;
                }
                continue;
            }
            if token == "-" {
                index += 1;
                continue;
            }
            if token.starts_with('-') && token.len() > 1 {
                // Short cluster: `i`/`0` take no argument; `u`/`C` take the
                // rest of the token or, at the end of the cluster, the next
                // one. `S` likewise, but its argument is a string to split:
                // the program is that string's first token, so `-Sprog` and
                // `-S` `prog` both resolve inside the string rather than
                // probing whatever argv element follows.
                let cluster = &token[1..];
                let mut takes_next = false;
                let mut split_string = false;
                let mut unknown = false;
                for (position, flag) in cluster.char_indices() {
                    match flag {
                        'i' | '0' | '-' => {}
                        'S' => {
                            let rest = &cluster[position + flag.len_utf8()..];
                            if !rest.is_empty() {
                                return split_string_program(rest);
                            }
                            split_string = true;
                            takes_next = true;
                            break;
                        }
                        'u' | 'C' => {
                            takes_next = position + flag.len_utf8() == cluster.len();
                            break;
                        }
                        _ => {
                            unknown = true;
                            break;
                        }
                    }
                }
                if unknown {
                    break;
                }
                index += 1;
                if takes_next {
                    if split_string {
                        return split_string_program(argv.get(index)?.as_str());
                    }
                    index += 1;
                }
                continue;
            }
            break;
        }
    }
    None
}

/// Program behind `env -S`/`--split-string`: tokenize the string the way
/// `env` splits it (whitespace outside quotes, quote removal), then resolve
/// those tokens recursively so nested `env` and assignments inside the
/// string are handled. An unterminated quote yields `None`, keeping the
/// safe fallback to `FlameWM` Explorer instead of probing a wrong program.
fn split_string_program(string: &str) -> Option<String> {
    let tokens = split_env_string(string)?;
    exec_availability_program(&tokens)
}

fn split_env_string(string: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut chars = string.chars();
    while let Some(character) = chars.next() {
        match character {
            '\'' | '"' => {
                has_token = true;
                loop {
                    match chars.next()? {
                        quoted if quoted == character => break,
                        '\\' if character == '"' => current.push(chars.next()?),
                        quoted => current.push(quoted),
                    }
                }
            }
            '\\' => {
                has_token = true;
                current.push(chars.next()?);
            }
            character if character.is_whitespace() => {
                if has_token {
                    tokens.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            character => {
                has_token = true;
                current.push(character);
            }
        }
    }
    if has_token {
        tokens.push(current);
    }
    Some(tokens)
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|rest| rest.is_ascii_alphanumeric() || rest == '_')
}

pub(crate) fn read_mimeapps() -> Vec<Option<String>> {
    mimeapps_search_paths()
        .iter()
        .map(|path| read_mimeapps_file(path))
        .collect()
}

fn read_mimeapps_file(path: &Path) -> Option<String> {
    let stamp = file_stamp(path);
    MIMEAPPS_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(index) = cache.iter().position(|(cached, _, _)| cached == path) {
            if cache[index].1 == stamp {
                let entry = cache.remove(index);
                let value = entry.2.clone();
                cache.push(entry);
                return value;
            }
            cache.remove(index);
        }
        let value = flamewm_api::safe_config::read_text(path).ok();
        cache.push((path.to_path_buf(), stamp, value.clone()));
        if cache.len() > MIMEAPPS_CACHE_LIMIT {
            cache.remove(0);
        }
        value
    })
}

/// Locate the `flamewm-explorer` binary next to the running desktop, then on PATH.
#[must_use]
pub fn explorer_binary() -> PathBuf {
    let sibling = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("flamewm-explorer")));
    if let Some(sibling) = sibling.filter(|candidate| candidate.is_file()) {
        return sibling;
    }
    flamewm_api::paths::find_in_path("flamewm-explorer")
        .unwrap_or_else(|| PathBuf::from("flamewm-explorer"))
}

/// Production spawner: explorer by binary path, other handlers by their desktop entry.
struct SystemSpawner;

impl DirectorySpawner for SystemSpawner {
    fn spawn_explorer(&mut self, binary: &Path, directory: &Path) -> FlameResult<()> {
        let mut command = Command::new(binary);
        // A relative name starting with `-` would be read by the explorer as an option.
        if directory.as_os_str().as_encoded_bytes().first() == Some(&b'-') {
            command.arg(Path::new(".").join(directory));
        } else {
            command.arg(directory);
        }
        spawn_with_startup(
            &mut command,
            "FlameWM Explorer",
            "system-file-manager",
            "flamewm-explorer",
            true,
            false,
        )
    }

    fn launch_desktop(&mut self, id: &str, directory: &Path) -> FlameResult<()> {
        let folder = desktop_folder_arg(directory)?;
        let catalog = ApplicationCatalog::discover_file_handlers()?;
        let app = DesktopAppId::new(id);
        let mut options = ApplicationLaunchOptions::default();
        options.extra_args.push(folder);
        // Same in-flight owner as the other launch paths, keyed by the folder being opened:
        // a repeat open of this folder for an app already launching is coalesced, while a
        // different folder is an independent user action. The key is the resolved canonical id,
        // not the requested one (which may be a pin alias), as in `prepare_application_launch`.
        let canonical = catalog.find(&app)?.application.id.clone();
        super::shared_application_catalog()
            .launch_coalesced_target(&canonical, directory, || catalog.launch(&app, &options))
            .unwrap_or(Ok(()))
    }
}

/// The folder as the desktop launcher's `String` argument. `ApplicationLaunchOptions` carries
/// `String`s, so a name that is not UTF-8 cannot be passed byte-exact; a lossy copy would make the
/// app open a different (non-existent) folder. Such a folder is refused with a clear error instead.
fn desktop_folder_arg(directory: &Path) -> FlameResult<String> {
    directory.to_str().map(str::to_owned).ok_or_else(|| {
        FlameError::invalid(format!(
            "folder name is not UTF-8, so a desktop app cannot open it: {}",
            directory.display()
        ))
    })
}

/// Open a folder through `FlameWM`'s own handler resolution. Never calls kde-open/xdg-open.
pub fn open_directory(directory: &Path) -> FlameResult<()> {
    let handler = decide_directory_handler(&read_mimeapps(), installed_desktop_entry);
    route_directory(&handler, directory, &explorer_binary(), &mut SystemSpawner)
}

/// Opens the Properties dialog for a desktop item in `FlameWM`'s explorer (`--properties PATH`).
/// Reads only; the target is never executed.
pub fn open_properties(path: &Path) -> FlameResult<()> {
    let mut command = Command::new(explorer_binary());
    command.arg("--properties").arg(path);
    spawn_with_startup(
        &mut command,
        "FlameWM Explorer",
        "system-file-manager",
        "flamewm-explorer",
        true,
        false,
    )
}

/// Dispatch a resolved handler through a spawner; the testable core of `open_directory`.
pub fn route_directory(
    handler: &DirectoryHandler,
    directory: &Path,
    explorer: &Path,
    spawner: &mut dyn DirectorySpawner,
) -> FlameResult<()> {
    match handler {
        DirectoryHandler::FlameExplorer => spawner.spawn_explorer(explorer, directory),
        DirectoryHandler::Desktop(id) => spawner.launch_desktop(id, directory),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Recorder {
        calls: Vec<String>,
    }

    impl DirectorySpawner for Recorder {
        fn spawn_explorer(&mut self, binary: &Path, directory: &Path) -> FlameResult<()> {
            self.calls.push(format!(
                "explorer {} {}",
                binary.display(),
                directory.display()
            ));
            Ok(())
        }
        fn launch_desktop(&mut self, id: &str, directory: &Path) -> FlameResult<()> {
            self.calls
                .push(format!("desktop {id} {}", directory.display()));
            Ok(())
        }
    }

    const DOLPHIN_DEFAULT: &str =
        "[Default Applications]\ninode/directory=org.kde.dolphin.desktop;\n";
    const EXPLORER_DEFAULT: &str =
        "[Default Applications]\ninode/directory=flamewm-explorer.desktop\n";
    const DOLPHIN_INSTALLED: fn(&str) -> bool = |id| id == "org.kde.dolphin.desktop";

    #[test]
    fn directory_without_mimeapps_spawns_flamewm_explorer_with_path() {
        let mut recorder = Recorder::default();
        let handler = decide_directory_handler(&[None, None], DOLPHIN_INSTALLED);
        route_directory(
            &handler,
            Path::new("/home/u/New Folder"),
            Path::new("/bin/flamewm-explorer"),
            &mut recorder,
        )
        .unwrap();
        assert_eq!(
            recorder.calls,
            ["explorer /bin/flamewm-explorer /home/u/New Folder"]
        );
    }

    #[test]
    fn dolphin_system_default_does_not_win_over_user_flamewm_explorer_choice() {
        let mut recorder = Recorder::default();
        let texts = [
            Some(EXPLORER_DEFAULT.to_owned()),
            Some(DOLPHIN_DEFAULT.to_owned()),
        ];
        let handler = decide_directory_handler(&texts, DOLPHIN_INSTALLED);
        assert_eq!(handler, DirectoryHandler::FlameExplorer);
        route_directory(
            &handler,
            Path::new("/tmp/d"),
            Path::new("flamewm-explorer"),
            &mut recorder,
        )
        .unwrap();
        assert_eq!(recorder.calls, ["explorer flamewm-explorer /tmp/d"]);
    }

    #[test]
    fn explicit_installed_desktop_choice_is_honoured_without_kde_opener() {
        let handler =
            decide_directory_handler(&[Some(DOLPHIN_DEFAULT.to_owned())], DOLPHIN_INSTALLED);
        assert_eq!(
            handler,
            DirectoryHandler::Desktop("org.kde.dolphin.desktop".into())
        );
    }

    #[test]
    fn uninstalled_or_unknown_default_falls_back_to_flamewm_explorer() {
        let handler = decide_directory_handler(&[Some(DOLPHIN_DEFAULT.to_owned())], |_| false);
        assert_eq!(handler, DirectoryHandler::FlameExplorer);
    }

    #[test]
    fn default_parser_reads_only_default_applications_section() {
        let text = "[Added Associations]\ninode/directory=a.desktop;\n[Default Applications]\ninode/directory=b.desktop;c.desktop;\n";
        assert_eq!(
            default_in_mimeapps(text, "inode/directory"),
            ["b.desktop", "c.desktop"]
        );
        assert_eq!(
            default_in_mimeapps(
                "[Added Associations]\ninode/directory=a.desktop;\n",
                "inode/directory"
            )
            .len(),
            0
        );
    }

    #[test]
    fn directory_default_uses_first_installed_id_in_list_order() {
        let text = "[Default Applications]\ninode/directory=b.desktop;c.desktop;\n";
        let handler = decide_directory_handler(&[Some(text.to_owned())], |id| id == "c.desktop");
        assert_eq!(handler, DirectoryHandler::Desktop("c.desktop".into()));
    }

    #[test]
    fn directory_default_with_no_installed_id_falls_back_to_explorer() {
        let text = "[Default Applications]\ninode/directory=b.desktop;c.desktop;\n";
        let handler = decide_directory_handler(&[Some(text.to_owned())], |_| false);
        assert_eq!(handler, DirectoryHandler::FlameExplorer);
    }

    #[test]
    fn explorer_listed_before_an_installed_app_wins() {
        let text = "[Default Applications]\ninode/directory=flamewm-explorer.desktop;org.kde.dolphin.desktop;\n";
        let handler = decide_directory_handler(&[Some(text.to_owned())], DOLPHIN_INSTALLED);
        assert_eq!(handler, DirectoryHandler::FlameExplorer);
    }

    fn xdg_from(vars: &[(&str, &str)]) -> flamewm_api::paths::XdgDirs {
        flamewm_api::paths::XdgDirs::from_lookup(|key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| std::ffi::OsString::from(*value))
        })
    }

    #[test]
    fn mimeapps_search_paths_follow_xdg_dir_rules() {
        // An empty XDG_DATA_DIRS selects the packaged defaults, and relative entries are skipped
        // instead of being searched against the working directory.
        let xdg = xdg_from(&[
            ("HOME", "/home/u"),
            ("XDG_DATA_DIRS", ""),
            ("XDG_CONFIG_DIRS", "relative:/opt/conf"),
        ]);
        assert_eq!(
            mimeapps_search_paths_in(&xdg),
            vec![
                PathBuf::from("/home/u/.config/mimeapps.list"),
                PathBuf::from("/opt/conf/mimeapps.list"),
                PathBuf::from("/home/u/.local/share/applications/mimeapps.list"),
                PathBuf::from("/usr/local/share/applications/mimeapps.list"),
                PathBuf::from("/usr/share/applications/mimeapps.list"),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn desktop_folder_arg_passes_utf8_and_refuses_non_utf8() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        assert_eq!(
            desktop_folder_arg(Path::new("/home/u/New Folder")).unwrap(),
            "/home/u/New Folder"
        );
        // A lossy copy would be "/home/u/\u{FFFD}", a folder that does not exist.
        let raw = Path::new(OsStr::from_bytes(b"/home/u/\xff"));
        let error = desktop_folder_arg(raw).expect_err("non-UTF-8 folder is refused");
        assert!(error.to_string().contains("not UTF-8"), "{error}");
    }
}
