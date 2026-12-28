//! Bounded clipboard history for the keeper: text, file lists and PNG images. Newest item first;
//! evicts oldest items until both the item cap and the total byte cap hold. Pure memory, no I/O,
//! no timers.

use std::collections::VecDeque;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::Arc;

use crate::codec::{self, Payloads, Secret};
use crate::{FileOp, MAX_ITEM_BYTES};

/// Klipper's default history length.
pub const MAX_ITEMS: usize = 20;
/// Total byte cap across all items. Room for a few images next to ordinary text.
pub const MAX_BYTES: usize = 32 << 20;

const _: () = assert!(MAX_ITEM_BYTES <= MAX_BYTES);

/// One kept clipboard item, held in the form it is re-served from.
#[derive(Debug, PartialEq, Eq)]
pub enum Item {
    Text(String),
    Files {
        paths: Vec<PathBuf>,
        op: FileOp,
    },
    /// Shared with the owner thread while it re-serves the item, so a large image is held once.
    Png(Arc<Secret>),
}

impl Item {
    /// Bytes this item holds, which is what the total cap counts.
    fn len(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Files { paths, .. } => paths.iter().map(|path| path.as_os_str().len()).sum(),
            Self::Png(bytes) => bytes.len(),
        }
    }

    /// Whether the item has content to re-serve and fits under `MAX_ITEM_BYTES`.
    fn admissible(&self) -> bool {
        let empty = match self {
            Self::Text(text) => text.is_empty(),
            Self::Files { paths, .. } => paths.is_empty(),
            Self::Png(bytes) => bytes.is_empty(),
        };
        !empty && self.len() <= MAX_ITEM_BYTES
    }

    /// The selection targets that re-serve this item. A PNG is shared, not copied: the owner and the
    /// history hold one allocation, which is wiped when the last of them drops it. Text and file
    /// lists are built fresh; they are small.
    pub fn payloads(&self) -> Payloads {
        match self {
            Self::Text(text) => codec::text_payloads(text),
            Self::Files { paths, op } => codec::payloads(paths, *op),
            Self::Png(bytes) => vec![(codec::IMAGE_PNG, Arc::clone(bytes))],
        }
    }
}

/// Wipes an item's content as it leaves the history. A PNG needs nothing here: its `Secret` wipes
/// on the last drop.
pub(crate) fn wipe(item: Item) {
    match item {
        Item::Text(text) => codec::wipe_bytes(&mut text.into_bytes()),
        Item::Files { paths, .. } => {
            for path in paths {
                codec::wipe_bytes(&mut path.into_os_string().into_vec());
            }
        }
        Item::Png(_) => {}
    }
}

pub struct ClipHistory {
    items: VecDeque<Item>,
    bytes: usize,
}

impl ClipHistory {
    pub const fn new() -> Self {
        Self {
            items: VecDeque::new(),
            bytes: 0,
        }
    }

    /// Returns false when the item is empty, larger than `MAX_ITEM_BYTES`, or equal to the newest item.
    pub fn push(&mut self, item: Item) -> bool {
        if !item.admissible() || self.items.front() == Some(&item) {
            wipe(item);
            return false;
        }
        self.bytes += item.len();
        self.items.push_front(item);
        while self.items.len() > MAX_ITEMS || self.bytes > MAX_BYTES {
            let Some(old) = self.items.pop_back() else {
                break;
            };
            self.bytes -= old.len();
            wipe(old);
        }
        true
    }

    /// The newest item: the one the keeper re-serves.
    pub fn newest(&self) -> Option<&Item> {
        self.items.front()
    }

    pub fn clear(&mut self) {
        while let Some(item) = self.items.pop_back() {
            wipe(item);
        }
        self.bytes = 0;
    }
}

impl Drop for ClipHistory {
    /// Wipe whatever is still kept when the history itself goes away (e.g. the keeper
    /// thread ending), so the last entries do not outlive it in freed memory.
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Item {
        Item::Text(text.into())
    }

    /// A PNG-typed item of `MAX_ITEM_BYTES`, tagged by its first byte.
    fn blob(tag: u8) -> Item {
        let mut bytes = vec![b'x'; MAX_ITEM_BYTES];
        bytes[0] = tag;
        Item::Png(codec::shared(bytes))
    }

    #[test]
    fn re_serving_a_png_shares_the_history_bytes() {
        let item = blob(b'p');
        let Item::Png(held) = &item else {
            unreachable!("blob is a PNG item");
        };
        let payloads = item.payloads();
        assert!(Arc::ptr_eq(held, &payloads[0].1));
        assert_eq!(payloads[0].1.len(), MAX_ITEM_BYTES);
    }

    #[test]
    fn item_cap_evicts_oldest() {
        let mut history = ClipHistory::new();
        for tag in 0..=MAX_ITEMS {
            assert!(history.push(text(&tag.to_string())));
        }
        assert_eq!(history.items.len(), MAX_ITEMS);
        assert_eq!(history.newest(), Some(&text(&MAX_ITEMS.to_string())));
        assert!(!history.items.contains(&text("0")));
    }

    #[test]
    fn byte_cap_evicts_until_total_fits() {
        let mut history = ClipHistory::new();
        for tag in 0..3 {
            assert!(history.push(blob(b'0' + tag)));
        }
        assert_eq!(history.items.len(), 2);
        assert!(history.bytes <= MAX_BYTES);
        assert_eq!(history.newest(), Some(&blob(b'2')));
    }

    #[test]
    fn duplicate_of_newest_is_not_added() {
        let mut history = ClipHistory::new();
        assert!(history.push(text("a")));
        assert!(!history.push(text("a")));
        assert_eq!(history.items.len(), 1);
        assert!(history.push(text("b")));
        assert!(history.push(text("a")));
        assert_eq!(history.items.len(), 3);
    }

    #[test]
    fn oversize_and_empty_items_are_rejected() {
        let mut history = ClipHistory::new();
        assert!(!history.push(text("")));
        assert!(!history.push(Item::Text("x".repeat(MAX_ITEM_BYTES + 1))));
        assert!(!history.push(Item::Files {
            paths: Vec::new(),
            op: FileOp::Copy,
        }));
        assert!(!history.push(Item::Png(codec::shared(Vec::new()))));
        assert_eq!(history.items.len(), 0);
        assert!(history.push(Item::Png(codec::shared(vec![0; MAX_ITEM_BYTES]))));
        assert_eq!(history.bytes, MAX_ITEM_BYTES);
    }

    #[test]
    fn large_text_up_to_the_item_cap_is_kept_for_reserve() {
        // A copy of several MiB must stay re-servable after its owner exits, so the keeper's text cap
        // (`MAX_ITEM_BYTES`) must be admissible here.
        let mut history = ClipHistory::new();
        let large = Item::Text("y".repeat(4 << 20));
        assert!(history.push(Item::Text("y".repeat(4 << 20))));
        assert_eq!(history.newest(), Some(&large));
        assert_eq!(history.bytes, 4 << 20);
    }

    #[test]
    fn file_lists_are_distinct_by_operation() {
        let paths = vec![PathBuf::from("/a")];
        let mut history = ClipHistory::new();
        assert!(history.push(Item::Files {
            paths: paths.clone(),
            op: FileOp::Copy,
        }));
        assert!(history.push(Item::Files {
            paths: paths.clone(),
            op: FileOp::Cut,
        }));
        assert!(!history.push(Item::Files {
            paths,
            op: FileOp::Cut,
        }));
        assert_eq!(history.items.len(), 2);
    }

    #[test]
    fn file_item_reserves_every_file_target() {
        let item = Item::Files {
            paths: vec![PathBuf::from("/a")],
            op: FileOp::Cut,
        };
        let names: Vec<_> = item.payloads().into_iter().map(|(name, _)| name).collect();
        assert_eq!(
            names,
            [
                codec::URI_LIST,
                codec::GNOME_FILES,
                codec::KDE_CUT,
                codec::TEXT_PLAIN
            ]
        );
    }

    #[test]
    fn clear_empties_history_and_bytes() {
        let mut history = ClipHistory::new();
        assert!(history.push(text("a")));
        history.clear();
        assert!(history.newest().is_none());
        assert_eq!(history.bytes, 0);
    }
}
