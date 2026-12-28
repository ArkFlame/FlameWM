use super::*;

impl RuntimeDocument {
    pub fn node_by_id(&self, id: &str) -> Option<u32> {
        self.id_index
            .binary_search_by(|&index| (*self.document.nodes[index as usize].id).cmp(id))
            .ok()
            .map(|position| self.id_index[position])
    }

    /// Last variable with `name` wins, matching the previous map-insert semantics.
    pub(in crate::model) fn variable_by_name(&self, name: &str) -> Option<u16> {
        let end = self
            .variable_index
            .partition_point(|&index| (*self.document.variables[index as usize].name) <= *name);
        let last = *self.variable_index.get(end.checked_sub(1)?)?;
        (*self.document.variables[last as usize].name == *name).then_some(last)
    }

    pub(crate) fn require_node(&self, id: &str) -> Result<u32, String> {
        self.node_by_id(id)
            .ok_or_else(|| format!("no node with id '{id}'"))
    }

    pub fn set_text(&mut self, id: &str, text: impl Into<String>) -> Result<(), String> {
        let text = text.into();
        let target = self.text_target(id)?;
        if self.text_at(target) == text {
            return Ok(());
        }
        // The caller's buffer moves into the override: no second copy of the text.
        self.text_overrides.insert(target, text);
        self.touch_text(target);
        Ok(())
    }

    /// Like `set_text`, but compares before allocating: an unchanged text costs no allocation and
    /// no dirty marking, and only a real change copies `text` into the document.
    pub fn set_text_ref(&mut self, id: &str, text: &str) -> Result<(), String> {
        let target = self.text_target(id)?;
        if self.text_at(target) == text {
            return Ok(());
        }
        self.text_overrides.insert(target, text.to_owned());
        self.touch_text(target);
        Ok(())
    }

    /// Text node a `set_text*` call writes: `id` itself when it is text, else its single text child.
    fn text_target(&self, id: &str) -> Result<u32, String> {
        let index = self.require_node(id)?;
        if self.document.nodes[index as usize].kind == NodeKind::Text {
            return Ok(index);
        }
        let first = self.document.nodes[index as usize]
            .first_child
            .ok_or_else(|| format!("node '{id}' has no text child"))?;
        let child = &self.document.nodes[first as usize];
        if child.kind != NodeKind::Text || child.next_sibling.is_some() {
            return Err(format!("node '{id}' is not a single-text-node element"));
        }
        Ok(first)
    }

    /// Current effective text of `target`: the override when set, else the compiled text.
    fn text_at(&self, target: u32) -> &str {
        self.text_overrides
            .get(&target)
            .map(String::as_str)
            .unwrap_or(&self.document.nodes[target as usize].text)
    }

    /// Marks a changed text node: patch its isolated box when provable, else invalidate layout.
    fn touch_text(&mut self, target: u32) {
        if !self.touch_isolated_box(target, DirtyReason::Text) {
            self.touch_node(target, DirtyReason::Text, true);
        }
    }

    /// Sets accessibility attribute `name` (lowercase ASCII letters, digits and `-`, for example
    /// `aria-label`) on node `id`. An unchanged value costs no revision bump.
    pub fn set_attribute(&mut self, id: &str, name: &str, value: &str) -> Result<(), String> {
        let index = self.require_node(id)?;
        let valid = !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
        if !valid {
            return Err(format!("invalid attribute name '{name}'"));
        }
        let values = self.attribute_overrides.entry(index).or_default();
        if values.get(name).is_some_and(|current| current == value) {
            return Ok(());
        }
        values.insert(name.to_owned(), value.to_owned());
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    /// The accessibility attribute `name` last set on node `id`, if any.
    pub fn attribute(&self, id: &str, name: &str) -> Option<&str> {
        let index = self.node_by_id(id)?;
        self.attribute_overrides
            .get(&index)?
            .get(name)
            .map(String::as_str)
    }

    pub fn set_visible(&mut self, id: &str, visible: bool) -> Result<(), String> {
        let index = self.require_node(id)?;
        if self.hidden_nodes.contains(&index) != visible {
            return Ok(());
        }
        if visible {
            self.hidden_nodes.remove(&index);
        } else {
            self.hidden_nodes.insert(index);
        }
        // An isolated absolute box only shows or hides its own subtree: patch the retained layout and
        // record just that node, so a run appearing or disappearing repaints its own band instead of
        // the whole surface (a one-cell animation used to flip a run's visibility and repaint everything).
        // An absolute element with element children is not a text-only box, so it cannot patch. It
        // still moves no sibling: tracking it as `Layout` lets the full compute run while
        // `resolve_node_damage` damages the owner's old and new boxes and every descendant box that
        // changed (display:none gives them default boxes). Any non-absolute node keeps the full latch.
        if !self.touch_isolated_box(index, DirtyReason::Geometry) {
            if self.geometry_is_isolated(index) {
                self.touch_node(index, DirtyReason::Layout, true);
            } else {
                self.touch();
            }
        }
        Ok(())
    }

    pub fn replace_image_for_node(
        &mut self,
        node_id: &str,
        source: String,
        width: u32,
        height: u32,
        rgba8: Vec<u8>,
    ) -> Result<(), String> {
        self.replace_image_for_node_shared(node_id, source, width, height, Arc::new(rgba8))
    }

    /// Like [`Self::replace_image_for_node`], but stores a caller-held shared buffer without copying it.
    pub fn replace_image_for_node_shared(
        &mut self,
        node_id: &str,
        source: String,
        width: u32,
        height: u32,
        rgba8: Arc<Vec<u8>>,
    ) -> Result<(), String> {
        let index = self.require_image_override(node_id, width, height, rgba8.len())?;
        // The owning table supplies the box; the unchanged check reads the Vec table only, since
        // only a Vec-owned node can be unchanged here.
        let same_box = self
            .node_image_override_meta(index)
            .is_some_and(|(w, h)| w == width && h == height);
        // Cheap fields first. `Arc` equality returns early on the same allocation, else compares
        // the bytes with one memcmp that stops at the first differing byte. Equal bytes in a new
        // allocation are the only case that pays a full pass, and that pass is cheaper than the
        // image-box repaint and texture upload it avoids. Hashing would read the same bytes.
        let unchanged = self.node_image_overrides.get(&index).is_some_and(|entry| {
            entry.width == width
                && entry.height == height
                && entry.source == source
                && entry.rgba8 == rgba8
        });
        let revision = self.next_image_revision();
        if unchanged {
            if let Some(entry) = self.node_image_overrides.get_mut(&index) {
                entry.rgba8 = rgba8;
            }
            return Ok(());
        }
        // One owner per node: the slice table must not keep a stale twin.
        self.node_image_overrides_slice.remove(&index);
        self.node_image_overrides.insert(
            index,
            RuntimeImageOverride {
                source,
                width,
                height,
                rgba8,
                revision,
            },
        );
        if same_box {
            // Same intrinsic size: the box is unchanged, only the pixels are. Tracked paint damage
            // keeps the retained layout and lets `resolve_node_damage` damage the image box alone.
            self.touch_node(index, DirtyReason::Paint, false);
        } else {
            self.touch();
        }
        Ok(())
    }

    /// Like [`Self::replace_image_for_node_shared`], for callers that hand over a fresh `Arc` on
    /// every frame (a Ribbons frame, for example). Unchanged only when the source, the box and the
    /// very same `Arc` allocation repeat. Any other call takes the changed path without comparing
    /// pixels, so a new buffer never costs a full-image memcmp.
    pub fn replace_image_for_node_fresh_shared(
        &mut self,
        node_id: &str,
        source: String,
        width: u32,
        height: u32,
        rgba8: Arc<Vec<u8>>,
    ) -> Result<(), String> {
        let index = self.require_image_override(node_id, width, height, rgba8.len())?;
        let same_box = self
            .node_image_override_meta(index)
            .is_some_and(|(w, h)| w == width && h == height);
        let unchanged = self.node_image_overrides.get(&index).is_some_and(|entry| {
            entry.width == width
                && entry.height == height
                && entry.source == source
                && Arc::ptr_eq(&entry.rgba8, &rgba8)
        });
        if unchanged {
            return Ok(());
        }
        let revision = self.next_image_revision();
        // One owner per node: the slice table must not keep a stale twin.
        self.node_image_overrides_slice.remove(&index);
        self.node_image_overrides.insert(
            index,
            RuntimeImageOverride {
                source,
                width,
                height,
                rgba8,
                revision,
            },
        );
        if same_box {
            // Same box, new pixels: paint damage only, exactly as the shared changed branch.
            self.touch_node(index, DirtyReason::Paint, false);
        } else {
            self.touch();
        }
        Ok(())
    }

    /// Slice-backed twin of [`Self::replace_image_for_node_shared`]: keeps a caller-held
    /// `Arc<[u8]>` without copying it. Same box/revision/damage semantics and the same
    /// one-owner rule (a Vec-backed entry for the node is dropped).
    pub fn replace_image_for_node_slice_shared(
        &mut self,
        node_id: &str,
        source: String,
        width: u32,
        height: u32,
        rgba8: Arc<[u8]>,
    ) -> Result<(), String> {
        let index = self.require_image_override(node_id, width, height, rgba8.len())?;
        let same_box = self
            .node_image_override_meta(index)
            .is_some_and(|(w, h)| w == width && h == height);
        let unchanged = self
            .node_image_overrides_slice
            .get(&index)
            .is_some_and(|entry| {
                entry.width == width
                    && entry.height == height
                    && entry.source == source
                    && (Arc::ptr_eq(&entry.rgba8, &rgba8) || entry.rgba8 == rgba8)
            });
        let revision = self.next_image_revision();
        if unchanged {
            if let Some(entry) = self.node_image_overrides_slice.get_mut(&index) {
                entry.rgba8 = rgba8;
            }
            return Ok(());
        }
        // One owner per node: drop any Vec-backed twin before taking ownership.
        self.node_image_overrides.remove(&index);
        self.node_image_overrides_slice.insert(
            index,
            RuntimeImageOverrideSlice {
                source,
                width,
                height,
                rgba8,
                revision,
            },
        );
        if same_box {
            self.touch_node(index, DirtyReason::Paint, false);
        } else {
            self.touch();
        }
        Ok(())
    }

    /// Next node-local image revision: strictly increasing for the document's life, never reused.
    fn next_image_revision(&mut self) -> u64 {
        self.image_revision_counter = self.image_revision_counter.wrapping_add(1);
        self.image_revision_counter
    }

    /// Resolves an image node and checks the override box/pixel length, the prologue shared by
    /// every override setter.
    fn require_image_override(
        &self,
        node_id: &str,
        width: u32,
        height: u32,
        len: usize,
    ) -> Result<u32, String> {
        let index = self.require_node(node_id)?;
        if self.document.nodes[index as usize].kind != NodeKind::Image {
            return Err(format!("node '{node_id}' is not an image node"));
        }
        if width == 0 || height == 0 {
            return Err("image replacement dimensions must be non-zero".to_string());
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| "image replacement dimensions overflow".to_string())?;
        if len != expected {
            return Err(format!(
                "image replacement has {len} bytes; expected {expected}"
            ));
        }
        Ok(index)
    }

    /// Box of a node's override from whichever table owns it.
    fn node_image_override_meta(&self, index: u32) -> Option<(u32, u32)> {
        if let Some(entry) = self.node_image_overrides_slice.get(&index) {
            return Some((entry.width, entry.height));
        }
        self.node_image_overrides
            .get(&index)
            .map(|entry| (entry.width, entry.height))
    }

    /// Drops a node-local image override from either table so the node falls back to its
    /// compiled asset.
    pub fn clear_image_for_node(&mut self, node_id: &str) -> Result<(), String> {
        let index = self.require_node(node_id)?;
        let removed_vec = self.node_image_overrides.remove(&index).is_some();
        let removed_slice = self.node_image_overrides_slice.remove(&index).is_some();
        if removed_vec || removed_slice {
            self.touch();
        }
        Ok(())
    }

    /// Node-local Vec-backed override pixels (no per-call copies beyond borrow). Slice-backed
    /// nodes are read through [`Self::node_image_override_slice`]; one table owns a node.
    pub fn node_image_override(&self, index: u32) -> Option<&RuntimeImageOverride> {
        self.node_image_overrides.get(&index)
    }

    /// Node-local slice-backed override pixels, when the slice table owns the node.
    pub fn node_image_override_slice(&self, index: u32) -> Option<&RuntimeImageOverrideSlice> {
        self.node_image_overrides_slice.get(&index)
    }

    /// Effective image for a node: node-local override wins, else compiled asset.
    pub fn image_for_node(&self, index: u32) -> Option<NodeImage<'_>> {
        if let Some(entry) = self.node_image_overrides_slice.get(&index) {
            return Some((
                self.document
                    .nodes
                    .get(index as usize)
                    .and_then(|node| node.image),
                entry.width,
                entry.height,
                entry.source.as_str(),
                entry.rgba8.as_ref(),
            ));
        }
        if let Some(entry) = self.node_image_overrides.get(&index) {
            return Some((
                self.document
                    .nodes
                    .get(index as usize)
                    .and_then(|node| node.image),
                entry.width,
                entry.height,
                entry.source.as_str(),
                entry.rgba8.as_slice(),
            ));
        }
        let asset_id = self.document.nodes.get(index as usize)?.image?;
        let asset = self.document.assets.get(asset_id as usize)?;
        Some((
            Some(asset_id),
            asset.width,
            asset.height,
            &*asset.source,
            &asset.pixels,
        ))
    }

    /// Per-node image revision: node-local counter when overridden, else legacy asset revision.
    pub fn image_revision_for_node(&self, index: u32) -> u64 {
        if let Some(entry) = self.node_image_overrides_slice.get(&index) {
            return entry.revision;
        }
        if let Some(entry) = self.node_image_overrides.get(&index) {
            return entry.revision;
        }
        let asset_id = self
            .document
            .nodes
            .get(index as usize)
            .and_then(|node| node.image);
        asset_id.map_or(0, |asset_id| self.image_revision(asset_id))
    }

    /// Revision of the node's own override (either table), `None` when the node has no override.
    /// Unlike `image_revision_for_node`, a compiled-asset node yields `None`, so it never matches
    /// a revision a projection recorded from an override paint.
    pub fn node_override_revision(&self, id: &str) -> Option<u64> {
        let index = self.node_by_id(id)?;
        self.node_image_overrides_slice
            .get(&index)
            .map(|entry| entry.revision)
            .or_else(|| {
                self.node_image_overrides
                    .get(&index)
                    .map(|entry| entry.revision)
            })
    }

    pub fn image_revision(&self, asset_id: u16) -> u64 {
        self.image_revision.get(&asset_id).copied().unwrap_or(0)
    }

    pub fn is_visible(&self, index: u32) -> bool {
        // Asked for every node of every layout and paint pass; hashing the index is wasted
        // work while nothing is hidden, which is the normal case.
        self.hidden_nodes.is_empty() || !self.hidden_nodes.contains(&index)
    }

    pub fn is_effectively_visible(&self, mut index: u32) -> bool {
        if self.hidden_nodes.is_empty() {
            return true;
        }
        loop {
            if !self.is_visible(index) {
                return false;
            }
            // A stale index (from a retained z-order or pointer target) is not visible; it must
            // not panic while hidden nodes exist.
            let Some(node) = self.document.nodes.get(index as usize) else {
                return false;
            };
            let Some(parent) = node.parent else {
                return true;
            };
            index = parent;
        }
    }

    /// [`Self::is_effectively_visible`] with `memo` holding the answers already found in this
    /// pass. A node's answer is its own visibility and its parent's answer, so each walk stops at
    /// the first memoized ancestor, and every node it passed takes the same answer. Across one
    /// pass the ancestor chains are walked once, not once per node. The memo is valid for one
    /// document state only.
    pub fn is_effectively_visible_memo(&self, index: u32, memo: &mut FastMap<u32, bool>) -> bool {
        if self.hidden_nodes.is_empty() {
            return true;
        }
        let nodes = &self.document.nodes;
        // Pass 1: the answer, and how many nodes the walk passes (visible, each with a parent).
        let mut cur = index;
        let mut passed = 0usize;
        let value = loop {
            if let Some(&known) = memo.get(&cur) {
                break known;
            }
            if !self.is_visible(cur) {
                break false;
            }
            let Some(node) = nodes.get(cur as usize) else {
                break false;
            };
            let Some(parent) = node.parent else {
                break true;
            };
            // A chain longer than the node list repeats a node: a cycle, which is not visible.
            if passed == nodes.len() {
                break false;
            }
            passed += 1;
            cur = parent;
        };
        // Pass 2: the passed nodes are visible and share the answer the walk ended with.
        let mut cur = index;
        for _ in 0..passed {
            memo.insert(cur, value);
            let Some(parent) = nodes.get(cur as usize).and_then(|node| node.parent) else {
                break;
            };
            cur = parent;
        }
        value
    }
}
