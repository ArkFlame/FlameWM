use super::*;
use crate::hash::{FastMap, FastSet};
use crate::layout::LayoutResult;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Deepest parent/child nesting `validate` accepts. Layout and measure recurse
/// per nesting level, so a decoded document must not be able to exhaust the
/// thread stack; 256 leaves a wide margin over shipped UI trees.
const MAX_DOCUMENT_DEPTH: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Element,
    Text,
    Image,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompiledNode {
    pub kind: NodeKind,
    pub parent: Option<u32>,
    pub first_child: Option<u32>,
    pub next_sibling: Option<u32>,
    pub id: Cow<'static, str>,
    pub action: Cow<'static, str>,
    pub text: Cow<'static, str>,
    pub image: Option<u16>,
    /// Shared: decoded documents reuse one allocation for every node with identical style bytes.
    pub style: Arc<Style>,
    /// Shared and optional: most nodes have no interaction styles.
    pub hover_style: Option<Arc<Style>>,
    pub active_style: Option<Arc<Style>>,
    /// Applied while keyboard focus sits on this node (`:focus-visible`).
    pub focus_style: Option<Arc<Style>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColorVariable {
    pub name: Cow<'static, str>,
    pub default: Color,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageAsset {
    pub source: Cow<'static, str>,
    pub width: u32,
    pub height: u32,
    /// Straight (non-premultiplied) RGBA8 pixels in row-major order.
    /// Opaque PPM build inputs convert to alpha=255 at compile time.
    /// Borrowed from the embedded document bytes when decoded with `decode_static`.
    pub pixels: Cow<'static, [u8]>,
}

impl ImageAsset {
    #[must_use]
    pub fn is_fully_opaque(&self) -> bool {
        flamewm_image_core::rgba8_fully_opaque(&self.pixels)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompiledDocument {
    pub source_fingerprint: u64,
    pub root: u32,
    pub variables: Vec<ColorVariable>,
    pub assets: Vec<ImageAsset>,
    pub nodes: Vec<CompiledNode>,
}

impl CompiledDocument {
    pub fn validate(&self) -> Result<(), String> {
        const UNKNOWN: u32 = u32::MAX;
        if self.nodes.is_empty() {
            return Err("compiled document has no nodes".to_string());
        }
        if self.root as usize >= self.nodes.len() {
            return Err("root index is outside node table".to_string());
        }
        if self.assets.len() > u16::MAX as usize {
            return Err("compiled document has too many image assets".to_string());
        }
        for (index, asset) in self.assets.iter().enumerate() {
            if asset.width == 0 || asset.height == 0 {
                return Err(format!("image asset {index} has zero dimensions"));
            }
            let expected = asset
                .width
                .checked_mul(asset.height)
                .and_then(|pixels| pixels.checked_mul(4))
                .ok_or_else(|| format!("image asset {index} dimensions overflow"))?
                as usize;
            if asset.pixels.len() != expected {
                return Err(format!(
                    "image asset {index} has {} bytes; expected {expected}",
                    asset.pixels.len()
                ));
            }
        }
        for (index, node) in self.nodes.iter().enumerate() {
            for (field, link) in [
                ("parent", node.parent),
                ("first_child", node.first_child),
                ("next_sibling", node.next_sibling),
            ] {
                if let Some(link) = link.filter(|&link| link as usize >= self.nodes.len()) {
                    return Err(format!("node {index} has invalid {field} index {link}"));
                }
            }
            if let Some(asset) = node.image {
                if asset as usize >= self.assets.len() {
                    return Err(format!(
                        "node {index} references invalid image asset {asset}"
                    ));
                }
                if node.kind != NodeKind::Image {
                    return Err(format!(
                        "node {index} has image data but is not an image node"
                    ));
                }
            }
            if node.kind == NodeKind::Image && node.image.is_none() {
                return Err(format!("image node {index} has no image asset"));
            }
            if node.first_child == Some(index as u32) {
                return Err(format!("node {index} is its own first child"));
            }
        }

        // Parent-chain cycle and depth check. Links are stored as explicit
        // indexes and decoded without consistency checks, so walk each parent
        // chain with a node-count step bound; a repeated node overruns it.
        // Depths are memoized so every node is walked at most once.
        let mut depths = vec![UNKNOWN; self.nodes.len()];
        for start in 0..self.nodes.len() {
            if depths[start] != UNKNOWN {
                continue;
            }
            let mut cursor = start;
            let mut hops = 0usize;
            let anchor_depth = loop {
                let known = depths[cursor];
                if known != UNKNOWN {
                    break known;
                }
                match self.nodes[cursor].parent {
                    Some(parent) => {
                        hops += 1;
                        if hops > self.nodes.len() {
                            return Err(format!("node {start} parent chain contains a cycle"));
                        }
                        cursor = parent as usize;
                    }
                    None => break 0,
                }
            };
            let depth = anchor_depth.saturating_add(hops as u32);
            if depth > MAX_DOCUMENT_DEPTH {
                return Err(format!(
                    "node {start} exceeds maximum document depth {MAX_DOCUMENT_DEPTH}"
                ));
            }
            let mut cursor = start;
            let mut remaining = depth;
            while depths[cursor] == UNKNOWN {
                depths[cursor] = remaining;
                match self.nodes[cursor].parent {
                    Some(parent) => {
                        remaining = remaining.saturating_sub(1);
                        cursor = parent as usize;
                    }
                    None => break,
                }
            }
        }

        // Layout, measure, paint and the other walkers recurse over
        // `first_child` and `next_sibling`, and the parent-chain check above
        // does not bound those links. Walk the tree from `root` with an
        // explicit stack: each node may be entered once (a repeat is a shared
        // child or a cycle), a child's `parent` must name the node whose child
        // list reaches it, and depth is capped before any recursive consumer
        // runs. Nodes unreachable from `root` are never walked from the root.
        let root = self.root as usize;
        if self.nodes[root].parent.is_some() {
            return Err("root node has a parent".to_string());
        }
        let mut entered = vec![false; self.nodes.len()];
        entered[root] = true;
        let mut pending = vec![(root, 0u32)];
        while let Some((parent, depth)) = pending.pop() {
            let child_depth = depth + 1;
            let mut child = self.nodes[parent].first_child;
            while let Some(index) = child {
                let index = index as usize;
                if std::mem::replace(&mut entered[index], true) {
                    return Err(format!("node {index} is reachable more than once"));
                }
                if self.nodes[index].parent != Some(parent as u32) {
                    return Err(format!(
                        "node {index} is listed under node {parent} but its parent differs"
                    ));
                }
                if child_depth > MAX_DOCUMENT_DEPTH {
                    return Err(format!(
                        "node {index} exceeds maximum document depth {MAX_DOCUMENT_DEPTH}"
                    ));
                }
                pending.push((index, child_depth));
                child = self.nodes[index].next_sibling;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GeometryOverride {
    pub left: Option<f32>,
    pub top: Option<f32>,
    pub width: Option<f32>,
    pub height: Option<f32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RuntimeStyleOverride {
    pub background: Option<ColorValue>,
    /// Background used while the pointer is over this node.
    pub hover_background: Option<ColorValue>,
    pub color: Option<ColorValue>,
    pub border_color: Option<ColorValue>,
    pub border_radius: Option<f32>,
    /// Per-node padding override (all four edges), replacing the compiled style padding.
    pub padding: Option<Edges>,
    pub opacity: Option<f32>,
    pub flex_direction: Option<FlexDirection>,
    pub font_size: Option<f32>,
    pub font_weight: Option<u16>,
    pub overflow_x: Option<Overflow>,
    pub overflow_y: Option<Overflow>,
}

impl RuntimeStyleOverride {
    /// True when no field carries an override; such entries are pruned so the
    /// per-node override map only holds nodes that actually differ.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.background.is_none()
            && self.hover_background.is_none()
            && self.color.is_none()
            && self.border_color.is_none()
            && self.border_radius.is_none()
            && self.padding.is_none()
            && self.opacity.is_none()
            && self.flex_direction.is_none()
            && self.font_size.is_none()
            && self.font_weight.is_none()
            && self.overflow_x.is_none()
            && self.overflow_y.is_none()
    }
}

/// Family chosen for one element's text. `requested` is what the caller last asked for, so a repeat
/// request is a no-op and never runs `fc-match` again; `family` is `None` when fontconfig did not
/// resolve the request, and the text then keeps the document family.
#[derive(Clone, Debug, PartialEq)]
pub struct TextFamilySlot {
    pub requested: String,
    pub family: Option<crate::glyphs::FamilyId>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeImageOverride {
    pub source: String,
    pub width: u32,
    pub height: u32,
    pub rgba8: Arc<Vec<u8>>,
    pub revision: u64,
}

/// Slice-backed twin of [`RuntimeImageOverride`]: identical width/height/revision semantics,
/// but the pixels are an `Arc<[u8]>` so a resolver raster already held as `Arc<[u8]>` reaches the
/// document without a copy. A node owns at most one override: inserting into either table removes
/// the node from the other, so the effective image and revision have a single owner per node (the
/// slice table is read first if both ever hold an entry).
#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeImageOverrideSlice {
    pub source: String,
    pub width: u32,
    pub height: u32,
    pub rgba8: Arc<[u8]>,
    pub revision: u64,
}

/// Determinate progress painted over a node's own background: a bar of `color` covering the
/// left `fraction` of the node's box, drawn after the background and before the node's children.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProgressFill {
    /// Filled share of the node width, `0.0..=1.0`.
    pub fraction: f32,
    pub color: Color,
}

/// Key of the document-owned layout memo: the layout-relevant revisions, the viewport, and the
/// text measure that widths came from. Any change misses the memo, so a stale layout is never read.
/// The measure matters: a layout measured by the fallback (before Xft is installed, or in a callback
/// outside the paint scope) must not be served where the paint scope measures.
///
/// Viewport equality is by `==` or exact bits, not derived `f32` equality alone: a NaN
/// viewport (a malformed caller extent) is unequal to itself under `==`, so a derived key
/// would miss on every `cached_layout` call and force a full compute each time. Same-bits
/// NaN now hits the memo; different NaN payloads still miss, and `-0.0 == 0.0` still hits,
/// matching the layouts those extents produce. `of` additionally canonicalizes any NaN
/// payload to `f32::NAN` and `-0.0` to `0.0`, so keys built through `of` compare equal
/// across payload/sign spellings of the same extent. This extends hit semantics only; it
/// never equates distinct finite extents, so a stale layout cannot be read.
#[derive(Clone, Copy, Debug)]
pub struct LayoutMemoKey {
    pub layout_revision: u64,
    pub geometry_revision: u64,
    pub viewport: (f32, f32),
    pub measure: crate::text_layout::MeasureSource,
}

impl PartialEq for LayoutMemoKey {
    fn eq(&self, other: &Self) -> bool {
        self.layout_revision == other.layout_revision
            && self.geometry_revision == other.geometry_revision
            && self.measure == other.measure
            && (self.viewport.0 == other.viewport.0
                || self.viewport.0.to_bits() == other.viewport.0.to_bits())
            && (self.viewport.1 == other.viewport.1
                || self.viewport.1.to_bits() == other.viewport.1.to_bits())
    }
}

impl LayoutMemoKey {
    #[must_use]
    pub fn of(document: &RuntimeDocument, viewport: (f32, f32)) -> Self {
        fn canonical(extent: f32) -> f32 {
            if extent.is_nan() {
                f32::NAN
            } else {
                extent + 0.0
            }
        }
        Self {
            layout_revision: document.layout_revision,
            geometry_revision: document.geometry_revision,
            viewport: (canonical(viewport.0), canonical(viewport.1)),
            measure: crate::text_layout::measure_identity(),
        }
    }
}

#[derive(Clone, Debug)]
struct LayoutMemo {
    key: LayoutMemoKey,
    layout: LayoutResult,
}

/// Number of whole-document layouts the memo keeps, most recently used first. Two, so the paint
/// layout and a callback's layout (different measures) do not evict each other on every event.
const LAYOUT_MEMO_SLOTS: usize = 2;

/// Compact classification of what a batch of mutations changed, reported by the document
/// (the canonical owner of the change counters).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutChange {
    /// No tracked change at all.
    Unchanged,
    /// Paint-only change: retained layout is still valid.
    Paint,
    /// Isolated geometry change: retained layout can be patched in place.
    Geometry,
    /// Layout-affecting change: a full compute is required.
    Structure,
}

/// Snapshot of the change counters, taken before a batch of mutations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChangeMark {
    revision: u64,
    layout_revision: u64,
    geometry_revision: u64,
    font_revision: u64,
}

/// Exact snapshot of every document-owned input that changes text metrics: the global font
/// family, size offset, bold default, UI scale, text scale, and each per-element text family slot
/// (requested name and resolved family). Layout measures a family-chosen run in that face (see
/// `layout_styled_in`), so the slots are metric inputs. `set_ui_font_family` bumps no
/// `layout_revision`, so the memo and the isolated-geometry patch path compare this snapshot
/// directly and recompute on a mismatch instead of reusing stale glyph advances. Exact stored values
/// replace a hash fingerprint: a crafted name cannot collide into stale metrics. The single
/// snapshot lives in `layout_font_state` and backs both validity checks, so it is built only
/// when stored (a layout recompute or a refused patch), never cloned into the memo, and
/// validity checks compare against it without allocating (see `font_layout_matches`). A
/// refused patch stores the current snapshot and drops the memo, so a layout measured under
/// older fonts can never validate against the updated snapshot.
#[derive(Clone, Debug, PartialEq)]
struct FontLayoutState {
    ui_font_family: String,
    size_offset_bits: u32,
    bold: bool,
    scale_bits: u32,
    text_scale_bits: u32,
    text_families: BTreeMap<u32, TextFamilySlot>,
}

/// Cloning is derived, so memo-adjacent interior state is copied per document, never shared:
/// the `Cell`s (`live_viewport`, `font_stamp_cache`) copy their values, the `RefCell`s
/// (`layout_patch`, `layout_memo`, `layout_font_state`) deep-copy their contents (including
/// `LayoutMemo`'s `Vec`-backed `LayoutResult`), and `font_stamp_cache` stays valid only
/// alongside the copied `font_revision` it was keyed on. Mutating a clone's memo therefore
/// cannot invalidate or rewrite the source. The only shared allocations are the immutable
/// `Arc<Style>`s in `document` and the `Arc<Vec<u8>>`/`Arc<[u8]>` image overrides, none of
/// which is mutated through the `Arc` here, so sharing them cannot diverge document state.
/// A window backdrop change requested by the UI and not yet taken by the render loop.
#[derive(Clone, Debug, PartialEq)]
pub enum WindowBackdropRequest {
    /// Remove the installed backdrop.
    Remove,
    /// Install or replace the backdrop with this spec.
    Install(crate::backdrop::WindowBackdrop),
}

#[derive(Clone, Debug)]
pub struct RuntimeDocument {
    pub document: CompiledDocument,
    pub variable_values: Vec<Color>,
    pub text_overrides: FastMap<u32, String>,
    pub(super) hidden_nodes: FastSet<u32>,
    /// Keyboard focus node; the render path mirrors it into `InteractionState::focus`.
    pub(super) focus: Option<u32>,
    /// Logical window extent of the last layout (see `set_live_viewport`/`cached_layout`).
    live_viewport: std::cell::Cell<Option<(f32, f32)>>,
    /// Window backdrop change requested by the UI after window creation: `Some(None)` removes it,
    /// `Some(Some(spec))` installs or replaces it. The X11 loop takes it after the same reactor turn.
    pub(super) pending_window_backdrop: Option<WindowBackdropRequest>,
    /// Set by the UI to close its own window, as the WM close request does. Taken by the X11 loop.
    pub(super) pending_close: bool,
    /// Window title the UI asked for. Taken by the X11 loop, which writes it only when it differs from the title set.
    pub(super) pending_window_title: Option<String>,
    pub(super) image_revision: FastMap<u16, u64>,
    /// Last image revision issued by this document (or its predecessor, see
    /// `continue_counters_from`). Every node-local override write takes a fresh value, so a
    /// (node, revision) pair is never reused, even after a clear drops the node's entry.
    pub(super) image_revision_counter: u64,
    pub(super) node_image_overrides: FastMap<u32, RuntimeImageOverride>,
    /// Slice-backed twin of `node_image_overrides`; mutually exclusive per node.
    pub(super) node_image_overrides_slice: FastMap<u32, RuntimeImageOverrideSlice>,
    pub(super) geometry_overrides: FastMap<u32, GeometryOverride>,
    pub(super) style_overrides: FastMap<u32, RuntimeStyleOverride>,
    /// Subtree alpha per node (see `set_group_opacity`); absent means 1.0.
    pub(super) group_opacity: FastMap<u32, f32>,
    /// Product of `group_opacity` over each node and its ancestors, one entry per node. Rebuilt by
    /// `set_group_opacity`; empty when no group opacity is set.
    pub(super) group_factors: Vec<f32>,
    pub(super) node_backdrops: FastMap<u32, u8>,
    /// The visual surface inside an HTML body, when explicitly projected.
    pub(super) surface_root: Option<u32>,
    /// Runtime progress fill per node (see `set_progress_fill`).
    pub(super) progress_fills: FastMap<u32, ProgressFill>,
    /// Per-element font family (Settings preview). Keyed by the element node index.
    pub(super) text_families: BTreeMap<u32, TextFamilySlot>,
    pub(super) z_index_overrides: FastMap<u32, i32>,
    pub(super) scroll_offsets: FastMap<u32, ScrollState>,
    pub(super) pending_damage: SurfaceDamage,
    /// Node-tracked changes for `take_incremental_damage`; `full` latches untracked mutations.
    pub(super) dirty: DirtyTracker,
    pub(super) revision: u64,
    /// Bumped only by mutations that can change layout (text, size, visibility, position,
    /// scroll, fonts, ...). Paint-only mutations (colors) bump `revision` but not this.
    pub(super) layout_revision: u64,
    /// Bumped by isolated geometry overrides only. Retained layout is patched in place for these
    /// (see `patch_layout`), so `layout_revision` stays put.
    pub(super) geometry_revision: u64,
    /// Bumped by every setter that mutates a `font_layout_stamp` input (UI family, size
    /// offset, bold, scale, per-element text families), including the ones that bump no other
    /// revision (`set_ui_font_family`, `set_text_family`).
    /// Keys the cached stamp:
    /// a stamp computed at any other revision is recomputed from the live fields.
    pub(super) font_revision: u64,
    /// Isolated geometry nodes moved since the last layout sync (`LayoutEngine::compute` or a
    /// successful `patch_layout`). `None` means a layout-affecting change happened and a full
    /// compute is required.
    ///
    /// Post-refusal lifecycle: a font-refused `patch_layout` sets this to `None`, so no
    /// geometry move can refill it (`touch_node`/`touch_isolated_box` insert only into a
    /// `Some` set; the isolated-box caller falls back to a layout invalidation instead).
    /// Only a full `LayoutEngine::compute` re-arms `Some(empty)`, at its start, under the
    /// then-current fonts; refill during that compute is impossible because the recording
    /// helpers take `&mut self` while compute holds `&self`. A patch can therefore never
    /// apply moves recorded after a refusal to a layout measured before it.
    pub(crate) layout_patch: RefCell<Option<BTreeSet<u32>>>,
    /// Whole-document layouts reused across views while `LayoutMemoKey` is unchanged. Views are
    /// recreated per callback, so the memo belongs to the document, not the view. Slot 0 is the most
    /// recently used. Every slot was measured under the fonts in `layout_font_state`.
    layout_memo: RefCell<[Option<LayoutMemo>; LAYOUT_MEMO_SLOTS]>,
    /// The single exact font snapshot: recorded at the start of every full compute
    /// (`begin_layout_pass`), or stored by a font-refused `patch_layout` (which also drops
    /// `layout_memo`); `None` when unknown (fresh or replaced document), which both paths treat
    /// as needing a full compute.
    layout_font_state: RefCell<Option<FontLayoutState>>,
    /// Cached `(font_revision, font_layout_stamp)` pair. `None` until the first stamp or after
    /// `continue_counters_from` resets it. Clone copies it together with `font_revision`
    /// (derived `Clone`), so a clone shares the stamp value only while the revision matches.
    /// Thread confinement is unchanged by this cache: `live_viewport` above is already a
    /// `Cell` and `layout_patch`/`layout_memo`/`layout_font_state` are `RefCell`s, so
    /// `RuntimeDocument` was already `!Sync`; a `Cell<Option<(u64, u64)>>` is `Send`, so
    /// `Send` is unchanged too. Every production write to a stamp input (`ui_font_family`,
    /// `ui_font_size_offset`, `ui_font_bold`, `ui_scale`) goes through a
    /// setter that calls `bump_font_revision`; `new`/`continue_counters_from` start from a
    /// reset cache. Do not add `Arc`/`Mutex` sharing of a document to rely on `Sync`.
    font_stamp_cache: std::cell::Cell<Option<(u64, u64)>>,
    /// Node indices with non-empty ids, sorted by id. Keys live in `nodes`, not duplicated here.
    pub(super) id_index: Vec<u32>,
    /// Variable indices sorted by (name, index). Keys live in `document.variables`.
    pub(super) variable_index: Vec<u16>,
    pub(super) ui_font_family: String,
    pub(super) ui_font_size_offset: f32,
    pub(super) ui_font_bold: bool,
    /// Multiplier on every computed font size (1.0 = unchanged); the shell's text-size setting.
    pub(super) ui_text_scale: f32,
    /// Global text-shadow gate; off suppresses every text shadow at paint time.
    pub(super) ui_text_shadow: bool,
    pub(super) ui_scale: f32,
    /// Node-local accessibility attributes (`aria-label`, `aria-checked`, ...). Not painted, so
    /// they bump `revision` without damage; the accessibility tree reads them back by node.
    pub(super) attribute_overrides: FastMap<u32, BTreeMap<String, String>>,
}

/// Sorted node and variable indexes for `document`; the keys stay in `document`, only indices
/// are stored here.
fn build_indexes(document: &CompiledDocument) -> (Vec<u32>, Vec<u16>) {
    let nodes = &document.nodes;
    let mut id_index: Vec<u32> = (0..nodes.len() as u32)
        .filter(|&index| !nodes[index as usize].id.is_empty())
        .collect();
    id_index.sort_by(|&a, &b| {
        (*nodes[a as usize].id)
            .cmp(&*nodes[b as usize].id)
            .then(a.cmp(&b))
    });
    id_index.shrink_to_fit();
    let variables = &document.variables;
    let mut variable_index: Vec<u16> = (0..variables.len() as u16).collect();
    variable_index.sort_by(|&a, &b| {
        (*variables[a as usize].name)
            .cmp(&*variables[b as usize].name)
            .then(a.cmp(&b))
    });
    (id_index, variable_index)
}

impl RuntimeDocument {
    /// The compiled document this runtime projects and paints.
    #[must_use]
    pub fn compiled(&self) -> &CompiledDocument {
        &self.document
    }

    pub fn new(document: CompiledDocument) -> Result<Self, String> {
        document.validate()?;
        let runtime = Self::from_validated(document);
        if let Some(pair) = runtime.id_index.windows(2).find(|pair| {
            runtime.document.nodes[pair[0] as usize].id
                == runtime.document.nodes[pair[1] as usize].id
        }) {
            return Err(format!(
                "duplicate runtime id '{}'",
                runtime.document.nodes[pair[1] as usize].id
            ));
        }
        Ok(runtime)
    }

    /// Builds the runtime projection for an already validated compiled document.
    fn from_validated(document: CompiledDocument) -> Self {
        let (id_index, variable_index) = build_indexes(&document);
        let variable_values = document
            .variables
            .iter()
            .map(|variable| variable.default)
            .collect();
        Self {
            document,
            variable_values,
            text_overrides: FastMap::default(),
            hidden_nodes: FastSet::default(),
            focus: None,
            pending_window_backdrop: None,
            live_viewport: std::cell::Cell::new(None),
            pending_close: false,
            pending_window_title: None,
            image_revision: FastMap::default(),
            image_revision_counter: 0,
            node_image_overrides: FastMap::default(),
            node_image_overrides_slice: FastMap::default(),
            geometry_overrides: FastMap::default(),
            style_overrides: FastMap::default(),
            group_opacity: FastMap::default(),
            group_factors: Vec::new(),
            node_backdrops: FastMap::default(),
            surface_root: None,
            progress_fills: FastMap::default(),
            text_families: BTreeMap::default(),
            z_index_overrides: FastMap::default(),
            scroll_offsets: FastMap::default(),
            pending_damage: SurfaceDamage::Full,
            dirty: DirtyTracker {
                full: true,
                ..DirtyTracker::default()
            },
            revision: 0,
            layout_revision: 0,
            geometry_revision: 0,
            font_revision: 0,
            layout_patch: RefCell::new(None),
            layout_memo: RefCell::new([None, None]),
            layout_font_state: RefCell::new(None),
            font_stamp_cache: std::cell::Cell::new(None),
            id_index,
            variable_index,
            ui_font_family: "Liberation Sans".to_string(),
            ui_font_size_offset: 0.0,
            ui_font_bold: false,
            ui_text_scale: 1.0,
            ui_text_shadow: true,
            ui_scale: 1.0,
            attribute_overrides: FastMap::default(),
        }
    }

    /// Keyboard focus node owned by the window's focus owner (`None` when unfocused).
    pub fn focus(&self) -> Option<u32> {
        self.focus
    }

    /// Stores the keyboard focus node. Callers validate focusability; the render path only mirrors it.
    /// An actual move is interaction-only: it changes the focus ring at paint time but never a box,
    /// so it bumps the paint revision (not `layout_revision`). Reporting `Paint` instead of
    /// `Unchanged` also keeps a surface's retained layout memo: callers that drop the memo on an
    /// unchanged batch would otherwise re-lay-out the whole document for a paint-only focus move.
    pub fn set_focus(&mut self, focus: Option<u32>) {
        if self.focus == focus {
            return;
        }
        self.focus = focus;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Logical window extent the document was last laid out at: recorded by the render path
    /// (`set_live_viewport`, before a direct compute) and by `cached_layout` (its passed
    /// viewport). Read by UI routing (keyboard reveal, `document_space_extent` fallback) so
    /// it measures the same boxes the user sees; keeping `cached_layout` in sync prevents a
    /// stale pre-resize extent from feeding that fallback after a layout at a new extent.
    #[must_use]
    pub fn live_viewport(&self) -> Option<(f32, f32)> {
        self.live_viewport.get()
    }

    /// Records the logical window extent for the layout about to be computed. Render-owned.
    pub fn set_live_viewport(&self, extent: (f32, f32)) {
        self.live_viewport.set(Some(extent));
    }

    /// Requests a window backdrop change (`None` removes it). The render path compares it with the
    /// installed spec, so a request for the same spec repaints nothing.
    pub fn request_window_backdrop(&mut self, spec: Option<crate::backdrop::WindowBackdrop>) {
        self.pending_window_backdrop = Some(match spec {
            Some(spec) => WindowBackdropRequest::Install(spec),
            None => WindowBackdropRequest::Remove,
        });
    }

    /// Asks the window loop to close this window, through the same path as `WM_DELETE_WINDOW`.
    pub fn request_close(&mut self) {
        self.pending_close = true;
    }

    /// Takes the close request, if any.
    pub fn take_close_request(&mut self) -> bool {
        std::mem::take(&mut self.pending_close)
    }

    /// Asks the X11 loop to set this window's title (`_NET_WM_NAME` and `WM_NAME`). A repeated request
    /// for the title already pending stores nothing new.
    pub fn request_window_title(&mut self, title: &str) {
        if self.pending_window_title.as_deref() != Some(title) {
            self.pending_window_title = Some(title.to_owned());
        }
    }

    /// Takes the pending window title request, if any.
    pub fn take_window_title(&mut self) -> Option<String> {
        self.pending_window_title.take()
    }

    /// Takes the pending backdrop request, if any.
    pub fn take_window_backdrop(&mut self) -> Option<WindowBackdropRequest> {
        self.pending_window_backdrop.take()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Snapshots the change counters before a batch of mutations; pair with
    /// [`Self::change_since`].
    #[must_use]
    pub fn change_mark(&self) -> ChangeMark {
        ChangeMark {
            revision: self.revision,
            layout_revision: self.layout_revision,
            geometry_revision: self.geometry_revision,
            font_revision: self.font_revision,
        }
    }

    /// Classifies the tracked mutations since `mark`. The document is the canonical owner of
    /// these counters, so callers keep one invalidation rule instead of re-deriving it from
    /// individual revisions. `Structure` also covers font changes: they move text metrics
    /// without necessarily bumping `layout_revision`.
    #[must_use]
    pub fn change_since(&self, mark: ChangeMark) -> LayoutChange {
        if self.layout_revision != mark.layout_revision || self.font_revision != mark.font_revision
        {
            LayoutChange::Structure
        } else if self.geometry_revision != mark.geometry_revision {
            LayoutChange::Geometry
        } else if self.revision != mark.revision {
            LayoutChange::Paint
        } else {
            LayoutChange::Unchanged
        }
    }

    /// Starts this document's change counters past `previous`, so revision-keyed caches cannot
    /// match a document that replaced `previous` in the same window.
    pub fn continue_counters_from(&mut self, previous: &Self) {
        // Wrapping like every other counter bump: a u64::MAX predecessor must not panic a
        // debug build.
        self.revision = previous.revision.wrapping_add(1);
        self.layout_revision = previous.layout_revision.wrapping_add(1);
        self.geometry_revision = previous.geometry_revision.wrapping_add(1);
        self.font_revision = previous.font_revision.wrapping_add(1);
        // Image revisions keep counting from the predecessor, so an override of the new document
        // never repeats a (node, revision) pair the old document already painted.
        self.image_revision_counter = previous.image_revision_counter;
        // The counters now belong to a different document; drop any memo computed for the old one.
        *self.layout_memo.get_mut() = [None, None];
        *self.layout_font_state.get_mut() = None;
        // Force the next stamp to recompute from this document's live font fields.
        self.font_stamp_cache.set(None);
    }

    /// Replaces the compiled document with `next`, adopting a fresh runtime projection exactly
    /// as constructing a document for it would: every node-local override (image, text,
    /// geometry, style, visibility, scroll, ...), derived index and memo is dropped, so nothing
    /// keyed by the old document's node indices can leak into the new one. The change counters
    /// continue from the replaced document, so revision-keyed caches cannot match it.
    ///
    /// `next` must come from an already validated [`RuntimeDocument`] (its `document` field),
    /// so it is not revalidated here.
    pub fn replace_compiled_document(&mut self, next: CompiledDocument) {
        let previous = std::mem::replace(self, Self::from_validated(next));
        self.continue_counters_from(&previous);
    }

    /// Whether the current font inputs exactly equal a stored snapshot, without allocating:
    /// strings compare by length then bytes and each per-element slot by exact equality.
    /// Paint-only inputs (colors, text shadow) are excluded, so they keep the memo.
    fn font_layout_matches(&self, stored: &FontLayoutState) -> bool {
        stored.ui_font_family == self.ui_font_family
            && stored.size_offset_bits == self.ui_font_size_offset.to_bits()
            && stored.bold == self.ui_font_bold
            && stored.scale_bits == self.ui_scale.to_bits()
            && stored.text_scale_bits == self.ui_text_scale.to_bits()
            && stored.text_families.len() == self.text_families.len()
            && stored
                .text_families
                .iter()
                .all(|(index, slot)| self.text_families.get(index) == Some(slot))
    }

    /// Snapshots the current font inputs for storage. Callers take this only when a state is
    /// actually stored (layout recompute or refused patch), never on a memo hit.
    fn font_layout_state(&self) -> FontLayoutState {
        FontLayoutState {
            ui_font_family: self.ui_font_family.clone(),
            size_offset_bits: self.ui_font_size_offset.to_bits(),
            bold: self.ui_font_bold,
            scale_bits: self.ui_scale.to_bits(),
            text_scale_bits: self.ui_text_scale.to_bits(),
            text_families: self
                .text_families
                .iter()
                .map(|(index, slot)| (*index, slot.clone()))
                .collect(),
        }
    }

    /// Cheap fingerprint of the current font inputs. The hash is cached against
    /// `font_revision` (bumped by every setter that mutates a stamp input, including the
    /// untracked `set_ui_font_family`), so repeat calls with unchanged fonts return the stored
    /// stamp and any font setter forces one recompute from the live fields. The hash algorithm
    /// and its inputs are unchanged, so stamp values are identical to the uncached computation
    /// for the same inputs. Per-element text families are stamp inputs: they change the advances
    /// a run is measured with. Callers that retain a layout across frames (the X11 render path
    /// and the UI surface runtime) put this stamp in their validity key: `set_ui_font_family`
    /// bumps no revision, so without it a font-only change would reuse a layout measured under
    /// the old fonts and never reach the exact snapshot checks in
    /// `cached_layout`/`patch_layout`. The stamp is computed from the live fields, never from
    /// the stored snapshot, so it also changes when no snapshot exists yet (the direct-compute
    /// path leaves the store empty). Strings enter with their lengths, so concatenation
    /// cannot alias. A hash collision would only wrongly reuse a retained layout; the exact
    /// snapshot checks still run whenever the key misses.
    #[must_use]
    pub fn font_layout_stamp(&self) -> u64 {
        fn mix(hash: &mut u64, bytes: &[u8]) {
            for byte in bytes {
                *hash ^= u64::from(*byte);
                *hash = hash.wrapping_mul(0x100_0000_01b3);
            }
        }
        fn mix_str(hash: &mut u64, value: &str) {
            mix(hash, &(value.len() as u64).to_le_bytes());
            mix(hash, value.as_bytes());
        }
        if let Some((cached_revision, stamp)) = self.font_stamp_cache.get()
            && cached_revision == self.font_revision
        {
            return stamp;
        }
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        mix_str(&mut hash, &self.ui_font_family);
        mix(&mut hash, &self.ui_font_size_offset.to_bits().to_le_bytes());
        mix(&mut hash, &[u8::from(self.ui_font_bold)]);
        mix(&mut hash, &self.ui_scale.to_bits().to_le_bytes());
        mix(&mut hash, &self.ui_text_scale.to_bits().to_le_bytes());
        // `text_families` is a `BTreeMap`, so iteration is already in ascending index order.
        mix(&mut hash, &(self.text_families.len() as u64).to_le_bytes());
        for (index, slot) in &self.text_families {
            mix(&mut hash, &index.to_le_bytes());
            mix_str(&mut hash, &slot.requested);
            match &slot.family {
                Some(family) => {
                    mix(&mut hash, &[1]);
                    mix_str(&mut hash, family.name());
                }
                None => mix(&mut hash, &[0]),
            }
        }
        self.font_stamp_cache.set(Some((self.font_revision, hash)));
        hash
    }

    /// Marks every `font_layout_stamp` input as potentially changed: the next stamp call
    /// recomputes from the live fields instead of returning the cached value. Setters that
    /// already bump `layout_revision` call this too, so the cache stays correct even where
    /// the revision bump alone would have invalidated downstream layout keys.
    ///
    /// The whole-document memo is dropped here too. A font-only setter bumps no layout revision,
    /// so a slot measured under the old fonts would otherwise still match its key; a later full
    /// compute re-stores the font snapshot (`begin_layout_pass`), which would then validate that
    /// stale slot. This runs with `&mut self`, so no memo borrow can be outstanding.
    pub(super) fn bump_font_revision(&mut self) {
        self.font_revision = self.font_revision.wrapping_add(1);
        *self.layout_memo.get_mut() = [None, None];
    }

    /// Revision of the layout-relevant document state. Retained layout is valid while this is
    /// unchanged; paint-only mutations leave it alone.
    pub fn layout_revision(&self) -> u64 {
        self.layout_revision
    }

    pub fn geometry_revision(&self) -> u64 {
        self.geometry_revision
    }

    /// Whole-document layout at `viewport`, computed at most once per (`layout_revision`,
    /// `geometry_revision`, viewport, measure) and exact font state. The memo is owned by the
    /// document, so views recreated for every callback reuse the same pass; any revision change,
    /// measure change, font change or document replacement misses it. A hit allocates nothing:
    /// validity is an exact comparison against the stored snapshot.
    #[must_use]
    pub fn cached_layout(&self, viewport: (f32, f32)) -> std::cell::Ref<'_, LayoutResult> {
        let key = LayoutMemoKey::of(self, viewport);
        {
            let mut memos = self.layout_memo.borrow_mut();
            let fonts_match = self
                .layout_font_state
                .borrow()
                .as_ref()
                .is_some_and(|stored| self.font_layout_matches(stored));
            // A slot measured under older fonts never hits, and is dropped below before the
            // snapshot is replaced, so it cannot validate against the new snapshot later.
            let hit = if fonts_match {
                memos
                    .iter()
                    .position(|memo| memo.as_ref().is_some_and(|memo| memo.key == key))
            } else {
                None
            };
            match hit {
                Some(0) => {}
                Some(index) => memos.swap(0, index),
                None => {
                    let font_layout_state = self.font_layout_state();
                    // Reuse the least recently used layout's vectors: `compute_with` overwrites every
                    // field, so the result is identical while boxes/contents/z-order keep
                    // their capacity across recomputes.
                    // The newest entry becomes the second one unless its fonts are stale.
                    let newest = memos[0].take().filter(|_| fonts_match);
                    let mut layout = memos[1]
                        .take()
                        .map_or_else(LayoutResult::default, |memo| memo.layout);
                    memos[1] = newest;
                    crate::layout::LayoutEngine::compute_with(
                        self,
                        viewport.0,
                        viewport.1,
                        crate::InteractionState::default(),
                        &mut layout,
                    );
                    memos[0] = Some(LayoutMemo { key, layout });
                    *self.layout_font_state.borrow_mut() = Some(font_layout_state);
                }
            }
        }
        // The returned layout is at `viewport` on both paths (fresh compute or memo hit
        // keyed by it), so record it: otherwise a layout at a new extent after a surface
        // resize would leave the pre-resize cell value for `live_viewport` consumers
        // (extent fallback) until the render path next calls `set_live_viewport`.
        self.live_viewport.set(Some(viewport));
        std::cell::Ref::map(self.layout_memo.borrow(), |memos| {
            &memos[0]
                .as_ref()
                .expect("layout memo was just filled")
                .layout
        })
    }

    pub(super) fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        *self.layout_patch.get_mut() = None;
        self.pending_damage = self.pending_damage.merge(SurfaceDamage::Full);
        self.dirty.full = true;
    }

    /// Starts a full layout pass: no isolated geometry move is pending against it, and the exact
    /// font snapshot records the inputs the pass measures under so a later patch can prove fonts
    /// did not change between the full compute and the patch.
    pub(crate) fn begin_layout_pass(&self) {
        *self.layout_patch.borrow_mut() = Some(BTreeSet::new());
        *self.layout_font_state.borrow_mut() = Some(self.font_layout_state());
    }

    /// Patches `layout` in place for the isolated geometry moves recorded since the last sync.
    /// Returns false, leaving the layout untouched, when a full compute is required.
    pub fn patch_layout(&self, layout: &mut LayoutResult, interaction: InteractionState) -> bool {
        // A font change is untracked for `set_ui_font_family`, so it does not clear the patch
        // set; refuse to patch metrics
        // measured under different fonts and force the caller's full compute instead.
        let matches = self
            .layout_font_state
            .borrow()
            .as_ref()
            .is_some_and(|stored| self.font_layout_matches(stored));
        if !matches {
            *self.layout_font_state.borrow_mut() = Some(self.font_layout_state());
            // The single snapshot now describes the current fonts, and the caller recomputes
            // outside `cached_layout`; drop the memo measured under the older fonts so it
            // cannot validate against the updated snapshot on a later `cached_layout`.
            *self.layout_memo.borrow_mut() = [None, None];
            *self.layout_patch.borrow_mut() = None;
            return false;
        }
        let mut pending = self.layout_patch.borrow_mut();
        let Some(nodes) = pending.as_ref() else {
            return false;
        };
        if !layout.patch_isolated(self, interaction, nodes) {
            return false;
        }
        *pending = Some(BTreeSet::new());
        layout.revision = self.revision;
        true
    }

    /// Paint-only mutation (colors): invalidates paint and damage but keeps retained layout.
    /// Damage stays `Full` because no node bounds are known here.
    /// Never use for text content or other metric state: this leaves `layout_revision`,
    /// `geometry_revision` and the patch set untouched, so the layout memo would go stale.
    pub(super) fn touch_paint(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.pending_damage = self.pending_damage.merge(SurfaceDamage::Full);
        self.dirty.full = true;
    }

    /// Layout-invalidating mutation without its own damage: bumps `layout_revision` and
    /// clears the patch set (unlike `touch_paint`), so the layout memo misses and no
    /// stale text metrics survive; callers record their own damage (scroll offsets).
    pub(super) fn touch_light(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.layout_revision = self.layout_revision.wrapping_add(1);
        *self.layout_patch.get_mut() = None;
        self.dirty.full = true;
    }
}

pub type NodeImage<'a> = (Option<u16>, u32, u32, &'a str, &'a [u8]);

impl RuntimeDocument {
    pub fn node_by_id(&self, id: &str) -> Option<u32> {
        self.id_index
            .binary_search_by(|&index| (*self.document.nodes[index as usize].id).cmp(id))
            .ok()
            .map(|position| self.id_index[position])
    }

    /// Last variable with `name` wins, matching the previous map-insert semantics.
    pub(super) fn variable_by_name(&self, name: &str) -> Option<u16> {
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

#[cfg(test)]
mod layout_memo_tests {
    use super::LayoutMemoKey;

    fn key(layout_revision: u64, geometry_revision: u64, viewport: (f32, f32)) -> LayoutMemoKey {
        LayoutMemoKey {
            layout_revision,
            geometry_revision,
            viewport,
            measure: crate::text_layout::measure_identity(),
        }
    }

    #[test]
    fn same_pass_matches() {
        assert_eq!(key(3, 2, (640.0, 480.0)), key(3, 2, (640.0, 480.0)));
    }

    #[test]
    fn layout_revision_change_misses() {
        assert_ne!(key(3, 2, (640.0, 480.0)), key(4, 2, (640.0, 480.0)));
    }

    #[test]
    fn geometry_revision_change_misses() {
        assert_ne!(key(3, 2, (640.0, 480.0)), key(3, 3, (640.0, 480.0)));
    }

    #[test]
    fn viewport_change_misses() {
        assert_ne!(key(3, 2, (640.0, 480.0)), key(3, 2, (800.0, 480.0)));
    }

    /// A layout measured by the fallback (no scope) must not be served under a backend's scoped
    /// measure with the same revisions and viewport.
    #[test]
    fn measure_change_misses() {
        let fake = |text: &str, _: Option<&str>, size: f32, _weight: u16| {
            text.chars().count() as f32 * size * 0.5
        };
        let unscoped = key(3, 2, (640.0, 480.0));
        let scoped = crate::text_layout::with_measure_epoch(7, &fake, || key(3, 2, (640.0, 480.0)));
        assert_ne!(unscoped, scoped);
    }
}

#[cfg(test)]
mod child_chain_validation_tests {
    use super::*;

    fn node(parent: Option<u32>, first_child: Option<u32>) -> CompiledNode {
        CompiledNode {
            kind: NodeKind::Element,
            parent,
            first_child,
            next_sibling: None,
            id: Cow::Borrowed(""),
            action: Cow::Borrowed(""),
            text: Cow::Borrowed(""),
            image: None,
            style: Arc::new(Style::default()),
            hover_style: None,
            active_style: None,
            focus_style: None,
        }
    }

    fn document(nodes: Vec<CompiledNode>) -> CompiledDocument {
        CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes,
        }
    }

    /// Node `i` is the first child of node `i - 1`; `parent` is set by `link`.
    fn chain(len: u32, link: bool) -> CompiledDocument {
        let nodes = (0..len)
            .map(|index| {
                let parent = (link && index > 0).then(|| index - 1);
                node(parent, (index + 1 < len).then_some(index + 1))
            })
            .collect();
        document(nodes)
    }

    #[test]
    fn long_first_child_chain_without_parent_links_is_rejected() {
        let error = chain(300, false).validate().expect_err("unlinked chain");
        assert!(error.contains("parent differs"), "{error}");
    }

    #[test]
    fn linked_chain_beyond_maximum_depth_is_rejected() {
        let error = chain(MAX_DOCUMENT_DEPTH + 2, true)
            .validate()
            .expect_err("too deep");
        assert!(error.contains("maximum document depth"), "{error}");
    }

    #[test]
    fn linked_chain_at_maximum_depth_is_accepted() {
        chain(MAX_DOCUMENT_DEPTH + 1, true)
            .validate()
            .expect("depth equal to the cap validates");
    }

    #[test]
    fn shared_child_is_rejected() {
        let mut nodes = vec![node(None, Some(1)), node(Some(0), None)];
        nodes[1].next_sibling = Some(1);
        let error = document(nodes).validate().expect_err("cycle");
        assert!(error.contains("more than once"), "{error}");
    }
}
