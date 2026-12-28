//! Alt+Tab switcher thumbnail as the WM publishes it to the shell.

use std::sync::Arc;

/// One window preview: straight RGBA8, row-major, `rgba.len() == width * height * 4`.
///
/// `generation` names the preview content on the WM side. The WM sends pixels only when the
/// content changed; an unchanged preview is a reference (`rgba` empty, `generation` set) and the
/// shell reuses the pixels it already holds for that generation.
///
/// `rgba` is shared: cloning a thumb (cache hits, publishes, identity records) bumps a refcount
/// instead of copying pixels. It is `Arc<Vec<u8>>` so the shell can hand the same buffer to its
/// UI document without converting it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitcherThumb {
    pub width: u32,
    pub height: u32,
    /// Content identity; `0` means untracked and always carries pixels (legacy shape).
    pub generation: u64,
    pub rgba: Arc<Vec<u8>>,
}

/// Whether a window is listed by the Alt+Tab switcher.
///
/// With `all_workspaces` off (the default) only windows of the current workspace are listed, plus
/// sticky windows, which are on every workspace. With it on every window is listed. Minimised
/// windows are not filtered here: a minimised window on the current workspace stays listed.
#[must_use]
pub fn in_switcher_scope<W: PartialEq>(
    all_workspaces: bool,
    current: W,
    workspace: W,
    sticky: bool,
) -> bool {
    all_workspaces || sticky || workspace == current
}

impl SwitcherThumb {
    /// True when the preview carries no pixels and names a generation the shell must already hold.
    #[must_use]
    pub fn is_reference(&self) -> bool {
        self.generation != 0 && self.rgba.is_empty()
    }

    /// True when the pixel buffer matches the declared size, or the preview is a reference.
    #[must_use]
    pub fn is_well_formed(&self) -> bool {
        self.is_reference()
            || rgba_byte_len(self.width, self.height) == Some(self.rgba.len() as u64)
    }
}

/// Byte length of a `width x height` RGBA8 buffer, or `None` when it overflows `u64`. A declared
/// size from the wire is untrusted: `2^31 x 2^31 x 4` wraps to `0` and would match an empty buffer.
#[must_use]
pub fn rgba_byte_len(width: u32, height: u32) -> Option<u64> {
    u64::from(width)
        .checked_mul(u64::from(height))?
        .checked_mul(4)
}

#[cfg(test)]
mod size_tests {
    use super::{SwitcherThumb, rgba_byte_len};
    use std::sync::Arc;

    // OBSERVABLE: a 2^31 x 2^31 preview is refused instead of wrapping to an empty match.
    #[test]
    fn overflowing_declared_size_is_not_well_formed() {
        assert_eq!(rgba_byte_len(1 << 31, 1 << 31), None);
        let thumb = SwitcherThumb {
            width: 1 << 31,
            height: 1 << 31,
            generation: 0,
            rgba: Arc::new(Vec::new()),
        };
        assert!(!thumb.is_well_formed());
    }

    // MUTATION: dropping the `* 4` or using the wrong side fails these exact sizes.
    #[test]
    fn exact_sizes_match_rgba8() {
        assert_eq!(rgba_byte_len(2, 1), Some(8));
        assert_eq!(rgba_byte_len(u32::MAX, u32::MAX), None);
        let ok = SwitcherThumb {
            width: 2,
            height: 1,
            generation: 0,
            rgba: Arc::new(vec![0; 8]),
        };
        assert!(ok.is_well_formed());
    }
}

#[cfg(test)]
mod scope_tests {
    use super::in_switcher_scope;

    // OBSERVABLE: by default only the current workspace is listed; another workspace is not.
    #[test]
    fn default_lists_only_the_current_workspace() {
        assert!(in_switcher_scope(false, 1_usize, 1, false));
        assert!(!in_switcher_scope(false, 1_usize, 2, false));
    }

    // OBSERVABLE: a sticky window is listed from every workspace.
    #[test]
    fn sticky_window_is_listed_from_any_workspace() {
        assert!(in_switcher_scope(false, 1_usize, 3, true));
    }

    // OBSERVABLE: the setting on lists windows of every workspace, sticky or not.
    #[test]
    fn all_workspaces_lists_every_window() {
        assert!(in_switcher_scope(true, 1_usize, 2, false));
        assert!(in_switcher_scope(true, 1_usize, 1, false));
    }

    // MUTATION: inverting the flag, or dropping the sticky term, fails one of these.
    #[test]
    fn flag_and_sticky_combinations_are_exact() {
        assert!(!in_switcher_scope(false, 0_usize, 1, false));
        assert!(in_switcher_scope(false, 0_usize, 0, false));
        assert!(in_switcher_scope(false, 0_usize, 1, true));
        assert!(in_switcher_scope(true, 0_usize, 1, true));
    }
}
