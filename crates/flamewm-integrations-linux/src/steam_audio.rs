//! Conservative local Steam identity for legacy game audio streams.
//!
//! A shared engine executable such as `hl_linux` does not identify a game.
//! Use the same-user process's Steam app ID and the installed manifest instead.
use std::io::Read;
use std::path::{Path, PathBuf};

use flamewm_api::system::AudioStreamSnapshot;

use crate::process_identity::{read_identity, same_process};

const MAX_ENV_BYTES: u64 = 64 * 1024;

fn app_id(value: &str) -> Option<u32> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<u32>().ok().filter(|id| *id != 0)
}

fn steam_id_from_environment(bytes: &[u8]) -> Option<u32> {
    // The process environment can contain credentials. Only the app ID is retained.
    bytes.split(|byte| *byte == 0).find_map(|entry| {
        let value = entry.strip_prefix(b"SteamAppId=")?;
        app_id(std::str::from_utf8(value).ok()?)
    })
}

fn vdf_pair(line: &str) -> Option<(String, String)> {
    fn quoted(input: &str) -> Option<(String, &str)> {
        let mut chars = input.trim_start().strip_prefix('"')?.char_indices();
        let mut value = String::new();
        while let Some((_, ch)) = chars.next() {
            match ch {
                '"' => return Some((value, &input[input.len() - chars.as_str().len()..])),
                '\\' => value.push(chars.next()?.1),
                _ => value.push(ch),
            }
        }
        None
    }
    let line = line.trim_start();
    let (key, rest) = quoted(line)?;
    let (value, _) = quoted(rest)?;
    Some((key, value))
}

fn manifest_name(library: &Path, id: u32) -> Option<String> {
    let file = library
        .join("steamapps")
        .join(format!("appmanifest_{id}.acf"));
    let text = flamewm_api::safe_config::read_text(&file).ok()?;
    let mut pairs = text.lines().filter_map(vdf_pair);
    let found_id = pairs
        .find(|(key, _)| key == "appid")
        .and_then(|(_, value)| app_id(&value))?;
    if found_id != id {
        return None;
    }
    let (_, name) = text
        .lines()
        .filter_map(vdf_pair)
        .find(|(key, _)| key == "name")?;
    let name: String = name
        .chars()
        .filter(|ch| !ch.is_control())
        .take(128)
        .collect();
    (!name.trim().is_empty()).then(|| name.trim().to_owned())
}

fn installed_game(steam: &Path, id: u32) -> Option<String> {
    if let Some(name) = manifest_name(steam, id) {
        return Some(name);
    }
    let folders =
        flamewm_api::safe_config::read_text(&steam.join("steamapps/libraryfolders.vdf")).ok()?;
    folders
        .lines()
        .filter_map(vdf_pair)
        .filter(|(key, path)| key == "path" && Path::new(path).is_absolute())
        .take(32)
        .find_map(|(_, path)| manifest_name(Path::new(&path), id))
}

fn steam_roots() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|path| path.join(".local/share")));
    data.into_iter()
        .map(|path| path.join("Steam"))
        .chain(home.into_iter().map(|path| path.join(".steam/steam")))
        .collect()
}

fn executable_name(path: &str) -> Option<&str> {
    path.rsplit('/').next().filter(|name| !name.is_empty())
}

/// True when `name` only repeats the process executable (`hl_linux`, `factorio`) or is a
/// Wine executable (`Half-Life.exe`). Such a name says nothing about the game.
fn names_executable(name: &str, binary: Option<&str>) -> bool {
    binary == Some(name)
        || name.eq_ignore_ascii_case("hl_linux")
        || name
            .get(name.len().saturating_sub(4)..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(".exe"))
}

/// A name that identifies no game: missing, blank, or executable-shaped.
fn names_nothing(value: Option<&str>, binary: Option<&str>) -> bool {
    value.is_none_or(|value| {
        let value = value.trim();
        value.is_empty() || names_executable(value, binary)
    })
}

/// An icon that identifies no game: missing, blank, executable-shaped, or the generic glyph
/// the shell falls back to.
fn icon_names_nothing(icon: Option<&str>, binary: Option<&str>) -> bool {
    names_nothing(icon, binary)
        || icon.is_some_and(|icon| {
            matches!(icon.trim(), "application-x-executable" | "audio-x-generic")
        })
}

/// A stream needs a Steam identity when its name or its icon identifies no game.
pub(crate) fn needs_identity(stream: &AudioStreamSnapshot) -> bool {
    let binary = stream.process_binary.as_deref().and_then(executable_name);
    names_nothing(stream.app_name.as_deref(), binary)
        || icon_names_nothing(stream.icon_name.as_deref(), binary)
}

/// Fill only missing or executable-shaped fields after identifying a local Steam game.
pub(crate) fn enrich_legacy_stream(stream: &mut AudioStreamSnapshot, pid: Option<String>) {
    if !needs_identity(stream) {
        return;
    }
    let Some(pid) = pid.and_then(|value| value.parse::<i32>().ok()) else {
        return;
    };
    let Ok(identity) = read_identity(pid) else {
        return;
    };
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let Ok(file) = std::fs::File::open(proc.join("environ")) else {
        return;
    };
    let mut bytes = Vec::new();
    if file
        .take(MAX_ENV_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > MAX_ENV_BYTES
    {
        return;
    }
    let id = steam_id_from_environment(&bytes);
    drop(bytes);
    let Some(id) = id.filter(|_| same_process(&identity)) else {
        return;
    };
    let Some(name) = steam_roots()
        .iter()
        .find_map(|root| installed_game(root, id))
    else {
        return;
    };
    // Replace only the fields that identify no game; a real name or icon keeps its value.
    let binary = stream.process_binary.as_deref().and_then(executable_name);
    if names_nothing(stream.app_name.as_deref(), binary) {
        stream.app_name = Some(name);
    }
    if names_nothing(stream.app_id.as_deref(), binary) {
        stream.app_id = Some(format!("steam_app_{id}"));
    }
    if icon_names_nothing(stream.icon_name.as_deref(), binary) {
        stream.icon_name = Some(format!("steam_icon_{id}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_valid_steam_ids_and_vdf_pairs() {
        assert_eq!(
            steam_id_from_environment(b"SECRET=x\0SteamAppId=70\0"),
            Some(70)
        );
        assert_eq!(steam_id_from_environment(b"SteamAppId=0\0"), None);
        assert_eq!(steam_id_from_environment(b"SteamAppId=70x\0"), None);
        assert_eq!(
            vdf_pair("\t\"path\"\t\t\"/games/Steam\""),
            Some(("path".into(), "/games/Steam".into()))
        );
        assert_eq!(
            vdf_pair(r#""name" "A \"quoted\" game""#),
            Some(("name".into(), "A \"quoted\" game".into()))
        );
        assert_eq!(vdf_pair("\"path\" {"), None);
    }

    #[test]
    fn resolves_matching_manifest_in_an_external_library() {
        let root = std::env::temp_dir().join(format!("flamewm-steam-audio-{}", std::process::id()));
        let steam = root.join("Steam");
        let library = root.join("external");
        std::fs::create_dir_all(steam.join("steamapps")).unwrap();
        std::fs::create_dir_all(library.join("steamapps")).unwrap();
        std::fs::write(
            steam.join("steamapps/libraryfolders.vdf"),
            format!("\"path\" \"{}\"\n", library.display()),
        )
        .unwrap();
        let manifest = library.join("steamapps/appmanifest_70.acf");
        std::fs::write(&manifest, "\"appid\" \"70\"\n\"name\" \"Half-Life\"\n").unwrap();
        assert_eq!(installed_game(&steam, 70).as_deref(), Some("Half-Life"));
        std::fs::write(&manifest, "\"appid\" \"71\"\n\"name\" \"Other\"\n").unwrap();
        assert_eq!(installed_game(&steam, 70), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_placeholder_identity_streams_need_a_steam_identity() {
        let steam = |name: Option<&str>, icon: Option<&str>, binary: &str| {
            needs_identity(&AudioStreamSnapshot {
                app_name: name.map(str::to_owned),
                icon_name: icon.map(str::to_owned),
                process_binary: Some(binary.to_owned()),
                ..AudioStreamSnapshot::default()
            })
        };
        assert!(steam(Some("hl_linux"), Some("hl_linux"), "/games/hl_linux"));
        assert!(steam(Some("factorio"), Some("factorio"), "/games/factorio"));
        assert!(steam(
            Some("Half-Life.exe"),
            Some("wine"),
            "/usr/lib/wine/wine64-preloader"
        ));
        assert!(steam(Some(" "), Some("steam_icon_70"), "/games/hl2"));
        assert!(steam(None, None, "/games/hl2"));
        assert!(steam(Some("Half-Life 2"), None, "/games/hl2"));
        assert!(steam(
            Some("Half-Life 2"),
            Some("audio-x-generic"),
            "/games/hl2"
        ));
        assert!(steam(Some("Half-Life 2"), Some("hl_linux"), "/games/hl2"));
        assert!(!steam(
            Some("Firefox"),
            Some("org.mozilla.firefox"),
            "/usr/lib/firefox/firefox"
        ));
        assert!(!steam(
            Some("Spotify"),
            Some("com.spotify.Client"),
            "/usr/bin/spotify"
        ));
    }
}
