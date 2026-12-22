//! `WM_TRANSIENT_FOR` groups. A transient follows its owner: raising, minimizing, restoring
//! and moving the owner carries its transients along (xfwm4 `clientListTransientOrModal`).
//! The group is read from the owner links already held per client, so it costs no X round trip.

use super::*;

/// The windows that follow `owner`: its transients, then their transients, breadth first.
/// The owner is not listed and each window appears once, so a `WM_TRANSIENT_FOR` cycle ends.
pub(super) fn transient_closure<T: Copy + PartialEq, I: IntoIterator<Item = T>>(
    owner: T,
    children_of: impl Fn(T) -> I,
) -> Vec<T> {
    let mut group = vec![owner];
    let mut next = 0;
    while next < group.len() {
        let parent = group[next];
        next += 1;
        for child in children_of(parent) {
            if !group.contains(&child) {
                group.push(child);
            }
        }
    }
    group.remove(0);
    group
}

impl<C: Connection> Wm<'_, C> {
    /// Every managed window that follows `owner` through `WM_TRANSIENT_FOR`, owner excluded.
    pub(super) fn transient_group_of(&self, owner: Window) -> Vec<Window> {
        transient_closure(owner, |parent| {
            self.clients
                .iter()
                .filter(move |(_, state)| state.transient_for == Some(parent))
                .map(|(&window, _)| window)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn followers(owner: u32, links: &[(u32, Option<u32>)]) -> Vec<u32> {
        transient_closure(owner, |parent| {
            links
                .iter()
                .filter(move |(_, transient_for)| *transient_for == Some(parent))
                .map(|&(window, _)| window)
                .collect::<Vec<_>>()
        })
    }

    #[test]
    fn group_is_transients_then_their_transients_without_the_owner() {
        // 2 and 4 are transients of 1; 3 is a transient of 2; 5 is unrelated.
        let links = [(2, Some(1)), (3, Some(2)), (4, Some(1)), (5, None)];
        assert_eq!(followers(1, &links), vec![2, 4, 3]);
    }

    #[test]
    fn a_cycle_of_owner_links_terminates_and_excludes_the_owner() {
        let links = [(2, Some(3)), (3, Some(2))];
        assert_eq!(followers(2, &links), vec![3]);
    }

    #[test]
    fn owner_of_the_owner_is_not_part_of_the_group() {
        let links = [(2, Some(1)), (3, Some(2))];
        assert_eq!(followers(3, &links).len(), 0);
        assert_eq!(followers(1, &links), vec![2, 3]);
    }
}
