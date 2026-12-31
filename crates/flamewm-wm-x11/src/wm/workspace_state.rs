//! Desktop-name and workspace-metadata helpers.

/// Workspace root for the canonical indexed `IconResolver` (packaged icon
/// assets live under `<workspace>/assets`). Pure path probe for resolver
/// construction; no icon decode happens here.
pub(crate) fn flamewm_workspace_root() -> std::path::PathBuf {
    crate::frame::titlebar_backdrop::packaged_root()
}

/// True when a `_NET_CURRENT_DESKTOP` value differs from the WM's own current
/// workspace, i.e. the change came from another client rather than our publish.
pub(super) fn desktop_change_is_external(published: Option<u32>, own_current: usize) -> bool {
    published.is_none_or(|value| value as usize != own_current)
}

/// Payload of `_NET_DESKTOP_NAMES` for `count` workspaces: NUL-terminated names.
pub(super) fn desktop_names_payload(count: usize) -> Vec<u8> {
    (1..=count)
        .flat_map(|index| format!("Workspace {index}\0").into_bytes())
        .collect()
}

/// True when `_NET_NUMBER_OF_DESKTOPS` or `_NET_DESKTOP_NAMES` differ from what
/// we last published; an identical echo of our own write must not advance the fence.
pub(super) fn workspace_metadata_is_external(
    count: Option<u32>,
    names: &[u8],
    own_count: usize,
) -> bool {
    count.is_none_or(|value| value as usize != own_count) || !desktop_names_match(names, own_count)
}

/// True when `names` equals `desktop_names_payload(count)`, checked without building the
/// payload: this runs on every root desktop-metadata `PropertyNotify`.
pub(super) fn desktop_names_match(names: &[u8], count: usize) -> bool {
    use std::io::Write;
    let mut rest = names;
    for index in 1..=count {
        let mut buf = [0u8; 32];
        let mut cursor: &mut [u8] = &mut buf;
        // "Workspace " (10) + at most 20 digits + NUL fits in 32 bytes.
        if write!(cursor, "Workspace {index}\0").is_err() {
            return false;
        }
        let written = 32 - cursor.len();
        match rest.strip_prefix(&buf[..written]) {
            Some(next) => rest = next,
            None => return false,
        }
    }
    rest.is_empty()
}

/// Mapping a frame is necessary only when its server-side state differs from the wanted one.
/// `before` is whether `ManagedClient::frame_map` is mapped (what the WM last requested), never the
/// workspace-derived visibility, which is false mid-flight while the frame is still mapped.
/// A hidden frame must not accumulate unmatched `ignore_unmap` counts.
pub(super) fn frame_visibility_delta(before: bool, after: bool) -> Option<bool> {
    (before != after).then_some(after)
}

/// Windows need re-publishing only when a client's visibility flipped across a
/// workspace switch or the focused window changed; a plain workspace change
/// emits workspace state only.
pub(super) fn workspace_switch_touches_windows(
    visibility_changed: bool,
    focus_changed: bool,
) -> bool {
    visibility_changed || focus_changed
}

/// Overlay owners whose window is not on the new desktop, each once, in ascending order. Their
/// override-redirect snapshots would otherwise stay painted over it.
pub(super) fn stale_overlay_clients(
    held: impl Iterator<Item = u32>,
    visible: impl Fn(u32) -> bool,
) -> Vec<u32> {
    let mut stale: Vec<u32> = held.filter(|&client| !visible(client)).collect();
    stale.sort_unstable();
    stale.dedup();
    stale
}

#[cfg(test)]
mod frame_mapped_delta_tests {
    use super::frame_visibility_delta;

    #[test]
    fn mapped_frame_hidden_by_workspace_is_unmapped_once() {
        assert_eq!(frame_visibility_delta(true, false), Some(false));
    }

    #[test]
    fn mid_flight_unmapped_frame_is_not_unmapped_again() {
        // A minimize flight already unmapped the frame, so visibility is false but
        // `frame_mapped` is false too: no second unmap, no stale ignore count.
        assert_eq!(frame_visibility_delta(false, false), None);
    }

    #[test]
    fn unmapped_frame_that_becomes_visible_is_mapped() {
        // A restore that lands mid-flight: the frame is unmapped, the target is visible.
        assert_eq!(frame_visibility_delta(false, true), Some(true));
    }
}

#[cfg(test)]
mod stale_overlay_tests {
    use super::stale_overlay_clients;

    #[test]
    fn only_windows_hidden_on_the_new_desktop_are_settled_once() {
        let held = [9, 3, 5, 3].into_iter();
        assert_eq!(stale_overlay_clients(held, |client| client == 5), [3, 9]);
    }

    #[test]
    fn visible_owners_keep_their_overlays() {
        assert_eq!(stale_overlay_clients([1, 2].into_iter(), |_| true).len(), 0);
    }
}
