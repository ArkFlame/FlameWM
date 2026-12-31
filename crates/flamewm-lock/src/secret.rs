use std::ptr;

use crate::state::Key;

/// Fixed byte capacity of every [`PasswordBuffer`]. Input that would exceed it is refused, so the
/// backing storage is never reallocated and no stale copy of the secret is left in freed memory.
const CAPACITY: usize = 1024;

/// Typed password entry. The text never leaves this type except through
/// [`PasswordBuffer::as_str`] for the PAM call, and is wiped on clear and drop.
///
/// The backing storage is one zero-filled allocation of [`CAPACITY`] bytes. Bytes past `len` are
/// always zero, so clear, backspace and drop only have to wipe the live region they remove.
pub struct PasswordBuffer {
    /// Always `CAPACITY` bytes long. Bytes `..len` hold valid UTF-8, the rest are zero.
    bytes: Box<[u8]>,
    len: usize,
}

impl Default for PasswordBuffer {
    fn default() -> Self {
        Self {
            bytes: vec![0; CAPACITY].into_boxed_slice(),
            len: 0,
        }
    }
}

impl PasswordBuffer {
    /// Appends one character. Control characters, and characters that would exceed the fixed
    /// capacity, are ignored; the buffer never grows.
    pub fn push(&mut self, character: char) {
        if character.is_control() {
            return;
        }
        let width = character.len_utf8();
        if self.len + width > self.bytes.len() {
            return;
        }
        let _ = character.encode_utf8(&mut self.bytes[self.len..self.len + width]);
        self.len += width;
    }

    /// Removes the last character; a no-op when empty. The removed bytes are overwritten with zero.
    pub fn backspace(&mut self) {
        if let Some(last) = self.as_str().chars().next_back() {
            let start = self.len - last.len_utf8();
            wipe_bytes(&mut self.bytes[start..self.len]);
            self.len = start;
        }
    }

    /// Wipes the whole backing capacity and empties the buffer.
    pub fn clear(&mut self) {
        wipe_bytes(&mut self.bytes);
        self.len = 0;
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.as_str().chars().count()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// One mask dot per entered character; the secret itself is never rendered.
    #[must_use]
    pub fn masked(&self) -> String {
        "\u{2022}".repeat(self.len())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        // The invariant (`..len` is always whole characters written by `push`) makes this infallible.
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default()
    }
}

impl Drop for PasswordBuffer {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Overwrites every byte with zero using volatile writes, so the optimiser cannot elide the wipe.
pub(crate) fn wipe_bytes(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, exclusive, aligned reference to an initialised u8.
        unsafe { ptr::write_volatile(byte, 0) };
    }
}

/// Overwrites a secret string's bytes before releasing its allocation. Shared by every type in the
/// crate that holds typed secret text (the PAM answers, the reply buffers), so the wipe rule lives
/// in one place. It only covers Rust-owned memory; copies made by libpam are out of its reach.
pub(crate) fn wipe(text: &mut String) {
    // Overwrite the bytes in place before releasing the allocation.
    let mut bytes = std::mem::take(text).into_bytes();
    // Spare capacity past `len` can hold earlier, longer edits of the same secret; zero-extend to
    // the full allocation first so the wipe covers every byte the allocation holds.
    bytes.resize(bytes.capacity(), 0);
    wipe_bytes(&mut bytes);
    std::hint::black_box(&bytes);
}

/// Overwrites a batch of decoded keys, spare capacity included, then empties it. `Key::Char` is
/// typed password text, and a Vec keeps earlier pushes past `len` until its allocation is freed.
pub(crate) fn wipe_keys(keys: &mut Vec<Key>) {
    keys.clear();
    keys.resize(keys.capacity(), Key::Escape);
    // `black_box` keeps the stores alive: the buffer is freed right after, and would look dead.
    std::hint::black_box(&*keys);
    keys.clear();
}

/// Appends a decoded key. When the push has to grow the allocation, the old block is wiped before
/// it is freed, so the keys it held do not survive in freed memory.
pub(crate) fn push_key(keys: &mut Vec<Key>, key: Key) {
    if keys.len() == keys.capacity() {
        let mut grown = Vec::with_capacity((keys.capacity() * 2).max(8));
        grown.append(keys);
        wipe_keys(keys);
        *keys = grown;
    }
    keys.push(key);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backing(buffer: &PasswordBuffer) -> &[u8] {
        &buffer.bytes
    }

    fn backing_ptr(buffer: &PasswordBuffer) -> *const u8 {
        buffer.bytes.as_ptr()
    }

    #[test]
    fn masks_one_dot_per_character() {
        let mut buffer = PasswordBuffer::default();
        buffer.push('a');
        buffer.push('\u{e9}');
        buffer.push('3');
        assert_eq!(buffer.len(), 3);
        assert_eq!(buffer.masked(), "\u{2022}\u{2022}\u{2022}");
        assert!(!buffer.masked().contains('a'));
    }

    #[test]
    fn backspace_and_clear_and_control_chars() {
        let mut buffer = PasswordBuffer::default();
        buffer.push('x');
        buffer.push('\n');
        assert_eq!(buffer.as_str(), "x");
        buffer.backspace();
        buffer.backspace();
        assert_eq!(buffer.len(), 0);
        buffer.push('y');
        buffer.clear();
        assert_eq!(buffer.masked(), "");
    }

    #[test]
    fn backspace_zeroes_removed_bytes_across_whole_capacity() {
        let mut buffer = PasswordBuffer::default();
        buffer.push('x');
        buffer.push('\u{e9}');
        buffer.push('y');
        buffer.backspace();
        assert_eq!(buffer.as_str(), "x\u{e9}");
        assert_eq!(&backing(&buffer)[..3], &[b'x', 0xc3, 0xa9]);
        assert!(backing(&buffer)[3..].iter().all(|&b| b == 0));
        buffer.backspace();
        buffer.backspace();
        assert_eq!(buffer.len(), 0);
        assert!(backing(&buffer).iter().all(|&b| b == 0));
    }

    #[test]
    fn clear_wipes_entire_backing_capacity() {
        let mut buffer = PasswordBuffer::default();
        for character in "hunter2\u{e9}".chars() {
            buffer.push(character);
        }
        buffer.clear();
        assert_eq!(buffer.len(), 0);
        assert_eq!(backing(&buffer).len(), CAPACITY);
        assert!(backing(&buffer).iter().all(|&b| b == 0));
    }

    #[test]
    fn pushing_past_capacity_never_reallocates() {
        let mut buffer = PasswordBuffer::default();
        let pointer = backing_ptr(&buffer);
        for _ in 0..CAPACITY + 16 {
            buffer.push('a');
        }
        assert_eq!(buffer.len(), CAPACITY);
        assert_eq!(backing_ptr(&buffer), pointer);

        let mut wide = PasswordBuffer::default();
        let wide_pointer = backing_ptr(&wide);
        for _ in 0..CAPACITY / 2 {
            wide.push('\u{e9}');
        }
        wide.push('a');
        assert_eq!(wide.len(), CAPACITY / 2);
        assert_eq!(backing_ptr(&wide), wide_pointer);
        assert_eq!(backing(&wide).len(), CAPACITY);
        assert!(wide.as_str().chars().all(|c| c == '\u{e9}'));
    }

    #[test]
    fn push_key_keeps_order_across_growth() {
        let mut keys = Vec::new();
        for character in "hunter2".chars() {
            push_key(&mut keys, Key::Char(character));
        }
        let typed: String = keys
            .iter()
            .filter_map(|key| match key {
                Key::Char(c) => Some(*c),
                _ => None,
            })
            .collect();
        assert_eq!(typed, "hunter2");
    }

    #[test]
    fn wipe_keys_empties_the_batch() {
        let mut keys = vec![Key::Enter];
        push_key(&mut keys, Key::Char('x'));
        wipe_keys(&mut keys);
        assert_eq!(keys.len(), 0);
    }
}
