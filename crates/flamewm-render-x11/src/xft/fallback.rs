//! Per-character coverage fallback for the Xft text path.
//!
//! Xft draws a whole UTF-8 string with one face, and a character that face lacks becomes glyph 0 (the empty
//! outlined box). Here each character is checked with `XftCharExists` on the chosen face. A missing character
//! takes the first installed face that maps it, asked from fontconfig with a `charset=` pattern. Each codepoint is
//! resolved once per size and weight and remembered, so painting and measuring never call fontconfig per frame.
//! Runs of one face are drawn and measured separately, so the same split gives the same advance in both.

use super::*;
use std::cell::Cell;
use std::ops::Deref;

/// Fallback faces kept open per backend. Each is a full font at one size and weight.
const MAX_FALLBACK_FACES: usize = 32;

/// Resolved (size, weight, codepoint) answers kept before the table is cleared.
const MAX_FALLBACK_RESOLUTIONS: usize = 4096;

/// Largest run buffer (in runs) kept in the scratch slot between calls; bigger buffers are freed on drop.
const MAX_RETAINED_RUNS: usize = 4096;

/// A contiguous run of one face inside a text string, as byte offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FaceRun {
    pub face: *mut XftFont,
    pub start: usize,
    pub end: usize,
}

thread_local! {
    /// Reusable run buffer for `face_runs`. Taken by one call and returned when its [`FaceRuns`] drops,
    /// so repeated text commands refill the same allocation instead of allocating per call.
    static FACE_RUN_SCRATCH: Cell<Vec<FaceRun>> = const { Cell::new(Vec::new()) };
}

/// The runs of one text string. Derefs to `[FaceRun]`; the buffer goes back to the scratch slot on drop.
/// It borrows nothing from the backend, so it can be held across `&mut self` calls.
pub(super) struct FaceRuns(Vec<FaceRun>);

impl Deref for FaceRuns {
    type Target = [FaceRun];

    fn deref(&self) -> &[FaceRun] {
        &self.0
    }
}

impl<'a> IntoIterator for &'a FaceRuns {
    type Item = &'a FaceRun;
    type IntoIter = std::slice::Iter<'a, FaceRun>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl Drop for FaceRuns {
    fn drop(&mut self) {
        let mut runs = std::mem::take(&mut self.0);
        // An outlier string grew the buffer past the retained cap: free it rather than pin the memory.
        if runs.capacity() > MAX_RETAINED_RUNS {
            return;
        }
        // Cleared on return so no stale runs sit in the slot; `face_runs` clears again on acquire.
        runs.clear();
        // `try_with` so a drop during thread teardown cannot panic; the buffer is then just freed.
        let _ = FACE_RUN_SCRATCH.try_with(|slot| slot.set(runs));
    }
}

/// Combining marks, zero-width joiners and variation selectors: they take the face of the character before them.
fn zero_width(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036f | 0x200b..=0x200d | 0xfe00..=0xfe0f | 0x20d0..=0x20ff
    )
}

/// Xft weight names, as `open_font` uses them.
fn weight_name(weight: u16) -> &'static str {
    match weight {
        0..=400 => "regular",
        401..=500 => "medium",
        501..=600 => "semibold",
        _ => "bold",
    }
}

impl XftBackend {
    /// Whether `face` maps `c`. Without `XftCharExists` the primary is trusted, which keeps the old single-face path.
    unsafe fn covers(&self, face: *mut XftFont, c: char) -> bool {
        match self.api.char_exists {
            // SAFETY: `face` is a live font this backend opened on `self.display`.
            Some(exists) => unsafe { exists(self.display, face, c as u32) != 0 },
            None => true,
        }
    }

    /// The face that draws `c` at `key`: `primary` when it maps `c`, else the remembered or newly resolved fallback.
    unsafe fn face_for_char(
        &mut self,
        key: FontKey,
        primary: *mut XftFont,
        c: char,
    ) -> *mut XftFont {
        // SAFETY: `primary` is a live font from `font_for` or `font_for_family` on this display.
        if unsafe { self.covers(primary, c) } {
            return primary;
        }
        if let Some(found) = self.fallback_for.get(&(key, c)).copied() {
            return found.map_or(primary, |index| self.fallback_faces[index].1);
        }
        // SAFETY: as above; the resolved face is owned by `fallback_faces` from here on.
        let found = unsafe { self.resolve_fallback(key, c) };
        // Evict one: a cleared map re-runs fontconfig for every character that
        // was already resolved, and a miss here is a fontconfig round trip.
        if self.fallback_for.len() >= MAX_FALLBACK_RESOLUTIONS
            && let Some(oldest) = self.fallback_for.keys().next().copied()
        {
            self.fallback_for.remove(&oldest);
        }
        self.fallback_for.insert((key, c), found);
        found.map_or(primary, |index| self.fallback_faces[index].1)
    }

    /// Index into `fallback_faces` of a face at `key` that maps `c`, opening one from fontconfig if none is open yet.
    unsafe fn resolve_fallback(&mut self, key: FontKey, c: char) -> Option<usize> {
        for index in 0..self.fallback_faces.len() {
            let (face_key, face) = self.fallback_faces[index];
            // SAFETY: every entry is a live font opened by this backend.
            if face_key == key && unsafe { self.covers(face, c) } {
                return Some(index);
            }
        }
        if self.fallback_faces.len() >= MAX_FALLBACK_FACES {
            return None;
        }
        // Same coverage rule as `open_font`: draw faces follow the user's settings, shadow-mask faces are greyscale.
        let coverage = if key.gray {
            ":antialias=true:rgba=none"
        } else {
            ""
        };
        let pattern = format!(
            "monospace:pixelsize={}:weight={}{coverage}:charset={:x}",
            key.pixels,
            weight_name(key.weight),
            c as u32
        );
        let c_pattern = CString::new(pattern).ok()?;
        // SAFETY: `display` is live for the backend lifetime and `c_pattern` outlives the call.
        let face =
            unsafe { (self.api.font_open_name)(self.display, self.screen, c_pattern.as_ptr()) };
        if face.is_null() {
            return None;
        }
        // SAFETY: `face` was just opened and is not yet owned anywhere else.
        if unsafe { self.covers(face, c) } {
            self.fallback_faces.push((key, face));
            return Some(self.fallback_faces.len() - 1);
        }
        // SAFETY: the face does not map `c`, so nothing refers to it; close it now.
        unsafe { (self.api.font_close)(self.display, face) };
        None
    }

    /// Splits `text` into runs of one face each, in order. Text the primary face maps is a single run.
    pub(super) unsafe fn face_runs(
        &mut self,
        key: FontKey,
        primary: *mut XftFont,
        text: &str,
    ) -> FaceRuns {
        // Refill the reused buffer: clear, then push in the same order the per-char loop produces.
        let mut runs = FaceRuns(
            FACE_RUN_SCRATCH
                .try_with(|slot| slot.take())
                .unwrap_or_default(),
        );
        runs.0.clear();
        if text.is_empty() {
            return runs;
        }
        // All-primary fast path: one run, no per-char face lookup or regrowth.
        // Same result as the loop below, which would merge every char into it.
        // SAFETY: `primary` is live per this function's contract.
        if text.chars().all(|c| unsafe { self.covers(primary, c) }) {
            runs.0.push(FaceRun {
                face: primary,
                start: 0,
                end: text.len(),
            });
            return runs;
        }
        for (start, c) in text.char_indices() {
            let end = start + c.len_utf8();
            let face = match runs.0.last() {
                Some(last) if zero_width(c) => last.face,
                _ => unsafe { self.face_for_char(key, primary, c) },
            };
            match runs.0.last_mut() {
                Some(last) if last.face == face => last.end = end,
                _ => runs.0.push(FaceRun { face, start, end }),
            }
        }
        runs
    }

    /// Advance of one run in px, from `XftTextExtentsUtf8` on its face. Zero when the extents call is unavailable.
    pub(super) unsafe fn run_width(&self, face: *mut XftFont, bytes: &[u8]) -> f32 {
        let Some(extents_fn) = self.api.text_extents_utf8 else {
            return 0.0;
        };
        let len = bytes.len().min(c_int::MAX as usize) as c_int;
        let mut info = XGlyphInfo::default();
        // SAFETY: `face` is live, `bytes` outlives the call for `len` bytes, `info` is a valid out-pointer.
        unsafe {
            extents_fn(
                self.display,
                face,
                bytes.as_ptr(),
                len,
                &mut info as *mut XGlyphInfo,
            )
        };
        (info.x_off as f32).max(0.0)
    }

    /// Advance of `text` split into `runs`: the sum of each run's width in its own face.
    pub(super) unsafe fn runs_width(&self, runs: &[FaceRun], text: &str) -> f32 {
        runs.iter()
            // SAFETY: each run's face is live and the byte range came from `char_indices` on `text`.
            .map(|run| unsafe { self.run_width(run.face, &text.as_bytes()[run.start..run.end]) })
            .sum()
    }
}

/// Key of the font `font_for` (or `font_for_mask` when `gray`) opens for `size` and `weight`.
pub(super) fn font_key(size: f32, weight: u16, gray: bool) -> FontKey {
    FontKey {
        pixels: size.round().clamp(6.0, 96.0) as u16,
        weight: normalize_weight(weight),
        gray,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_width_marks_and_joiners_are_recognised() {
        assert!(zero_width('\u{fe0f}'));
        assert!(zero_width('\u{200d}'));
        assert!(zero_width('\u{301}'));
        assert!(!zero_width('a'));
        assert!(!zero_width('\u{2800}'));
    }

    #[test]
    fn weight_names_match_the_primary_opener() {
        assert_eq!(weight_name(400), "regular");
        assert_eq!(weight_name(500), "medium");
        assert_eq!(weight_name(700), "bold");
    }
}
