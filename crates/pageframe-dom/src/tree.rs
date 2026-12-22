//! Versioned storage for the nodes of the DOM tree.

use std::collections::HashMap;
use std::ops::{Index, IndexMut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use pageframe_traits::node_id::NodeId;
use slotmap::{Key as _, KeyData, SlotMap};
use style::context::QuirksMode;
use style::selector_parser::RestyleDamage;
use style::shared_lock::SharedRwLock;

use crate::Node;
use crate::custom_scrollbar::CustomScrollbar;
use crate::layout::SharedTracks;
use crate::layout::viewport_bars::ViewportBars;
use crate::web_animations::AnimationRule;

slotmap::new_key_type! {
    /// The internal [`slotmap`] key for node storage. Only used at the
    /// storage boundary: all public APIs use [`NodeId`].
    struct NodeKey;
}

#[inline]
fn to_key(id: NodeId) -> NodeKey {
    NodeKey::from(KeyData::from_ffi(id.as_u64()))
}

#[inline]
fn to_id(key: NodeKey) -> NodeId {
    NodeId::from_u64(key.data().as_ffi())
}

/// The versioned map in which the nodes of the DOM tree are stored, backed by
/// a [`slotmap::SlotMap`].
///
/// Nodes are addressed by [`NodeId`], which carries the slot's version in
/// addition to its index: when a node is dropped and its slot reused, ids
/// referring to the dropped node no longer resolve ([`NodeTree::get`] returns
/// `None`, and indexing panics) instead of aliasing the new occupant.
pub struct NodeTree {
    map: SlotMap<NodeKey, Node>,
    guard: SharedRwLock,
    /// Bumped whenever box geometry may have moved (layout ran or a scroll
    /// offset changed). Values derived from `final_layout()` (e.g. hoisted
    /// paint child offsets) are memoised against it. Starts at 1 so that a
    /// stamp of 0 is never current.
    geometry_generation: AtomicU64,
    box_generation: u64,
    placement_generation: AtomicU64,
    /// Scroll offset of the viewport (the root element scrolls the viewport,
    /// so its offset lives here rather than on the node).
    viewport_scroll: crate::Point<f64>,
    viewport_size: taffy::Size<f32>,
    viewport_bars: ViewportBars,
    device_scale: f32,
    quirks_mode: QuirksMode,
    web_animation_rules: HashMap<NodeId, AnimationRule>,
    custom_scrollbars: HashMap<NodeId, CustomScrollbar>,
    limit_keywords_seen: AtomicBool,
    subgrids_seen: AtomicBool,
    transforms_seen: AtomicBool,
    pub(crate) shared_tracks: SharedTracks,
}

impl NodeTree {
    pub(crate) fn new(guard: SharedRwLock) -> Self {
        Self {
            map: SlotMap::with_key(),
            guard,
            geometry_generation: AtomicU64::new(1),
            box_generation: 1,
            placement_generation: AtomicU64::new(1),
            viewport_scroll: crate::Point::ZERO,
            viewport_size: taffy::Size::ZERO,
            viewport_bars: ViewportBars::NONE,
            device_scale: 1.0,
            quirks_mode: QuirksMode::NoQuirks,
            web_animation_rules: HashMap::new(),
            custom_scrollbars: HashMap::new(),
            limit_keywords_seen: AtomicBool::new(false),
            subgrids_seen: AtomicBool::new(false),
            transforms_seen: AtomicBool::new(false),
            shared_tracks: SharedTracks::default(),
        }
    }

    pub(crate) fn note_limit_keywords(&self) {
        self.limit_keywords_seen.store(true, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn has_seen_limit_keywords(&self) -> bool {
        self.limit_keywords_seen.load(Ordering::Relaxed)
    }

    pub(crate) fn note_transforms(&self) {
        self.transforms_seen.store(true, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn has_seen_transforms(&self) -> bool {
        self.transforms_seen.load(Ordering::Relaxed)
    }

    pub(crate) fn note_subgrid(&self) {
        self.subgrids_seen.store(true, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn has_seen_subgrids(&self) -> bool {
        self.subgrids_seen.load(Ordering::Relaxed)
    }

    #[inline]
    pub(crate) fn guard(&self) -> &SharedRwLock {
        &self.guard
    }

    pub(crate) fn sync_sibling_indices(&self, parent_id: NodeId, start: usize) {
        let Some(parent) = self.get(parent_id) else {
            return;
        };
        let Some(slice) = parent.children.get(start..) else {
            return;
        };
        for (offset, &child_id) in slice.iter().enumerate() {
            if let Ok(index) = u32::try_from(start + offset)
                && let Some(child) = self.get(child_id)
            {
                child.sibling_index.store(index, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn custom_scrollbar(&self, id: NodeId) -> Option<&CustomScrollbar> {
        self.custom_scrollbars.get(&id)
    }

    pub(crate) fn custom_scrollbar_mut(&mut self, id: NodeId) -> Option<&mut CustomScrollbar> {
        self.custom_scrollbars.get_mut(&id)
    }

    pub(crate) fn set_custom_scrollbar(&mut self, id: NodeId, custom: Option<CustomScrollbar>) {
        match custom {
            Some(custom) => {
                self.custom_scrollbars.insert(id, custom);
            }
            None => {
                self.custom_scrollbars.remove(&id);
            }
        }
    }

    pub(crate) fn web_animation_rule(&self, id: NodeId) -> Option<&AnimationRule> {
        if self.web_animation_rules.is_empty() {
            return None;
        }
        self.web_animation_rules.get(&id)
    }

    pub(crate) fn has_web_animation_rule(&self, id: NodeId) -> bool {
        !self.web_animation_rules.is_empty() && self.web_animation_rules.contains_key(&id)
    }

    pub(crate) fn set_web_animation_rule(&mut self, id: NodeId, rule: Option<AnimationRule>) {
        match rule {
            Some(rule) => {
                self.web_animation_rules.insert(id, rule);
            }
            None => {
                self.web_animation_rules.remove(&id);
            }
        }
    }

    pub fn device_scale(&self) -> f32 {
        self.device_scale
    }

    pub(crate) fn set_device_scale(&mut self, scale: f32) {
        self.device_scale = scale;
    }

    #[must_use]
    pub fn quirks_mode(&self) -> QuirksMode {
        self.quirks_mode
    }

    pub(crate) fn set_quirks_mode(&mut self, mode: QuirksMode) {
        self.quirks_mode = mode;
    }

    pub fn viewport_scroll(&self) -> crate::Point<f64> {
        self.viewport_scroll
    }

    #[must_use]
    pub fn viewport_size(&self) -> taffy::Size<f32> {
        self.viewport_size
    }

    pub(crate) fn viewport_bars(&self) -> &ViewportBars {
        &self.viewport_bars
    }

    pub(crate) fn set_viewport_bars(&mut self, bars: ViewportBars) {
        self.viewport_bars = bars;
    }

    #[must_use]
    pub fn visible_viewport_size(&self) -> taffy::Size<f32> {
        let bars = self.viewport_bars.thickness();
        taffy::Size {
            width: (self.viewport_size.width - bars.width).max(0.0),
            height: (self.viewport_size.height - bars.height).max(0.0),
        }
    }

    #[must_use]
    pub fn layout_viewport_size(&self) -> taffy::Size<f32> {
        let insets = self.viewport_bars.insets;
        taffy::Size {
            width: (self.viewport_size.width - insets.left - insets.right).max(0.0),
            height: (self.viewport_size.height - insets.top - insets.bottom).max(0.0),
        }
    }

    pub(crate) fn set_viewport_size(&mut self, size: taffy::Size<f32>) {
        if self.viewport_size != size {
            self.viewport_size = size;
            self.bump_geometry_generation();
        }
    }

    /// Memoised paint geometry may depend on the viewport scroll, so this
    /// bumps the geometry generation like any other scroll write.
    pub(crate) fn set_viewport_scroll(&mut self, scroll: crate::Point<f64>) {
        self.viewport_scroll = scroll;
        self.bump_geometry_generation();
    }

    /// See the `geometry_generation` field.
    pub fn geometry_generation(&self) -> u64 {
        self.geometry_generation.load(Ordering::Relaxed)
    }

    pub(crate) fn box_generation(&self) -> u64 {
        self.box_generation
    }

    pub(crate) fn note_box_changes(&mut self, needs_layout: bool, damage: RestyleDamage) {
        let has_changed = needs_layout || !damage.is_empty();
        self.box_generation = self.box_generation.wrapping_add(u64::from(has_changed));
        if needs_layout || !(damage - RestyleDamage::REPAINT).is_empty() {
            self.note_placement_change();
        }
    }

    pub(crate) fn placement_generation(&self) -> u64 {
        self.placement_generation.load(Ordering::Relaxed)
    }

    pub(crate) fn note_placement_change(&self) {
        self.placement_generation.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn bump_geometry_generation(&self) {
        self.geometry_generation.fetch_add(1, Ordering::Relaxed);
    }

    /// The number of live nodes in the map.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Whether `id` resolves to a live node.
    pub fn contains_key(&self, id: NodeId) -> bool {
        self.map.contains_key(to_key(id))
    }

    /// Get a reference to the node with the given id, if it is still live.
    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.map.get(to_key(id))
    }

    /// Get a mutable reference to the node with the given id, if it is still live.
    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.map.get_mut(to_key(id))
    }

    /// Insert a node constructed with knowledge of its own id.
    pub(crate) fn insert_with_key(&mut self, builder: impl FnOnce(NodeId) -> Node) -> NodeId {
        to_id(self.map.insert_with_key(|key| builder(to_id(key))))
    }

    /// Remove the node with the given id, returning it if it was still live.
    pub(crate) fn remove(&mut self, id: NodeId) -> Option<Node> {
        if !self.web_animation_rules.is_empty() {
            self.web_animation_rules.remove(&id);
        }
        self.shared_tracks.forget(id);
        if !self.custom_scrollbars.is_empty() {
            self.custom_scrollbars.remove(&id);
        }
        self.map.remove(to_key(id))
    }

    /// Iterate over all live `(NodeId, &Node)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (NodeId, &Node)> {
        self.map.iter().map(|(key, node)| (to_id(key), node))
    }

    /// Iterate over all live `(NodeId, &mut Node)` pairs.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (NodeId, &mut Node)> {
        self.map.iter_mut().map(|(key, node)| (to_id(key), node))
    }
}

impl Index<NodeId> for NodeTree {
    type Output = Node;

    #[track_caller]
    #[inline]
    fn index(&self, id: NodeId) -> &Node {
        &self.map[to_key(id)]
    }
}

impl IndexMut<NodeId> for NodeTree {
    #[track_caller]
    #[inline]
    fn index_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.map[to_key(id)]
    }
}
