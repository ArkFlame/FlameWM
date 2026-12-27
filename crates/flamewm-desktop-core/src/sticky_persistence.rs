use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use flamewm_api::{FlameError, FlameResult, OutputId, Rect};

use crate::atomic_file::io_error;
use crate::persistence::{hex, unhex};
use crate::sticky::{MAX_TEXT_SIZE, MIN_TEXT_SIZE, Rgb, StickyNote, StickyNoteStore};

pub const STATE_FILE_NAME: &str = "sticky-notes.state";

pub fn state_path() -> FlameResult<PathBuf> {
    let base = match env::var_os("XDG_STATE_HOME") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => PathBuf::from(
            env::var_os("HOME").ok_or_else(|| FlameError::invalid("HOME is not set"))?,
        )
        .join(".local/state"),
    };
    Ok(base.join(STATE_FILE_NAME))
}

pub fn load(path: &Path) -> FlameResult<StickyNoteStore> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(StickyNoteStore::default());
        }
        Err(error) => return Err(io_error("read sticky notes", error)),
    };
    parse(&text)
}

pub fn persist(path: &Path, store: &StickyNoteStore) -> FlameResult<()> {
    write_serialized(path, &serialized_for_save(store)?)
}

/// Serializes `store` for a save. The loader refuses a file over `MAX_CONFIG_BYTES` and quarantines
/// it, which would start the next login with no notes, so an oversized store is refused here and
/// the last good file is kept.
pub fn serialized_for_save(store: &StickyNoteStore) -> FlameResult<String> {
    let text = serialize(store);
    if text.len() as u64 > flamewm_api::safe_config::MAX_CONFIG_BYTES {
        return Err(FlameError::invalid(
            "sticky notes are too large to save; the previous file was kept",
        ));
    }
    Ok(text)
}

/// Atomically replaces the sticky state file with `text` from [`serialized_for_save`].
pub fn write_serialized(path: &Path, text: &str) -> FlameResult<()> {
    super::atomic_file::write_text(path, "sticky state", text)
}

#[must_use]
pub fn serialize(store: &StickyNoteStore) -> String {
    let mut output = format!("v2\t{}\n", i32::from(store.enabled()));
    for note in store.notes() {
        output.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            hex(note.id.as_bytes()),
            note.workspace,
            hex(note.output.as_str().as_bytes()),
            note.rect.x,
            note.rect.y,
            note.rect.width,
            note.rect.height,
            hex(note.text.as_bytes()),
            note.background.red,
            note.background.green,
            note.background.blue,
            note.foreground.red,
            note.foreground.green,
            note.foreground.blue,
            note.text_size,
            i32::from(note.bold)
        ));
    }
    output
}

pub fn parse(text: &str) -> FlameResult<StickyNoteStore> {
    let mut lines = text.lines();
    let header = lines
        .next()
        .ok_or_else(|| FlameError::invalid("empty sticky state"))?;
    let (version, enabled) = match header {
        "v1\t0" => (1_u8, false),
        "v1\t1" => (1_u8, true),
        "v2\t0" => (2_u8, false),
        "v2\t1" => (2_u8, true),
        _ => return Err(FlameError::invalid("invalid sticky state header")),
    };
    let mut notes = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let expected = if version == 1 { 15 } else { 16 };
        if fields.len() != expected {
            return Err(FlameError::invalid("invalid sticky state note"));
        }
        let bold = if version == 1 {
            false
        } else {
            match fields[15] {
                "0" => false,
                "1" => true,
                _ => return Err(FlameError::invalid("invalid sticky state bold flag")),
            }
        };
        let note = StickyNote {
            id: string(fields[0])?,
            workspace: number(fields[1])?,
            output: OutputId::new(string(fields[2])?),
            rect: Rect::new(
                number(fields[3])?,
                number(fields[4])?,
                number(fields[5])?,
                number(fields[6])?,
            ),
            text: string(fields[7])?,
            background: Rgb::new(byte(fields[8])?, byte(fields[9])?, byte(fields[10])?),
            foreground: Rgb::new(byte(fields[11])?, byte(fields[12])?, byte(fields[13])?),
            text_size: number(fields[14])?,
            bold,
        };
        if note.id.is_empty()
            || note.output.as_str().is_empty()
            || !note.rect.is_valid()
            || !(MIN_TEXT_SIZE..=MAX_TEXT_SIZE).contains(&note.text_size)
            || notes
                .iter()
                .any(|existing: &StickyNote| existing.id == note.id)
        {
            return Err(FlameError::invalid("invalid sticky state note values"));
        }
        notes.push(note);
    }
    Ok(StickyNoteStore::from_persisted(enabled, notes))
}

fn string(value: &str) -> FlameResult<String> {
    String::from_utf8(unhex(
        value,
        "invalid sticky state hex",
        "invalid sticky state hex",
    )?)
    .map_err(|_| FlameError::invalid("sticky state text is not UTF-8"))
}
fn number<T: std::str::FromStr>(value: &str) -> FlameResult<T> {
    value
        .parse()
        .map_err(|_| FlameError::invalid("invalid sticky state number"))
}
fn byte(value: &str) -> FlameResult<u8> {
    number(value)
}
#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::OutputId;

    #[test]
    fn utf8_text_survives_edit_and_reload() {
        let path = std::env::temp_dir().join(format!("sticky-notes-{}.state", std::process::id()));
        let mut store = StickyNoteStore::default();
        assert!(store.create(StickyNote::new("note", OutputId::new("eDP-1"), 0, 10, 20)));
        assert!(store.set_text("note", "Žluťoučký 🦕"));
        persist(&path, &store).expect("persist");
        let loaded = load(&path).expect("reload");
        assert_eq!(loaded.get("note").expect("note").text, "Žluťoučký 🦕");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn serialization_keeps_lowercase_hex_bytes() {
        let mut store = StickyNoteStore::default();
        assert!(store.create(StickyNote::new("note", OutputId::new("eDP-1"), 0, 10, 20)));
        assert_eq!(
            serialize(&store),
            "v2\t1\n6e6f7465\t0\t6544502d31\t10\t20\t190\t190\t\t255\t229\t107\t23\t23\t23\t15\t0\n"
        );
    }

    #[test]
    fn malformed_hex_keeps_sticky_error_behavior() {
        assert_eq!(
            string("0").unwrap_err(),
            FlameError::invalid("invalid sticky state hex")
        );
        assert_eq!(
            string("gg").unwrap_err(),
            FlameError::invalid("invalid sticky state hex")
        );
        assert_eq!(
            string("ff").unwrap_err(),
            FlameError::invalid("sticky state text is not UTF-8")
        );
    }
}
