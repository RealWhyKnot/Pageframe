use crate::Document;
use crate::custom_scrollbar::CustomScrollbar;
use crate::document::{ScrollOffsets, ScrollerBox};
use crate::layout::paint_tree::{HitPhase, HoistedPaintChild, StackingContext};
use bitflags::bitflags;
use euclid::{Point2D, Rect, Size2D};
use keyboard_types::Modifiers;
use kurbo::{Affine, Rect as KurboRect};
use markup5ever::{LocalName, local_name};
use pageframe_traits::deep_stack::with_deep_stack;
use pageframe_traits::events::{
    DomEventData, HitResult, PageframePointerEvent, PageframePointerId, PointerCoords,
};
use pageframe_traits::node_id::NodeId;
use pageframe_traits::shell::ShellProvider;
use parley::{BreakReason, Cluster, ClusterSide};
use selectors::matching::ElementSelectorFlags;
use std::cell::Cell;
use std::fmt::Write;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use style::computed_values::flex_direction::T as FlexDirection;
use style::computed_values::isolation::T as Isolation;
use style::computed_values::white_space_collapse::T as WhiteSpaceCollapse;
use style::invalidation::element::restyle_hints::RestyleHint;
use style::properties::ComputedValues;
use style::properties::generated::longhands::position::computed_value::T as Position;
use style::properties::generated::longhands::visibility::computed_value::T as Visibility;
use style::selector_parser::RestyleDamage;
use style::servo_arc::Arc as ServoArc;
use style::shared_lock::SharedRwLock;
use style::stylesheets::UrlExtraData;
use style::values::computed::Appearance;
use style::values::computed::CSSPixelLength;
use style::values::computed::Contain;
use style::values::computed::Display as StyloDisplay;
use style::values::computed::Rotate;
use style::values::generics::transform::{Scale, Translate};
use style::values::specified::box_::{DisplayInside, DisplayOutside, WillChangeBits};
use style_dom::ElementState;
use style_traits::values::ToCss;
use stylo_taffy::CopyStyleGetters;
use stylo_taffy::WritingModeExt;
use taffy::prelude::Layout;
use thin_vec::ThinVec;

use super::stylo_data::{ComputedStyleRef, StyloData};
use super::{Attribute, DocumentData, ElementData, LayoutData, NodeBoxTree};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayOuter {
    Block,
    Inline,
    None,
}

bitflags! {
    #[derive(Clone, Copy, PartialEq)]
    pub struct NodeFlags: u16 {
        /// Whether the node is the root node of an Inline Formatting Context
        const IS_INLINE_ROOT = 0b0000_0001;
        /// Whether the node is the root node of an Table formatting context
        const IS_TABLE_ROOT = 0b0000_0010;
        /// Whether the node is "in the document" (~= has a parent and isn't a template node)
        const IS_IN_DOCUMENT = 0b0000_0100;
        /// Whether the node is an inline box whose in-flow content is block-level only
        const IS_INLINE_WITH_ONLY_BLOCK_CHILDREN = 0b0000_1000;
        const HOISTS_INLINE_LAYERS = 0b0001_0000;
        const IN_TOP_LAYER = 0b0010_0000;
        const HAS_INLINE_ON_ATTR = 0b0100_0000;
        const SKIPPED_CONTENTS = 0b1000_0000;
        const CUSTOM_SCROLLBAR = 0b0001_0000_0000;
    }
}

impl NodeFlags {
    #[must_use]
    #[inline]
    pub fn is_inline_root(self) -> bool {
        self.contains(Self::IS_INLINE_ROOT)
    }

    #[must_use]
    #[inline]
    pub fn is_table_root(self) -> bool {
        self.contains(Self::IS_TABLE_ROOT)
    }

    #[must_use]
    #[inline]
    pub fn is_in_document(self) -> bool {
        self.contains(Self::IS_IN_DOCUMENT)
    }

    #[must_use]
    #[inline]
    pub fn is_in_top_layer(self) -> bool {
        self.contains(Self::IN_TOP_LAYER)
    }

    #[must_use]
    #[inline]
    pub fn hoists_inline_layers(self) -> bool {
        self.contains(Self::HOISTS_INLINE_LAYERS)
    }

    #[must_use]
    #[inline]
    pub fn has_inline_on_attr(self) -> bool {
        self.contains(Self::HAS_INLINE_ON_ATTR)
    }

    #[inline]
    pub fn reset_construction_flags(&mut self) {
        self.remove(Self::IS_INLINE_ROOT);
        self.remove(Self::IS_TABLE_ROOT);
        self.remove(Self::IS_INLINE_WITH_ONLY_BLOCK_CHILDREN);
    }
}

const STICKY: u8 = 1 << 0;
const LIMIT_KEYWORDS: u8 = 1 << 1;
const HELD_LIMITS: u8 = 1 << 2;
const BLOCK_SHAPING: u8 = 1 << 3;
const MAY_SHOW_SCROLLBAR: u8 = 1 << 4;
const SHOWS_BLOCK_SCROLLBAR: u8 = 1 << 5;
const SHOWS_INLINE_SCROLLBAR: u8 = 1 << 6;
const PLACED_PLAINLY: u8 = 1 << 7;

pub(crate) fn is_transformed(boxes: &style::properties::style_structs::Box) -> bool {
    !boxes.transform.0.is_empty()
        || boxes.translate != Translate::None
        || boxes.rotate != Rotate::None
        || boxes.scale != Scale::None
}

fn is_placed_plainly(style: &ComputedValues) -> bool {
    let boxes = style.get_box();
    boxes.position == Position::Static
        && !is_transformed(boxes)
        && style.get_effects().filter.0.is_empty()
        && style.get_inherited_box().visibility == Visibility::Visible
}

pub struct Node {
    // The actual tree we belong to. This is unsafe!!
    tree: *mut crate::NodeTree,

    /// Our Id
    pub id: NodeId,
    /// Our parent's ID
    pub parent: Option<NodeId>,
    // What are our children?
    pub children: ThinVec<NodeId>,
    /// Our parent in the layout hierachy: a separate list that includes anonymous collections of inline elements
    pub layout_parent: Cell<Option<NodeId>>,

    // Flags
    pub flags: NodeFlags,
    /// Whether the node's box is out of flow (absolutely positioned and not `display: none`).
    /// Written by the style traversal from the node's new primary style, so that layout
    /// passes can test it without reading styles.
    pub out_of_flow: AtomicBool,
    style_facts: AtomicU8,
    pub(crate) sibling_index: AtomicU32,

    /// Node type (Element, `TextNode`, etc) specific data.
    ///
    /// For element nodes this holds the [`ElementData`], which stores most of
    /// the per-node style/layout state. For the document node it holds the
    /// [`DocumentData`]. Access the moved fields through the forwarding methods
    /// on [`Node`] (e.g. [`Node::style`], [`Node::final_layout`]).
    pub data: NodeData,
}

// SAFETY: Node access across threads is synchronized by Stylo's parallel traversal
// protocol and BaseDocument's exclusive mutation boundaries.
unsafe impl Send for Node {}
// SAFETY: Shared references to Node only allow synchronized interior mutability
// (atomics, RefCell/Cell during single-threaded phases, or Stylo's per-node access).
unsafe impl Sync for Node {}

/// Generates forwarding accessors for fields that live on both [`ElementData`]
/// (element / anonymous block nodes) and [`DocumentData`] (the document node).
macro_rules! universal_accessors {
    ($($(#[$meta:meta])* $field:ident / $field_mut:ident : $ty:ty),* $(,)?) => {
        impl Node {
            $(
                $(#[$meta])*
                #[inline]
                pub fn $field(&self) -> &$ty {
                    match &self.data {
                        NodeData::Element(data) | NodeData::AnonymousBlock(data) => &data.$field,
                        NodeData::Document(data) => &data.$field,
                        _ => panic!(concat!("`", stringify!($field), "` is not available on this node kind")),
                    }
                }

                $(#[$meta])*
                #[inline]
                pub fn $field_mut(&mut self) -> &mut $ty {
                    match &mut self.data {
                        NodeData::Element(data) | NodeData::AnonymousBlock(data) => &mut data.$field,
                        NodeData::Document(data) => &mut data.$field,
                        _ => panic!(concat!("`", stringify!($field), "` is not available on this node kind")),
                    }
                }
            )*
        }
    };
}

universal_accessors! {
    stylo_element_data / stylo_element_data_mut: StyloData,
    display_constructed_as / display_constructed_as_mut: StyloDisplay,
    // The document node is styled/snapshotted like an element, so it also
    // carries these:
    element_state / element_state_mut: ElementState,
    snapshot_handled / snapshot_handled_mut: AtomicBool,
    // `apply_selector_flags` deposits `for_parent()` flags on the parent node,
    // and the parent of the root <html> element is the document -- so the
    // document has to be able to hold selector flags too.
    selector_flags / selector_flags_mut: Cell<ElementSelectorFlags>,
}

impl Node {
    /// This node's layout output state, or a shared default if layout has
    /// never written to this node.
    ///
    /// Panics for node kinds which do not participate in layout (text and
    /// comment nodes).
    #[inline]
    pub fn layout_data(&self) -> &LayoutData {
        match &self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => data.layout_data(),
            NodeData::Document(data) => data.layout_data(),
            _ => panic!("`layout_data` is not available on this node kind"),
        }
    }

    /// Mutable access to this node's layout output state, allocating it if it
    /// does not yet exist.
    ///
    /// Panics for node kinds which do not participate in layout (text and
    /// comment nodes).
    #[inline]
    pub fn layout_data_mut(&mut self) -> &mut LayoutData {
        match &mut self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => data.layout_data_mut(),
            NodeData::Document(data) => data.layout_data_mut(),
            _ => panic!("`layout_data` is not available on this node kind"),
        }
    }

    pub fn columns(&self) -> Option<&crate::layout::multicol::ColumnLayout> {
        match &self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => {
                data.layout_data.as_deref()?.columns()
            }
            _ => None,
        }
    }

    /// Mutable access to this node's layout output state, if it has been
    /// allocated. Never allocates. Returns `None` for node kinds which do not
    /// participate in layout.
    #[inline]
    pub fn try_layout_data_mut(&mut self) -> Option<&mut LayoutData> {
        match &mut self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => {
                data.layout_data.as_deref_mut()
            }
            NodeData::Document(data) => data.layout_data.as_deref_mut(),
            _ => None,
        }
    }

    /// Clear this node's taffy layout cache without allocating `LayoutData`
    /// for nodes that have never been laid out.
    #[inline]
    pub fn clear_layout_cache(&mut self) {
        if let Some(layout_data) = self.try_layout_data_mut() {
            layout_data.cache.clear();
        }
    }

    /// Clear this node's taffy layout cache and any cached inline
    /// `content_widths`, forcing a full relayout of it on the next pass.
    pub fn invalidate_layout_cache(&mut self) {
        self.clear_layout_cache();
        if let Some(inline_layout) = self
            .data
            .downcast_element_mut()
            .and_then(|el| el.inline_layout_data.as_mut())
        {
            inline_layout.content_widths = None;
            inline_layout.forget_lines();
        }
    }

    #[inline]
    pub fn cache(&self) -> &crate::CompactLayoutCache {
        &self.layout_data().cache
    }

    #[inline]
    pub fn cache_mut(&mut self) -> &mut crate::CompactLayoutCache {
        &mut self.layout_data_mut().cache
    }

    #[inline]
    pub fn unrounded_layout(&self) -> &Layout {
        &self.layout_data().unrounded_layout
    }

    #[inline]
    pub fn unrounded_layout_mut(&mut self) -> &mut Layout {
        let layout_data = self.layout_data_mut();
        layout_data
            .snap_keep
            .place(taffy::Point { x: true, y: true });
        &mut layout_data.unrounded_layout
    }

    pub(crate) fn place(&mut self, layout: &Layout) {
        let layout_data = self.layout_data_mut();
        if let Some(moved) =
            crate::layout::whole_shift::moved_between(&layout_data.unrounded_layout, layout)
        {
            layout_data.snap_keep.place(moved);
            layout_data.unrounded_layout = *layout;
        }
    }

    #[inline]
    pub fn final_layout(&self) -> &Layout {
        &self.layout_data().final_layout
    }

    #[inline]
    pub fn final_layout_mut(&mut self) -> &mut Layout {
        &mut self.layout_data_mut().final_layout
    }

    #[inline]
    pub fn scroll_offset(&self) -> &crate::Point<f64> {
        self.layout_data().scroll_offset()
    }

    #[inline]
    pub fn scroll_offset_mut(&mut self) -> &mut crate::Point<f64> {
        self.layout_data_mut().scroll_offset_mut()
    }

    #[inline]
    pub fn scrollable_overflow(&self) -> &KurboRect {
        &self.layout_data().scrollable_overflow
    }

    #[inline]
    pub fn scrollable_overflow_mut(&mut self) -> &mut KurboRect {
        &mut self.layout_data_mut().scrollable_overflow
    }

    /// Style data from stylo, if this node kind carries it (element or document
    /// nodes). Returns `None` for text/comment nodes.
    #[inline]
    pub fn try_stylo_element_data(&self) -> Option<&StyloData> {
        match &self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => {
                Some(&data.stylo_element_data)
            }
            NodeData::Document(data) => Some(&data.stylo_element_data),
            _ => None,
        }
    }

    #[inline]
    pub fn try_stylo_element_data_mut(&mut self) -> Option<&mut StyloData> {
        match &mut self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => {
                Some(&mut data.stylo_element_data)
            }
            NodeData::Document(data) => Some(&mut data.stylo_element_data),
            _ => None,
        }
    }

    /// The `dirty_descendants` flag, if this node kind carries it (element or
    /// document nodes). Returns `None` for text/comment nodes.
    #[inline]
    fn dirty_descendants_flag(&self) -> Option<&AtomicBool> {
        match &self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => {
                Some(&data.dirty_descendants)
            }
            NodeData::Document(data) => Some(&data.dirty_descendants),
            _ => None,
        }
    }

    /// The `damaged_descendants` flag, if this node kind carries it (element or
    /// document nodes). Returns `None` for text/comment nodes.
    #[inline]
    fn damaged_descendants_flag(&self) -> Option<&AtomicBool> {
        match &self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => {
                Some(&data.damaged_descendants)
            }
            NodeData::Document(data) => Some(&data.damaged_descendants),
            _ => None,
        }
    }

    #[inline]
    pub fn guard(&self) -> &SharedRwLock {
        self.tree().guard()
    }

    #[inline]
    pub fn has_snapshot(&self) -> bool {
        match &self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => data.has_snapshot,
            NodeData::Document(data) => data.has_snapshot,
            _ => false,
        }
    }

    #[inline]
    pub fn set_has_snapshot(&mut self, value: bool) {
        match &mut self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => data.has_snapshot = value,
            NodeData::Document(data) => data.has_snapshot = value,
            _ => {}
        }
    }

    #[inline]
    pub fn before(&self) -> Option<NodeId> {
        self.element_data().and_then(ElementData::before)
    }

    #[inline]
    pub fn after(&self) -> Option<NodeId> {
        self.element_data().and_then(ElementData::after)
    }

    #[must_use]
    #[inline]
    pub fn transform(&self) -> Option<&Affine> {
        match &self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => data.transform(),
            NodeData::Document(data) => data.transform.as_ref(),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn clear_transform(&mut self) {
        match &mut self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => data.set_transform(None),
            NodeData::Document(data) => data.transform = None,
            _ => {}
        }
    }

    #[must_use]
    #[inline]
    pub fn box_tree(&self) -> Option<&NodeBoxTree> {
        match &self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => data.box_tree.as_deref(),
            NodeData::Document(data) => data.box_tree.as_deref(),
            _ => None,
        }
    }

    #[inline]
    pub fn try_box_tree_mut(&mut self) -> Option<&mut NodeBoxTree> {
        match &mut self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => {
                data.box_tree.as_deref_mut()
            }
            NodeData::Document(data) => data.box_tree.as_deref_mut(),
            _ => None,
        }
    }

    #[inline]
    pub fn box_tree_mut(&mut self) -> &mut NodeBoxTree {
        match &mut self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => {
                data.box_tree.get_or_insert_default()
            }
            NodeData::Document(data) => data.box_tree.get_or_insert_default(),
            _ => panic!("`box_tree` is not available on this node kind"),
        }
    }

    #[must_use]
    #[inline]
    pub fn layout_children(&self) -> Option<&[NodeId]> {
        self.box_tree()
            .and_then(|tree| tree.layout_children.as_deref())
    }

    #[inline]
    pub fn set_layout_children(&mut self, children: Option<ThinVec<NodeId>>) {
        match children {
            Some(children) => self.box_tree_mut().layout_children = Some(children),
            None => {
                if let Some(tree) = self.try_box_tree_mut() {
                    tree.layout_children = None;
                }
            }
        }
    }

    #[inline]
    pub fn take_layout_children(&mut self) -> Option<ThinVec<NodeId>> {
        self.try_box_tree_mut()
            .and_then(|tree| tree.layout_children.take())
    }

    #[must_use]
    #[inline]
    pub fn hoisted_children(&self) -> &[NodeId] {
        self.box_tree()
            .map_or(&[], |tree| tree.hoisted_children.as_slice())
    }

    #[inline]
    pub fn hoisted_children_mut(&mut self) -> &mut ThinVec<NodeId> {
        &mut self.box_tree_mut().hoisted_children
    }

    #[inline]
    pub fn take_hoisted_children(&mut self) -> ThinVec<NodeId> {
        self.try_box_tree_mut()
            .map_or_default(|tree| std::mem::take(&mut tree.hoisted_children))
    }

    #[inline]
    pub fn set_hoisted_children(&mut self, children: ThinVec<NodeId>) {
        if children.is_empty() {
            if let Some(tree) = self.try_box_tree_mut() {
                tree.hoisted_children.clear();
            }
        } else {
            self.box_tree_mut().hoisted_children = children;
        }
    }

    #[must_use]
    #[inline]
    pub fn oof_containing_block(&self) -> Option<NodeId> {
        self.box_tree().and_then(|tree| tree.oof_containing_block)
    }

    #[inline]
    pub fn set_oof_containing_block(&mut self, block: Option<NodeId>) {
        match block {
            Some(block) => self.box_tree_mut().oof_containing_block = Some(block),
            None => {
                if let Some(tree) = self.try_box_tree_mut() {
                    tree.oof_containing_block = None;
                }
            }
        }
    }

    #[inline]
    pub fn take_oof_containing_block(&mut self) -> Option<NodeId> {
        self.try_box_tree_mut()
            .and_then(|tree| tree.oof_containing_block.take())
    }

    #[must_use]
    #[inline]
    pub fn anonymous_blocks(&self) -> &[NodeId] {
        self.box_tree()
            .map_or(&[], |tree| tree.anonymous_blocks.as_slice())
    }

    #[inline]
    pub fn set_anonymous_blocks(&mut self, blocks: ThinVec<NodeId>) {
        if blocks.is_empty() {
            if let Some(tree) = self.try_box_tree_mut() {
                tree.anonymous_blocks.clear();
            }
        } else {
            self.box_tree_mut().anonymous_blocks = blocks;
        }
    }

    #[inline]
    pub fn take_anonymous_blocks(&mut self) -> ThinVec<NodeId> {
        self.try_box_tree_mut()
            .map_or_default(|tree| std::mem::take(&mut tree.anonymous_blocks))
    }

    #[must_use]
    #[inline]
    pub fn paint_children(&self) -> Option<&[NodeId]> {
        self.box_tree()
            .and_then(|tree| tree.paint_children.as_deref())
    }

    #[inline]
    pub fn set_paint_children(&mut self, children: Option<ThinVec<NodeId>>) {
        match children {
            Some(children) => {
                let tree = self.box_tree_mut();
                tree.paint_children = Some(children);
                tree.paint_groups.forget();
            }
            None => {
                if let Some(tree) = self.try_box_tree_mut() {
                    tree.paint_children = None;
                }
            }
        }
    }

    #[inline]
    pub fn take_paint_children(&mut self) -> Option<ThinVec<NodeId>> {
        self.try_box_tree_mut()
            .and_then(|tree| tree.paint_children.take())
    }

    #[must_use]
    #[inline]
    pub fn stacking_context(&self) -> Option<&StackingContext> {
        self.box_tree()
            .and_then(|tree| tree.stacking_context.as_deref())
    }

    #[must_use]
    #[inline]
    pub fn stacking_context_mut(&mut self) -> Option<&mut StackingContext> {
        self.try_box_tree_mut()
            .and_then(|tree| tree.stacking_context.as_deref_mut())
    }

    #[inline]
    pub fn set_stacking_context(&mut self, stacking_context: Option<Box<StackingContext>>) {
        match stacking_context {
            Some(stacking_context) => self.box_tree_mut().stacking_context = Some(stacking_context),
            None => {
                if let Some(tree) = self.try_box_tree_mut() {
                    tree.stacking_context = None;
                }
            }
        }
    }

    #[inline]
    pub fn take_stacking_context(&mut self) -> Option<Box<StackingContext>> {
        self.try_box_tree_mut()
            .and_then(|tree| tree.stacking_context.take())
    }

    #[must_use]
    #[inline]
    pub fn sc_contribution_cache(&self) -> &[HoistedPaintChild] {
        self.box_tree()
            .map_or(&[], |tree| tree.sc_contribution_cache.as_slice())
    }

    #[inline]
    pub fn set_sc_contribution_cache(&mut self, entries: ThinVec<HoistedPaintChild>) {
        if entries.is_empty() {
            if let Some(tree) = self.try_box_tree_mut() {
                tree.sc_contribution_cache.clear();
            }
        } else {
            self.box_tree_mut().sc_contribution_cache = entries;
        }
    }

    #[inline]
    pub fn take_sc_contribution_cache(&mut self) -> ThinVec<HoistedPaintChild> {
        self.try_box_tree_mut()
            .map_or_default(|tree| std::mem::take(&mut tree.sc_contribution_cache))
    }

    #[inline]
    pub(crate) fn clear_paint_state(&mut self) {
        if let Some(tree) = self.try_box_tree_mut() {
            tree.paint_children = None;
            tree.stacking_context = None;
            tree.sc_contribution_cache.clear();
        }
    }
}

impl Node {
    pub(crate) fn new(tree: *mut crate::NodeTree, id: NodeId, data: NodeData) -> Self {
        let has_inline_on_attr = match &data {
            NodeData::Element(element) | NodeData::AnonymousBlock(element) => element
                .attrs()
                .iter()
                .any(|attr| super::is_inline_handler_attr(&attr.name.local)),
            _ => false,
        };
        Self {
            tree,

            id,
            parent: None,
            children: ThinVec::new(),
            layout_parent: Cell::new(None),

            flags: if has_inline_on_attr {
                NodeFlags::HAS_INLINE_ON_ATTR
            } else {
                NodeFlags::empty()
            },
            out_of_flow: AtomicBool::new(false),
            style_facts: AtomicU8::new(0),
            sibling_index: AtomicU32::new(u32::MAX),
            data,
        }
    }

    pub fn transform_reference_box(&self) -> euclid::default::Rect<CSSPixelLength> {
        let size = self.layout_data().unsnapped.size;
        Rect::new(
            Point2D::new(CSSPixelLength::new(0.0), CSSPixelLength::new(0.0)),
            Size2D::new(
                CSSPixelLength::new(size.width),
                CSSPixelLength::new(size.height),
            ),
        )
    }

    pub fn set_transform(&mut self, scale: f32) -> Option<Affine> {
        let transform = self.primary_styles().and_then(|style| {
            let reference_box = self.transform_reference_box();
            // Resolve the transform in CSS pixels, then convert it to device-pixel space
            // (S * T * S^-1): translation components are scaled, linear components are not.
            crate::resolve_2d_transform(style.get_box(), reference_box).map(|resolved| {
                let scale = f64::from(scale);
                let [m11, m12, m21, m22, m41, m42] = resolved.as_coeffs();
                Affine::new([m11, m12, m21, m22, m41 * scale, m42 * scale])
            })
        });

        match &mut self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => {
                data.set_transform(transform);
            }
            NodeData::Document(data) => data.transform = transform,
            _ => {}
        }
        transform
    }

    pub fn pe_by_index(&self, index: usize) -> Option<NodeId> {
        match index {
            0 => self.after(),
            1 => self.before(),
            _ => panic!("Invalid pseudo element index"),
        }
    }

    pub fn set_pe_by_index(&mut self, index: usize, value: Option<NodeId>) {
        let Some(data) = self.element_data_mut() else {
            return;
        };
        match index {
            0 => data.set_after(value),
            1 => data.set_before(value),
            _ => panic!("Invalid pseudo element index"),
        }
    }

    pub(crate) fn display_style(&self) -> Option<StyloDisplay> {
        let display = self.primary_styles().as_ref()?.clone_display();
        Some(
            if self
                .element_data()
                .is_some_and(ElementData::is_button_input)
            {
                stylo_taffy::convert::button_input_display(display)
            } else {
                display
            },
        )
    }

    pub fn is_or_contains_block(&self) -> bool {
        let style = self.primary_styles();
        let style = style.as_ref();

        // Ignore out-of-flow items
        let position = style.map_or(Position::Relative, |style| style.clone_position());
        let is_in_flow = matches!(
            position,
            Position::Static | Position::Relative | Position::Sticky
        );
        if !is_in_flow {
            return false;
        }
        // Floated boxes do not break up the inline flow: they participate in the
        // inline formatting context as out-of-flow inline boxes
        let is_floating = style.is_some_and(|style| style.clone_float().is_floating());
        if is_floating {
            return false;
        }
        let display = self.display_style().unwrap_or(StyloDisplay::inline());
        match display.outside() {
            DisplayOutside::None => false,
            DisplayOutside::Block => true,
            _ => {
                if display.inside() == DisplayInside::Flow && !self.is_ruby_box() {
                    self.children
                        .iter()
                        .copied()
                        .any(|child_id| self.tree()[child_id].is_or_contains_block())
                } else {
                    false
                }
            }
        }
    }

    /// Whether box-tree construction found this to be an inline box with block-level in-flow content only.
    /// It is laid out as a block box, so its own background and borders must not be painted
    /// over that content. Inline text or inline children keep the painting.
    pub fn is_inline_with_only_block_children(&self) -> bool {
        self.flags
            .contains(NodeFlags::IS_INLINE_WITH_ONLY_BLOCK_CHILDREN)
    }

    pub fn is_whitespace_node(&self) -> bool {
        match &self.data {
            NodeData::Text(data) => data.content.chars().all(|ch| ch.is_ascii_whitespace()),
            _ => false,
        }
    }

    /// Whether this is an empty or whitespace-only text node whose whitespace may be collapsed
    /// away under the `white-space-collapse` it inherits from its parent.
    pub fn is_collapsible_whitespace_node(&self) -> bool {
        let NodeData::Text(data) = &self.data else {
            return false;
        };
        if data.content.is_empty() {
            return true;
        }
        if !data.content.chars().all(|ch| ch.is_ascii_whitespace()) {
            return false;
        }
        let white_space_collapse = self
            .parent
            .and_then(|parent_id| self.with(parent_id).primary_styles())
            .map(|style| style.clone_white_space_collapse());
        match white_space_collapse {
            Some(
                WhiteSpaceCollapse::Preserve
                | WhiteSpaceCollapse::BreakSpaces
                | WhiteSpaceCollapse::PreserveSpaces,
            ) => false,
            Some(WhiteSpaceCollapse::PreserveBreaks) => !data.content.contains('\n'),
            Some(WhiteSpaceCollapse::Collapse) | None => true,
        }
    }

    pub fn is_focussable(&self) -> bool {
        self.data
            .downcast_element()
            .is_some_and(|el| el.is_focussable)
    }

    pub fn set_restyle_hint(&mut self, hint: RestyleHint) {
        if let Some(stylo_element_data) = self.try_stylo_element_data_mut()
            && let Some(mut element_data) = stylo_element_data.get_mut()
        {
            element_data.hint.insert(hint);
        }
        // Mark all ancestors as having dirty descendants so the style traversal
        // will visit this node's subtree
        self.mark_ancestors_dirty();
    }

    /// Returns whether this node has any descendants that need restyling.
    pub fn has_dirty_descendants(&self) -> bool {
        self.dirty_descendants_flag()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    /// Sets the `dirty_descendants` flag on this node.
    pub fn set_dirty_descendants(&self) {
        if let Some(flag) = self.dirty_descendants_flag() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// Clears the `dirty_descendants` flag on this node.
    pub fn unset_dirty_descendants(&self) {
        if let Some(flag) = self.dirty_descendants_flag() {
            flag.store(false, Ordering::Relaxed);
        }
    }

    /// Marks all ancestors of this node as having dirty descendants.
    /// This propagates the dirty flag up the tree so that the style traversal
    /// knows to visit the subtree containing this node.
    pub fn mark_ancestors_dirty(&self) {
        let mut current_id = self.parent;
        while let Some(parent_id) = current_id {
            let parent = &self.tree()[parent_id];
            // If this ancestor already has dirty_descendants set, we can stop
            // because all further ancestors must also have it set
            if let Some(flag) = parent.dirty_descendants_flag()
                && flag.swap(true, Ordering::Relaxed)
            {
                break;
            }
            current_id = parent.parent;
        }
    }

    /// Returns whether this node or any of its descendants may carry damage.
    pub fn has_damaged_descendants(&self) -> bool {
        self.damaged_descendants_flag()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    /// Clears the `damaged_descendants` flag on this node.
    pub fn unset_damaged_descendants(&self) {
        if let Some(flag) = self.damaged_descendants_flag() {
            flag.store(false, Ordering::Relaxed);
        }
    }

    /// Marks this node and all of its ancestors as (potentially) carrying
    /// damage, so that the damage propagation pass visits this node's subtree.
    ///
    /// The invariant is: if a node carries damage (or needs damage-phase
    /// processing such as pseudo-element style syncing), then it and all of
    /// its ancestors have `damaged_descendants` set.
    pub fn mark_damaged(&self) {
        if let Some(flag) = self.damaged_descendants_flag()
            && flag.swap(true, Ordering::Relaxed)
        {
            return;
        }
        let mut current_id = self.parent;
        while let Some(parent_id) = current_id {
            let parent = &self.tree()[parent_id];
            // If this ancestor already has damaged_descendants set, we can stop
            // because all further ancestors must also have it set
            if let Some(flag) = parent.damaged_descendants_flag()
                && flag.swap(true, Ordering::Relaxed)
            {
                break;
            }
            current_id = parent.parent;
        }
    }

    // pub fn damage_mut(&mut self) -> Option<&mut RestyleDamage> {
    //     self.stylo_element_data
    //         .get_mut()
    //         .map(|mut data: ElementDataMut<'a>| &'a mut data.damage)
    // }

    pub fn damage(&self) -> Option<RestyleDamage> {
        self.try_stylo_element_data()
            .and_then(|stylo| stylo.get().map(|data| data.damage))
    }

    pub fn set_damage(&mut self, damage: RestyleDamage) {
        if let Some(stylo) = self.try_stylo_element_data_mut()
            && let Some(mut data) = stylo.get_mut()
        {
            data.damage = damage;
        }
    }

    pub fn insert_damage(&mut self, damage: RestyleDamage) {
        if let Some(stylo) = self.try_stylo_element_data_mut()
            && let Some(mut data) = stylo.get_mut()
        {
            data.damage |= damage;
        }
        if !damage.is_empty() {
            self.mark_damaged();
        }
    }

    pub fn remove_damage(&mut self, damage: RestyleDamage) {
        if let Some(stylo) = self.try_stylo_element_data_mut()
            && let Some(mut data) = stylo.get_mut()
        {
            data.damage.remove(damage);
        }
    }

    pub fn clear_damage_mut(&mut self) {
        if let Some(stylo) = self.try_stylo_element_data_mut()
            && let Some(mut data) = stylo.get_mut()
        {
            data.damage = RestyleDamage::empty();
        }
    }

    // State changes (hover/focus/active/disabled) do not set a restyle hint.
    // Invalidation is driven by element snapshots: the style traversal diffs the
    // snapshotted (pre-change) state against the current state and invalidates
    // only the elements matched by selectors that depend on the changed state
    // bits. Ancestors are marked dirty so the traversal reaches this node.
    pub fn hover(&mut self) {
        if let Some(data) = self.element_data_mut() {
            data.element_state.insert(ElementState::HOVER);
        }
        self.mark_ancestors_dirty();
    }

    pub fn unhover(&mut self) {
        if let Some(data) = self.element_data_mut() {
            data.element_state.remove(ElementState::HOVER);
        }
        self.mark_ancestors_dirty();
    }

    pub fn is_hovered(&self) -> bool {
        self.element_data()
            .is_some_and(|data| data.element_state.contains(ElementState::HOVER))
    }

    /// Mark this node as containing focus (`:focus-within`). Set on the
    /// focused element and all of its DOM ancestors.
    pub fn add_focus_within(&mut self) {
        if let Some(data) = self.element_data_mut() {
            data.element_state.insert(ElementState::FOCUS_WITHIN);
        }
        self.mark_ancestors_dirty();
    }

    /// Mark this node as no longer containing focus (`:focus-within`).
    pub fn remove_focus_within(&mut self) {
        if let Some(data) = self.element_data_mut() {
            data.element_state.remove(ElementState::FOCUS_WITHIN);
        }
        self.mark_ancestors_dirty();
    }

    /// Whether this node is the focused node or one of its DOM ancestors (`:focus-within`).
    pub fn contains_focus(&self) -> bool {
        self.element_data()
            .is_some_and(|data| data.element_state.contains(ElementState::FOCUS_WITHIN))
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "public API signature preserved for workspace callers"
    )]
    pub fn focus(&mut self, shell_provider: Arc<dyn ShellProvider>) {
        if let Some(data) = self.element_data_mut() {
            data.element_state
                .insert(ElementState::FOCUS | ElementState::FOCUSRING);
        }
        self.mark_ancestors_dirty();

        // If focussing a text input, enable IME and set IME area
        if self
            .element_data()
            .and_then(|elem| elem.text_input_data())
            .is_some()
        {
            shell_provider.set_ime_enabled(true);
            let mut pos = self.absolute_position(0.0, 0.0);
            pos.x += self.final_layout().content_box_x();
            pos.y += self.final_layout().content_box_y();
            let width = self.final_layout().content_box_width();
            let height = self.final_layout().content_box_height();
            shell_provider.set_ime_cursor_area(pos.x, pos.y, width, height);
        }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "public API signature preserved for workspace callers"
    )]
    pub fn blur(&mut self, shell_provider: Arc<dyn ShellProvider>) {
        if let Some(data) = self.element_data_mut() {
            if let crate::node::SpecialElementData::DateField(field) = &mut data.special_data {
                field.edit.close();
                data.element_state.remove(ElementState::OPEN);
            }
            if data.name.local == local_name!("select") {
                data.element_state.remove(ElementState::OPEN);
            }
            data.element_state
                .remove(ElementState::FOCUS | ElementState::FOCUSRING);
        }
        self.mark_ancestors_dirty();

        // If blurring a text input, disable IME
        if self
            .element_data()
            .and_then(|elem| elem.text_input_data())
            .is_some()
        {
            shell_provider.set_ime_enabled(false);
        }
    }

    pub fn is_focussed(&self) -> bool {
        self.element_data()
            .is_some_and(|data| data.element_state.contains(ElementState::FOCUS))
    }

    pub fn active(&mut self) {
        if let Some(data) = self.element_data_mut() {
            data.element_state.insert(ElementState::ACTIVE);
        }
        self.mark_ancestors_dirty();
    }

    pub fn unactive(&mut self) {
        if let Some(data) = self.element_data_mut() {
            data.element_state.remove(ElementState::ACTIVE);
        }
        self.mark_ancestors_dirty();
    }

    pub fn is_active(&self) -> bool {
        self.element_data()
            .is_some_and(|data| data.element_state.contains(ElementState::ACTIVE))
    }

    pub(crate) fn has_inert_attribute(&self) -> bool {
        self.element_data()
            .is_some_and(|el| el.attrs().iter().any(|attr| &*attr.name.local == "inert"))
    }

    pub fn is_disabled(&self) -> bool {
        self.element_data().is_some_and(ElementData::is_disabled)
    }

    pub fn subdoc(&self) -> Option<&dyn Document> {
        self.element_data().and_then(|el| el.sub_doc_data())
    }

    pub fn subdoc_mut(&mut self) -> Option<&mut dyn Document> {
        self.element_data_mut().and_then(|el| el.sub_doc_data_mut())
    }

    pub fn text_input_v_centering_offset(&self, scale: f64) -> f64 {
        // For single-line inputs, add an offset to vertically center the text input layout
        // within the content box of it's node.
        if let Some(input_data) = self
            .data
            .downcast_element()
            .and_then(|el| el.text_input_data())
            && !input_data.is_multiline
            && let Some(layout) = input_data.editor.try_layout()
        {
            let content_box_height = self.final_layout().content_box_height();
            let scale_f32 = num_traits::ToPrimitive::to_f32(&scale).unwrap_or(1.0);
            let input_height = layout.height() / scale_f32;
            let y_offset = ((content_box_height - input_height) / 2.0).max(0.0);

            return f64::from(y_offset);
        }

        0.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum LineAxes {
    Level,
    Clockwise(f32),
    CounterClockwise(f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FontExtent {
    pub(crate) ascent: f32,
    pub(crate) descent: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NodeKind {
    Document,
    Element,
    AnonymousBlock,
    Text,
    Comment,
}

/// The different kinds of nodes in the DOM.
#[derive(Debug, Clone)]
pub enum NodeData {
    /// The `Document` itself - the root node of a HTML document.
    Document(Box<DocumentData>),

    /// An element with attributes.
    Element(Box<ElementData>),

    /// An anonymous block box
    AnonymousBlock(Box<ElementData>),

    /// A text node.
    Text(TextNodeData),

    /// A comment.
    Comment {
        /// The textual content of the comment
        contents: String,
    },
    // /// A `DOCTYPE` with name, public id, and system id. See
    // /// [document type declaration on wikipedia][https://en.wikipedia.org/wiki/Document_type_declaration]
    // Doctype { name: String, public_id: String, system_id: String },

    // /// A Processing instruction.
    // ProcessingInstruction { target: String, contents: String },
}

impl NodeData {
    #[must_use]
    pub fn downcast_element(&self) -> Option<&ElementData> {
        match self {
            Self::Element(data) | Self::AnonymousBlock(data) => Some(data),
            _ => None,
        }
    }

    pub fn downcast_element_mut(&mut self) -> Option<&mut ElementData> {
        match self {
            Self::Element(data) | Self::AnonymousBlock(data) => Some(data),
            _ => None,
        }
    }

    pub fn is_element_with_tag_name(&self, name: &impl PartialEq<LocalName>) -> bool {
        let Some(elem) = self.downcast_element() else {
            return false;
        };
        *name == elem.name.local
    }

    #[must_use]
    pub fn attrs(&self) -> Option<&[Attribute]> {
        Some(&self.downcast_element()?.attrs)
    }

    pub fn attr(&self, name: impl PartialEq<LocalName>) -> Option<&str> {
        self.downcast_element()?.attr(name)
    }

    pub fn has_attr(&self, name: impl PartialEq<LocalName>) -> bool {
        self.downcast_element()
            .is_some_and(|elem| elem.has_attr(name))
    }

    #[must_use]
    pub fn kind(&self) -> NodeKind {
        match self {
            NodeData::Document(_) => NodeKind::Document,
            NodeData::Element(_) => NodeKind::Element,
            NodeData::AnonymousBlock(_) => NodeKind::AnonymousBlock,
            NodeData::Text(_) => NodeKind::Text,
            NodeData::Comment { .. } => NodeKind::Comment,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TextNodeData {
    /// The textual content of the text node
    pub content: String,
}

impl TextNodeData {
    #[must_use]
    pub fn new(content: String) -> Self {
        Self { content }
    }
}

/*
-> Computed styles
-> Layout
-----> Needs to happen only when styles are computed
*/

// type DomRefCell<T> = RefCell<T>;

// pub struct DomData {
//     // ... we can probs just get away with using the html5ever types directly. basically just using the servo dom, but without the bindings
//     local_name: html5ever::LocalName,
//     tag_name: html5ever::QualName,
//     namespace: html5ever::Namespace,
//     prefix: DomRefCell<Option<html5ever::Prefix>>,
//     attrs: DomRefCell<Vec<Attr>>,
//     // attrs: DomRefCell<Vec<Dom<Attr>>>,
//     id_attribute: DomRefCell<Option<Atom>>,
//     is: DomRefCell<Option<LocalName>>,
//     // style_attribute: DomRefCell<Option<Arc<Locked<PropertyDeclarationBlock>>>>,
//     // attr_list: MutNullableDom<NamedNodeMap>,
//     // class_list: MutNullableDom<DOMTokenList>,
//     state: Cell<ElementState>,
// }

impl Node {
    pub fn tree(&self) -> &crate::NodeTree {
        // SAFETY: The parent NodeTree outlives every Node stored inside it.
        unsafe { &*self.tree }
    }

    #[track_caller]
    pub fn with(&self, id: NodeId) -> &Node {
        self.tree()
            .get(id)
            .expect("node id must refer to a live node in the tree")
    }

    pub fn print_tree(&self, level: usize) {
        use std::io::Write as _;

        let _ = writeln!(
            std::io::stdout(),
            "{} {} {:?} {} {:?}",
            "  ".repeat(level),
            self.id,
            self.parent,
            self.node_debug_str().replace('\n', ""),
            self.children
        );
        // println!("{} {:?}", "  ".repeat(level), self.children);
        for child_id in &self.children {
            let child = self.with(*child_id);
            child.print_tree(level + 1);
        }
    }

    pub fn index_of_child(&self, child_id: NodeId) -> Option<usize> {
        if let Some(child) = self.tree().get(child_id)
            && child.parent == Some(self.id)
        {
            let cached = child.sibling_index.load(Ordering::Relaxed);
            if cached != u32::MAX
                && let Ok(cached_idx) = usize::try_from(cached)
                && self.children.get(cached_idx) == Some(&child_id)
            {
                return Some(cached_idx);
            }
        }
        let idx = self.children.iter().position(|id| *id == child_id)?;
        if let Ok(idx_u32) = u32::try_from(idx)
            && let Some(child) = self.tree().get(child_id)
            && child.parent == Some(self.id)
        {
            child.sibling_index.store(idx_u32, Ordering::Relaxed);
        }
        Some(idx)
    }

    pub fn child_index(&self) -> Option<usize> {
        let parent = &self.tree()[self.parent?];
        let cached = self.sibling_index.load(Ordering::Relaxed);
        if cached != u32::MAX
            && let Ok(cached_idx) = usize::try_from(cached)
            && parent.children.get(cached_idx) == Some(&self.id)
        {
            return Some(cached_idx);
        }
        let idx = parent.children.iter().position(|id| *id == self.id)?;
        if let Ok(idx_u32) = u32::try_from(idx) {
            self.sibling_index.store(idx_u32, Ordering::Relaxed);
        }
        Some(idx)
    }

    pub fn forward(&self, steps: usize) -> Option<&Node> {
        let parent = &self.tree()[self.parent?];
        let child_idx = self.child_index()?;
        parent
            .children
            .get(child_idx.checked_add(steps)?)
            .map(|id| self.with(*id))
    }

    pub fn backward(&self, steps: usize) -> Option<&Node> {
        let parent = &self.tree()[self.parent?];
        let child_idx = self.child_index()?;
        parent
            .children
            .get(child_idx.checked_sub(steps)?)
            .map(|id| self.with(*id))
    }

    pub fn is_element(&self) -> bool {
        matches!(self.data, NodeData::Element { .. })
    }

    pub fn is_anonymous(&self) -> bool {
        matches!(self.data, NodeData::AnonymousBlock { .. })
    }

    pub fn is_text_node(&self) -> bool {
        matches!(self.data, NodeData::Text { .. })
    }

    pub fn element_data(&self) -> Option<&ElementData> {
        match self.data {
            NodeData::Element(ref data) | NodeData::AnonymousBlock(ref data) => Some(data),
            _ => None,
        }
    }

    pub fn element_data_mut(&mut self) -> Option<&mut ElementData> {
        match self.data {
            NodeData::Element(ref mut data) | NodeData::AnonymousBlock(ref mut data) => Some(data),
            _ => None,
        }
    }

    pub fn text_data(&self) -> Option<&TextNodeData> {
        match self.data {
            NodeData::Text(ref data) => Some(data),
            _ => None,
        }
    }

    pub fn text_data_mut(&mut self) -> Option<&mut TextNodeData> {
        match self.data {
            NodeData::Text(ref mut data) => Some(data),
            _ => None,
        }
    }

    pub fn node_debug_str(&self) -> String {
        let mut out = String::new();

        match &self.data {
            NodeData::Document(_) => {
                let _ = write!(out, "DOCUMENT");
            }
            // NodeData::Doctype { name, .. } => write!(s, "DOCTYPE {name}"),
            NodeData::Text(data) => {
                let bytes = data.content.as_bytes();
                let _ = write!(
                    out,
                    "TEXT {}",
                    std::str::from_utf8(bytes.split_at(10.min(bytes.len())).0)
                        .unwrap_or("INVALID UTF8")
                );
            }
            NodeData::Comment { .. } => {
                let _ = write!(out, "COMMENT");
            }
            NodeData::AnonymousBlock(_) => {
                let _ = write!(out, "AnonymousBlock");
            }
            NodeData::Element(data) => {
                let name = &data.name;
                let class = self.attr(local_name!("class")).unwrap_or("");
                let id = self.attr(local_name!("id")).unwrap_or("");
                let display = self.display_constructed_as().to_css_string();
                let _ = write!(out, "<{}", name.local);
                if !id.is_empty() {
                    let _ = write!(out, " #{id}");
                }
                if !class.is_empty() {
                    if class.contains(' ') {
                        let _ = write!(out, " class=\"{class}\"");
                    } else {
                        let _ = write!(out, " .{class}");
                    }
                }
                let _ = write!(out, "> ({display})");
            } // NodeData::ProcessingInstruction { .. } => write!(s, "ProcessingInstruction"),
        }
        out
    }

    pub fn attrs(&self) -> Option<&[Attribute]> {
        Some(&self.element_data()?.attrs)
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "public API signature preserved for workspace callers"
    )]
    pub fn attr(&self, name: LocalName) -> Option<&str> {
        let attr = self.attrs()?.iter().find(|id| id.name.local == name)?;
        Some(&attr.value)
    }

    pub fn primary_styles(&self) -> Option<impl Deref<Target = ServoArc<ComputedValues>>> {
        self.try_stylo_element_data()
            .and_then(StyloData::primary_styles)
    }

    /// A lazy Taffy style backed by this node's primary stylo style.
    ///
    /// Panics if the node has no computed styles: layout always runs after
    /// styling, and the only unstyled nodes (text, comments, descendants of
    /// `display: none`) are never queried by Taffy.
    pub(crate) fn is_native_toggle(&self) -> bool {
        self.element_data()
            .is_some_and(|el| el.checkbox_input_checked().is_some())
            && self
                .primary_styles()
                .is_some_and(|style| style.get_box().appearance != Appearance::None)
    }

    pub fn layout_style(&self) -> stylo_taffy::TaffyStyloStyle<ComputedStyleRef<'_>> {
        let styles = self
            .try_stylo_element_data()
            .and_then(StyloData::computed_styles)
            .expect("layout_style() called on a node without computed styles");

        let mut flags = stylo_taffy::StyleFlags::empty();
        if let Some(el) = self.data.downcast_element() {
            if crate::layout::replaced::is_replaced_element(&el.name.local) {
                flags |= stylo_taffy::StyleFlags::IS_REPLACED;
            }
            if el.name.local == local_name!("fieldset") {
                flags |= stylo_taffy::StyleFlags::IS_FIELDSET;
            }
            if el.name.local == local_name!("button") {
                flags |= stylo_taffy::StyleFlags::IS_BUTTON;
            }
            if self.is_native_toggle() {
                flags |= stylo_taffy::StyleFlags::IS_NATIVE_TOGGLE;
            }
            if el.is_button_input() {
                flags |= stylo_taffy::StyleFlags::IS_BUTTON_INPUT;
            } else if el.name.local == local_name!("input")
                || el.name.local == local_name!("textarea")
            {
                flags |= stylo_taffy::StyleFlags::IS_COMPRESSIBLE_REPLACED;
            }
            if let Some(inline_layout) = el.inline_layout_data.as_deref() {
                flags |= inline_layout.span_cb_flags;
            }
        }
        if self.overflow_goes_to_viewport() {
            flags |= stylo_taffy::StyleFlags::OVERFLOW_TO_VIEWPORT;
        }
        let facts = self.style_facts.load(Ordering::Relaxed);
        if facts & HELD_LIMITS != 0 {
            flags |= stylo_taffy::StyleFlags::HOLDS_SIZE_LIMITS;
        }
        if facts & SHOWS_BLOCK_SCROLLBAR != 0 {
            flags |= stylo_taffy::StyleFlags::SHOWS_BLOCK_SCROLLBAR;
        }
        if facts & SHOWS_INLINE_SCROLLBAR != 0 {
            flags |= stylo_taffy::StyleFlags::SHOWS_INLINE_SCROLLBAR;
        }

        let collapsed_border = self.element_data().and_then(ElementData::collapsed_border);
        #[cfg(feature = "writing-mode")]
        let mut style = {
            // Own-layout_wm by default: the node's own algorithm reads its style in its own axes
            let layout_wm = styles.writing_mode;
            stylo_taffy::TaffyStyloStyle::new_in(styles, flags, layout_wm)
        };
        #[cfg(not(feature = "writing-mode"))]
        let mut style = stylo_taffy::TaffyStyloStyle::new(styles, flags);
        style.collapsed_border = collapsed_border;
        style.custom_bars = self.custom_scrollbar().map(|custom| custom.sizes);
        style.device_scale = self.tree().device_scale();
        style
    }

    /// The node's style for Taffy, expressed in the axes of the writing mode `layout_wm` (the writing
    /// mode of the box laying this node out). Used for the child-style getters.
    #[cfg(feature = "writing-mode")]
    pub fn layout_style_in(
        &self,
        layout_wm: stylo_taffy::WritingMode,
    ) -> stylo_taffy::TaffyStyloStyle<ComputedStyleRef<'_>> {
        let mut style = self.layout_style();
        style.layout_wm = layout_wm;
        style
    }

    /// Whether the node has any `contain` value, which blocks `writing-mode` propagation from
    /// `<body>` to the root (css-writing-modes-3 §8).
    #[cfg(feature = "writing-mode")]
    pub(crate) fn has_containment(&self) -> bool {
        self.primary_styles()
            .is_some_and(|style| !style.clone_contain().is_empty())
    }

    /// Whether the node is a flex container with a column `flex-direction`, i.e. aligns its
    /// children's `align-self` in its inline axis.
    #[cfg(feature = "writing-mode")]
    pub(crate) fn is_column_flex_container(&self) -> bool {
        self.primary_styles().is_some_and(|style| {
            style.clone_display().inside() == DisplayInside::Flex
                && !self
                    .element_data()
                    .is_some_and(ElementData::is_button_input)
                && matches!(
                    style.get_position().flex_direction,
                    FlexDirection::Column | FlexDirection::ColumnReverse
                )
        })
    }

    /// The node's computed `writing-mode` (horizontal-tb for nodes without styles)
    #[cfg(feature = "writing-mode")]
    pub fn writing_mode(&self) -> stylo_taffy::WritingMode {
        self.primary_styles()
            .map_or(stylo_taffy::WritingMode::empty(), |style| {
                style.writing_mode
            })
    }

    /// The node's `display` as a [`taffy::Display`]. Returns [`taffy::Display::Block`]
    /// for nodes without computed styles (e.g. text nodes).
    pub fn taffy_display(&self) -> taffy::Display {
        self.primary_styles()
            .map_or(taffy::Display::Block, |style| {
                let display = style.clone_display();
                if self
                    .element_data()
                    .is_some_and(ElementData::is_button_input)
                    && !matches!(
                        display.inside(),
                        DisplayInside::None | DisplayInside::Contents
                    )
                {
                    taffy::Display::FlowRoot
                } else {
                    stylo_taffy::convert::display(display)
                }
            })
    }

    /// The node's `position` as a [`taffy::Position`]. Returns [`taffy::Position::Static`]
    /// for nodes without computed styles (e.g. text nodes).
    pub fn taffy_position(&self) -> taffy::Position {
        self.primary_styles()
            .map_or(taffy::Position::Static, |style| {
                stylo_taffy::convert::position(style.get_box().position)
            })
    }

    /// Whether the node is an out-of-flow box that Taffy positions from its containing
    /// block's hoisted child list rather than from its parent (`display: none` boxes
    /// generate no box and are never hoisted).
    pub fn is_out_of_flow(&self) -> bool {
        self.primary_styles()
            .is_some_and(|style| style_is_out_of_flow(&style))
    }

    /// Record in [`Node::out_of_flow`] whether `style` (the node's new primary style)
    /// makes its box out of flow.
    pub(crate) fn record_positioning(&self, style: &ComputedValues) {
        self.out_of_flow
            .store(style_is_out_of_flow(style), Ordering::Relaxed);
        let limited = crate::layout::has_limit_keywords(style);
        let mut facts = 0;
        if style.get_box().position == Position::Sticky {
            facts |= STICKY;
        }
        if limited {
            facts |= LIMIT_KEYWORDS;
            self.tree().note_limit_keywords();
        }
        if is_transformed(style.get_box()) {
            self.tree().note_transforms();
        }
        if crate::layout::has_subgrid_axis(style) {
            self.tree().note_subgrid();
        }
        if stylo_taffy::holds_size_limits(style) {
            facts |= HELD_LIMITS;
        }
        if crate::layout::may_shape_block_box(self, style) {
            facts |= BLOCK_SHAPING;
        }
        if is_placed_plainly(style) {
            facts |= PLACED_PLAINLY;
        }
        let auto = crate::layout::auto_scrollbars(self, style);
        if auto.block || auto.inline {
            let shown = self.style_facts.load(Ordering::Relaxed);
            facts |= MAY_SHOW_SCROLLBAR;
            if auto.block {
                facts |= shown & SHOWS_BLOCK_SCROLLBAR;
            }
            if auto.inline {
                facts |= shown & SHOWS_INLINE_SCROLLBAR;
            }
        }
        let previous = self.style_facts.swap(facts, Ordering::Relaxed);
        if (previous ^ facts) & PLACED_PLAINLY != 0 {
            self.tree().note_placement_change();
        }
    }

    #[inline]
    pub(crate) fn may_shape_its_block_box(&self) -> bool {
        self.style_facts.load(Ordering::Relaxed) & BLOCK_SHAPING != 0
    }

    #[inline]
    pub(crate) fn may_show_scrollbar(&self) -> bool {
        self.style_facts.load(Ordering::Relaxed) & MAY_SHOW_SCROLLBAR != 0
    }

    #[inline]
    pub(crate) fn shows_block_scrollbar(&self) -> bool {
        self.style_facts.load(Ordering::Relaxed) & SHOWS_BLOCK_SCROLLBAR != 0
    }

    #[inline]
    pub(crate) fn shows_inline_scrollbar(&self) -> bool {
        self.style_facts.load(Ordering::Relaxed) & SHOWS_INLINE_SCROLLBAR != 0
    }

    pub(crate) fn shown_scrollbars(&self) -> stylo_taffy::gutter::ShownScrollbars {
        stylo_taffy::gutter::ShownScrollbars {
            block: self.shows_block_scrollbar(),
            inline: self.shows_inline_scrollbar(),
            custom: self.custom_scrollbar().map(|custom| custom.sizes),
        }
    }

    #[inline]
    pub(crate) fn has_custom_scrollbar(&self) -> bool {
        self.flags.contains(NodeFlags::CUSTOM_SCROLLBAR)
    }

    pub(crate) fn scrolls_viewport(&self) -> bool {
        self.tree().viewport_bars().root == Some(self.id)
    }

    pub(crate) fn note_custom_scrollbar(&mut self, is_custom: bool) {
        self.flags.set(NodeFlags::CUSTOM_SCROLLBAR, is_custom);
    }

    #[inline]
    #[must_use]
    pub fn custom_scrollbar(&self) -> Option<&CustomScrollbar> {
        self.has_custom_scrollbar()
            .then(|| self.tree().custom_scrollbar(self.id))
            .flatten()
    }

    pub(crate) fn set_shown_scrollbars(&self, shown: stylo_taffy::gutter::ShownScrollbars) {
        let mut bits = 0;
        if shown.block {
            bits |= SHOWS_BLOCK_SCROLLBAR;
        }
        if shown.inline {
            bits |= SHOWS_INLINE_SCROLLBAR;
        }
        let kept = self.style_facts.load(Ordering::Relaxed)
            & !(SHOWS_BLOCK_SCROLLBAR | SHOWS_INLINE_SCROLLBAR);
        self.style_facts.store(kept | bits, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn has_limit_keywords(&self) -> bool {
        self.style_facts.load(Ordering::Relaxed) & LIMIT_KEYWORDS != 0
    }

    #[inline]
    pub(crate) fn is_placed_plainly(&self) -> bool {
        self.style_facts.load(Ordering::Relaxed) & PLACED_PLAINLY != 0
    }

    #[inline]
    #[must_use]
    pub fn is_plain_child_of(&self, painter: NodeId) -> bool {
        self.is_placed_plainly()
            && self.layout_parent.get() == Some(painter)
            && self.transform().is_none()
    }

    #[inline]
    pub(crate) fn may_be_sticky(&self) -> bool {
        self.style_facts.load(Ordering::Relaxed) & STICKY != 0
    }

    pub fn text_content(&self) -> String {
        let mut out = String::new();
        self.write_text_content(&mut out);
        out
    }

    fn write_text_content(&self, out: &mut String) {
        match &self.data {
            NodeData::Text(data) => {
                out.push_str(&data.content);
            }
            NodeData::Element(..) | NodeData::AnonymousBlock(..) => {
                for child_id in &self.children {
                    self.with(*child_id).write_text_content(out);
                }
            }
            _ => {}
        }
    }

    pub fn flush_style_attribute(&mut self, url_extra_data: &UrlExtraData) {
        let guard = self.tree().guard().clone();
        if let NodeData::Element(ref mut elem_data) = self.data {
            elem_data.flush_style_attribute(&guard, url_extra_data);
        }
    }

    /// The `order` sort key of this node within a flex/grid container's
    /// `layout_children`. The list is stable-sorted by this key when the
    /// container's children are constructed (`collect_layout_children`) and
    /// re-collected when a child's `order` changes (`REORDER_CHILDREN` damage).
    ///
    /// `::before/::after` pseudos are flex/grid items and honor `order`. They
    /// sit first/last in the constructed list, and the sort is stable, so
    /// ties keep `::before` first and `::after` last. Out-of-flow children are
    /// not flex/grid items, so they key as 0 and keep source order.
    pub fn order(&self) -> i32 {
        self.primary_styles()
            .filter(|style| {
                !matches!(
                    style.get_box().position,
                    Position::Absolute | Position::Fixed
                )
            })
            .map_or(0, |style| style.clone_order())
    }

    pub fn relative_offset(&self, basis: taffy::Size<f32>, is_rtl: bool) -> taffy::Point<f32> {
        use taffy::MaybeResolve as _;
        let is_relative = self
            .primary_styles()
            .is_some_and(|style| style.clone_position() == Position::Relative);
        if !is_relative {
            return taffy::Point::ZERO;
        }
        let style = self.layout_style();
        let inset = taffy::CoreStyle::inset(&style);
        let resolve = |value: taffy::LengthPercentageAuto, basis: f32| {
            value.maybe_resolve(Some(basis), crate::layout::resolve_calc_value)
        };
        let left = resolve(inset.left, basis.width);
        let right = resolve(inset.right, basis.width).map(|right| -right);
        let top = resolve(inset.top, basis.height);
        let bottom = resolve(inset.bottom, basis.height).map(|bottom| -bottom);
        taffy::Point {
            x: if is_rtl {
                right.or(left)
            } else {
                left.or(right)
            }
            .unwrap_or(0.0),
            y: top.or(bottom).unwrap_or(0.0),
        }
    }

    pub fn z_index(&self) -> i32 {
        self.primary_styles()
            .map_or(0, |style| style.clone_z_index().integer_or(0))
    }

    // https://developer.mozilla.org/en-US/docs/Web/CSS/CSS_positioned_layout/Stacking_context#features_creating_stacking_contexts
    pub fn is_stacking_context_root(&self, is_flex_or_grid_item: bool) -> bool {
        let Some(style) = self.primary_styles() else {
            return false;
        };

        let position = style.clone_position();
        let has_z_index = !style.clone_z_index().is_auto();

        if style.clone_opacity() < 1.0 {
            return true;
        }

        let position_based = match position {
            Position::Fixed | Position::Sticky => true,
            Position::Relative | Position::Absolute => has_z_index,
            Position::Static => has_z_index && is_flex_or_grid_item,
        };
        if position_based {
            return true;
        }

        let box_style = style.get_box();
        let mut hinted = WillChangeBits::STACKING_CONTEXT_UNCONDITIONAL
            | WillChangeBits::TRANSFORM
            | WillChangeBits::OPACITY
            | WillChangeBits::PERSPECTIVE
            | WillChangeBits::CONTAIN;
        if position != Position::Static || is_flex_or_grid_item {
            hinted |= WillChangeBits::Z_INDEX;
        }
        if box_style.will_change.bits.intersects(hinted) {
            return true;
        }
        if !box_style.transform.0.is_empty()
            || !matches!(box_style.rotate, Rotate::None)
            || !matches!(box_style.scale, Scale::None)
            || !matches!(box_style.translate, Translate::None)
        {
            return true;
        }

        if self.applies_atomic_paint_effect() {
            return true;
        }

        if style.get_box().isolation == Isolation::Isolate {
            return true;
        }

        if style.get_effects().mix_blend_mode != style::computed_values::mix_blend_mode::T::Normal {
            return true;
        }

        let display = box_style.display;
        let is_table_part = display.outside() == DisplayOutside::InternalTable
            && display.inside() != DisplayInside::TableCell;
        box_style
            .slow_clone_contain()
            .intersects(Contain::PAINT | Contain::LAYOUT)
            && !display.is_inline_flow()
            && !is_table_part
    }

    /// Whether this node's styles apply an atomic paint effect (opacity, filter,
    /// clip-path, mask) to its subtree.
    pub(crate) fn applies_atomic_paint_effect(&self) -> bool {
        use style::values::computed::basic_shape::ClipPath;
        use style::values::generics::image::GenericImage;

        let Some(style) = self.primary_styles() else {
            return false;
        };

        if style.clone_opacity() < 1.0 {
            return true;
        }

        let effects = style.get_effects();
        if !effects.filter.0.is_empty() {
            return true;
        }

        if !matches!(style.get_clip_path(), ClipPath::None) {
            return true;
        }

        style
            .get_svg()
            .mask_image
            .0
            .iter()
            .any(|image| !matches!(image, GenericImage::None))
    }

    /// Takes an (x, y) position (relative to the *parent's* top-left corner) and returns:
    ///    - None if the position is outside of this node's bounds
    ///    - Some(`HitResult`) if the position is within the node but doesn't match any children
    ///    - The result of recursively calling `child.hit()` on the the child element that is
    ///      positioned at that position if there is one.
    ///
    /// Hit testing may run between a DOM mutation and the next `resolve`, so the
    /// paint lists and inline layouts it walks can still name nodes the mutation
    /// dropped; those are skipped.
    ///
    /// TODO: z-index
    /// (If multiple children are positioned at the position then a random one will be recursed into)
    pub fn hit(&self, x_pos: f32, y_pos: f32, scale: f64) -> Option<HitResult> {
        self.hit_inner(x_pos, y_pos, scale, &mut None)
    }

    pub(crate) fn hit_inner(
        &self,
        x_pos: f32,
        y_pos: f32,
        scale: f64,
        control: &mut Option<crate::node::OverflowControl>,
    ) -> Option<HitResult> {
        let units = num_traits::ToPrimitive::to_f32(&scale)
            .filter(|scale| scale.is_finite() && *scale > 0.0)
            .unwrap_or(1.0)
            * crate::layout::round::LAYOUT_UNITS;
        let layout_unit = |value: f32| (value * units).floor() / units;
        with_deep_stack(|| {
            self.hit_phased(
                layout_unit(x_pos),
                layout_unit(y_pos),
                super::hit_probe::HitProbe::device_pixel(scale),
                control,
            )
        })
        .map(|(hit, _)| hit)
    }

    fn hit_phased(
        &self,
        x_pos: f32,
        y_pos: f32,
        probe: super::hit_probe::HitProbe,
        control: &mut Option<crate::node::OverflowControl>,
    ) -> Option<(HitResult, HitPhase)> {
        let (hit, phase) = self.hit_unphased(x_pos, y_pos, probe, control)?;
        let phase = match phase {
            HitPhase::Positioned => HitPhase::Positioned,
            inner => self.hit_phase().unwrap_or(inner),
        };
        Some((hit, phase))
    }

    fn hit_unphased(
        &self,
        x_pos: f32,
        y_pos: f32,
        probe: super::hit_probe::HitProbe,
        control: &mut Option<crate::node::OverflowControl>,
    ) -> Option<(HitResult, HitPhase)> {
        let style = self.hit_style();
        if style.contains(super::hit_style::HitStyle::HIDDEN) || self.has_inert_attribute() {
            return None;
        }
        let pointer_events_none = style.contains(super::hit_style::HitStyle::POINTER_EVENTS_NONE);
        let is_rtl = style.contains(super::hit_style::HitStyle::RTL);

        let origin = self.hit_origin(style);
        let mut local_x = x_pos - origin.x;
        let mut local_y = y_pos - origin.y;

        let scale = probe.scale;
        let mut probe = probe;
        if let Some(transform) = self.transform() {
            (local_x, local_y, probe) = probe.through(transform.inverse(), local_x, local_y);
        }

        if self.hit_clip_path_excludes(style, local_x, local_y) {
            return None;
        }

        let scroll = self.scroll_offset();
        let (scroll_x, scroll_y) = (
            num_traits::ToPrimitive::to_f32(&scroll.x).unwrap_or(0.0),
            num_traits::ToPrimitive::to_f32(&scroll.y).unwrap_or(0.0),
        );
        local_x += scroll_x;
        local_y += scroll_y;

        let span = probe.span(local_x, local_y);
        let bounds = self.hit_bounds_check(span, (scroll_x, scroll_y), scale, is_rtl);
        if !bounds.matches_any {
            return None;
        }

        // Descendants overwrite, so the innermost scroll container's thumb
        // wins. Thumb coords are border-box relative (unscrolled).
        if bounds.matches_self && !self.scrolls_viewport() {
            self.update_overflow_control(local_x, local_y, scale, control);
        }

        let reach @ (reaches_layers, reaches_flow) = self.hit_reach(span, scroll_x, scroll_y);

        // Text clusters and callers of the returned coordinates work in the
        // inline root's content box, but embedded boxes store border-box
        // relative locations like every other child; apply the offset only
        // where content-box coordinates are wanted, or atomic inlines in a
        // padded inline root are hit one padding down and right of where
        // they are painted.
        let (flow_x, flow_y) = match self
            .columns()
            .map(|columns| columns.flow_point(local_x, local_y))
        {
            Some(Some(point)) => (point.x, point.y),
            Some(None) => {
                return (bounds.matches_self && !pointer_events_none).then_some((
                    HitResult {
                        node_id: self.id,
                        x: local_x,
                        y: local_y,
                        is_text: false,
                    },
                    HitPhase::BlockBackground,
                ));
            }
            None => (local_x, local_y),
        };

        let content_box_offset = if self.flags.is_inline_root() {
            taffy::Point {
                x: self.final_layout().padding.left + self.final_layout().border.left,
                y: self.final_layout().padding.top + self.final_layout().border.top,
            }
        } else {
            taffy::Point::ZERO
        };
        let own_hit = || {
            (bounds.matches_self && !pointer_events_none).then_some((
                HitResult {
                    node_id: self.id,
                    x: flow_x - content_box_offset.x,
                    y: flow_y - content_box_offset.y,
                    is_text: false,
                },
                HitPhase::BlockBackground,
            ))
        };
        if !reaches_layers && !reaches_flow {
            return own_hit();
        }

        let pos = taffy::Point {
            x: flow_x,
            y: flow_y,
        };
        self.hit_descendants(
            pos,
            content_box_offset,
            probe,
            reach,
            bounds.matches_hoisted_content,
            control,
        )
        .or_else(own_hit)
    }

    fn update_overflow_control(
        &self,
        local_x: f32,
        local_y: f32,
        scale: f64,
        control: &mut Option<crate::node::OverflowControl>,
    ) {
        let unscrolled_x = f64::from(local_x) - self.scroll_offset().x;
        let unscrolled_y = f64::from(local_y) - self.scroll_offset().y;
        if let Some(node_id) = self.resizer_at_local(unscrolled_x, unscrolled_y, scale) {
            *control = Some(crate::node::OverflowControl::Resizer(node_id));
        } else if let Some(sb) = self.scrollbar_at_local(unscrolled_x, unscrolled_y) {
            *control = Some(crate::node::OverflowControl::Scrollbar(sb));
        }
    }

    fn hit_reach(&self, span: taffy::Rect<f32>, scroll_x: f32, scroll_y: f32) -> (bool, bool) {
        let reaches = |clip: taffy::Rect<f32>| {
            span.right > clip.left + scroll_x
                && span.left < clip.right + scroll_x
                && span.bottom > clip.top + scroll_y
                && span.top < clip.bottom + scroll_y
        };
        let clip = self.hit_clip();
        (
            clip.is_none_or(|clip| reaches(clip.layers)),
            clip.is_none_or(|clip| reaches(clip.flow)),
        )
    }

    fn hit_descendants(
        &self,
        pos: taffy::Point<f32>,
        content_box_offset: taffy::Point<f32>,
        probe: super::hit_probe::HitProbe,
        reach @ (reaches_layers, _): (bool, bool),
        matches_hoisted_content: bool,
        control: &mut Option<crate::node::OverflowControl>,
    ) -> Option<(HitResult, HitPhase)> {
        // Positive z_index hoisted children
        if matches_hoisted_content
            && reaches_layers
            && let Some(hoisted) = self.stacking_context()
            && let Some(hit) = self.hit_hoisted_children(
                hoisted.pos_z_hoisted_children().rev(),
                pos,
                probe,
                control,
            )
        {
            return Some(hit);
        }

        if let Some(hit) = self.hit_paint_children(pos, content_box_offset, probe, reach, control) {
            return Some(hit);
        }

        // Negative z_index hoisted children
        if matches_hoisted_content
            && reaches_layers
            && let Some(hoisted) = self.stacking_context()
            && let Some(hit) = self.hit_hoisted_children(
                hoisted.neg_z_hoisted_children().rev(),
                pos,
                probe,
                control,
            )
        {
            return Some(hit);
        }

        // Inline children
        if self.flags.is_inline_root() {
            return self.hit_inline_children(pos, content_box_offset, probe, reach, control);
        }

        None
    }

    fn hit_bounds_check(
        &self,
        span: taffy::Rect<f32>,
        (scroll_x, scroll_y): (f32, f32),
        scale: f64,
        is_rtl: bool,
    ) -> HitBounds {
        let matches_self = self.hit_matches_self(span, (scroll_x, scroll_y));

        let matches_hoisted_content = match self.stacking_context() {
            Some(sc) => {
                let bbox = sc.hoisted_content_bbox(self.tree(), self.id, scale);
                span.right >= bbox.left
                    && span.left <= bbox.right
                    && span.bottom >= bbox.top
                    && span.top <= bbox.bottom
            }
            None => false,
        };

        HitBounds {
            matches_self,
            matches_hoisted_content,
            matches_any: matches_self
                || matches_hoisted_content
                || self.hit_matches_content(span, is_rtl)
                || self.hit_matches_overflow(span, scale),
        }
    }

    fn hit_matches_self(&self, span: taffy::Rect<f32>, (scroll_x, scroll_y): (f32, f32)) -> bool {
        let unsnapped = self.layout_data().unsnapped;
        let (left, top) = (unsnapped.offset.x + scroll_x, unsnapped.offset.y + scroll_y);
        unsnapped.size.width > 0.0
            && unsnapped.size.height > 0.0
            && !(span.right <= left
                || span.left >= unsnapped.size.width + left
                || span.bottom <= top
                || span.top >= unsnapped.size.height + top)
    }

    fn hit_leaf_misses(&self, x_pos: f32, y_pos: f32, probe: super::hit_probe::HitProbe) -> bool {
        if self.may_be_sticky()
            || self.transform().is_some()
            || self.flags.is_inline_root()
            || self
                .paint_children()
                .is_some_and(|children| !children.is_empty())
        {
            return false;
        }
        self.hit_plainly_misses(x_pos, y_pos, probe)
    }

    fn hit_plainly_misses(
        &self,
        x_pos: f32,
        y_pos: f32,
        probe: super::hit_probe::HitProbe,
    ) -> bool {
        if self
            .stacking_context()
            .is_some_and(|sc| !sc.children.is_empty())
        {
            return false;
        }
        let location = self.final_layout().location;
        let scroll = self.scroll_offset();
        let scroll = (
            num_traits::ToPrimitive::to_f32(&scroll.x).unwrap_or(0.0),
            num_traits::ToPrimitive::to_f32(&scroll.y).unwrap_or(0.0),
        );
        let span = probe.span(x_pos - location.x + scroll.0, y_pos - location.y + scroll.1);
        !(self.hit_matches_self(span, scroll)
            || self.hit_matches_content(span, false)
            || self.hit_matches_content(span, true)
            || self.hit_matches_overflow(span, probe.scale))
    }

    fn hit_matches_content(&self, span: taffy::Rect<f32>, is_rtl: bool) -> bool {
        let layout = self.final_layout();
        let overflow_rect = layout.scrollable_overflow_rect;
        let (gutter_left, gutter_top) = (is_rtl, false);
        #[cfg(feature = "writing-mode")]
        let (gutter_left, gutter_top) = {
            let wm = self.layout_data().writing_mode;
            if wm.swaps_axes() {
                (wm.block_left_is_end(), wm.direction().is_rtl())
            } else {
                (gutter_left, gutter_top)
            }
        };
        let client_x = layout.border.left
            + if gutter_left {
                layout.scrollbar_size.width
            } else {
                0.0
            };
        let client_y = layout.border.top
            + if gutter_top {
                layout.scrollbar_size.height
            } else {
                0.0
            };
        !(span.right < overflow_rect.left() + client_x
            || span.left > overflow_rect.right() + client_x
            || span.bottom < overflow_rect.top() + client_y
            || span.top > overflow_rect.bottom() + client_y)
    }

    fn hit_matches_overflow(&self, span: taffy::Rect<f32>, scale: f64) -> bool {
        // `scrollable_overflow` is stored in device (scaled) pixels, whereas the
        // coordinates here are in CSS pixels, so unscale it before comparing.
        let overflow = *self.scrollable_overflow();
        let unscaled = |edge: f64| num_traits::ToPrimitive::to_f32(&(edge / scale)).unwrap_or(0.0);
        span.right >= unscaled(overflow.x0)
            && span.left <= unscaled(overflow.x1)
            && span.bottom >= unscaled(overflow.y0)
            && span.top <= unscaled(overflow.y1)
    }

    fn hit_hoisted_children<'a>(
        &self,
        children: impl Iterator<Item = &'a HoistedPaintChild>,
        pos: taffy::Point<f32>,
        probe: super::hit_probe::HitProbe,
        control: &mut Option<crate::node::OverflowControl>,
    ) -> Option<(HitResult, HitPhase)> {
        for hoisted_child in children {
            let Some(child) = self.tree().get(hoisted_child.node_id) else {
                continue;
            };
            let child_origin = hoisted_child.position(self.tree(), self.id);
            let child_x = pos.x - child_origin.x;
            let child_y = pos.y - child_origin.y;
            if child.hit_leaf_misses(child_x, child_y, probe) {
                continue;
            }
            if hoisted_child.is_clipped_at(self.tree(), self.id, probe.span(child_x, child_y)) {
                continue;
            }
            if let Some((hit, _)) =
                with_deep_stack(|| child.hit_phased(child_x, child_y, probe, control))
            {
                return Some((hit, HitPhase::Positioned));
            }
        }
        None
    }

    fn hit_paint_children(
        &self,
        pos: taffy::Point<f32>,
        content_box_offset: taffy::Point<f32>,
        probe: super::hit_probe::HitProbe,
        (reaches_layers, reaches_flow): (bool, bool),
        control: &mut Option<crate::node::OverflowControl>,
    ) -> Option<(HitResult, HitPhase)> {
        let is_inline_root = self.flags.is_inline_root();
        let mut deferred: Option<(HitPhase, HitResult)> = None;
        let scale = probe.scale;
        let span = probe.span(pos.x, pos.y).map(|edge| f64::from(edge) * scale);
        let groups = self.paint_groups_near(scale, |group| {
            span.right < group.x0
                || span.left > group.x1
                || span.bottom < group.y0
                || span.top > group.y1
        });
        for child_id in groups.rev().flat_map(|group| group.iter().rev()) {
            let Some(child) = self.tree().get(*child_id) else {
                continue;
            };
            if is_inline_root && child.is_float_under_text() {
                continue;
            }
            let is_reached = if reaches_layers == reaches_flow {
                reaches_flow
            } else if child.is_hit_layer() {
                reaches_layers
            } else {
                reaches_flow
            };
            if !is_reached {
                continue;
            }
            let Some((hit, phase)) = self.hit_paint_child(child, pos.x, pos.y, probe, control)
            else {
                continue;
            };
            let is_line_box = is_inline_root
                && child.layout_parent.get() == Some(self.id)
                && !child.is_hit_layer()
                && child.display_constructed_as().outside()
                    == style::values::specified::box_::DisplayOutside::Inline;
            let later_text = is_line_box
                .then(|| {
                    self.inline_hit(
                        pos.x,
                        pos.y,
                        &probe,
                        super::inline_hit::InlineScope::Above(child.id),
                    )
                })
                .flatten()
                .map(|found| {
                    let hit = HitResult {
                        node_id: found.node_id,
                        x: pos.x - content_box_offset.x,
                        y: pos.y - content_box_offset.y,
                        is_text: found.is_text,
                    };
                    let phase = self.inline_hit_phase(&hit);
                    (hit, phase)
                })
                .filter(|(_, phase)| match phase {
                    HitPhase::Positioned => reaches_layers,
                    _ => reaches_flow,
                });
            let (hit, phase) = later_text.unwrap_or((hit, phase));
            if phase >= HitPhase::Foreground {
                return Some((hit, phase));
            }
            if deferred.as_ref().is_none_or(|(kept, _)| phase > *kept) {
                deferred = Some((phase, hit));
            }
        }
        deferred.map(|(phase, hit)| (hit, phase))
    }

    fn hit_inline_children(
        &self,
        pos: taffy::Point<f32>,
        content_box_offset: taffy::Point<f32>,
        probe: super::hit_probe::HitProbe,
        (reaches_layers, reaches_flow): (bool, bool),
        control: &mut Option<crate::node::OverflowControl>,
    ) -> Option<(HitResult, HitPhase)> {
        let inline_x = pos.x - content_box_offset.x;
        let inline_y = pos.y - content_box_offset.y;
        let scope = if self.flags.hoists_inline_layers() {
            super::inline_hit::InlineScope::Flow
        } else {
            super::inline_hit::InlineScope::All
        };
        if let Some(hit) = self.inline_hit(pos.x, pos.y, &probe, scope) {
            let hit = HitResult {
                node_id: hit.node_id,
                x: inline_x,
                y: inline_y,
                is_text: hit.is_text,
            };
            let phase = self.inline_hit_phase(&hit);
            let is_reached = match phase {
                HitPhase::Positioned => reaches_layers,
                _ => reaches_flow,
            };
            if is_reached {
                return Some((hit, phase));
            }
        }
        for child_id in self.paint_children().into_iter().flatten().rev() {
            let Some(child) = self.tree().get(*child_id) else {
                continue;
            };
            if !child.is_float_under_text() || !reaches_flow {
                continue;
            }
            if let Some(hit) = self.hit_paint_child(child, pos.x, pos.y, probe, control) {
                return Some(hit);
            }
        }
        None
    }

    fn inline_hit_phase(&self, hit: &HitResult) -> HitPhase {
        let mut phase = if hit.is_text {
            HitPhase::Foreground
        } else {
            HitPhase::BlockBackground
        };
        let mut current = self.tree().get(hit.node_id);
        while let Some(node) = current.filter(|node| node.id != self.id) {
            match node.hit_phase() {
                Some(HitPhase::Positioned) => return HitPhase::Positioned,
                Some(own) => phase = own,
                None => {}
            }
            current = node.layout_parent.get().and_then(|id| self.tree().get(id));
        }
        phase
    }

    fn hit_paint_child(
        &self,
        child: &Node,
        x_pos: f32,
        y_pos: f32,
        probe: super::hit_probe::HitProbe,
        control: &mut Option<crate::node::OverflowControl>,
    ) -> Option<(HitResult, HitPhase)> {
        if child.is_plain_child_of(self.id) && child.hit_plainly_misses(x_pos, y_pos, probe) {
            return None;
        }
        if child.is_hoisted_inline_layer() {
            return self.hit_inline_layer(child, x_pos, y_pos, probe);
        }
        let child_position = child.taffy_position();
        let mut child_x = x_pos;
        let mut child_y = y_pos;
        if child_position == taffy::Position::Fixed && self.containing_block().is_none() {
            child_x -= num_traits::ToPrimitive::to_f32(&self.scroll_offset().x).unwrap_or(0.0);
            child_y -= num_traits::ToPrimitive::to_f32(&self.scroll_offset().y).unwrap_or(0.0);
            let viewport_scroll = self.tree().viewport_scroll();
            child_x -= num_traits::ToPrimitive::to_f32(&viewport_scroll.x).unwrap_or(0.0);
            child_y -= num_traits::ToPrimitive::to_f32(&viewport_scroll.y).unwrap_or(0.0);
        } else if let Some(offset) = child.lifted_paint_offset(self.id) {
            child_x -= offset.x;
            child_y -= offset.y;
        }
        if child.hit_leaf_misses(child_x, child_y, probe) {
            return None;
        }
        with_deep_stack(|| child.hit_phased(child_x, child_y, probe, control))
    }

    fn hit_inline_layer(
        &self,
        layer: &Node,
        x_pos: f32,
        y_pos: f32,
        probe: super::hit_probe::HitProbe,
    ) -> Option<(HitResult, HitPhase)> {
        let root = layer.inline_root_ancestor()?;
        let offset = root
            .lifted_paint_offset(self.id)
            .unwrap_or(taffy::Point::ZERO);
        let layout = root.final_layout();
        let origin = layout.location + root.sticky_offset();
        let local_x = x_pos - offset.x - origin.x;
        let local_y = y_pos - offset.y - origin.y;
        let hit = root.inline_hit(
            local_x,
            local_y,
            &probe,
            super::inline_hit::InlineScope::Layer(layer.id),
        )?;
        Some((
            HitResult {
                node_id: hit.node_id,
                x: local_x - layout.padding.left - layout.border.left,
                y: local_y - layout.padding.top - layout.border.top,
                is_text: hit.is_text,
            },
            HitPhase::Positioned,
        ))
    }

    /// Find the inline root ancestor of this node (or self if this is an inline root).
    /// Returns None if no inline root ancestor exists.
    pub fn inline_root_ancestor(&self) -> Option<&Node> {
        let mut node = self;
        loop {
            if node.flags.is_inline_root() {
                return Some(node);
            }
            let id = node.layout_parent.get()?;
            node = self.with(id);
        }
    }

    pub(super) fn inset_basis(&self) -> crate::util::InsetBasis {
        let layout = self.unrounded_layout();
        let content = layout.content_box_size();
        let scale = self
            .element_data()
            .and_then(|data| data.inline_layout_data.as_ref())
            .map_or(1.0, |inline| inline.layout.scale());
        crate::util::InsetBasis {
            width: content.width,
            height: self.has_definite_height().then_some(content.height),
            scale,
        }
    }

    fn has_definite_height(&self) -> bool {
        let mut node = self;
        loop {
            let Some(styles) = node.primary_styles() else {
                return false;
            };
            let style::values::computed::Size::LengthPercentage(value) =
                &styles.get_position().height
            else {
                return false;
            };
            if value.0.to_length().is_some() {
                return true;
            }
            match node.containing_block() {
                Some(id) => node = self.with(id),
                None => return true,
            }
        }
    }

    pub fn inline_relative_offset(&self) -> (f32, f32) {
        let (Some(styles), Some(root)) = (self.primary_styles(), self.inline_root_ancestor())
        else {
            return (0.0, 0.0);
        };
        crate::util::inline_relative_offset(&styles, root.inset_basis())
    }

    pub(crate) fn inline_relative_shift(&self) -> (f32, f32) {
        let Some(root) = self.inline_root_ancestor() else {
            return (0.0, 0.0);
        };
        let basis = root.inset_basis();
        let mut shift = (0.0, 0.0);
        let mut current = Some(self.id);
        while let Some(id) = current.filter(|id| *id != root.id) {
            let node = self.with(id);
            if let Some(styles) = node.primary_styles() {
                let (across, down) = crate::util::inline_relative_offset(&styles, basis);
                shift = (shift.0 + across, shift.1 + down);
            }
            current = node.parent;
        }
        shift
    }

    /// Get the text byte offset at a given point, using coordinates already transformed
    /// to be relative to this inline root's content box.
    /// Returns `Some(byte_offset)` if the point hits text, None otherwise.
    pub fn text_offset_at_point(&self, x_pos: f32, y_pos: f32) -> Option<usize> {
        if !self.flags.is_inline_root() {
            return None;
        }

        let element_data = self.element_data()?;
        let inline_layout = element_data.inline_layout_data.as_ref()?;
        let layout = &inline_layout.layout;
        let scale = layout.scale();
        let (across, down) = match self.caret_target(x_pos, y_pos) {
            super::caret::CaretTarget::Offset(offset) => return Some(offset),
            super::caret::CaretTarget::Shift(shift) => shift,
        };
        let (inline, block) =
            self.inline_layout_point(inline_layout.block_offset, x_pos - across, y_pos - down);

        if let Some((_, line)) = layout.line_for_offset(block * scale) {
            if let Some(edge) = super::caret::edge_beyond_line(&line, inline * scale) {
                return self.line_edge_offset(&line, edge);
            }
            if let Some(offset) = super::caret::inline_box_offset_at(&line, inline * scale) {
                return Some(offset);
            }
        }

        // Use Parley's cluster hit testing (from_point is more forgiving than from_point_exact)
        let (cluster, side) = Cluster::from_point(layout, inline * scale, block * scale)?;

        // Determine byte offset based on which side of the cluster was clicked
        // For LTR text: left side = start of cluster, right side = end of cluster
        // For RTL text: left side = end of cluster, right side = start of cluster
        // Also, explicit line breaks should always use start to avoid cursor appearing on next line
        let is_leading = side == ClusterSide::Left;
        let edge = if is_leading && cluster.is_start_of_line() {
            Some(super::caret::LineEdge::Left)
        } else if !is_leading && cluster.is_end_of_line() {
            Some(super::caret::LineEdge::Right)
        } else {
            None
        };
        if let Some(edge) = edge
            && super::caret::glyphs_reach_edge(&cluster.line(), edge)
        {
            return self.line_edge_offset(&cluster.line(), edge);
        }
        let offset = if cluster.is_rtl() {
            if is_leading {
                cluster.text_range().end
            } else {
                cluster.text_range().start
            }
        } else {
            // LTR text
            if is_leading || cluster.is_line_break() == Some(BreakReason::Explicit) {
                cluster.text_range().start
            } else {
                cluster.text_range().end
            }
        };

        let line = cluster.line();
        let offset = super::caret::base_run_offset(&line, line.is_rtl(), inline * scale, offset);
        Some(self.before_hung_space(&line, &inline_layout.text, offset))
    }

    pub(super) fn line_axes(&self) -> LineAxes {
        let Some(writing_mode) = self.primary_styles().map(|style| style.writing_mode) else {
            return LineAxes::Level;
        };
        let unsnapped = self.layout_data().unsnapped;
        if writing_mode.line_left_is_bottom() {
            LineAxes::CounterClockwise(
                unsnapped.size.height
                    - unsnapped.border.top
                    - unsnapped.border.bottom
                    - unsnapped.padding.top
                    - unsnapped.padding.bottom,
            )
        } else if writing_mode.is_vertical() {
            LineAxes::Clockwise(
                unsnapped.size.width
                    - unsnapped.border.left
                    - unsnapped.border.right
                    - unsnapped.padding.left
                    - unsnapped.padding.right,
            )
        } else {
            LineAxes::Level
        }
    }

    pub(super) fn inline_layout_point(
        &self,
        block_offset: f32,
        x_pos: f32,
        y_pos: f32,
    ) -> (f32, f32) {
        let (inline, block) = match self.line_axes() {
            LineAxes::Clockwise(extent) => (y_pos, extent - x_pos),
            LineAxes::CounterClockwise(extent) => (extent - y_pos, x_pos),
            LineAxes::Level => (x_pos, y_pos),
        };
        (inline, block - block_offset)
    }

    pub(super) fn inline_layout_rect(
        &self,
        block_offset: f32,
        rect: taffy::Rect<f32>,
    ) -> taffy::Rect<f32> {
        let top = rect.top + block_offset;
        let bottom = rect.bottom + block_offset;
        match self.line_axes() {
            LineAxes::Clockwise(extent) => taffy::Rect {
                left: extent - bottom,
                top: rect.left,
                right: extent - top,
                bottom: rect.right,
            },
            LineAxes::CounterClockwise(extent) => taffy::Rect {
                left: top,
                top: extent - rect.right,
                right: bottom,
                bottom: extent - rect.left,
            },
            LineAxes::Level => taffy::Rect {
                left: rect.left,
                top,
                right: rect.right,
                bottom,
            },
        }
    }

    /// Whether this node is a non-atomic inline element: one that has no layout box of its
    /// own because it is flattened into the containing inline root's text layout as a style
    /// span.
    pub fn is_non_atomic_inline(&self) -> bool {
        let Some(element) = self.element_data() else {
            return false;
        };
        if self.flags.is_inline_root()
            || crate::layout::replaced::is_inline_box_element(&element.name.local)
            || self.is_ruby_box()
        {
            return false;
        }
        self.primary_styles().is_some_and(|styles| {
            let display = styles.clone_display();
            display.outside() == DisplayOutside::Inline && display.inside() == DisplayInside::Flow
        })
    }

    pub fn starts_inline_layer(&self) -> bool {
        self.primary_styles().is_some_and(|style| {
            style.get_effects().opacity < 1.0
                || style.clone_position() != style::computed_values::position::T::Static
        }) && self.is_non_atomic_inline()
    }

    pub fn is_hoisted_inline_layer(&self) -> bool {
        self.layout_parent
            .get()
            .and_then(|id| self.tree().get(id))
            .is_some_and(|root| root.flags.hoists_inline_layers())
            && self.starts_inline_layer()
            && !self.is_inline_with_only_block_children()
    }

    pub(crate) fn inline_ruby_baseline(&self) -> Option<f32> {
        let is_inline = self.is_ruby_box()
            && self
                .display_style()
                .is_some_and(|display| display.outside() == DisplayOutside::Inline)
            && self
                .primary_styles()
                .is_some_and(|style| !style.writing_mode.is_vertical());
        if is_inline {
            self.layout_data().ruby_baseline()
        } else {
            None
        }
    }

    pub fn is_ruby_box(&self) -> bool {
        self.data.is_element_with_tag_name(&local_name!("ruby"))
            && self.display_style().is_some_and(|display| {
                display.inside() == DisplayInside::Flow
                    && (display.outside() == DisplayOutside::Inline
                        || (display.outside() == DisplayOutside::Block && self.is_blockified()))
            })
            && self.children.iter().any(|&child_id| {
                let child = &self.tree()[child_id];
                child.data.is_element_with_tag_name(&local_name!("rt"))
                    && child
                        .display_style()
                        .is_some_and(|display| display.outside() == DisplayOutside::Block)
            })
    }

    fn is_blockified(&self) -> bool {
        let is_floating_or_out_of_flow = self
            .primary_styles()
            .is_some_and(|style| style.clone_float().is_floating() || style_is_out_of_flow(&style));
        is_floating_or_out_of_flow
            || self
                .layout_parent
                .get()
                .or(self.parent)
                .and_then(|parent| self.tree()[parent].display_style())
                .is_some_and(|display| {
                    matches!(display.inside(), DisplayInside::Flex | DisplayInside::Grid)
                })
    }

    /// The node whose box this node's `Layout.location` is relative to: the
    /// `oof_containing_block` for a hoisted out-of-flow box, otherwise the
    /// `layout_parent`.
    pub fn containing_block(&self) -> Option<NodeId> {
        self.oof_containing_block()
            .or_else(|| self.layout_parent.get())
            .or_else(|| self.table_part_root())
    }

    fn is_table_track_part(&self) -> bool {
        self.display_style().is_some_and(|display| {
            matches!(
                display,
                StyloDisplay::TableRow
                    | StyloDisplay::TableRowGroup
                    | StyloDisplay::TableHeaderGroup
                    | StyloDisplay::TableFooterGroup
            )
        })
    }

    fn table_part_root(&self) -> Option<NodeId> {
        if !self.is_table_track_part() {
            return None;
        }
        let mut ancestor = self.parent;
        while let Some(id) = ancestor {
            let node = self.with(id);
            if node.flags.is_table_root() {
                return Some(id);
            }
            if !node.is_table_track_part() {
                return None;
            }
            ancestor = node.parent;
        }
        None
    }

    /// Computes the Document-relative coordinates of the `Node`
    pub fn absolute_position(&self, x_pos: f32, y_pos: f32) -> crate::util::Point<f32> {
        self.position_in_document(
            taffy::Point { x: x_pos, y: y_pos },
            ScrollerBox::default(),
            ScrollOffsets::Applied,
        )
    }

    pub fn border_box_origin(&self) -> crate::util::Point<f32> {
        self.position_in_document(
            taffy::Point::default(),
            ScrollerBox::default(),
            ScrollOffsets::Ignored,
        )
    }

    fn position_in_document(
        &self,
        point: taffy::Point<f32>,
        mut scroller: ScrollerBox,
        scrolls: ScrollOffsets,
    ) -> crate::util::Point<f32> {
        let mut node = self;
        let mut point = point;
        let mut scrolls = scrolls;
        loop {
            let location = node.final_layout().location;
            point = scrolls.apply(point, node) + location + node.sticky_offset();
            scroller.leave(node, location, node.final_layout().size);
            let Some(parent) = node.containing_block().map(|id| node.with(id)) else {
                return crate::util::Point {
                    x: point.x,
                    y: point.y,
                };
            };
            point = parent.columns().map_or(point, |columns| {
                scroller.place(columns, point, taffy::Size::ZERO).0
            });
            node = parent;
            scrolls = ScrollOffsets::Applied;
        }
    }

    /// Whether this node can act as an [`offset_parent`](Self::offset_parent): a positioned
    /// element, or one of the elements that always qualify (`body`, `td`, `th`).
    fn is_offset_parent_of(&self, is_static: bool) -> bool {
        let Some(styles) = self.primary_styles() else {
            return false;
        };
        if styles.get_box().display.is_contents() {
            return false;
        }
        if styles.get_box().position != Position::Static {
            return true;
        }
        self.data.is_element_with_tag_name(&local_name!("body"))
            || is_static
                && (self.data.is_element_with_tag_name(&local_name!("td"))
                    || self.data.is_element_with_tag_name(&local_name!("th"))
                    || self.data.is_element_with_tag_name(&local_name!("table")))
    }

    /// Whether this node is a non-positioned `body` element. When such an element is the
    /// `offsetParent`, `offsetLeft`/`offsetTop` are measured from the initial containing
    /// block origin rather than from the `body`'s padding edge.
    pub(crate) fn is_static_body(&self) -> bool {
        self.data.is_element_with_tag_name(&local_name!("body"))
            && self
                .primary_styles()
                .is_some_and(|styles| styles.get_box().position == Position::Static)
    }

    /// CSSOM View's `offsetParent`.
    pub fn offset_parent(&self) -> Option<&Node> {
        self.containing_block()?;
        if self.data.is_element_with_tag_name(&local_name!("body"))
            || self.data.is_element_with_tag_name(&local_name!("html"))
        {
            return None;
        }
        let styles = self.primary_styles()?;
        let display = styles.get_box().display;
        if display.is_none() || display.is_contents() {
            return None;
        }
        let position = styles.get_box().position;
        if position == Position::Fixed {
            return None;
        }
        let is_static = position == Position::Static;
        let mut ancestor = self.parent;
        while let Some(id) = ancestor {
            let node = self.with(id);
            if node.is_offset_parent_of(is_static) {
                return Some(node);
            }
            ancestor = node.parent;
        }
        None
    }

    pub(super) fn block_edges(&self, basis: f32) -> taffy::Rect<f32> {
        use style::values::computed::{BorderSideWidth, CSSPixelLength};
        use style::values::specified::border::BorderStyle;

        let Some(style) = self.primary_styles() else {
            return taffy::Rect::zero();
        };
        let basis = CSSPixelLength::new(basis);
        let border = style.get_border();
        let padding = style.get_padding();
        let width = |width: &BorderSideWidth, line: BorderStyle| {
            if line.none_or_hidden() {
                0.0
            } else {
                width.0.to_f32_px()
            }
        };
        let top = width(&border.border_top_width, border.border_top_style)
            + padding.padding_top.0.resolve(basis).px();
        let bottom = width(&border.border_bottom_width, border.border_bottom_style)
            + padding.padding_bottom.0.resolve(basis).px();
        let left = width(&border.border_left_width, border.border_left_style)
            + padding.padding_left.0.resolve(basis).px();
        let right = width(&border.border_right_width, border.border_right_style)
            + padding.padding_right.0.resolve(basis).px();
        taffy::Rect {
            left,
            right,
            top,
            bottom,
        }
    }

    /// The per-line-box fragment boxes of a non-atomic inline element, in CSS pixels relative
    /// to the border box of its inline root.
    ///
    /// Returns `None` for nodes that have their own layout box.
    pub(crate) fn inline_fragment_boxes(
        &self,
        font: Option<FontExtent>,
    ) -> Option<impl Iterator<Item = taffy::Rect<f32>> + '_> {
        if !self.is_non_atomic_inline() {
            return None;
        }

        let inline_root = self.inline_root_ancestor()?;
        let inline_layout = inline_root.element_data()?.inline_layout_data.as_ref()?;
        let layout = &inline_layout.layout;
        let geometry = inline_root.span_geometry()?;

        let inline_root_id = inline_root.id;
        let chain_to = move |mut id: NodeId| -> Option<super::inline_hit::SpanChain> {
            let mut chain = super::inline_hit::SpanChain::new();
            loop {
                chain.push(id);
                if id == self.id {
                    return Some(chain);
                }
                if id == inline_root_id {
                    return None;
                }
                id = self.tree().get(id)?.parent?;
            }
        };

        let text = inline_layout.text.as_str();
        let empties =
            super::empty_span::empty_spans(inline_root, layout, |id| chain_to(id).is_some());
        let blank = self.blank_fragment(inline_root, &empties, &geometry);

        Some(
            layout
                .lines()
                .enumerate()
                .flat_map(move |(index, line)| {
                    let metrics = *line.metrics();
                    let trim = crate::inline_trim::LineTrim::new(inline_root, &line, text);
                    let found = inline_root.collect_line_spans(&line, &trim, &geometry, chain_to);
                    let own = found.own(self.id);
                    let extent = match font {
                        Some(font) => {
                            Some((own.map_or(metrics.baseline, |(baseline, _)| baseline), font))
                        }
                        None => own,
                    };
                    let empty = if found.spans.iter().any(|span| span.node_id == self.id) {
                        None
                    } else {
                        let at = super::empty_span::EmptyLine {
                            index,
                            line: &line,
                            text,
                            trim: &trim,
                            found: &found,
                        };
                        self.empty_fragment(inline_root, at, &empties, font, &geometry)
                    };
                    found
                        .spans
                        .into_iter()
                        .filter(move |span| span.node_id == self.id)
                        .map(move |span| {
                            self.line_span_rect(
                                inline_root,
                                &metrics,
                                extent,
                                (span.left, span.right),
                                &geometry,
                            )
                        })
                        .chain(empty)
                })
                .chain(blank),
        )
    }

    /// CSSOM View's `offsetLeft`/`offsetTop`: the offset of this node's border box from the
    /// padding edge of its [`offset_parent`](Self::offset_parent).
    pub fn offset_top_left(&self) -> crate::util::Point<f32> {
        let target = self
            .offset_parent()
            .filter(|parent| !parent.is_static_body());
        if let Some(span) =
            target.filter(|parent| parent.is_non_atomic_inline() || parent.is_table_track_part())
        {
            let own = self.offset_from(None);
            let base = span.offset_from(None);
            return crate::util::Point {
                x: own.x - base.x,
                y: own.y - base.y,
            };
        }
        self.offset_from(target.map(|parent| parent.id))
    }

    fn offset_from(&self, target: Option<NodeId>) -> crate::util::Point<f32> {
        let mut offset_x = 0.0;
        let mut offset_y = 0.0;
        let mut current = self;

        // Non-atomic inlines have no layout box of their own: start from the first
        // fragment box (relative to the inline root's border box) and continue the
        // walk from the inline root.
        if let Some(mut fragments) = self.inline_fragment_boxes(None) {
            if let Some(first) = fragments.next() {
                offset_x += first.left;
                offset_y += first.top;
            }
            let Some(inline_root) = self.inline_root_ancestor() else {
                return crate::util::Point {
                    x: offset_x,
                    y: offset_y,
                };
            };
            if Some(inline_root.id) == target {
                let border = inline_root.final_layout().border;
                return crate::util::Point {
                    x: offset_x - border.left,
                    y: offset_y - border.top,
                };
            }
            current = inline_root;
        }

        loop {
            let layout = current.final_layout();
            let sticky = current.sticky_offset();
            offset_x += layout.location.x + sticky.x;
            offset_y += layout.location.y + sticky.y;

            let Some(parent_id) = current.containing_block() else {
                break;
            };
            let parent = self.with(parent_id);
            if Some(parent_id) == target {
                if parent.is_collapsed_table() {
                    let place = current.unrounded_layout().location;
                    let border = parent.unrounded_layout().border;
                    offset_x = (offset_x - layout.location.x + place.x - border.left / 2.0).round();
                    offset_y = (offset_y - layout.location.y + place.y - border.top / 2.0).round();
                    break;
                }
                let border = parent.final_layout().border;
                offset_x -= border.left;
                offset_y -= border.top;
                break;
            }
            current = parent;
        }
        crate::util::Point {
            x: offset_x,
            y: offset_y,
        }
    }

    fn is_collapsed_table(&self) -> bool {
        self.flags.is_table_root()
            && self.primary_styles().is_some_and(|style| {
                style.clone_border_collapse()
                    == style::computed_values::border_collapse::T::Collapse
            })
    }

    /// CSSOM View's `clientWidth`: the width of the padding box (border box minus
    /// borders and scrollbar)
    pub fn client_width(&self) -> f32 {
        let layout = self.final_layout();
        (layout.size.width - layout.border.left - layout.border.right - layout.scrollbar_size.width)
            .max(0.0)
    }

    pub(crate) fn gutter_before_content(&self) -> f32 {
        let gutter = self.final_layout().scrollbar_size.width;
        let Some(style) = self.primary_styles() else {
            return 0.0;
        };
        if stylo_taffy::gutter::both_edges(&style) {
            gutter / 2.0
        } else if self.resizer_on_left() {
            gutter
        } else {
            0.0
        }
    }

    /// CSSOM View's `clientHeight`: the height of the padding box (border box minus
    /// borders and scrollbar)
    pub fn client_height(&self) -> f32 {
        let layout = self.final_layout();
        (layout.size.height
            - layout.border.top
            - layout.border.bottom
            - layout.scrollbar_size.height)
            .max(0.0)
    }

    /// CSSOM View's `scrollWidth`: the width of the node's content, including
    /// content not visible due to overflow
    pub fn scroll_width(&self) -> f32 {
        self.cssom_scroll_size().width
    }

    /// CSSOM View's `scrollHeight`: the height of the node's content, including
    /// content not visible due to overflow
    pub fn scroll_height(&self) -> f32 {
        self.cssom_scroll_size().height
    }

    fn cssom_scroll_size(&self) -> taffy::Size<f32> {
        let layout = self.final_layout();
        if self.primary_styles().is_none() {
            return taffy::Size {
                width: self.client_width() + layout.scroll_width(),
                height: self.client_height() + layout.scroll_height(),
            };
        }
        let overflow = taffy::CoreStyle::overflow(&self.layout_style());
        if overflow.x.is_scroll_container() || overflow.y.is_scroll_container() {
            return taffy::Size {
                width: self.client_width() + layout.scroll_width(),
                height: self.client_height() + layout.scroll_height(),
            };
        }

        // Non-scroll containers retain both sides for propagation and hit testing, but do not
        // carry scroll-origin flags. CSSOM still measures their scrolling area from its origin.
        let mut inline = false;
        let mut block = false;
        let mut vertical = false;
        if let Some(style) = self.primary_styles() {
            let wm = style.writing_mode;
            inline = wm.direction().is_rtl();
            block = wm.block_left_is_end();
            vertical = wm.swaps_axes();
            if self.taffy_display() == taffy::Display::Flex {
                let position = style.get_position();
                let row = matches!(
                    position.flex_direction,
                    FlexDirection::Row | FlexDirection::RowReverse
                );
                let reverse = matches!(
                    position.flex_direction,
                    FlexDirection::RowReverse | FlexDirection::ColumnReverse
                );
                let wrap_reverse = position
                    .flex_wrap
                    .contains(style::values::computed::FlexWrap::WRAP_REVERSE);
                inline ^= if row { reverse } else { wrap_reverse };
                block ^= if row { wrap_reverse } else { reverse };
            }
        }
        let (reverse_x, reverse_y) = if vertical {
            (block, inline)
        } else {
            (inline, block)
        };
        let overflow = layout.scrollable_overflow_rect;
        taffy::Size {
            width: if reverse_x {
                self.client_width() - overflow.left()
            } else {
                self.client_width().max(overflow.right())
            },
            height: if reverse_y {
                self.client_height() - overflow.top()
            } else {
                self.client_height().max(overflow.bottom())
            },
        }
    }

    /// Signed CSSOM scroll offsets, with zero at the initial scroll position.
    pub(crate) fn scroll_range(&self) -> (crate::Point<f64>, crate::Point<f64>) {
        let layout = self.final_layout();
        let reversed = layout.scrollable_overflow_rect.is_reversed();
        let width = f64::from(layout.scroll_width());
        let height = f64::from(layout.scroll_height());
        (
            crate::Point {
                x: if reversed.x { -width } else { 0.0 },
                y: if reversed.y { -height } else { 0.0 },
            },
            crate::Point {
                x: if reversed.x { 0.0 } else { width },
                y: if reversed.y { 0.0 } else { height },
            },
        )
    }

    /// Does the node generate any boxes? (e.g. `getClientRects()` returns an empty
    /// list for boxless nodes, such as `display: none`, `display: contents`, or
    /// detached elements)
    pub fn has_boxes(&self) -> bool {
        self.flags.is_in_document()
            && !self.display_style().is_some_and(|display| {
                matches!(
                    display.inside(),
                    style::values::specified::box_::DisplayInside::None
                        | style::values::specified::box_::DisplayInside::Contents
                )
            })
            && !std::iter::successors(self.parent, |id| self.with(*id).parent).any(|id| {
                self.with(id)
                    .display_style()
                    .is_some_and(|display| display.is_none())
            })
    }

    /// Creates a synthetic click event
    pub fn synthetic_click_event(&self, mods: Modifiers) -> DomEventData {
        DomEventData::Click(self.synthetic_click_event_data(mods))
    }

    pub fn synthetic_click_event_data(&self, mods: Modifiers) -> PageframePointerEvent {
        let absolute_position = self.absolute_position(0.0, 0.0);
        let click_x = absolute_position.x + (self.final_layout().size.width / 2.0);
        let click_y = absolute_position.y + (self.final_layout().size.height / 2.0);

        PageframePointerEvent {
            id: PageframePointerId::Mouse,
            is_primary: true,
            coords: PointerCoords {
                page_x: click_x,
                page_y: click_y,

                // TODO: should these be different?
                screen_x: click_x,
                screen_y: click_y,
                client_x: click_x,
                client_y: click_y,
            },
            mods,
            button: pageframe_traits::events::MouseEventButton::default(),
            buttons: pageframe_traits::events::MouseEventButtons::default(),
            details: pageframe_traits::events::PointerDetails::default(),
            element: pageframe_traits::events::Point::default(),
            active_pointers: Arc::default(),
        }
    }
}

struct HitBounds {
    matches_self: bool,
    matches_hoisted_content: bool,
    matches_any: bool,
}

/// It might be wrong to expose this since what does *equality* mean outside the dom?
impl PartialEq for Node {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for Node {}

impl std::fmt::Debug for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // FIXME: update to reflect changes to fields
        f.debug_struct("NodeData")
            .field("parent", &self.parent)
            .field("id", &self.id)
            .field("is_inline_root", &self.flags.is_inline_root())
            .field("children", &self.children)
            .field("layout_children", &self.layout_children())
            // .field("style", &self.style)
            .field("node", &self.data)
            .field("stylo_element_data", &self.try_stylo_element_data())
            // .field("unrounded_layout", &self.unrounded_layout)
            // .field("final_layout", &self.final_layout)
            .finish_non_exhaustive()
    }
}

/// Whether a box with `style` is out of flow: Taffy positions it from its containing
/// block's hoisted child list rather than from its parent (`display: none` boxes generate
/// no box and are never hoisted).
pub(crate) fn style_is_out_of_flow(style: &ComputedValues) -> bool {
    let box_style = style.get_box();
    matches!(box_style.position, Position::Absolute | Position::Fixed)
        && !box_style.display.is_none()
}

#[cfg(test)]
mod test {
    use style_dom::ElementState;

    use crate::{Attribute, BaseDocument, DocumentConfig, ElementData, NodeData, qual_name};

    #[test]
    fn create_node_with_disabled_attr() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let node = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("button"),
            vec![Attribute {
                name: qual_name!("disabled"),
                value: String::new(),
            }],
        ))));
        let node = document.get_node(node).expect("node exists");

        assert!(
            node.element_state().contains(ElementState::DISABLED),
            "form node is disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "form node is not enabled"
        );
    }

    #[test]
    fn ignore_disabled_attr_content() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let node = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("button"),
            vec![Attribute {
                name: qual_name!("disabled"),
                value: "false".into(),
            }],
        ))));
        let node = document.get_node(node).expect("node exists");

        assert!(
            node.element_state().contains(ElementState::DISABLED),
            "form node is disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "form node is not enabled"
        );
    }

    #[test]
    fn create_node_with_ignored_disable() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let node = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("a"),
            vec![Attribute {
                name: qual_name!("disabled"),
                value: String::new(),
            }],
        ))));
        let node = document.get_node(node).expect("node exists");

        assert!(
            !node.element_state().contains(ElementState::DISABLED),
            "Non form node cannot be disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "Non form node cannot be enabled"
        );
    }

    #[test]
    fn create_empty_enabled_node() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let node = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("button"),
            vec![],
        ))));
        let node = document.get_node(node).expect("node exists");

        assert!(
            node.element_state().contains(ElementState::ENABLED),
            "Button should be enabled by default"
        );
    }

    #[test]
    fn compacted_dom_struct_sizes() {
        assert!(
            std::mem::size_of::<crate::Node>() <= 96,
            "Node grew to {} bytes",
            std::mem::size_of::<crate::Node>(),
        );
        assert!(
            std::mem::size_of::<ElementData>() <= 176,
            "ElementData grew to {} bytes",
            std::mem::size_of::<ElementData>(),
        );
        assert!(
            std::mem::size_of::<crate::node::SpecialElementData>() <= 24,
            "SpecialElementData grew to {} bytes",
            std::mem::size_of::<crate::node::SpecialElementData>(),
        );
        assert!(
            std::mem::size_of::<crate::CompactLayoutCache>() <= 80,
            "CompactLayoutCache grew to {} bytes",
            std::mem::size_of::<crate::CompactLayoutCache>(),
        );
        assert!(
            std::mem::size_of::<crate::node::LayoutData>() <= 368,
            "LayoutData grew to {} bytes",
            std::mem::size_of::<crate::node::LayoutData>(),
        );
        assert!(
            std::mem::size_of::<parley::layout::Layout<crate::node::TextBrush>>() <= 240,
            "parley::Layout<TextBrush> grew to {} bytes",
            std::mem::size_of::<parley::layout::Layout<crate::node::TextBrush>>(),
        );
        assert!(
            std::mem::size_of::<crate::node::TextLayout>() <= 320,
            "TextLayout grew to {} bytes",
            std::mem::size_of::<crate::node::TextLayout>(),
        );
    }

    #[test]
    fn sibling_index_tracks_insert_remove_reorder_and_recovers_from_direct_mutation() {
        use selectors::Element as _;
        use std::sync::atomic::Ordering;

        let mut doc = BaseDocument::new(DocumentConfig::default());
        let root_id = doc.root_node().id;
        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(qual_name!("body"), vec![]);
        let first = mutator.create_element(qual_name!("div"), vec![]);
        let text_mid = mutator.create_text_node("spacer");
        let second = mutator.create_element(qual_name!("span"), vec![]);
        let third = mutator.create_element(qual_name!("p"), vec![]);
        mutator.append_children(root_id, &[html]);
        mutator.append_children(html, &[body]);
        mutator.append_children(body, &[first, text_mid, second, third]);
        drop(mutator);

        for (expected_idx, child_id) in [first, text_mid, second, third].into_iter().enumerate() {
            let child = doc.get_node(child_id).expect("child exists");
            assert_eq!(
                usize::try_from(child.sibling_index.load(Ordering::Relaxed)).ok(),
                Some(expected_idx)
            );
            assert_eq!(child.child_index(), Some(expected_idx));
        }

        let first_node = doc.get_node(first).expect("first exists");
        let second_node = doc.get_node(second).expect("second exists");
        assert_eq!(
            first_node.next_sibling_element().map(|node| node.id),
            Some(second)
        );
        assert_eq!(
            second_node.prev_sibling_element().map(|node| node.id),
            Some(first)
        );
        assert_eq!(first_node.prev_sibling_element().map(|node| node.id), None);

        let inserted = {
            let mut mutator = doc.mutate();
            let node_id = mutator.create_element(qual_name!("em"), vec![]);
            mutator.insert_nodes_before(second, &[node_id]);
            node_id
        };
        for (expected_idx, child_id) in [first, text_mid, inserted, second, third]
            .into_iter()
            .enumerate()
        {
            let child = doc.get_node(child_id).expect("child exists");
            assert_eq!(
                usize::try_from(child.sibling_index.load(Ordering::Relaxed)).ok(),
                Some(expected_idx)
            );
            assert_eq!(child.child_index(), Some(expected_idx));
        }

        doc.mutate().insert_nodes_before(first, &[third]);
        for (expected_idx, child_id) in [third, first, text_mid, inserted, second]
            .into_iter()
            .enumerate()
        {
            let child = doc.get_node(child_id).expect("child exists");
            assert_eq!(
                usize::try_from(child.sibling_index.load(Ordering::Relaxed)).ok(),
                Some(expected_idx)
            );
            assert_eq!(child.child_index(), Some(expected_idx));
        }

        doc.mutate().remove_node(inserted);
        assert_eq!(
            doc.get_node(inserted)
                .expect("detached node exists")
                .sibling_index
                .load(Ordering::Relaxed),
            u32::MAX
        );
        for (expected_idx, child_id) in [third, first, text_mid, second].into_iter().enumerate() {
            let child = doc.get_node(child_id).expect("child exists");
            assert_eq!(
                usize::try_from(child.sibling_index.load(Ordering::Relaxed)).ok(),
                Some(expected_idx)
            );
            assert_eq!(child.child_index(), Some(expected_idx));
        }

        doc.nodes[body].children.reverse();
        for (expected_idx, child_id) in [second, text_mid, first, third].into_iter().enumerate() {
            let child = doc.get_node(child_id).expect("child exists");
            assert_eq!(child.child_index(), Some(expected_idx));
            assert_eq!(
                usize::try_from(child.sibling_index.load(Ordering::Relaxed)).ok(),
                Some(expected_idx)
            );
        }
    }
}
