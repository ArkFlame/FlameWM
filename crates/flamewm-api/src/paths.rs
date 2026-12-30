//! XDG base-directory resolution from the process environment.

use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// `$HOME` as a path, when set to a non-empty absolute value.
///
/// Empty or relative values are treated as unset: joining them would seed
/// `.config`/`.local/share`/… under the current directory, and `is_dir`
/// probes would resolve against the working directory. This matches the
/// settings font scan, which filters the same way. No passwd fallback.
#[must_use]
pub fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// Find an executable file with this name in the current process's `PATH`.
#[must_use]
pub fn find_in_path(name: &str) -> Option<PathBuf> {
    find_in_path_from(name, &env::var_os("PATH")?)
}

/// [`find_in_path`] over a caller-supplied `PATH` value.
///
/// A match must pass [`is_executable_file`]. Relative entries, including the empty entry POSIX
/// reads as the working directory, are skipped: a desktop session must not run a program a stray
/// cwd or relative entry provides.
#[must_use]
pub fn find_in_path_from(name: &str, paths: &OsStr) -> Option<PathBuf> {
    env::split_paths(paths)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(name))
        .find(|path| is_executable_file(path))
}

/// Whether `path` resolves to a regular file with at least one execute permission bit set.
/// Symlinks count as their target. Only the mode bits are checked, not the caller's own access.
#[must_use]
pub fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// `$var` when set to an absolute path, else `$HOME/<home_relative>`. `None` when neither resolves.
/// A relative `$var` is ignored, as the XDG specification requires, matching [`XdgDirs`].
#[must_use]
pub fn xdg_dir(var: &str, home_relative: &str) -> Option<PathBuf> {
    env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| home_dir().map(|home| home.join(home_relative)))
}

/// Packaged fallback for `XDG_CONFIG_DIRS` when the variable is unset or empty.
pub const DEFAULT_XDG_CONFIG_DIRS: &str = "/etc/xdg";
/// Packaged fallback for `XDG_DATA_DIRS` when the variable is unset or empty.
pub const DEFAULT_XDG_DATA_DIRS: &str = "/usr/local/share:/usr/share";

/// The XDG base directories and search lists, resolved once from an environment.
///
/// Only non-empty absolute values are honoured, as the XDG specification requires.
/// An empty or relative `$HOME` counts as unset. Empty or relative `XDG_*_HOME`
/// values fall back to `$HOME/...`; `XDG_RUNTIME_DIR` has no home fallback, so it
/// stays `None` when unusable. `XDG_CONFIG_DIRS` and `XDG_DATA_DIRS` keep their
/// absolute entries; an unset or empty value selects the packaged default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XdgDirs {
    home: Option<PathBuf>,
    config_home: Option<PathBuf>,
    data_home: Option<PathBuf>,
    cache_home: Option<PathBuf>,
    runtime_dir: Option<PathBuf>,
    config_dirs: Vec<PathBuf>,
    data_dirs: Vec<PathBuf>,
}

impl XdgDirs {
    /// Resolve all directories from the current process environment.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_lookup(|key| env::var_os(key))
    }

    /// Resolve all directories from a variable lookup, for callers that carry their own
    /// environment map. `lookup` returns the raw value of a variable when it is set.
    #[must_use]
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Self {
        let home = lookup("HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute());
        let absolute = |key: &str| {
            lookup(key)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let or_home = |key: &str, relative: &str| {
            absolute(key).or_else(|| home.as_ref().map(|home| home.join(relative)))
        };
        Self {
            config_home: or_home("XDG_CONFIG_HOME", ".config"),
            data_home: or_home("XDG_DATA_HOME", ".local/share"),
            cache_home: or_home("XDG_CACHE_HOME", ".cache"),
            runtime_dir: absolute("XDG_RUNTIME_DIR"),
            config_dirs: search_dirs(lookup("XDG_CONFIG_DIRS"), DEFAULT_XDG_CONFIG_DIRS),
            data_dirs: search_dirs(lookup("XDG_DATA_DIRS"), DEFAULT_XDG_DATA_DIRS),
            home,
        }
    }

    /// `$HOME` when it is absolute.
    #[must_use]
    pub fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    /// `$XDG_CONFIG_HOME`, else `$HOME/.config`.
    #[must_use]
    pub fn config_dir(&self) -> Option<&Path> {
        self.config_home.as_deref()
    }

    /// `$XDG_DATA_HOME`, else `$HOME/.local/share`.
    #[must_use]
    pub fn data_dir(&self) -> Option<&Path> {
        self.data_home.as_deref()
    }

    /// `$XDG_CACHE_HOME`, else `$HOME/.cache`.
    #[must_use]
    pub fn cache_dir(&self) -> Option<&Path> {
        self.cache_home.as_deref()
    }

    /// `$XDG_RUNTIME_DIR` when absolute; no home fallback is defined by the spec.
    #[must_use]
    pub fn runtime_dir(&self) -> Option<&Path> {
        self.runtime_dir.as_deref()
    }

    /// Absolute `$XDG_CONFIG_DIRS` entries in order; `/etc/xdg` when the variable is unset or empty.
    #[must_use]
    pub fn config_dirs(&self) -> &[PathBuf] {
        &self.config_dirs
    }

    /// Absolute `$XDG_DATA_DIRS` entries in order; `/usr/local/share:/usr/share` when the variable is unset or empty.
    #[must_use]
    pub fn data_dirs(&self) -> &[PathBuf] {
        &self.data_dirs
    }

    /// Search order for installed data: the user data home first, then `data_dirs`,
    /// without repeated entries.
    #[must_use]
    pub fn data_search_dirs(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = self.data_home.iter().cloned().collect();
        for dir in &self.data_dirs {
            if !dirs.contains(dir) {
                dirs.push(dir.clone());
            }
        }
        dirs
    }
}

/// Absolute entries of a colon-separated search list; the default when unset or empty.
fn search_dirs(value: Option<OsString>, default: &str) -> Vec<PathBuf> {
    let raw = value
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| OsString::from(default));
    env::split_paths(&raw)
        .filter(|path| path.is_absolute())
        .collect()
}

/// Where the session settings file lives, and the rule that chose it, from a variable lookup.
///
/// Precedence: `FLAMEWM_SETTINGS_PATH`, then `FLAMEWM_CONFIG_DIR/settings.toml`, then
/// `flamewm/settings.toml` under the XDG config home. With no usable config home the path is
/// empty: it reads as missing and is never written, instead of guessing `/root/.config`.
/// Both window managers call this, so the rule has one owner.
#[must_use]
pub fn settings_path_from_lookup(
    lookup: impl Fn(&str) -> Option<OsString>,
) -> (PathBuf, &'static str) {
    let set = |key: &str| lookup(key).filter(|value| !value.is_empty());
    if let Some(path) = set("FLAMEWM_SETTINGS_PATH") {
        return (PathBuf::from(path), "FLAMEWM_SETTINGS_PATH");
    }
    if let Some(dir) = set("FLAMEWM_CONFIG_DIR") {
        return (
            PathBuf::from(dir).join("settings.toml"),
            "FLAMEWM_CONFIG_DIR",
        );
    }
    match XdgDirs::from_lookup(&lookup).config_dir() {
        Some(config_home) => (
            config_home.join("flamewm").join("settings.toml"),
            "xdg-default",
        ),
        None => (PathBuf::new(), "no-home"),
    }
}

/// [`settings_path_from_lookup`] over the current process environment.
#[must_use]
pub fn settings_path() -> (PathBuf, &'static str) {
    settings_path_from_lookup(|key| env::var_os(key))
}

/// `usr/share/flamewm` for an executable installed as `usr/bin/<name>`.
#[must_use]
pub fn installed_data_root(executable: &Path) -> Option<PathBuf> {
    let bin_dir = executable.parent()?;
    let usr_dir = bin_dir.parent()?;
    (bin_dir.file_name()? == "bin" && usr_dir.file_name()? == "usr")
        .then(|| usr_dir.join("share/flamewm"))
}

/// Packaged data root: the installed tree when the running binary has one with `assets/`,
/// otherwise the checkout `manifest_root`.
#[must_use]
pub fn packaged_root(manifest_root: &Path) -> PathBuf {
    env::current_exe()
        .ok()
        .and_then(|exe| installed_data_root(&exe))
        .filter(|root| root.join("assets").is_dir())
        .unwrap_or_else(|| manifest_root.to_path_buf())
}

/// [`packaged_root`] for a workspace binary, with the checkout at `crates/<name>/../..`.
#[must_use]
pub fn workspace_packaged_root() -> PathBuf {
    packaged_root(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .as_path(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_in_path_finds_file_in_temp_path() {
        let root = env::temp_dir().join(format!(
            "flamewm-path-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let directory = root.join("bin");
        std::fs::create_dir_all(&directory).unwrap();
        let expected = directory.join("test-command");
        std::fs::write(&expected, "").unwrap();
        let set_mode = |mode| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&expected, std::fs::Permissions::from_mode(mode)).unwrap();
        };

        set_mode(0o644);
        assert_eq!(
            find_in_path_from("test-command", directory.as_os_str()),
            None
        );
        set_mode(0o755);
        // A relative entry ahead of the absolute one is skipped, not fatal.
        let mut paths = OsString::from("relative::");
        paths.push(&directory);
        assert_eq!(
            find_in_path_from("test-command", &paths),
            Some(expected.clone())
        );
        assert_eq!(find_in_path_from("", &paths), None);
        // Relative entries, including the empty entry POSIX reads as the working directory, are never
        // searched. Cargo runs tests from the crate root, which holds `Cargo.toml`.
        assert_eq!(find_in_path_from("Cargo.toml", OsStr::new(".")), None);
        assert_eq!(find_in_path_from("Cargo.toml", OsStr::new("")), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn installed_binary_maps_to_sibling_share_data_root() {
        assert_eq!(
            installed_data_root(Path::new("/opt/flamewm/usr/bin/flamewm-desktop")),
            Some(PathBuf::from("/opt/flamewm/usr/share/flamewm"))
        );
    }

    #[test]
    fn development_executable_has_no_installed_root() {
        assert_eq!(
            installed_data_root(Path::new("/workspace/flamewm/target/debug/flamewm-desktop")),
            None
        );
    }

    fn xdg_from(pairs: &[(&str, &str)]) -> XdgDirs {
        XdgDirs::from_lookup(|key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| OsString::from(*value))
        })
    }

    #[test]
    fn xdg_dirs_honour_absolute_environment_values() {
        let xdg = xdg_from(&[
            ("HOME", "/home/u"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("XDG_DATA_HOME", "/data"),
            ("XDG_CACHE_HOME", "/cache"),
            ("XDG_RUNTIME_DIR", "/run/u"),
            ("XDG_CONFIG_DIRS", "/etc/one:/etc/two"),
            ("XDG_DATA_DIRS", "/opt/share:relative:/usr/share"),
        ]);
        assert_eq!(xdg.home(), Some(Path::new("/home/u")));
        assert_eq!(xdg.config_dir(), Some(Path::new("/cfg")));
        assert_eq!(xdg.data_dir(), Some(Path::new("/data")));
        assert_eq!(xdg.cache_dir(), Some(Path::new("/cache")));
        assert_eq!(xdg.runtime_dir(), Some(Path::new("/run/u")));
        assert_eq!(
            xdg.config_dirs(),
            [PathBuf::from("/etc/one"), PathBuf::from("/etc/two")]
        );
        assert_eq!(
            xdg.data_dirs(),
            [PathBuf::from("/opt/share"), PathBuf::from("/usr/share")]
        );
    }

    #[test]
    fn xdg_dirs_ignore_empty_and_relative_environment_values() {
        let xdg = xdg_from(&[
            ("HOME", "/home/u"),
            ("XDG_CONFIG_HOME", ""),
            ("XDG_DATA_HOME", "relative"),
            ("XDG_RUNTIME_DIR", "relative/run"),
            ("XDG_DATA_DIRS", "relative"),
        ]);
        assert_eq!(xdg.config_dir(), Some(Path::new("/home/u/.config")));
        assert_eq!(xdg.data_dir(), Some(Path::new("/home/u/.local/share")));
        assert_eq!(xdg.cache_dir(), Some(Path::new("/home/u/.cache")));
        assert_eq!(xdg.runtime_dir(), None);
        assert_eq!(xdg.data_dirs().len(), 0);
    }

    #[test]
    fn relative_home_counts_as_unset() {
        let xdg = xdg_from(&[("HOME", "relative/home"), ("XDG_DATA_HOME", "")]);
        assert_eq!(xdg.home(), None);
        assert_eq!(xdg.config_dir(), None);
        assert_eq!(xdg.data_dir(), None);
    }

    #[test]
    fn unset_search_lists_use_packaged_defaults() {
        let xdg = xdg_from(&[("HOME", "/home/u"), ("XDG_DATA_DIRS", "")]);
        assert_eq!(xdg.config_dirs(), [PathBuf::from("/etc/xdg")]);
        assert_eq!(
            xdg.data_dirs(),
            [
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share")
            ]
        );
    }

    fn settings_from(pairs: &[(&str, &str)]) -> (PathBuf, &'static str) {
        settings_path_from_lookup(|key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| OsString::from(*value))
        })
    }

    #[test]
    fn settings_path_precedence_is_explicit_file_then_dir_then_xdg() {
        let all = [
            ("FLAMEWM_SETTINGS_PATH", "/s.toml"),
            ("FLAMEWM_CONFIG_DIR", "/c"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("HOME", "/home/u"),
        ];
        assert_eq!(
            settings_from(&all),
            (PathBuf::from("/s.toml"), "FLAMEWM_SETTINGS_PATH")
        );
        assert_eq!(
            settings_from(&all[1..]),
            (PathBuf::from("/c/settings.toml"), "FLAMEWM_CONFIG_DIR")
        );
        assert_eq!(
            settings_from(&all[2..]),
            (PathBuf::from("/cfg/flamewm/settings.toml"), "xdg-default")
        );
    }

    #[test]
    fn settings_path_ignores_empty_overrides_and_resolves_xdg_or_home() {
        assert_eq!(
            settings_from(&[("FLAMEWM_SETTINGS_PATH", ""), ("FLAMEWM_CONFIG_DIR", "")]),
            (PathBuf::new(), "no-home")
        );
        assert_eq!(
            settings_from(&[("FLAMEWM_CONFIG_DIR", ""), ("HOME", "/home/u")]),
            (
                PathBuf::from("/home/u/.config/flamewm/settings.toml"),
                "xdg-default"
            )
        );
        // A relative XDG_CONFIG_HOME is not honoured, so the HOME fallback applies.
        assert_eq!(
            settings_from(&[("XDG_CONFIG_HOME", "rel/cfg"), ("HOME", "/home/u")]),
            (
                PathBuf::from("/home/u/.config/flamewm/settings.toml"),
                "xdg-default"
            )
        );
    }

    #[test]
    fn settings_path_without_any_config_home_is_empty_not_root_config() {
        assert_eq!(
            settings_from(&[("HOME", "relative/home")]),
            (PathBuf::new(), "no-home")
        );
        assert_eq!(settings_from(&[]), (PathBuf::new(), "no-home"));
    }

    #[test]
    fn data_search_dirs_put_user_home_first_without_repeats() {
        let xdg = xdg_from(&[
            ("HOME", "/home/u"),
            ("XDG_DATA_DIRS", "/opt/share:/home/u/.local/share"),
        ]);
        assert_eq!(
            xdg.data_search_dirs(),
            vec![
                PathBuf::from("/home/u/.local/share"),
                PathBuf::from("/opt/share"),
            ]
        );
    }
}
