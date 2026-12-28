//! Pure port of gamescope's old-SDL fullscreen pattern (`src/steamcompmgr.cpp`, `sizeHintsSpecified`
//! block): an override-redirect window that covers the output holds exactly one child that is the
//! real game window. The child is managed (not override-redirect), `InputOutput`, larger than 1x1
//! (GTK4 popups carry a 1x1 `InputOnly` child), and no larger than the parent. It is placed at the
//! parent's origin and the black border goes away. No X types: the caller reads the X tree and
//! fills [`Child`].
// No production caller yet: the placement rule is exercised by the tests only, so the module is test-only.
#![cfg(test)]

/// One child of an override-redirect window, read with `XQueryTree` + `XGetWindowAttributes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Child {
    pub override_redirect: bool,
    /// `InputOutput` when true, `InputOnly` when false.
    pub input_output: bool,
    pub size: (i32, i32),
}

/// Where the game child goes: its own size, at the parent's origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub size: (i32, i32),
    pub at: (i32, i32),
}

/// Placement of the game child, or `None` when the parent does not match the pattern.
#[must_use]
pub fn sdl_game_child(parent: (i32, i32), children: &[Child]) -> Option<Placement> {
    let [child] = children else {
        return None;
    };
    if child.override_redirect || !child.input_output {
        return None;
    }
    let (w, h) = child.size;
    if (w <= 1 && h <= 1) || w <= 0 || h <= 0 || w > parent.0 || h > parent.1 {
        return None;
    }
    Some(Placement {
        size: child.size,
        at: (0, 0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FHD: (i32, i32) = (1920, 1080);

    fn game(size: (i32, i32)) -> Child {
        Child {
            override_redirect: false,
            input_output: true,
            size,
        }
    }

    #[test]
    fn single_managed_child_inside_parent_is_the_game() {
        assert_eq!(
            sdl_game_child(FHD, &[game((800, 600))]),
            Some(Placement {
                size: (800, 600),
                at: (0, 0)
            })
        );
    }

    #[test]
    fn no_children_or_two_children_is_not_the_pattern() {
        assert_eq!(sdl_game_child(FHD, &[]), None);
        assert_eq!(
            sdl_game_child(FHD, &[game((800, 600)), game((10, 10))]),
            None
        );
    }

    #[test]
    fn override_redirect_or_input_only_child_is_refused() {
        let or_child = Child {
            override_redirect: true,
            ..game((800, 600))
        };
        assert_eq!(sdl_game_child(FHD, &[or_child]), None);
        let input_only = Child {
            input_output: false,
            ..game((800, 600))
        };
        assert_eq!(sdl_game_child(FHD, &[input_only]), None);
    }

    #[test]
    fn one_by_one_gtk_popup_child_is_refused() {
        assert_eq!(sdl_game_child(FHD, &[game((1, 1))]), None);
    }

    #[test]
    fn child_larger_than_parent_is_refused() {
        assert_eq!(sdl_game_child((800, 600), &[game((1024, 768))]), None);
    }

    #[test]
    fn child_exactly_the_parent_size_is_accepted() {
        assert!(sdl_game_child(FHD, &[game(FHD)]).is_some());
    }
}
