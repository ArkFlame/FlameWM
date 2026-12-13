//! XDG base-directory resolution from the process environment.

use std::env;
use std::ffi::OsStr;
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

/// Find a file with this name in the current process's `PATH`.
#[must_use]
pub fn find_in_path(name: &str) -> Option<PathBuf> {
    let paths = env::var_os("PATH")?;
    find_in_path_from(name, &paths)
}

fn find_in_path_from(name: &str, paths: &OsStr) -> Option<PathBuf> {
    env::split_paths(paths)
        .map(|directory| directory.join(name))
        .find(|path| path.is_file())
}

/// `$var` when set and non-empty, else `$HOME/<home_relative>`. `None` when neither resolves.
#[must_use]
pub fn xdg_dir(var: &str, home_relative: &str) -> Option<PathBuf> {
    env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(home_relative)))
}

/// The four XDG user directories, resolved once from the process environment.
///
/// An environment value is honoured only when it is non-empty and absolute; empty
/// or relative values fall back to `$HOME` as required by the XDG specification.
/// `XDG_RUNTIME_DIR` has no home fallback, so it stays `None` when unusable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XdgDirs {
    config_home: Option<PathBuf>,
    data_home: Option<PathBuf>,
    cache_home: Option<PathBuf>,
    runtime_dir: Option<PathBuf>,
}

impl XdgDirs {
    /// Resolve all four directories from the current environment.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_values(
            home_dir().as_deref(),
            env::var_os("XDG_CONFIG_HOME").as_deref(),
            env::var_os("XDG_DATA_HOME").as_deref(),
            env::var_os("XDG_CACHE_HOME").as_deref(),
            env::var_os("XDG_RUNTIME_DIR").as_deref(),
        )
    }

    fn from_values(
        home: Option<&Path>,
        config: Option<&OsStr>,
        data: Option<&OsStr>,
        cache: Option<&OsStr>,
        runtime: Option<&OsStr>,
    ) -> Self {
        let home = home.filter(|home| home.is_absolute());
        let resolve = |value: Option<&OsStr>, relative: Option<&str>| {
            value
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .or_else(|| relative.and_then(|relative| home.map(|home| home.join(relative))))
        };
        Self {
            config_home: resolve(config, Some(".config")),
            data_home: resolve(data, Some(".local/share")),
            cache_home: resolve(cache, Some(".cache")),
            runtime_dir: resolve(runtime, None),
        }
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

        assert_eq!(
            find_in_path_from("test-command", directory.as_os_str()),
            Some(expected)
        );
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

    #[test]
    fn xdg_dirs_honour_absolute_environment_values() {
        let dirs = XdgDirs::from_values(
            Some(Path::new("/home/u")),
            Some(OsStr::new("/cfg")),
            Some(OsStr::new("/data")),
            Some(OsStr::new("/cache")),
            Some(OsStr::new("/run/u")),
        );
        assert_eq!(dirs.config_dir(), Some(Path::new("/cfg")));
        assert_eq!(dirs.data_dir(), Some(Path::new("/data")));
        assert_eq!(dirs.cache_dir(), Some(Path::new("/cache")));
        assert_eq!(dirs.runtime_dir(), Some(Path::new("/run/u")));
    }

    #[test]
    fn xdg_dirs_ignore_empty_and_relative_environment_values() {
        let dirs = XdgDirs::from_values(
            Some(Path::new("/home/u")),
            Some(OsStr::new("")),
            Some(OsStr::new("relative")),
            None,
            Some(OsStr::new("relative/run")),
        );
        assert_eq!(dirs.config_dir(), Some(Path::new("/home/u/.config")));
        assert_eq!(dirs.data_dir(), Some(Path::new("/home/u/.local/share")));
        assert_eq!(dirs.cache_dir(), Some(Path::new("/home/u/.cache")));
        assert_eq!(dirs.runtime_dir(), None);
    }
}
