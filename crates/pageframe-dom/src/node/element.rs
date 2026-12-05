use cssparser::Parser;
use kurbo::{Affine, Rect as KurboRect};
use linebender_resource_handle::Blob;
use markup5ever::{LocalName, QualName, local_name};
use pageframe_traits::node_id::NodeId;
use selectors::matching::{ElementSelectorFlags, QuirksMode};
use std::borrow::Cow;
use std::cell::Cell;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use style::Atom;
use style::custom_properties::AttrTaint;
use style::parser::ParserContext;
use style::properties::{Importance, PropertyDeclaration, PropertyId, SourcePropertyDeclaration};
use style::stylesheets::{DocumentStyleSheet, Origin, UrlExtraData};
use style::values::computed::Display as StyloDisplay;
use style::{
    properties::{PropertyDeclarationBlock, parse_style_attribute},
    servo_arc::Arc as ServoArc,
    shared_lock::{Locked, SharedRwLock},
    stylesheets::CssRuleType,
};
use style_dom::ElementState;
use style_traits::ParsingMode;
use taffy::prelude::Layout;
use thin_vec::ThinVec;
use url::Url;

use super::stylo_data::StyloData;
#[cfg(feature = "svg")]
use super::svg::SvgImageData;
use super::{Attribute, Attributes};
use crate::Document;
use crate::layout::cache::CompactLayoutCache;
use crate::layout::paint_tree::{HoistedPaintChild, StackingContext};
use crate::layout::table::TableContext;
use crate::node::{TextBrush, TextInputData, TextLayout};

#[cfg(feature = "custom-widget")]
use super::custom_widget::CustomWidgetData;

macro_rules! local_names {
    ($($name:tt),+) => {
        [$(local_name!($name),)+]
    };
}

pub(crate) fn parse_classes(value: &str) -> ThinVec<Atom> {
    value.split_ascii_whitespace().map(Atom::from).collect()
}

/// Layout and paint box-tree topology for elements and the document root.
///
/// Stored lazily behind `Option<Box<NodeBoxTree>>` on [`ElementData`] and
/// [`DocumentData`] so text, comment, hidden, and non-box elements pay no
/// per-node storage cost.
#[derive(Debug, Default)]
pub struct NodeBoxTree {
    /// A separate child list that includes anonymous collections of inline elements.
    pub layout_children: Option<ThinVec<NodeId>>,
    /// Out-of-flow (absolutely/fixed positioned) boxes for which this node is the
    /// containing block. Recorded by Taffy's out-of-flow positioning pass. The
    /// `Layout.location` of these boxes is relative to this node's border box.
    pub hoisted_children: ThinVec<NodeId>,
    /// For an out-of-flow box that was hoisted by Taffy's out-of-flow positioning
    /// pass, the node whose `hoisted_children` list contains it (its containing
    /// block). `None` for in-flow boxes.
    pub oof_containing_block: Option<NodeId>,
    /// Anonymous block boxes created for this node during layout construction.
    ///
    /// Anonymous blocks live only in the slab (they are not part of the DOM
    /// `children` list), so we track the ones we own here to be able to
    /// deallocate them when this node is reconstructed.
    pub anonymous_blocks: ThinVec<NodeId>,
    /// The same as `layout_children`, but sorted by z-index.
    pub paint_children: Option<ThinVec<NodeId>>,
    pub stacking_context: Option<Box<StackingContext>>,
    /// The hoisted entries this node's subtree pushed into the enclosing
    /// stacking context on its last (non-skipped) paint-tree build. Replayed
    /// when the subtree is skipped as clean. Empty for stacking-context roots.
    pub sc_contribution_cache: ThinVec<HoistedPaintChild>,
}

/// Cold/rare per-element fields stored lazily behind `Option<Box<ElementRareData>>`.
#[derive(Debug, Clone)]
pub struct ElementRareData {
    // Pseudo element nodes
    pub before: Option<NodeId>,
    pub after: Option<NodeId>,
    /// The element's template contents (\<template\> elements only)
    pub template_contents: Option<NodeId>,
    pub(crate) container_size: Option<taffy::Size<f32>>,
    pub(crate) collapsed_border: Option<taffy::Rect<f32>>,
    pub background_images: ThinVec<Option<ImageResourceData>>,
    pub mask_images: ThinVec<Option<ImageResourceData>>,
    pub border_images: ThinVec<Option<ImageResourceData>>,
    /// Detailed layout information from the most recent layout (currently
    /// grid track sizing information for grid containers only). Used by
    /// devtools grid inspection and out-of-flow grid-area positioning.
    pub detailed_layout_info: taffy::DetailedLayoutInfo<Atom>,
    /// Data associated with display: list-item. Note that this display mode
    /// does not exclude `inline_layout_data`
    pub list_item_data: Option<ListItemLayout>,
    pub transform: Option<Affine>,
}

impl Default for ElementRareData {
    fn default() -> Self {
        Self {
            before: None,
            after: None,
            template_contents: None,
            container_size: None,
            collapsed_border: None,
            background_images: ThinVec::new(),
            mask_images: ThinVec::new(),
            border_images: ThinVec::new(),
            detailed_layout_info: taffy::DetailedLayoutInfo::None,
            list_item_data: None,
            transform: None,
        }
    }
}

#[expect(
    clippy::struct_field_names,
    reason = "public API field name `stylo_element_data` preserved for workspace compatibility"
)]
pub struct ElementData {
    /// The elements tag name, namespace and prefix
    pub name: QualName,

    /// The elements id attribute parsed as an atom (if it has one)
    pub id: Option<Atom>,

    /// The elements class attribute split into atoms (empty if it has none).
    /// Kept in sync with `attrs` by `ElementData::new` and the mutator's
    /// `set_attribute`/`remove_attribute`, so selector matching can compare
    /// atoms instead of re-splitting and re-interning the attribute string.
    pub classes: ThinVec<Atom>,

    /// The element's attributes
    pub attrs: Attributes,

    /// Whether the element is focussable
    pub is_focussable: bool,

    /// The element's parsed style attribute (used by stylo)
    pub style_attribute: Option<ServoArc<Locked<PropertyDeclarationBlock>>>,

    /// Heterogeneous data that depends on the element's type.
    /// For example:
    ///   - The image data for \<img\> elements.
    ///   - The parley Layout for inline roots.
    ///   - The text editor for input/textarea elements
    pub special_data: SpecialElementData,

    /// Parley text layout (elements with inline inner display mode only)
    pub inline_layout_data: Option<Box<TextLayout>>,

    // ---------------------------------------------------------------------
    // Fields moved from `Node`. These live on the element data so that the
    // `Node` struct itself only carries tree-structure information.
    // ---------------------------------------------------------------------
    /// Style data from stylo, plus a lock guard that allows access to it.
    pub stylo_element_data: StyloData,
    pub selector_flags: Cell<ElementSelectorFlags>,
    pub element_state: ElementState,
    pub has_snapshot: bool,
    pub snapshot_handled: AtomicBool,
    /// Whether any descendant of this node needs restyling.
    /// Used by Stylo's incremental style traversal to skip unchanged subtrees.
    pub dirty_descendants: AtomicBool,
    /// Whether this node or any of its descendants may carry `RestyleDamage`.
    /// Used by the damage propagation pass to skip unchanged subtrees.
    pub damaged_descendants: AtomicBool,
    /// Whether an animation or transition set has ever been stored for this
    /// element (or its pseudo-elements). Lets Stylo skip the animation lookups
    /// for elements that have never animated.
    pub may_have_animations: AtomicBool,

    // Taffy layout data:
    pub display_constructed_as: StyloDisplay,
    /// Layout output state (`None` until layout first writes to this node).
    pub layout_data: Option<Box<LayoutData>>,
    /// Layout and paint box-tree state (`None` until construction/paint writes to this node).
    pub box_tree: Option<Box<NodeBoxTree>>,
    /// Cold/rare element fields (`None` until first written).
    pub rare: Option<Box<ElementRareData>>,
}

static ZERO_SCROLL_OFFSET: crate::Point<f64> = crate::Point::ZERO;

/// Cold/rare per-node layout fields stored lazily behind `Option<Box<LayoutColdData>>`.
#[derive(Debug, Clone)]
pub struct LayoutColdData {
    pub scroll_offset: crate::Point<f64>,
    pub columns: Option<Box<crate::layout::multicol::ColumnLayout>>,
    pub ruby_baseline: Option<f32>,
    pub annotation: crate::layout::ruby::space::AnnotationSpace,
    pub inline_hit_reach: f32,
}

impl Default for LayoutColdData {
    fn default() -> Self {
        Self {
            scroll_offset: crate::Point::ZERO,
            columns: None,
            ruby_baseline: None,
            annotation: crate::layout::ruby::space::AnnotationSpace::ZERO,
            inline_hit_reach: 0.0,
        }
    }
}

/// Taffy layout output state (cache, layouts, scroll offset and overflow).
///
/// Lazily boxed on [`ElementData`] / [`DocumentData`]: inline-level elements
/// are positioned by the inline (parley) layout rather than by taffy, so most
/// nodes on text-heavy pages never allocate one.
#[derive(Debug, Clone)]
pub struct LayoutData {
    pub cache: CompactLayoutCache,
    pub unrounded_layout: Layout,
    pub final_layout: Layout,
    pub scrollable_overflow: KurboRect,
    pub unsnapped: UnsnappedBox,
    pub cold: Option<Box<LayoutColdData>>,
    /// The writing mode this node's layout algorithm ran in (the root takes it from `<body>`),
    /// recorded by the layout pass for CSSOM geometry lookups.
    #[cfg(feature = "writing-mode")]
    pub writing_mode: stylo_taffy::WritingMode,
}

impl LayoutData {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            cache: CompactLayoutCache::new(),
            unrounded_layout: Layout::new(),
            final_layout: Layout::new(),
            scrollable_overflow: KurboRect::ZERO,
            unsnapped: UnsnappedBox::ZERO,
            cold: None,
            #[cfg(feature = "writing-mode")]
            writing_mode: stylo_taffy::WritingMode::empty(),
        }
    }

    #[inline]
    pub fn cold_mut(&mut self) -> &mut LayoutColdData {
        self.cold.get_or_insert_default()
    }

    #[must_use]
    #[inline]
    pub fn scroll_offset(&self) -> &crate::Point<f64> {
        self.cold
            .as_deref()
            .map_or(&ZERO_SCROLL_OFFSET, |cold| &cold.scroll_offset)
    }

    #[inline]
    pub fn scroll_offset_mut(&mut self) -> &mut crate::Point<f64> {
        &mut self.cold_mut().scroll_offset
    }

    #[must_use]
    #[inline]
    pub fn columns(&self) -> Option<&crate::layout::multicol::ColumnLayout> {
        self.cold.as_deref()?.columns.as_deref()
    }

    #[inline]
    pub fn set_columns(&mut self, columns: Option<Box<crate::layout::multicol::ColumnLayout>>) {
        if columns.is_none() && self.cold.is_none() {
            return;
        }
        self.cold_mut().columns = columns;
    }

    #[must_use]
    #[inline]
    pub fn ruby_baseline(&self) -> Option<f32> {
        self.cold.as_deref().and_then(|cold| cold.ruby_baseline)
    }

    #[inline]
    pub fn set_ruby_baseline(&mut self, baseline: Option<f32>) {
        if baseline.is_none() && self.cold.is_none() {
            return;
        }
        self.cold_mut().ruby_baseline = baseline;
    }

    #[must_use]
    #[inline]
    pub fn annotation(&self) -> crate::layout::ruby::space::AnnotationSpace {
        self.cold
            .as_deref()
            .map_or(crate::layout::ruby::space::AnnotationSpace::ZERO, |cold| {
                cold.annotation
            })
    }

    #[inline]
    pub fn set_annotation_extent(&mut self, rise: f32, under: f32) {
        if rise == 0.0 && under == 0.0 && self.cold.is_none() {
            return;
        }
        let annotation = &mut self.cold_mut().annotation;
        annotation.rise = rise;
        annotation.under = under;
    }

    #[inline]
    pub fn set_annotation_borrow(&mut self, borrow: f32) {
        if borrow == 0.0 && self.cold.is_none() {
            return;
        }
        self.cold_mut().annotation.borrow = borrow;
    }

    #[inline]
    pub fn set_annotation_block_end(&mut self, block_end: f32) {
        if block_end == 0.0 && self.cold.is_none() {
            return;
        }
        self.cold_mut().annotation.block_end = block_end;
    }

    #[must_use]
    #[inline]
    pub fn inline_hit_reach(&self) -> f32 {
        self.cold
            .as_deref()
            .map_or(0.0, |cold| cold.inline_hit_reach)
    }

    #[inline]
    pub fn set_inline_hit_reach(&mut self, reach: f32) {
        if reach == 0.0 && self.cold.is_none() {
            return;
        }
        self.cold_mut().inline_hit_reach = reach;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnsnappedBox {
    pub offset: taffy::Point<f32>,
    pub size: taffy::Size<f32>,
    pub border: taffy::Rect<f32>,
    pub padding: taffy::Rect<f32>,
}

impl UnsnappedBox {
    pub const ZERO: Self = Self {
        offset: taffy::Point::<f32>::ZERO,
        size: taffy::Size::<f32>::ZERO,
        border: taffy::Rect::<f32>::ZERO,
        padding: taffy::Rect::<f32>::ZERO,
    };

    #[must_use]
    pub fn content_box_size(&self) -> taffy::Size<f32> {
        taffy::Size {
            width: self.size.width
                - self.padding.left
                - self.padding.right
                - self.border.left
                - self.border.right,
            height: self.size.height
                - self.padding.top
                - self.padding.bottom
                - self.border.top
                - self.border.bottom,
        }
    }
}

impl Default for LayoutData {
    fn default() -> Self {
        Self::new()
    }
}

/// Shared read-only default returned by accessors for nodes whose
/// [`LayoutData`] has never been allocated.
pub(crate) static DEFAULT_LAYOUT_DATA: LayoutData = LayoutData::new();

impl ElementData {
    /// This element's layout output state, or a shared default if layout has
    /// never written to this element.
    #[inline]
    pub fn layout_data(&self) -> &LayoutData {
        self.layout_data.as_deref().unwrap_or(&DEFAULT_LAYOUT_DATA)
    }

    /// Mutable access to this element's layout output state, allocating it if
    /// it does not yet exist.
    #[inline]
    pub fn layout_data_mut(&mut self) -> &mut LayoutData {
        self.layout_data.get_or_insert_default()
    }

    #[must_use]
    #[inline]
    pub fn rare(&self) -> Option<&ElementRareData> {
        self.rare.as_deref()
    }

    #[inline]
    pub fn rare_mut(&mut self) -> &mut ElementRareData {
        self.rare.get_or_insert_default()
    }

    #[must_use]
    #[inline]
    pub fn before(&self) -> Option<NodeId> {
        self.rare.as_deref().and_then(|rare| rare.before)
    }

    #[inline]
    pub fn set_before(&mut self, value: Option<NodeId>) {
        if value.is_none() && self.rare.is_none() {
            return;
        }
        self.rare_mut().before = value;
    }

    #[must_use]
    #[inline]
    pub fn after(&self) -> Option<NodeId> {
        self.rare.as_deref().and_then(|rare| rare.after)
    }

    #[inline]
    pub fn set_after(&mut self, value: Option<NodeId>) {
        if value.is_none() && self.rare.is_none() {
            return;
        }
        self.rare_mut().after = value;
    }

    #[must_use]
    #[inline]
    pub fn template_contents(&self) -> Option<NodeId> {
        self.rare.as_deref().and_then(|rare| rare.template_contents)
    }

    #[inline]
    pub fn set_template_contents(&mut self, value: Option<NodeId>) {
        if value.is_none() && self.rare.is_none() {
            return;
        }
        self.rare_mut().template_contents = value;
    }

    #[must_use]
    #[inline]
    pub(crate) fn container_size(&self) -> Option<taffy::Size<f32>> {
        self.rare.as_deref().and_then(|rare| rare.container_size)
    }

    #[inline]
    pub(crate) fn set_container_size(&mut self, value: Option<taffy::Size<f32>>) {
        if value.is_none() && self.rare.is_none() {
            return;
        }
        self.rare_mut().container_size = value;
    }

    #[must_use]
    #[inline]
    pub(crate) fn collapsed_border(&self) -> Option<taffy::Rect<f32>> {
        self.rare.as_deref().and_then(|rare| rare.collapsed_border)
    }

    #[inline]
    pub(crate) fn set_collapsed_border(&mut self, value: Option<taffy::Rect<f32>>) {
        if value.is_none() && self.rare.is_none() {
            return;
        }
        self.rare_mut().collapsed_border = value;
    }

    #[must_use]
    #[inline]
    pub fn background_images(&self) -> &[Option<ImageResourceData>] {
        self.rare
            .as_deref()
            .map_or(&[], |rare| rare.background_images.as_slice())
    }

    #[inline]
    pub fn background_images_mut(&mut self) -> &mut ThinVec<Option<ImageResourceData>> {
        &mut self.rare_mut().background_images
    }

    #[inline]
    pub(crate) fn try_background_images_mut(
        &mut self,
    ) -> Option<&mut ThinVec<Option<ImageResourceData>>> {
        self.rare
            .as_deref_mut()
            .map(|rare| &mut rare.background_images)
    }

    #[must_use]
    #[inline]
    pub fn mask_images(&self) -> &[Option<ImageResourceData>] {
        self.rare
            .as_deref()
            .map_or(&[], |rare| rare.mask_images.as_slice())
    }

    #[inline]
    pub fn mask_images_mut(&mut self) -> &mut ThinVec<Option<ImageResourceData>> {
        &mut self.rare_mut().mask_images
    }

    #[inline]
    pub(crate) fn try_mask_images_mut(
        &mut self,
    ) -> Option<&mut ThinVec<Option<ImageResourceData>>> {
        self.rare.as_deref_mut().map(|rare| &mut rare.mask_images)
    }

    #[must_use]
    #[inline]
    pub fn border_images(&self) -> &[Option<ImageResourceData>] {
        self.rare
            .as_deref()
            .map_or(&[], |rare| rare.border_images.as_slice())
    }

    #[inline]
    pub fn border_images_mut(&mut self) -> &mut ThinVec<Option<ImageResourceData>> {
        &mut self.rare_mut().border_images
    }

    #[inline]
    pub(crate) fn try_border_images_mut(
        &mut self,
    ) -> Option<&mut ThinVec<Option<ImageResourceData>>> {
        self.rare.as_deref_mut().map(|rare| &mut rare.border_images)
    }

    #[must_use]
    #[inline]
    pub fn detailed_layout_info(&self) -> &taffy::DetailedLayoutInfo<Atom> {
        self.rare
            .as_deref()
            .map_or(&taffy::DetailedLayoutInfo::None, |rare| {
                &rare.detailed_layout_info
            })
    }

    #[inline]
    pub fn set_detailed_layout_info(&mut self, info: taffy::DetailedLayoutInfo<Atom>) {
        if matches!(info, taffy::DetailedLayoutInfo::None) && self.rare.is_none() {
            return;
        }
        self.rare_mut().detailed_layout_info = info;
    }

    #[must_use]
    #[inline]
    pub fn list_item_data(&self) -> Option<&ListItemLayout> {
        self.rare
            .as_deref()
            .and_then(|rare| rare.list_item_data.as_ref())
    }

    #[inline]
    pub fn list_item_data_mut(&mut self) -> Option<&mut ListItemLayout> {
        self.rare
            .as_deref_mut()
            .and_then(|rare| rare.list_item_data.as_mut())
    }

    #[inline]
    pub fn set_list_item_data(&mut self, value: Option<ListItemLayout>) {
        if value.is_none() && self.rare.is_none() {
            return;
        }
        self.rare_mut().list_item_data = value;
    }

    #[must_use]
    #[inline]
    pub fn transform(&self) -> Option<&Affine> {
        self.rare
            .as_deref()
            .and_then(|rare| rare.transform.as_ref())
    }

    #[inline]
    pub fn set_transform(&mut self, value: Option<Affine>) {
        if value.is_none() && self.rare.is_none() {
            return;
        }
        self.rare_mut().transform = value;
    }
}

impl DocumentData {
    /// The document node's layout output state, or a shared default if layout
    /// has never written to it.
    #[inline]
    pub fn layout_data(&self) -> &LayoutData {
        self.layout_data.as_deref().unwrap_or(&DEFAULT_LAYOUT_DATA)
    }

    /// Mutable access to the document node's layout output state, allocating
    /// it if it does not yet exist.
    #[inline]
    pub fn layout_data_mut(&mut self) -> &mut LayoutData {
        self.layout_data.get_or_insert_default()
    }
}

/// Data specific to the [`Document`](super::super::Document) root node.
///
/// The document node participates in layout and styling like an element, so it
/// carries the same style/layout fields that were previously stored directly on
/// [`Node`](super::Node).
pub struct DocumentData {
    pub stylo_element_data: StyloData,
    /// Selector flags deposited here by `apply_selector_flags` when a
    /// `for_parent()` flag is applied while matching the root `<html>` element,
    /// whose parent node is the document.
    pub selector_flags: Cell<ElementSelectorFlags>,
    pub dirty_descendants: AtomicBool,
    pub damaged_descendants: AtomicBool,
    pub element_state: ElementState,
    pub has_snapshot: bool,
    pub snapshot_handled: AtomicBool,
    pub display_constructed_as: StyloDisplay,
    /// Layout output state (`None` until layout first writes to this node).
    pub layout_data: Option<Box<LayoutData>>,
    /// Layout and paint box-tree state (`None` until construction/paint writes to this node).
    pub box_tree: Option<Box<NodeBoxTree>>,
    pub transform: Option<Affine>,
}

// Hand-written like `ElementData`'s, because `ElementSelectorFlags` does not
// implement `Debug`. Every other field is still reported.
impl std::fmt::Debug for DocumentData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentData")
            .field("stylo_element_data", &self.stylo_element_data)
            .field("dirty_descendants", &self.dirty_descendants)
            .field("damaged_descendants", &self.damaged_descendants)
            .field("element_state", &self.element_state)
            .field("has_snapshot", &self.has_snapshot)
            .field("snapshot_handled", &self.snapshot_handled)
            .field("display_constructed_as", &self.display_constructed_as)
            .field("layout_data", &self.layout_data)
            .field("transform", &self.transform)
            .finish_non_exhaustive()
    }
}

impl DocumentData {
    #[must_use]
    pub fn new() -> Self {
        Self {
            stylo_element_data: StyloData::default(),
            selector_flags: Cell::new(ElementSelectorFlags::empty()),
            dirty_descendants: AtomicBool::new(true),
            damaged_descendants: AtomicBool::new(true),
            element_state: ElementState::empty(),
            has_snapshot: false,
            snapshot_handled: AtomicBool::new(false),
            display_constructed_as: StyloDisplay::Block,
            layout_data: None,
            box_tree: None,
            transform: None,
        }
    }
}

impl Default for DocumentData {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for DocumentData {
    fn clone(&self) -> Self {
        // Runtime style/layout state is reset (the document node is not
        // meaningfully cloneable), matching `ElementData`'s clone semantics.
        Self::new()
    }
}

impl std::fmt::Debug for ElementData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ElementData")
            .field("name", &self.name)
            .field("id", &self.id)
            .field("attrs", &self.attrs)
            .field("is_focussable", &self.is_focussable)
            .field("style_attribute", &self.style_attribute)
            .field("special_data", &self.special_data)
            .field("inline_layout_data", &self.inline_layout_data)
            .field("element_state", &self.element_state)
            .field("display_constructed_as", &self.display_constructed_as)
            .field("rare", &self.rare)
            .finish_non_exhaustive()
    }
}

impl Clone for ElementData {
    /// Clones the *content* of the element (name, attributes, style attribute,
    /// special data, etc.). Runtime style/layout state (stylo data, taffy
    /// layout, caches, pseudo-element ids, ...) is reset to its default so that
    /// the clone behaves like a freshly-created element that has not yet been
    /// styled or laid out.
    fn clone(&self) -> Self {
        let rare = self.rare.as_deref().and_then(|rare| {
            let has_cloned_content = !rare.background_images.is_empty()
                || !rare.mask_images.is_empty()
                || !rare.border_images.is_empty()
                || rare.list_item_data.is_some()
                || rare.collapsed_border.is_some()
                || rare.template_contents.is_some();
            has_cloned_content.then(|| {
                Box::new(ElementRareData {
                    before: None,
                    after: None,
                    template_contents: rare.template_contents,
                    container_size: None,
                    collapsed_border: rare.collapsed_border,
                    background_images: rare.background_images.clone(),
                    mask_images: rare.mask_images.clone(),
                    border_images: rare.border_images.clone(),
                    detailed_layout_info: taffy::DetailedLayoutInfo::None,
                    list_item_data: rare.list_item_data.clone(),
                    transform: None,
                })
            })
        });
        Self {
            name: self.name.clone(),
            id: self.id.clone(),
            classes: self.classes.clone(),
            attrs: self.attrs.clone(),
            is_focussable: self.is_focussable,
            style_attribute: self.style_attribute.clone(),
            special_data: self.special_data.clone(),
            inline_layout_data: self.inline_layout_data.clone(),

            // Runtime state: reset to defaults.
            stylo_element_data: StyloData::default(),
            selector_flags: Cell::new(ElementSelectorFlags::empty()),
            element_state: self.element_state,
            has_snapshot: false,
            snapshot_handled: AtomicBool::new(false),
            dirty_descendants: AtomicBool::new(true),
            damaged_descendants: AtomicBool::new(true),
            may_have_animations: AtomicBool::new(false),
            display_constructed_as: StyloDisplay::Block,
            layout_data: None,
            box_tree: None,
            rare,
        }
    }
}

#[derive(Copy, Clone, Default)]
#[non_exhaustive]
pub enum SpecialElementType {
    Stylesheet,
    Image,
    Canvas,
    TableRoot,
    TextInput,
    CheckboxInput,
    #[cfg(feature = "file-input")]
    FileInput,
    #[default]
    None,
}

/// Heterogeneous data that depends on the element's type.
#[derive(Default)]
pub enum SpecialElementData {
    /// A sub-document such an \<iframe\> or \<web-view\> element
    SubDocument(Box<Box<dyn Document>>),
    /// A custom widget
    #[cfg(feature = "custom-widget")]
    CustomWidget(Box<CustomWidgetData>),
    /// A stylesheet
    Stylesheet(DocumentStyleSheet),
    /// An \<img\> element's image data
    Image(Box<ImageData>),
    ImageFallback(Box<ImageFallback>),
    DateField(Box<DateField>),
    /// A \<canvas\> element's custom paint source
    Canvas(CanvasData),
    /// Pre-computed table layout data
    TableRoot(Arc<TableContext>),
    /// Parley text editor (text inputs)
    TextInput(Box<TextInputData>),
    /// Checkbox checked state
    CheckboxInput(bool),
    RangeInput(f64),
    /// Selected files
    #[cfg(feature = "file-input")]
    FileInput(Box<FileData>),
    /// No data (for nodes that don't need any node-specific data)
    #[default]
    None,
}

impl Clone for SpecialElementData {
    fn clone(&self) -> Self {
        match self {
            Self::SubDocument(_) => Self::None, // TODO
            #[cfg(feature = "custom-widget")]
            Self::CustomWidget(_) => Self::None, // TODO
            Self::Stylesheet(data) => Self::Stylesheet(data.clone()),
            Self::Image(data) => Self::Image(data.clone()),
            Self::ImageFallback(data) => Self::ImageFallback(data.clone()),
            Self::DateField(data) => Self::DateField(data.clone()),
            Self::Canvas(data) => Self::Canvas(data.clone()),
            Self::TableRoot(data) => Self::TableRoot(Arc::clone(data)),
            Self::TextInput(data) => Self::TextInput(data.clone()),
            Self::CheckboxInput(data) => Self::CheckboxInput(*data),
            Self::RangeInput(value) => Self::RangeInput(*value),
            #[cfg(feature = "file-input")]
            Self::FileInput(data) => Self::FileInput(data.clone()),
            Self::None => Self::None,
        }
    }
}

impl SpecialElementData {
    #[must_use]
    pub fn take(&mut self) -> Self {
        std::mem::take(self)
    }
}

impl ElementData {
    #[must_use]
    pub fn new(name: QualName, attrs: Vec<Attribute>) -> Self {
        let id_attr_atom = attrs
            .iter()
            .find(|attr| &attr.name.local == "id")
            .map(|attr| attr.value.as_ref())
            .map(|value: &str| Atom::from(value));
        let classes = attrs
            .iter()
            .find(|attr| &attr.name.local == "class")
            .map_or_default(|attr| parse_classes(&attr.value));

        let mut data = ElementData {
            name,
            id: id_attr_atom,
            classes,
            attrs: Attributes::new(attrs),
            is_focussable: false,
            style_attribute: None,
            inline_layout_data: None,
            special_data: SpecialElementData::None,

            stylo_element_data: StyloData::default(),
            selector_flags: Cell::new(ElementSelectorFlags::empty()),
            element_state: ElementState::empty(),
            has_snapshot: false,
            snapshot_handled: AtomicBool::new(false),
            dirty_descendants: AtomicBool::new(true),
            damaged_descendants: AtomicBool::new(true),
            may_have_animations: AtomicBool::new(false),
            display_constructed_as: StyloDisplay::Block,
            layout_data: None,
            box_tree: None,
            rare: None,
        };
        data.flush_link_state();

        // Mirror the `checked` attribute into the element state so that `:checked`
        // selectors can be matched (and invalidated) from `ElementState`.
        if data.name.local == local_name!("input")
            && matches!(data.input_type().as_deref(), Some("checkbox" | "radio"))
            && data.has_attr(local_name!("checked"))
        {
            data.element_state.insert(ElementState::CHECKED);
        }

        if data.name.local == local_name!("option") && data.has_attr(local_name!("selected")) {
            data.element_state.insert(ElementState::CHECKED);
        }

        // The element state needs to be modified if the element can be disabled.
        if data.can_be_disabled() {
            data.element_state
                .insert(if data.has_attr(local_name!("disabled")) {
                    ElementState::DISABLED
                } else {
                    ElementState::ENABLED
                });
        }

        data.flush_is_focussable();
        data.flush_open_state();

        data
    }

    pub fn attrs(&self) -> &[Attribute] {
        &self.attrs
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "public API signature preserved for workspace callers"
    )]
    pub fn attr(&self, name: impl PartialEq<LocalName>) -> Option<&str> {
        let attr = self.attrs.iter().find(|attr| name == attr.name.local)?;
        Some(&attr.value)
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "public API signature preserved for workspace callers"
    )]
    pub fn attr_parsed<T: FromStr>(&self, name: impl PartialEq<LocalName>) -> Option<T> {
        let attr = self.attrs.iter().find(|attr| name == attr.name.local)?;
        attr.value.parse::<T>().ok()
    }

    /// Detects the presence of the attribute, treating *any* value as truthy.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "public API signature preserved for workspace callers"
    )]
    pub fn has_attr(&self, name: impl PartialEq<LocalName>) -> bool {
        self.attrs.iter().any(|attr| name == attr.name.local)
    }

    pub fn can_be_disabled(&self) -> bool {
        local_names!("button", "fieldset", "input", "select", "textarea").contains(&self.name.local)
    }

    pub fn is_disabled(&self) -> bool {
        self.element_state.contains(ElementState::DISABLED)
    }

    pub fn has_collapsed_border(&self) -> bool {
        self.collapsed_border().is_some()
    }

    /// Whether this element is a link (an `<a>` or `<area>` element with an `href` attribute)
    pub fn is_link(&self) -> bool {
        (self.name.local == local_name!("a") || self.name.local == local_name!("area"))
            && self.has_attr(local_name!("href"))
    }

    /// Sync the visitedness bits of `element_state` with the element's link-ness.
    /// Pageframe does not track browsing history, so all links are unvisited.
    ///
    /// Stylo's snapshot invalidation (`ElementWrapper::is_link`) determines link-ness
    /// from these state bits, so they must be kept accurate for `:link`/`:any-link`
    /// selectors to be correctly invalidated. Must be called whenever the `href`
    /// attribute is added or removed.
    pub fn flush_link_state(&mut self) {
        self.element_state
            .remove(ElementState::VISITED_OR_UNVISITED);
        if self.is_link() {
            self.element_state.insert(ElementState::UNVISITED);
        }
    }

    pub fn flush_open_state(&mut self) {
        let is_open = matches!(
            self.name.local,
            local_name!("details") | local_name!("dialog")
        ) && self.has_attr(local_name!("open"));
        self.element_state.set(ElementState::OPEN, is_open);
    }

    pub fn image_data(&self) -> Option<&ImageData> {
        match &self.special_data {
            SpecialElementData::Image(data) => Some(&**data),
            _ => None,
        }
    }

    pub fn image_data_mut(&mut self) -> Option<&mut ImageData> {
        match self.special_data {
            SpecialElementData::Image(ref mut data) => Some(&mut **data),
            _ => None,
        }
    }

    pub fn raster_image_data(&self) -> Option<&RasterImageData> {
        if let ImageData::Raster(data) = self.image_data()? {
            Some(data)
        } else {
            None
        }
    }

    pub fn raster_image_data_mut(&mut self) -> Option<&mut RasterImageData> {
        if let ImageData::Raster(data) = self.image_data_mut()? {
            Some(data)
        } else {
            None
        }
    }

    pub fn canvas_data(&self) -> Option<&CanvasData> {
        match &self.special_data {
            SpecialElementData::Canvas(data) => Some(data),
            _ => None,
        }
    }

    pub fn sub_doc_data(&self) -> Option<&dyn Document> {
        match &self.special_data {
            SpecialElementData::SubDocument(data) => Some(data.as_ref().as_ref()),
            _ => None,
        }
    }

    pub fn sub_doc_data_mut(&mut self) -> Option<&mut dyn Document> {
        match &mut self.special_data {
            SpecialElementData::SubDocument(data) => Some(data.as_mut().as_mut()),
            _ => None,
        }
    }

    #[cfg(feature = "svg")]
    pub fn svg_data(&self) -> Option<&usvg::Tree> {
        match self.image_data()? {
            ImageData::Svg(data) => Some(&data.tree),
            _ => None,
        }
    }

    pub fn text_input_data(&self) -> Option<&TextInputData> {
        match &self.special_data {
            SpecialElementData::TextInput(data) => Some(data),
            _ => None,
        }
    }

    pub fn text_input_data_mut(&mut self) -> Option<&mut TextInputData> {
        match &mut self.special_data {
            SpecialElementData::TextInput(data) => Some(data),
            _ => None,
        }
    }

    #[cfg(feature = "custom-widget")]
    pub fn custom_widget_data(&self) -> Option<&CustomWidgetData> {
        match &self.special_data {
            SpecialElementData::CustomWidget(data) => Some(data),
            _ => None,
        }
    }

    #[cfg(feature = "custom-widget")]
    pub fn custom_widget_data_mut(&mut self) -> Option<&mut CustomWidgetData> {
        match &mut self.special_data {
            SpecialElementData::CustomWidget(data) => Some(data),
            _ => None,
        }
    }

    pub fn checkbox_input_checked(&self) -> Option<bool> {
        match self.special_data {
            SpecialElementData::CheckboxInput(checked) => Some(checked),
            _ => None,
        }
    }

    pub fn checkbox_input_checked_mut(&mut self) -> Option<&mut bool> {
        match self.special_data {
            SpecialElementData::CheckboxInput(ref mut checked) => Some(checked),
            _ => None,
        }
    }

    /// Set the checked state of a checkbox/radio input, keeping the
    /// `ElementState::CHECKED` bit (used for `:checked` selector matching and
    /// invalidation) in sync with the special data.
    pub fn set_checkbox_input_checked(&mut self, checked: bool) {
        if let Some(is_checked) = self.checkbox_input_checked_mut() {
            *is_checked = checked;
        }
        self.element_state.set(ElementState::CHECKED, checked);
    }

    #[cfg(feature = "file-input")]
    pub fn file_data(&self) -> Option<&FileData> {
        match &self.special_data {
            SpecialElementData::FileInput(data) => Some(data),
            _ => None,
        }
    }

    #[cfg(feature = "file-input")]
    pub fn file_data_mut(&mut self) -> Option<&mut FileData> {
        match &mut self.special_data {
            SpecialElementData::FileInput(data) => Some(data),
            _ => None,
        }
    }

    pub fn flush_is_focussable(&mut self) {
        let disabled = self.is_disabled();
        let tabindex: Option<i32> = self.attr_parsed(local_name!("tabindex"));
        let contains_sub_document: bool = self.sub_doc_data().is_some();

        self.is_focussable = contains_sub_document
            || (!disabled
                && match tabindex {
                    Some(index) => index >= 0,
                    None => {
                        // Some focusable HTML elements have a default tabindex value of 0 set under the hood by the user agent.
                        // These elements are:
                        //   - <a> or <area> with href attribute
                        //   - <button>, <frame>, <iframe>, <input>, <object>, <select>, <textarea>, and SVG <a> element
                        //   - <summary> element that provides summary for a <details> element.

                        if [local_name!("a"), local_name!("area")].contains(&self.name.local) {
                            self.attr(local_name!("href")).is_some()
                        } else {
                            const DEFAULT_FOCUSSABLE_ELEMENTS: [LocalName; 7] = [
                                local_name!("button"),
                                local_name!("input"),
                                local_name!("select"),
                                local_name!("textarea"),
                                local_name!("frame"),
                                local_name!("iframe"),
                                local_name!("summary"),
                            ];
                            DEFAULT_FOCUSSABLE_ELEMENTS.contains(&self.name.local)
                        }
                    }
                });
    }

    pub fn flush_style_attribute(&mut self, guard: &SharedRwLock, url_extra_data: &UrlExtraData) {
        self.style_attribute = self.attr(local_name!("style")).map(|style_str| {
            ServoArc::new(guard.wrap(parse_style_attribute(
                style_str,
                url_extra_data,
                None,
                QuirksMode::NoQuirks,
                CssRuleType::Style,
            )))
        });
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "public API signature preserved for workspace callers"
    )]
    pub fn set_style_property(
        &mut self,
        name: &str,
        value: &str,
        guard: &SharedRwLock,
        url_extra_data: UrlExtraData,
    ) -> bool {
        let mut context = ParserContext::new(
            Origin::Author,
            &url_extra_data,
            Some(CssRuleType::Style),
            ParsingMode::DEFAULT,
            QuirksMode::NoQuirks,
            /* namespaces = */ Cow::default(),
            None,
            None,
            /* attr_taint = */ AttrTaint::default(),
        );

        let Ok(property_id) = PropertyId::parse(name, &context) else {
            #[cfg(feature = "tracing")]
            tracing::warn!(property = name, "Unsupported property");
            return false;
        };
        let mut source_property_declaration = SourcePropertyDeclaration::default();
        let mut parser = Parser::new(value);
        let Ok(()) = PropertyDeclaration::parse_into(
            &mut source_property_declaration,
            property_id,
            &mut context,
            &mut parser,
        ) else {
            #[cfg(feature = "tracing")]
            tracing::warn!(property = name, value, "Invalid property value");
            return false;
        };

        self.mutable_style_attribute(guard)
            .write_with(&mut guard.write())
            .extend(source_property_declaration.drain(), Importance::Normal);

        true
    }

    // Copy-on-write: once Stylo has put this block in the rule tree it may be
    // shared with other elements' styles (mirrors Gecko's
    // nsDOMCSSDeclaration::EnsureBlockMutable).
    fn mutable_style_attribute(
        &mut self,
        guard: &SharedRwLock,
    ) -> &ServoArc<Locked<PropertyDeclarationBlock>> {
        let cloned = match &self.style_attribute {
            None => Some(PropertyDeclarationBlock::new()),
            Some(arc) => {
                let read = guard.read();
                let block = arc.read_with(&read);
                block
                    .immutable
                    .load(std::sync::atomic::Ordering::Relaxed)
                    .then(|| block.clone())
            }
        };
        if let Some(block) = cloned {
            self.style_attribute = Some(ServoArc::new(guard.wrap(block)));
        }
        self.style_attribute
            .as_ref()
            .expect("style_attribute was initialized above")
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "public API signature preserved for workspace callers"
    )]
    pub fn remove_style_property(
        &mut self,
        name: &str,
        guard: &SharedRwLock,
        url_extra_data: UrlExtraData,
    ) -> bool {
        let context = ParserContext::new(
            Origin::Author,
            &url_extra_data,
            Some(CssRuleType::Style),
            ParsingMode::DEFAULT,
            QuirksMode::NoQuirks,
            /* namespaces = */ Cow::default(),
            None,
            None,
            /* attr_taint = */ AttrTaint::default(),
        );
        let Ok(property_id) = PropertyId::parse(name, &context) else {
            #[cfg(feature = "tracing")]
            tracing::warn!(property = name, "Unsupported property");
            return false;
        };

        if self.style_attribute.is_none() {
            return false;
        }
        let style = self.mutable_style_attribute(guard);
        let mut guard = guard.write();
        let style = style.write_with(&mut guard);
        if let Some(index) = style.first_declaration_to_remove(&property_id) {
            style.remove_property(&property_id, index);
            return true;
        }

        false
    }

    pub fn set_sub_document(&mut self, sub_document: Box<dyn Document>) {
        self.special_data = SpecialElementData::SubDocument(Box::new(sub_document));
    }

    pub fn remove_sub_document(&mut self) {
        self.special_data = SpecialElementData::None;
    }

    #[cfg(feature = "custom-widget")]
    pub fn set_custom_widget(&mut self, mut widget: Box<dyn crate::Widget>) {
        use crate::node::custom_widget::CustomWidgetData;
        for attr in self.attrs.iter() {
            widget.attribute_changed(&attr.name.local, None, Some(&attr.value));
        }
        self.special_data =
            SpecialElementData::CustomWidget(Box::new(CustomWidgetData::new(widget)));
    }

    #[cfg(feature = "custom-widget")]
    pub fn remove_custom_widget(&mut self) -> Vec<pageframe_render::ResourceId> {
        let resource_ids = self
            .custom_widget_data_mut()
            .map_or_default(CustomWidgetData::take_resource_ids);
        self.special_data = SpecialElementData::None;
        resource_ids
    }

    pub fn take_inline_layout(&mut self) -> Option<Box<TextLayout>> {
        std::mem::take(&mut self.inline_layout_data)
    }

    /// The `type` attribute, ASCII-lowercased, since its keywords are case-insensitive.
    pub fn input_type(&self) -> Option<Cow<'_, str>> {
        self.attr(local_name!("type")).map(|kind| {
            if kind.bytes().any(|byte| byte.is_ascii_uppercase()) {
                Cow::Owned(kind.to_ascii_lowercase())
            } else {
                Cow::Borrowed(kind)
            }
        })
    }

    pub fn progress_position(&self) -> Option<f64> {
        self.attr(local_name!("value"))?;
        let number = |name: LocalName| self.attr(name).and_then(parse_html_float_prefix);
        let maximum = number(local_name!("max"))
            .filter(|maximum| *maximum > 0.0)
            .unwrap_or(1.0);
        let value = number(local_name!("value"))
            .filter(|value| *value > 0.0)
            .unwrap_or(0.0)
            .min(maximum);
        Some(value / maximum)
    }

    pub fn meter_gauge(&self) -> (f64, GaugeRegion) {
        let number = |name: LocalName| self.attr(name).and_then(parse_html_float_prefix);
        let minimum = number(local_name!("min")).unwrap_or(0.0);
        let maximum = number(local_name!("max"))
            .unwrap_or_else(|| minimum.max(1.0))
            .max(minimum);
        let value = number(local_name!("value"))
            .unwrap_or(0.0)
            .clamp(minimum, maximum);
        let low = number(local_name!("low"))
            .unwrap_or(minimum)
            .clamp(minimum, maximum);
        let high = number(local_name!("high"))
            .unwrap_or(maximum)
            .clamp(low, maximum);
        let optimum = number(local_name!("optimum"))
            .unwrap_or_else(|| f64::midpoint(minimum, maximum))
            .clamp(minimum, maximum);
        let region = if optimum < low {
            if value <= low {
                GaugeRegion::Optimum
            } else if value <= high {
                GaugeRegion::Suboptimum
            } else {
                GaugeRegion::EvenLessGood
            }
        } else if high < optimum {
            if high <= value {
                GaugeRegion::Optimum
            } else if low <= value {
                GaugeRegion::Suboptimum
            } else {
                GaugeRegion::EvenLessGood
            }
        } else if low <= value && value <= high {
            GaugeRegion::Optimum
        } else {
            GaugeRegion::Suboptimum
        };
        let ratio = if maximum <= minimum {
            0.0
        } else {
            (value - minimum) / (maximum - minimum)
        };
        (ratio, region)
    }

    pub fn is_button_input(&self) -> bool {
        self.name.local == local_name!("input")
            && matches!(
                self.input_type().as_deref(),
                Some("button" | "submit" | "reset")
            )
    }

    pub fn is_submit_button(&self) -> bool {
        if self.name.local != local_name!("button") {
            return false;
        }
        let type_attr = self.input_type();
        let is_submit = type_attr.as_deref() == Some("submit");
        let is_auto_submit = type_attr.is_none()
            && self.attr(LocalName::from("command")).is_none()
            && self.attr(LocalName::from("commandfor")).is_none();
        is_submit || is_auto_submit
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PixelFormat {
    #[default]
    Rgba8,
    Bgra8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RasterImageData {
    /// The width of the image
    pub width: u32,
    /// The height of the image
    pub height: u32,
    pub data: Blob<u8>,
    pub format: PixelFormat,
    pub opaque: bool,
}
impl RasterImageData {
    #[must_use]
    pub fn new(width: u32, height: u32, data: Arc<Vec<u8>>) -> Self {
        Self::with_format(width, height, data, PixelFormat::Rgba8, false)
    }

    #[must_use]
    pub fn with_format(
        width: u32,
        height: u32,
        data: Arc<Vec<u8>>,
        format: PixelFormat,
        opaque: bool,
    ) -> Self {
        Self {
            width,
            height,
            data: Blob::new(data),
            format,
            opaque,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ImageFallback {
    pub loading: bool,
    pub quirks: bool,
    pub layout: TextLayout,
    pub inset: f32,
}

#[derive(Debug, Clone, Default)]
pub struct DateField {
    pub layout: TextLayout,
    pub edit_width: f32,
    pub line_height: f32,
    pub baseline: f32,
    pub indicator: DateIndicator,
}

impl DateField {
    pub const FIELD_PADDING: f32 = 1.0;

    #[must_use]
    pub fn edit_height(&self) -> f32 {
        self.line_height + Self::FIELD_PADDING * 2.0
    }

    #[must_use]
    pub fn content_height(&self) -> f32 {
        self.edit_height()
            .max(self.indicator.size + self.indicator.padding * 2.0)
    }

    #[must_use]
    pub fn indicator_width(&self) -> f32 {
        self.indicator.size + self.indicator.padding * 2.0 + self.indicator.margin
    }

    #[must_use]
    pub fn baseline_in(&self, content_height: f32) -> f32 {
        (content_height - self.edit_height()) / 2.0 + Self::FIELD_PADDING + self.baseline
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DateIndicator {
    pub clock: bool,
    pub visible: bool,
    pub size: f32,
    pub padding: f32,
    pub margin: f32,
}

#[derive(Debug, Clone)]
pub enum ImageData {
    Raster(RasterImageData),
    #[cfg(feature = "svg")]
    Svg(Box<SvgImageData>),
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Ok,
    Error,
    Loading,
}

#[derive(Debug, Clone)]
pub struct ImageResourceData {
    /// The url of the background image
    pub url: ServoArc<Url>,
    /// The loading status of the background image
    pub status: Status,
    /// The image data
    pub image: ImageData,
}

impl ImageResourceData {
    #[must_use]
    pub fn new(url: ServoArc<Url>) -> Self {
        Self {
            url,
            status: Status::Loading,
            image: ImageData::None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CanvasData {
    pub custom_paint_source_id: u64,
}

impl std::fmt::Debug for SpecialElementData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpecialElementData::SubDocument(_) => f.write_str("NodeSpecificData::SubDocument"),
            #[cfg(feature = "custom-widget")]
            SpecialElementData::CustomWidget(_) => f.write_str("NodeSpecificData::CustomWidget"),
            SpecialElementData::Stylesheet(_) => f.write_str("NodeSpecificData::Stylesheet"),
            SpecialElementData::Image(data) => match **data {
                ImageData::Raster(_) => f.write_str("NodeSpecificData::Image(Raster)"),
                #[cfg(feature = "svg")]
                ImageData::Svg(_) => f.write_str("NodeSpecificData::Image(Svg)"),
                ImageData::None => f.write_str("NodeSpecificData::Image(None)"),
            },
            SpecialElementData::ImageFallback(_) => f.write_str("ImageFallback"),
            SpecialElementData::DateField(_) => f.write_str("DateField"),
            SpecialElementData::Canvas(_) => f.write_str("NodeSpecificData::Canvas"),
            SpecialElementData::TableRoot(_) => f.write_str("NodeSpecificData::TableRoot"),
            SpecialElementData::TextInput(_) => f.write_str("NodeSpecificData::TextInput"),
            SpecialElementData::CheckboxInput(_) => f.write_str("NodeSpecificData::CheckboxInput"),
            SpecialElementData::RangeInput(_) => f.write_str("NodeSpecificData::RangeInput"),
            #[cfg(feature = "file-input")]
            SpecialElementData::FileInput(_) => f.write_str("NodeSpecificData::FileInput"),
            SpecialElementData::None => f.write_str("NodeSpecificData::None"),
        }
    }
}

#[derive(Clone)]
pub struct ListItemLayout {
    pub(crate) ordinal: i32,
    pub marker: Marker,
    pub marker_color: Option<style::color::AbsoluteColor>,
    pub marker_font_size: f32,
    pub position: ListItemLayoutPosition,
    /// Offset (in physical CSS px) of the unrounded content box origin from the rounded one in
    /// `final_layout`. Paint draws text from the unrounded origin so that it keeps its sub-pixel
    /// position while box edges stay snapped. Set by the `writing-mode` layout pass; zero otherwise.
    pub content_box_subpixel_offset: taffy::Point<f32>,
}

//We seperate chars from strings in order to optimise rendering - ie not needing to
//construct a whole parley layout for simple char markers
#[derive(Debug, PartialEq, Clone)]
pub enum Marker {
    Symbol(MarkerSymbol),
    Char(char),
    String(String),
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum MarkerShape {
    Disc,
    Circle,
    Square,
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub struct MarkerSymbol {
    pub shape: MarkerShape,
    pub ascent: f32,
    pub descent: f32,
    pub space_advance: f32,
}

impl MarkerSymbol {
    pub const OUTSIDE_GAP: f32 = 7.0;

    #[must_use]
    pub fn offset(&self) -> f32 {
        (self.ascent.round() * 2.0 / 3.0).floor()
    }

    #[must_use]
    pub fn size(&self) -> f32 {
        f32::midpoint(self.offset(), 1.0).floor()
    }

    #[must_use]
    pub fn top_from_baseline(&self) -> f32 {
        let ascent = self.ascent.round();
        (3.0 * (ascent - self.offset()) / 2.0).floor() - ascent
    }

    #[must_use]
    pub fn top_from_central_baseline(&self) -> f32 {
        (self.ascent.round() - self.descent.round()) / 2.0 + self.top_from_baseline()
    }
}

impl Marker {
    pub(crate) fn is_disclosure(&self) -> bool {
        matches!(self, Self::Char('▸' | '▾'))
    }

    #[must_use]
    pub fn inside_text(&self) -> String {
        match self {
            Self::Symbol(_) => '\u{a0}'.to_string(),
            Self::Char(char) if self.is_disclosure() => char.to_string(),
            Self::Char(char) => format!("{char} "),
            Self::String(text) => text.clone(),
        }
    }
}

//Value depends on list-style-position, determining whether a seperate layout is created for it
#[derive(Clone)]
pub enum ListItemLayoutPosition {
    Inside,
    Outside(Box<parley::Layout<TextBrush>>),
}

impl std::fmt::Debug for ListItemLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ListItemLayout - marker {:?}", self.marker)
    }
}

#[cfg(feature = "file-input")]
mod file_data {
    use std::ops::{Deref, DerefMut};
    use std::path::PathBuf;

    #[derive(Clone, Debug)]
    pub struct FileData(pub Vec<PathBuf>);
    impl Deref for FileData {
        type Target = Vec<PathBuf>;

        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }
    impl DerefMut for FileData {
        fn deref_mut(&mut self) -> &mut Self::Target {
            &mut self.0
        }
    }
    impl From<Vec<PathBuf>> for FileData {
        fn from(files: Vec<PathBuf>) -> Self {
            Self(files)
        }
    }
}
#[cfg(feature = "file-input")]
pub(crate) use file_data::FileData;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GaugeRegion {
    Optimum,
    Suboptimum,
    EvenLessGood,
}

pub(crate) fn parse_html_float(text: &str) -> Option<f64> {
    let valid = !text.starts_with('+')
        && !text.ends_with('.')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b'+' | b'e' | b'E'));
    text.parse::<f64>()
        .ok()
        .filter(|number| valid && number.is_finite())
}

fn parse_html_float_prefix(text: &str) -> Option<f64> {
    let text = text.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let bytes = text.as_bytes();
    let digits_from = |start: usize| {
        bytes[start..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };
    let sign = usize::from(matches!(bytes.first(), Some(b'-' | b'+')));
    let whole = digits_from(sign);
    let mut end = sign + whole;
    let fraction = if bytes.get(end) == Some(&b'.') {
        digits_from(end + 1)
    } else {
        0
    };
    if whole == 0 && fraction == 0 {
        return None;
    }
    if fraction > 0 {
        end += 1 + fraction;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let exponent_sign = usize::from(matches!(bytes.get(end + 1), Some(b'-' | b'+')));
        let exponent = digits_from(end + 1 + exponent_sign);
        if exponent > 0 {
            end += 1 + exponent_sign + exponent;
        }
    }
    text[..end]
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

#[cfg(test)]
mod tests {
    use super::TextInputData;
    use parley::{FontContext, LayoutContext};

    /// Build a [`TextInputData`] with the given text laid out at scale 1.0.
    fn make_input(is_multiline: bool, text: &str) -> TextInputData {
        let mut font_ctx = FontContext::new();
        let mut layout_ctx = LayoutContext::new();
        let mut data = TextInputData::new(is_multiline);
        data.editor.set_scale(1.0);
        data.editor.set_text(text);
        data.editor
            .driver(&mut font_ctx, &mut layout_ctx)
            .refresh_layout();
        data
    }

    #[test]
    fn short_text_does_not_scroll() {
        let mut data = make_input(false, "hi");
        // A wide content box that comfortably fits the text.
        data.clamp_scroll_offset(1000.0, 100.0);
        assert_eq!(data.scroll_offset, 0.0);
    }

    #[test]
    fn single_line_scrolls_to_follow_caret() {
        let text = "the quick brown fox jumps over the lazy dog repeatedly and at length";
        let mut data = make_input(false, text);
        let content_box_width = 40.0;
        let content_box_height = 20.0;

        // Caret at the end of a string that overflows a narrow input should scroll right.
        data.editor
            .driver(&mut FontContext::new(), &mut LayoutContext::new())
            .move_to_text_end();
        data.clamp_scroll_offset(content_box_width, content_box_height);

        let layout_width = data
            .editor
            .try_layout()
            .expect("layout available")
            .full_width();
        if layout_width > content_box_width {
            assert!(
                data.scroll_offset > 0.0,
                "expected horizontal scroll for overflowing single-line input"
            );
            // The caret must be within the visible region after scrolling.
            let caret = data
                .editor
                .cursor_geometry(1.5)
                .expect("cursor geometry available");
            assert!(caret.x1 <= f64::from(data.scroll_offset + content_box_width + 0.5));
            assert!(caret.x0 >= f64::from(data.scroll_offset - 0.5));
        }

        // Moving the caret back to the start should reset the scroll offset.
        data.editor
            .driver(&mut FontContext::new(), &mut LayoutContext::new())
            .move_to_text_start();
        data.clamp_scroll_offset(content_box_width, content_box_height);
        assert!(data.scroll_offset.abs() < f32::EPSILON);
    }

    #[test]
    fn multiline_scrolls_vertically_not_horizontally() {
        let text = (0..40)
            .map(|line_idx| format!("line {line_idx}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut data = make_input(true, &text);
        // Constrain the width so wrapping is well-defined.
        data.editor.set_width(Some(200.0));
        data.editor
            .driver(&mut FontContext::new(), &mut LayoutContext::new())
            .refresh_layout();

        let content_box_width = 200.0;
        let content_box_height = 30.0;

        data.editor
            .driver(&mut FontContext::new(), &mut LayoutContext::new())
            .move_to_text_end();
        data.clamp_scroll_offset(content_box_width, content_box_height);

        let layout_height = data.editor.try_layout().expect("layout available").height();
        if layout_height > content_box_height {
            assert!(
                data.scroll_offset > 0.0,
                "expected vertical scroll for overflowing multi-line input"
            );
        }
    }

    #[test]
    fn scroll_by_clamps_and_bubbles() {
        let text = (0..40)
            .map(|line_idx| format!("line {line_idx}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut data = make_input(true, &text);
        data.editor.set_width(Some(200.0));
        data.editor
            .driver(&mut FontContext::new(), &mut LayoutContext::new())
            .refresh_layout();

        let content_box_width = 200.0;
        let content_box_height = 30.0;
        let max = data.max_scroll_offset(content_box_width, content_box_height);
        assert!(max > 0.0, "test text should overflow the content box");

        // Scrolling up (positive delta decreases offset) while already at the top is a no-op and
        // the whole delta bubbles.
        assert_eq!(data.scroll_offset, 0.0);
        let bubbled = data.scroll_by(15.0, content_box_width, content_box_height);
        assert_eq!(data.scroll_offset, 0.0);
        assert_eq!(bubbled, 15.0);

        // Scrolling down moves the offset and consumes the delta.
        let bubbled = data.scroll_by(-10.0, content_box_width, content_box_height);
        assert_eq!(data.scroll_offset, 10.0);
        assert_eq!(bubbled, 0.0);

        // Scrolling past the end clamps to the maximum and bubbles the remainder. Starting at
        // offset 10 with max headroom of `max - 10`, a delta of `-(max + 100)` consumes
        // `max - 10` and bubbles the rest (`-110`).
        let bubbled = data.scroll_by(-(max + 100.0), content_box_width, content_box_height);
        assert_eq!(data.scroll_offset, max);
        assert!((bubbled - (-110.0)).abs() < 1e-3);
    }

    #[test]
    fn single_line_does_not_scroll_when_text_fits() {
        let mut data = make_input(false, "hi");
        // Wide content box; nothing to scroll, so all delta bubbles.
        let bubbled = data.scroll_by(-50.0, 1000.0, 100.0);
        assert_eq!(data.scroll_offset, 0.0);
        assert_eq!(bubbled, -50.0);
    }
}
