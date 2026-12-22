use core::str;
use pageframe_traits::deep_stack::with_deep_stack;
use pageframe_traits::node_id::NodeId;
use std::sync::Arc;
use stylo_taffy::CopyStyleGetters;

use markup5ever::{QualName, local_name, ns};
use parley::StyleProperty;
use style::selector_parser::PseudoElement;
use style::{
    computed_values::position::T as PositionProperty,
    data::ElementData as StyloElementData,
    properties::ComputedValues,
    servo_arc::Arc as ServoArc,
    shared_lock::StylesheetGuards,
    stylist::RuleInclusion,
    values::{
        computed::{Content, ContentItem, Display, Float},
        specified::box_::{DisplayInside, DisplayOutside},
    },
};
use thin_vec::ThinVec;

use crate::{
    BaseDocument, ElementData, Node, NodeData,
    layout::damage::{
        CONSTRUCT_BOX, CONSTRUCT_DESCENDENT, CONSTRUCT_FC, sort_layout_children_by_order,
    },
    node::{
        NodeFlags, NodeKind, Placeholder, SpecialElementData, TextBrush, TextInputData, TextLayout,
    },
    qual_name, stylo_to_parley,
    traversal::{iter_children, iter_children_and_pseudos},
};

use super::{
    damage::ALL_DAMAGE,
    list::number_list_items,
    replaced::is_inline_box_element,
    skipped_contents::{evict_skipped_contents, restore_skipped_contents, skips_contents},
    table::build_table_context,
    table_strays::with_stray_children_in_cells,
};

const DUMMY_NAME: QualName = qual_name!("div", html);

#[derive(Clone)]
pub(crate) struct ConstructionTask {
    pub(crate) node_id: NodeId,
    pub(crate) data: ConstructionTaskData,
}

pub(crate) struct ConstructionTaskResult {
    pub(crate) node_id: NodeId,
    pub(crate) data: ConstructionTaskResultData,
}

#[derive(Clone)]
pub(crate) enum ConstructionTaskData {
    InlineLayout(Box<TextLayout>),
}

pub(crate) enum ConstructionTaskResultData {
    InlineLayout(Box<TextLayout>),
}

/// Accumulator threaded through layout-child collection.
///
/// `children` is the list of layout children being built up, and
/// `anonymous_block_id` is the currently-open anonymous block container (if
/// any) that wrapping children are being appended to.
#[derive(Default)]
pub(crate) struct LayoutChildren {
    pub(crate) children: ThinVec<NodeId>,
    pub(crate) anonymous_block_id: Option<NodeId>,
    pub(crate) anonymous_table_id: Option<NodeId>,
    /// All anonymous blocks created while collecting these layout children.
    ///
    /// These are recorded on the container node so they can be deallocated the
    /// next time it is reconstructed.
    pub(crate) anonymous_blocks: ThinVec<NodeId>,
}

fn block_is_only_whitespace(doc: &BaseDocument, node_id: NodeId) -> bool {
    doc.nodes[node_id]
        .children
        .iter()
        .all(|&child_id| doc.nodes[child_id].is_collapsible_whitespace_node())
}

impl LayoutChildren {
    /// Append a single layout child.
    fn push(&mut self, child_id: NodeId, doc: &mut BaseDocument) {
        self.maybe_push_anon_block(doc);
        self.anonymous_table_id = None;
        self.children.push(child_id);
    }

    /// Append all layout children in `slice`.
    fn extend(&mut self, slice: &[NodeId], doc: &mut BaseDocument) {
        self.maybe_push_anon_block(doc);
        self.anonymous_table_id = None;
        self.children.extend_from_slice(slice);
    }

    fn has_open_line(&self, doc: &BaseDocument) -> bool {
        self.anonymous_block_id
            .is_some_and(|block_id| !block_is_only_whitespace(doc, block_id))
    }

    fn maybe_push_anon_block(&mut self, doc: &mut BaseDocument) {
        // If anonymous block node only contains whitespace then delete it
        if let Some(anon_id) = self.anonymous_block_id
            && block_is_only_whitespace(doc, anon_id)
        {
            // Remove by identity, not pop(): hoisted display:contents
            // children may have been pushed after the anon block.
            if let Some(pos) = self.children.iter().rposition(|id| *id == anon_id) {
                self.children.remove(pos);
            }
            self.anonymous_blocks.retain(|id| *id != anon_id);
            doc.remove_node_from_tree(anon_id);
        }

        self.anonymous_block_id = None;
    }

    fn push_wrapped(
        &mut self,
        container_node_id: NodeId,
        child_id: NodeId,
        doc: &mut BaseDocument,
    ) {
        self.anonymous_table_id = None;
        let block_id = if let Some(block_id) = self.anonymous_block_id {
            block_id
        } else {
            self.create_anonymous_block(container_node_id, doc)
        };
        doc.nodes[block_id].children.push(child_id);
    }

    fn push_table_part(
        &mut self,
        container_node_id: NodeId,
        child_id: NodeId,
        doc: &mut BaseDocument,
    ) {
        let table_id = if let Some(table_id) = self.anonymous_table_id {
            table_id
        } else {
            self.maybe_push_anon_block(doc);
            let table_id =
                self.create_anonymous(container_node_id, doc, PseudoElement::ServoAnonymousTable);
            self.anonymous_table_id = Some(table_id);
            table_id
        };
        doc.nodes[table_id].children.push(child_id);
    }

    fn create_anonymous_block(
        &mut self,
        container_node_id: NodeId,
        doc: &mut BaseDocument,
    ) -> NodeId {
        let node_id =
            self.create_anonymous(container_node_id, doc, PseudoElement::ServoAnonymousBox);
        self.anonymous_block_id = Some(node_id);
        node_id
    }

    fn create_anonymous(
        &mut self,
        container_node_id: NodeId,
        doc: &mut BaseDocument,
        pseudo: PseudoElement,
    ) -> NodeId {
        let node_id = new_anonymous(doc, container_node_id, pseudo);
        self.children.push(node_id);
        self.anonymous_blocks.push(node_id);
        node_id
    }
}

pub(super) fn new_anonymous(
    doc: &mut BaseDocument,
    container_node_id: NodeId,
    pseudo: PseudoElement,
) -> NodeId {
    const NAME: QualName = QualName {
        prefix: None,
        ns: ns!(html),
        local: local_name!("div"),
    };
    let node_id = doc.create_node(NodeData::AnonymousBlock(Box::new(ElementData::new(
        NAME,
        Vec::new(),
    ))));

    let parent_style = doc.nodes[container_node_id]
        .primary_styles()
        .expect("anonymous box container must have primary styles");
    let read_guard = doc.guard.read();
    let guards = StylesheetGuards::same(&read_guard);
    let style = doc
        .stylist
        .style_for_anonymous::<&Node>(&guards, &pseudo, &parent_style);
    let mut stylo_element_data = StyloElementData {
        damage: ALL_DAMAGE,
        ..Default::default()
    };
    drop(parent_style);

    stylo_element_data.styles.primary = Some(style);
    stylo_element_data.set_restyled();

    *doc.nodes[node_id]
        .stylo_element_data_mut()
        .ensure_init_mut() = stylo_element_data;

    if doc.nodes[container_node_id]
        .flags
        .contains(NodeFlags::IS_IN_DOCUMENT)
    {
        doc.nodes[node_id].flags.insert(NodeFlags::IS_IN_DOCUMENT);
    }
    doc.nodes[node_id].parent = Some(container_node_id);
    doc.nodes[node_id]
        .layout_parent
        .set(Some(container_node_id));
    node_id
}

pub(super) fn is_table_part(display: Display) -> bool {
    matches!(
        display.outside(),
        DisplayOutside::InternalTable | DisplayOutside::TableCaption
    )
}

/// Wrapping policy of the nearest non-contents ancestor container. Children
/// hoisted out of display:contents nodes must be wrapped in anonymous blocks
/// exactly as if they were direct children of that container: without this,
/// a bare text node could end up as the layout child of a block/flex/grid
/// container, which cannot be laid out (text nodes carry no style).
#[derive(Copy, Clone)]
struct WrapContext {
    /// The container whose style anonymous blocks inherit from.
    container_node_id: NodeId,
    needs_wrap: fn(NodeKind, DisplayOutside) -> bool,
    keeps_floats_in_line: bool,
}

fn stays_in_line(node: &Node, keeps_floats: bool) -> bool {
    node.primary_styles().is_some_and(|style| {
        style.clone_display().is_none()
            || (keeps_floats
                && (style.clone_position().is_absolutely_positioned()
                    || style.clone_float().is_floating()))
    })
}

fn block_item_needs_wrap(child_node_kind: NodeKind, display_outside: DisplayOutside) -> bool {
    child_node_kind == NodeKind::Text || display_outside == DisplayOutside::Inline
}

/// Used for flex/grid containers, and for flow containers whose in-flow
/// children are all out-of-flow (where inline elements are pushed raw, but
/// bare text still cannot be laid out directly).
fn text_item_needs_wrap(child_node_kind: NodeKind, _display_outside: DisplayOutside) -> bool {
    child_node_kind == NodeKind::Text
}

/// Push a single hoisted child, recursing through display:contents nodes and
/// wrapping text/inline children per the ancestor container's `WrapContext`.
fn push_hoisted_child(
    doc: &mut BaseDocument,
    child_id: NodeId,
    out: &mut LayoutChildren,
    wrap: Option<WrapContext>,
) {
    let child = &doc.nodes[child_id];
    let child_display = child.display_style().unwrap_or(Display::inline());
    if matches!(child_display.inside(), DisplayInside::Contents) {
        collect_layout_children_with_wrap(doc, child_id, out, wrap);
        return;
    }
    if let Some(wrap_ctx) = wrap {
        let child_node_kind = child.data.kind();
        let display_outside = if breaks_inline_flow(doc, child_id) {
            DisplayOutside::Block
        } else {
            child_display.outside()
        };
        let needs_wrap = (wrap_ctx.needs_wrap)(child_node_kind, display_outside)
            || (out.has_open_line(doc)
                && stays_in_line(&doc.nodes[child_id], wrap_ctx.keeps_floats_in_line));
        if needs_wrap {
            out.push_wrapped(wrap_ctx.container_node_id, child_id, doc);
            return;
        }
    }
    out.push(child_id, doc);
}

/// Push the container's children (and `::before`/`::after` pseudos) as layout
/// children, hoisting transparently through display:contents nodes and
/// filtering out comments and whitespace.
fn push_hoisted_children_and_pseudos(
    doc: &mut BaseDocument,
    container_node_id: NodeId,
    out: &mut LayoutChildren,
    wrap: Option<WrapContext>,
) {
    if let Some(before) = doc.nodes[container_node_id].before() {
        push_hoisted_child(doc, before, out, wrap);
    }
    // Take children array from node to avoid borrow checker issues.
    let children = std::mem::take(&mut doc.nodes[container_node_id].children);
    for child_id in children.iter().copied() {
        let child = &doc.nodes[child_id];
        if child.data.kind() == NodeKind::Comment || child.is_collapsible_whitespace_node() {
            continue;
        }
        push_hoisted_child(doc, child_id, out, wrap);
    }
    doc.nodes[container_node_id].children = children;
    if let Some(after) = doc.nodes[container_node_id].after() {
        push_hoisted_child(doc, after, out, wrap);
    }
}

fn push_non_whitespace_children_and_pseudos(layout_children: &mut ThinVec<NodeId>, node: &Node) {
    if let Some(before) = node.before() {
        layout_children.push(before);
    }
    layout_children.extend(node.children.iter().copied().filter(|child_id| {
        let child_node = node.with(*child_id);
        !child_node.is_whitespace_node() && child_node.data.kind() != NodeKind::Comment
    }));
    if let Some(after) = node.after() {
        layout_children.push(after);
    }
}

bitflags::bitflags! {
    /// Result of classifying the in-flow children of a flow container as
    /// all-block, all-inline and/or all-out-of-flow.
    #[derive(Clone, Copy)]
    struct FlowClassification: u8 {
        const ALL_BLOCK = 1 << 0;
        const ALL_INLINE = 1 << 1;
        const ALL_OUT_OF_FLOW = 1 << 2;
        const HAS_CONTENTS = 1 << 3;
        /// An in-flow inline-level child that is laid out in an anonymous block (text, or an inline box without block content).
        const HAS_INLINE_LEVEL = 1 << 4;
        const HAS_TABLE_PARTS = 1 << 5;
    }
}

impl Default for FlowClassification {
    fn default() -> Self {
        Self::ALL_BLOCK | Self::ALL_INLINE | Self::ALL_OUT_OF_FLOW
    }
}

/// Classify a flow container's children (including its `::before`/`::after`
/// pseudo-elements) for inline-vs-block layout, recursing transparently
/// through display:contents nodes (whose children participate in the
/// container's formatting context).
fn classify_flow_children(
    doc: &BaseDocument,
    container_node_id: NodeId,
    classification: &mut FlowClassification,
) {
    let node = &doc.nodes[container_node_id];
    // ::before/::after pseudos vote like children: a pseudo with display:contents is
    // transparent for box generation, so its children (e.g. generated text) participate
    // in the container's formatting context, and any other pseudo generates its own
    // inline or block box in that formatting context.
    let pseudo_ids = node.before().into_iter().chain(node.after());
    let child_ids = node.children.iter().copied().chain(pseudo_ids);
    for child_id in child_ids {
        let child = &doc.nodes[child_id];
        // Comment nodes generate no boxes and must not affect the
        // inline-vs-block classification: an unstyled comment would
        // default to display:inline below and force an inline
        // formatting context on the container, swallowing element
        // siblings into the inline layout (zero-sizing any
        // out-of-flow ones).
        if child.data.kind() == NodeKind::Comment {
            continue;
        }

        // Unwraps on Text and SVG nodes
        let style = child.primary_styles();
        let style = style.as_deref().map(std::ops::Deref::deref);
        let display = child.display_style().unwrap_or(Display::inline());
        if matches!(display.inside(), DisplayInside::Contents) {
            // Transparent for box generation: the contents node casts
            // no vote itself — its children decide.
            classification.insert(FlowClassification::HAS_CONTENTS);
            with_deep_stack(|| classify_flow_children(doc, child_id, classification));
        } else if !matches!(display.inside(), DisplayInside::None) {
            let position = style.map_or(PositionProperty::Static, ComputedValues::clone_position);
            let float = style.map_or(Float::None, ComputedValues::clone_float);

            // Ignore nodes whose whitespace is entirely collapsed away, and
            // display:none children which generate no boxes and cast no vote.
            if child.is_collapsible_whitespace_node()
                || matches!(display.outside(), DisplayOutside::None)
            {
                continue;
            }

            let is_in_flow = matches!(
                position,
                PositionProperty::Static | PositionProperty::Relative | PositionProperty::Sticky
            ) && matches!(float, Float::None);

            if !is_in_flow {
                continue;
            }

            classification.remove(FlowClassification::ALL_OUT_OF_FLOW);
            if is_table_part(display) {
                classification.insert(FlowClassification::HAS_TABLE_PARTS);
            }
            match display.outside() {
                DisplayOutside::None => {}
                DisplayOutside::Block
                | DisplayOutside::TableCaption
                | DisplayOutside::InternalTable => {
                    classification.remove(FlowClassification::ALL_INLINE);
                }
                DisplayOutside::Inline => {
                    classification.remove(FlowClassification::ALL_BLOCK);

                    // We need the "complex" tree fixing when an inline contains a block
                    if breaks_inline_flow(doc, child_id) {
                        classification.remove(FlowClassification::ALL_INLINE);
                    } else {
                        classification.insert(FlowClassification::HAS_INLINE_LEVEL);
                    }
                }
            }
        }
    }
}

fn breaks_inline_flow(doc: &BaseDocument, node_id: NodeId) -> bool {
    let node = &doc.nodes[node_id];
    node.is_or_contains_block()
        && !(node
            .display_style()
            .is_some_and(|display| display.outside() == DisplayOutside::Inline)
            && has_inline_content(doc, node_id))
}

fn has_inline_content(doc: &BaseDocument, node_id: NodeId) -> bool {
    doc.nodes[node_id].children.iter().any(|&child_id| {
        let child = &doc.nodes[child_id];
        match &child.data {
            NodeData::Text(_) => !child.is_collapsible_whitespace_node(),
            NodeData::Element(_) | NodeData::AnonymousBlock(_) => {
                let Some(style) = child.primary_styles() else {
                    return false;
                };
                if !matches!(
                    style.clone_position(),
                    PositionProperty::Static
                        | PositionProperty::Relative
                        | PositionProperty::Sticky
                ) || style.clone_float().is_floating()
                {
                    return false;
                }
                let display = child.display_style().unwrap_or(Display::inline());
                match (display.outside(), display.inside()) {
                    (DisplayOutside::None, DisplayInside::Contents) => {
                        with_deep_stack(|| has_inline_content(doc, child_id))
                    }
                    (DisplayOutside::None | DisplayOutside::Block, _) => false,
                    (DisplayOutside::Inline, DisplayInside::Flow) if !child.is_ruby_box() => {
                        !breaks_inline_flow(doc, child_id)
                    }
                    _ => true,
                }
            }
            _ => false,
        }
    })
}

pub(crate) fn collect_layout_children(
    doc: &mut BaseDocument,
    container_node_id: NodeId,
    out: &mut LayoutChildren,
) {
    collect_layout_children_with_wrap(doc, container_node_id, out, None);
}

pub(super) fn has_only_pseudo_children(node: &Node) -> bool {
    node.children.is_empty() && (node.before().is_some() || node.after().is_some())
}

fn try_construct_special_element(doc: &mut BaseDocument, container_node_id: NodeId) -> bool {
    if matches!(
        doc.nodes[container_node_id]
            .element_data()
            .map(|element| &element.special_data),
        Some(SpecialElementData::ImageFallback(_))
    ) {
        super::image_fallback::prepare(doc, container_node_id);
        return true;
    }

    let Some(el) = doc.nodes[container_node_id].data.downcast_element() else {
        return false;
    };
    let tag_name = el.name.local.as_ref();
    if matches!(tag_name, "input" | "textarea") {
        let type_attr = doc.nodes[container_node_id]
            .data
            .downcast_element()
            .and_then(|el| el.attr(local_name!("type")))
            .map(str::to_ascii_lowercase);
        let type_attr = type_attr.as_deref();
        if tag_name == "textarea" {
            create_text_editor(doc, container_node_id, true);
            return true;
        } else if matches!(
            type_attr,
            None | Some("text" | "password" | "email" | "number" | "search" | "tel" | "url")
        ) {
            create_text_editor(doc, container_node_id, false);
            return true;
        } else if matches!(type_attr, Some("checkbox" | "radio")) {
            create_checkbox_input(doc, container_node_id);
            return !has_only_pseudo_children(&doc.nodes[container_node_id]);
        } else if matches!(
            type_attr,
            Some("date" | "time" | "datetime-local" | "month" | "week")
        ) {
            super::date_field::prepare(doc, container_node_id);
            return true;
        }
    }

    if matches!(tag_name, "progress" | "meter") {
        doc.iter_subtree_mut(container_node_id, |id: NodeId, doc: &mut BaseDocument| {
            doc.nodes[id].remove_damage(CONSTRUCT_BOX | CONSTRUCT_DESCENDENT | CONSTRUCT_FC);
        });
        return true;
    }

    #[cfg(feature = "svg")]
    if matches!(tag_name, "svg") {
        let outer_html = doc.inline_svg_source(container_node_id);
        doc.iter_subtree_mut(container_node_id, |id: NodeId, doc: &mut BaseDocument| {
            doc.nodes[id].remove_damage(CONSTRUCT_BOX | CONSTRUCT_DESCENDENT | CONSTRUCT_FC);
        });
        match doc.inline_svgs.parse(&outer_html) {
            Ok(svg) => {
                if let Some(element) = doc.nodes[container_node_id].element_data_mut() {
                    element.special_data = SpecialElementData::Image(Box::new(
                        crate::node::ImageData::Svg(Box::new(svg)),
                    ));
                }
            }
            Err(err) => {
                #[cfg(feature = "tracing")]
                tracing::warn!(
                    node_id = ?container_node_id,
                    html = outer_html,
                    error = ?err,
                    "SVG parse failed",
                );
                #[cfg(not(feature = "tracing"))]
                let _ = err;
            }
        }
        return true;
    }

    number_list_items(doc, container_node_id);
    false
}

fn collect_flow_layout_children(
    doc: &mut BaseDocument,
    container_node_id: NodeId,
    out: &mut LayoutChildren,
) {
    let mut classification = FlowClassification::default();
    classify_flow_children(doc, container_node_id, &mut classification);

    if doc.nodes[container_node_id]
        .display_style()
        .is_some_and(|display| display.is_inline_flow())
        && !doc.nodes[container_node_id].is_ruby_box()
        && !classification.contains(FlowClassification::ALL_INLINE)
        && !classification.contains(FlowClassification::HAS_INLINE_LEVEL)
    {
        // Inline box whose in-flow content is block-level only: it is laid out as block
        // boxes, so paint must not draw its own box over them.
        doc.nodes[container_node_id]
            .flags
            .insert(NodeFlags::IS_INLINE_WITH_ONLY_BLOCK_CHILDREN);
    }

    if classification.contains(FlowClassification::ALL_OUT_OF_FLOW) {
        // Contents-transparent: a display:contents child may be
        // holding the out-of-flow elements (otherwise the contents
        // node itself would be pushed as a layout box).
        let wrap = Some(WrapContext {
            container_node_id,
            needs_wrap: text_item_needs_wrap,
            keeps_floats_in_line: false,
        });
        push_hoisted_children_and_pseudos(doc, container_node_id, out, wrap);
        return;
    }

    if classification.contains(FlowClassification::ALL_INLINE) {
        let existing_layout = doc.nodes[container_node_id]
            .element_data_mut()
            .and_then(|el| el.inline_layout_data.take());
        let layout = existing_layout.unwrap_or_else(|| Box::new(TextLayout::new()));

        // Queue node for inline layout construction. Deferring construction of inline layouts to a
        // dedicated phase allows us to multithread the expensive text shaping step.
        doc.deferred_construction_nodes.push(ConstructionTask {
            node_id: container_node_id,
            data: ConstructionTaskData::InlineLayout(layout),
        });
        doc.nodes[container_node_id]
            .flags
            .insert(NodeFlags::IS_INLINE_ROOT);

        find_inline_layout_embedded_boxes(doc, container_node_id, &mut out.children);
        return;
    }

    // If the children are either all inline or all block then simply return the regular children
    // as the layout children
    if classification.contains(FlowClassification::ALL_BLOCK)
        && !classification.contains(FlowClassification::HAS_CONTENTS)
        && !classification.contains(FlowClassification::HAS_TABLE_PARTS)
        && !details_summary_moves(doc, container_node_id)
    {
        push_non_whitespace_children_and_pseudos(&mut out.children, &doc.nodes[container_node_id]);
        return;
    }

    collect_complex_layout_children(doc, container_node_id, out, false, block_item_needs_wrap);
}

fn unhoist(doc: &mut BaseDocument, node_id: NodeId) {
    if let Some(cb_id) = doc.nodes[node_id].take_oof_containing_block()
        && let Some(cb) = doc.nodes.get_mut(cb_id)
        && let Some(tree) = cb.try_box_tree_mut()
    {
        tree.hoisted_children.retain(|&child| child != node_id);
    }
}

pub(super) fn evict_display_none_subtree(doc: &mut BaseDocument, root_id: NodeId) {
    let mut stack = vec![root_id];
    while let Some(node_id) = stack.pop() {
        if !doc.nodes.contains_key(node_id) {
            continue;
        }

        let anonymous_blocks = doc.nodes[node_id].take_anonymous_blocks();
        for anon_id in anonymous_blocks {
            doc.deallocate_anonymous_block(anon_id);
        }

        for idx in [1, 0] {
            if let Some(pe_id) = doc.nodes[node_id].pe_by_index(idx) {
                doc.remove_and_drop_pe(pe_id);
                doc.nodes[node_id].set_pe_by_index(idx, None);
            }
        }

        let hoisted = doc.nodes[node_id].take_hoisted_children();
        for child_id in hoisted {
            if let Some(child) = doc.nodes.get_mut(child_id)
                && child.oof_containing_block() == Some(node_id)
            {
                child.set_oof_containing_block(None);
            }
        }
        unhoist(doc, node_id);

        let node = &mut doc.nodes[node_id];
        node.flags.reset_construction_flags();
        match &mut node.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => {
                data.layout_data = None;
                data.inline_layout_data = None;
                data.box_tree = None;
                data.set_transform(None);
                data.set_container_size(None);
            }
            NodeData::Document(data) => {
                data.layout_data = None;
                data.box_tree = None;
                data.transform = None;
            }
            _ => {}
        }

        stack.extend(node.children.iter().copied());
    }
}

fn collect_layout_children_with_wrap(
    doc: &mut BaseDocument,
    container_node_id: NodeId,
    out: &mut LayoutChildren,
    wrap: Option<WrapContext>,
) {
    // Record the `display` the box is being constructed with
    if let Some(display) = doc.nodes[container_node_id].display_style() {
        *doc.nodes[container_node_id].display_constructed_as_mut() = display;
    }

    // Reset construction flags
    doc.nodes[container_node_id]
        .flags
        .reset_construction_flags();
    // TODO: make incremental and only remove this if the element is no longer an inline root
    if let Some(element_data) = doc.nodes[container_node_id].element_data_mut() {
        element_data.take_inline_layout();
    }

    let container_display = doc.nodes[container_node_id].display_style().unwrap_or(
        match doc.nodes[container_node_id].data.kind() {
            NodeKind::AnonymousBlock => Display::Block,
            _ => Display::Inline,
        },
    );
    if container_display.inside() == DisplayInside::None {
        evict_display_none_subtree(doc, container_node_id);
        return;
    }

    flush_pseudo_elements(doc, container_node_id);
    if try_construct_special_element(doc, container_node_id) {
        return;
    }
    if skips_contents(&doc.nodes[container_node_id]) {
        evict_skipped_contents(doc, container_node_id);
        return;
    }
    restore_skipped_contents(doc, container_node_id);

    // Skip further construction if the node has no children or pseudo-children
    {
        let node = &doc.nodes[container_node_id];
        if node.children.is_empty() && node.before().is_none() && node.after().is_none() {
            return;
        }
    }

    match container_display.inside() {
        DisplayInside::None => {}
        DisplayInside::Contents => {
            // display:contents is transparent for box generation: hoist the
            // children THEMSELVES (not their layout children) into the
            // parent, recursing only through nested contents nodes.
            // ::before/::after pseudos must be checked too: a pseudo with
            // display:contents hoists its text content into the container.
            doc.nodes[container_node_id]
                .remove_damage(CONSTRUCT_BOX | CONSTRUCT_DESCENDENT | CONSTRUCT_FC);
            push_hoisted_children_and_pseudos(doc, container_node_id, out, wrap);
        }
        DisplayInside::Flex | DisplayInside::Grid => {
            let container = &doc.nodes[container_node_id];
            let has_text_node_or_contents = container
                .children
                .iter()
                .copied()
                .chain(container.before())
                .chain(container.after())
                .map(|child_id| &doc.nodes[child_id])
                .any(|child| {
                    let display = child.display_style().unwrap_or(Display::inline());
                    let node_kind = child.data.kind();
                    display.inside() == DisplayInside::Contents || node_kind == NodeKind::Text
                });

            if has_text_node_or_contents {
                collect_complex_layout_children(
                    doc,
                    container_node_id,
                    out,
                    true,
                    text_item_needs_wrap,
                );
            } else {
                push_non_whitespace_children_and_pseudos(
                    &mut out.children,
                    &doc.nodes[container_node_id],
                );
            }

            // Flex/grid items are laid out in order-modified document order.
            sort_layout_children_by_order(&doc.nodes, &mut out.children);
        }
        DisplayInside::Table => {
            let (table_context, tlayout_children) =
                with_stray_children_in_cells(doc, container_node_id, out, |doc| {
                    build_table_context(doc, container_node_id)
                });
            #[expect(
                clippy::arc_with_non_send_sync,
                reason = "SpecialElementData::TableRoot stores TableContext in an Arc for cheap cloning"
            )]
            let data = SpecialElementData::TableRoot(Arc::new(table_context));
            doc.nodes[container_node_id]
                .flags
                .insert(NodeFlags::IS_TABLE_ROOT);
            doc.nodes[container_node_id]
                .data
                .downcast_element_mut()
                .expect("table container must be an element")
                .special_data = data;
            if let Some(before) = doc.nodes[container_node_id].before() {
                out.push(before, doc);
            }
            out.extend(&tlayout_children, doc);
            if let Some(after) = doc.nodes[container_node_id].after() {
                out.push(after, doc);
            }
        }
        // Flow, FlowRoot and TableCell, plus internal table displays (row,
        // row group, column, ...) occurring outside of a table. Pageframe does
        // not yet generate anonymous table wrapper boxes for the latter, so
        // they are laid out as flow containers, which crucially ensures
        // their text children get wrapped rather than being pushed as bare
        // layout children (text nodes carry no style and cannot be laid out
        // as block/flex/grid items).
        _ => collect_flow_layout_children(doc, container_node_id, out),
    }
}

/// Extract the text generated by a pseudo-element's `content` property
/// (only string content items are currently supported; other item types
/// are skipped).
pub(super) fn pe_content_text(style: &style::properties::ComputedValues) -> Option<String> {
    match &style.get_counters().content {
        Content::Items(item_data) => {
            let items = &item_data.items[0..item_data.alt_start];
            let mut text = String::new();
            let mut has_string = false;
            for item in items {
                // TODO: other types of content
                if let ContentItem::String(owned_str) = item {
                    text.push_str(owned_str);
                    has_string = true;
                }
            }
            has_string.then_some(text)
        }
        _ => None,
    }
}

fn pseudo_text(
    doc: &BaseDocument,
    owner: NodeId,
    slot: usize,
    style: &style::properties::ComputedValues,
) -> Option<String> {
    doc.generated_content
        .get(&owner)
        .and_then(|texts| texts[slot].clone())
        .or_else(|| pe_content_text(style))
}

fn flush_pseudo_elements(doc: &mut BaseDocument, node_id: NodeId) {
    let (before_style, after_style, before_node_id, after_node_id) = {
        let node = &doc.nodes[node_id];

        let before_node_id = node.before();
        let after_node_id = node.after();

        // Note: yes these are kinda backwards
        let style_data = node
            .try_stylo_element_data()
            .and_then(crate::node::StyloData::get);
        let before_style = style_data
            .as_ref()
            .and_then(|data| data.styles.pseudos.as_array()[1].clone());
        let after_style = style_data
            .as_ref()
            .and_then(|data| data.styles.pseudos.as_array()[0].clone());

        (before_style, after_style, before_node_id, after_node_id)
    };

    // Sync pseudo element
    // TODO: Make incremental
    for (idx, pe_style, pe_node_id) in [
        (1, before_style, before_node_id),
        (0, after_style, after_node_id),
    ] {
        // Delete psuedo element if it exists but shouldn't
        if let (Some(pe_node_id), None) = (pe_node_id, &pe_style) {
            unhoist(doc, pe_node_id);
            doc.remove_and_drop_pe(pe_node_id);
            let node = &mut doc.nodes[node_id];
            node.set_pe_by_index(idx, None);
            node.insert_damage(ALL_DAMAGE);
        }

        // Create pseudo element if it should exist but doesn't
        if let (None, Some(pe_style)) = (pe_node_id, &pe_style) {
            create_pseudo_element(doc, node_id, idx, pe_style);
        }

        // Else: Update psuedo element
        if let (Some(pe_node_id), Some(pe_style)) = (pe_node_id, pe_style) {
            update_pseudo_element(doc, node_id, pe_node_id, idx, pe_style);
        }
    }
}

fn create_pseudo_element(
    doc: &mut BaseDocument,
    node_id: NodeId,
    idx: usize,
    pe_style: &style::servo_arc::Arc<ComputedValues>,
) {
    let new_node_id = doc.create_node(NodeData::AnonymousBlock(Box::new(ElementData::new(
        DUMMY_NAME,
        Vec::new(),
    ))));
    doc.nodes[new_node_id].parent = Some(node_id);
    doc.nodes[new_node_id].layout_parent.set(Some(node_id));
    if doc.nodes[node_id].flags.contains(NodeFlags::IS_IN_DOCUMENT) {
        doc.nodes[new_node_id]
            .flags
            .insert(NodeFlags::IS_IN_DOCUMENT);
    }

    if let Some(text) = pseudo_text(doc, node_id, idx, pe_style) {
        let text_node_id = doc.create_text_node(&text);
        doc.nodes[text_node_id].parent = Some(new_node_id);
        doc.nodes[new_node_id].children.push(text_node_id);
        doc.nodes.sync_sibling_indices(new_node_id, 0);
    }

    doc.nodes[new_node_id].record_positioning(pe_style);
    let mut element_data = StyloElementData::default();
    element_data.styles.primary = Some(pe_style.clone());
    element_data.set_restyled();
    element_data.damage = ALL_DAMAGE;
    *doc.nodes[new_node_id]
        .stylo_element_data_mut()
        .ensure_init_mut() = element_data;

    let node = &mut doc.nodes[node_id];
    node.set_pe_by_index(idx, Some(new_node_id));
    node.insert_damage(ALL_DAMAGE);

    doc.pending_style_image_nodes.push(new_node_id);
}

fn update_pseudo_element(
    doc: &mut BaseDocument,
    node_id: NodeId,
    pe_node_id: NodeId,
    idx: usize,
    pe_style: style::servo_arc::Arc<ComputedValues>,
) {
    // Sync the pseudo-element's text node with its `content` style, which
    // may have changed (e.g. `details[open] summary::after { content: ... }`).
    //
    // Note: this deliberately compares the text itself rather than relying on
    // the style-pointer comparison below, as the pseudo-element's style may
    // already have been updated by `sync_pseudo_element_styles` during the
    // style traversal without the text having been updated.
    let new_text = pseudo_text(doc, node_id, idx, &pe_style);
    let existing_text_node_id = doc.nodes[pe_node_id]
        .children
        .first()
        .copied()
        .filter(|&child_id| doc.nodes[child_id].is_text_node());
    match (existing_text_node_id, new_text) {
        (Some(text_node_id), Some(new_text)) => {
            if let Some(text_data) = doc.nodes[text_node_id].text_data_mut()
                && text_data.content != new_text
            {
                text_data.content = new_text;
                doc.nodes[node_id].insert_damage(ALL_DAMAGE);
            }
        }
        (None, Some(new_text)) => {
            let text_node_id = doc.create_text_node(&new_text);
            doc.nodes[text_node_id].parent = Some(pe_node_id);
            doc.nodes[pe_node_id].children.push(text_node_id);
            doc.nodes.sync_sibling_indices(pe_node_id, 0);
            doc.nodes[node_id].insert_damage(ALL_DAMAGE);
        }
        (Some(text_node_id), None) => {
            doc.nodes[pe_node_id]
                .children
                .retain(|&child_id| child_id != text_node_id);
            doc.remove_node_from_tree(text_node_id);
            doc.nodes[node_id].insert_damage(ALL_DAMAGE);
        }
        (None, None) => {}
    }

    doc.nodes[pe_node_id].record_positioning(&pe_style);
    if let Some(mut node_styles) = doc.nodes[pe_node_id]
        .try_stylo_element_data_mut()
        .and_then(crate::node::StyloData::get_mut)
    {
        node_styles.damage.insert(ALL_DAMAGE);
        let primary_styles = &mut node_styles.styles.primary;
        let same_style = primary_styles
            .as_ref()
            .is_some_and(|existing| std::ptr::eq(&raw const **existing, &raw const *pe_style));
        if !same_style {
            *primary_styles = Some(pe_style);
            node_styles.set_restyled();
            doc.pending_style_image_nodes.push(pe_node_id);
        }
    }
}

/// Handles the cases where there are text nodes or inline nodes that need to be wrapped in an anonymous block node
fn collect_complex_layout_children(
    doc: &mut BaseDocument,
    container_node_id: NodeId,
    out: &mut LayoutChildren,
    hide_whitespace: bool,
    needs_wrap: fn(NodeKind, DisplayOutside) -> bool,
) {
    let keeps_floats_in_line = !hide_whitespace;
    let leading_summary = leading_details_summary(doc, container_node_id);
    let place = |child_id: NodeId, doc: &mut BaseDocument, out: &mut LayoutChildren| {
        // Get node kind (text, element, comment, etc)
        let child_node_kind = doc.nodes[child_id].data.kind();

        // Get Display style. Default to inline because nodes without styles are probably text nodes
        let contains_block = breaks_inline_flow(doc, child_id);
        let child_display = &doc.nodes[child_id]
            .display_style()
            .unwrap_or(Display::inline());
        let display_inside = child_display.inside();
        let display_outside = if contains_block {
            DisplayOutside::Block
        } else {
            child_display.outside()
        };

        let is_whitespace_node = doc.nodes[child_id].is_whitespace_node();

        // Skip comment nodes. Note that we do *not* skip `Display::None` nodes as they may need to be hidden.
        // Taffy knows how to deal with `Display::None` children.
        //
        // Also hide all-whitespace flexbox children as these should be ignored
        if child_node_kind == NodeKind::Comment || (hide_whitespace && is_whitespace_node) {
            // return;
        }
        // Recurse into `Display::Contents` nodes, wrapping hoisted text and
        // inline children as if they were direct children of this container
        else if display_inside == DisplayInside::Contents {
            let wrap = Some(WrapContext {
                container_node_id,
                needs_wrap,
                keeps_floats_in_line,
            });
            collect_layout_children_with_wrap(doc, child_id, out, wrap);
        } else if is_table_part(*child_display)
            || (out.anonymous_table_id.is_some()
                && (is_whitespace_node || display_inside == DisplayInside::None))
        {
            out.push_table_part(container_node_id, child_id, doc);
        }
        // Push nodes that need wrapping into the current "anonymous block container".
        // If there is not an open one then we create one.
        else if needs_wrap(child_node_kind, display_outside)
            || (out.has_open_line(doc) && stays_in_line(&doc.nodes[child_id], keeps_floats_in_line))
        {
            out.push_wrapped(container_node_id, child_id, doc);
        }
        // Else push the child directly (and close any open "anonymous block container")
        else {
            out.push(child_id, doc);
        }
    };

    let before = doc.nodes[container_node_id].before();
    let after = doc.nodes[container_node_id].after();
    let mut summary_pending = leading_summary;
    let mut children = Vec::new();
    doc.iter_children_and_pseudos_mut(container_node_id, |child_id, _| children.push(child_id));
    for child_id in children {
        if Some(child_id) != before
            && let Some(summary_id) = summary_pending.take()
        {
            place(summary_id, doc, out);
        }
        if Some(child_id) == leading_summary {
            continue;
        }
        if leading_summary.is_some() && Some(child_id) == after {
            out.maybe_push_anon_block(doc);
        }
        place(child_id, doc, out);
    }

    // If anonymous block node only contains whitespace then delete it, else push it
    out.maybe_push_anon_block(doc);
}

fn details_summary_moves(doc: &BaseDocument, container_node_id: NodeId) -> bool {
    let first_element = doc.nodes[container_node_id]
        .children
        .iter()
        .copied()
        .find(|child_id| doc.nodes[*child_id].is_element());
    leading_details_summary(doc, container_node_id)
        .is_some_and(|summary_id| Some(summary_id) != first_element)
}

fn leading_details_summary(doc: &BaseDocument, container_node_id: NodeId) -> Option<NodeId> {
    let container = &doc.nodes[container_node_id];
    if !container
        .data
        .is_element_with_tag_name(&local_name!("details"))
    {
        return None;
    }
    container.children.iter().copied().find(|child_id| {
        doc.nodes[*child_id]
            .data
            .is_element_with_tag_name(&local_name!("summary"))
    })
}

fn create_text_editor(doc: &mut BaseDocument, input_element_id: NodeId, is_multiline: bool) {
    let placeholder = placeholder_style(doc, input_element_id, is_multiline);
    let node = &mut doc.nodes[input_element_id];
    let parley_style = node
        .primary_styles()
        .as_ref()
        .map_or_default(|style| stylo_to_parley::style(node.id, style));
    let alignment = node
        .primary_styles()
        .map_or(parley::layout::Alignment::Start, |style| {
            stylo_to_parley::text_align(style.clone_text_align())
        });
    let base_direction = node
        .primary_styles()
        .map_or(parley::BaseDirection::Auto, |style| {
            stylo_to_parley::base_direction(style.clone_direction(), style.clone_unicode_bidi())
        });

    let initial_text = if is_multiline {
        node.text_content()
    } else {
        node.attr(local_name!("value")).unwrap_or("").to_string()
    };
    let is_focussed = node.is_focussed();
    let is_password = !is_multiline
        && node
            .attr(local_name!("type"))
            .is_some_and(|kind| kind.eq_ignore_ascii_case("password"));
    let Some(element) = node.data.downcast_element_mut() else {
        return;
    };
    if !matches!(element.special_data, SpecialElementData::TextInput(_)) {
        let mut text_input_data = TextInputData::new(is_multiline);
        let editor = &mut text_input_data.editor;
        editor.set_text(&initial_text);
        element.special_data = SpecialElementData::TextInput(Box::new(text_input_data));

        // An input focused before its editor existed (e.g. focused before the first layout)
        // could not enable IME when it was focused, so enable it now.
        if is_focussed {
            doc.shell_provider.set_ime_enabled(true);
        }
    }

    let SpecialElementData::TextInput(text_input_data) = &mut element.special_data else {
        unreachable!();
    };

    text_input_data.set_password(is_password);
    let scale = doc.viewport.scale();
    configure_editor(
        &mut text_input_data.editor,
        parley_style,
        (alignment, base_direction),
        scale,
        is_multiline,
    );
    text_input_data.placeholder = placeholder.map(|(text, parley_style, style)| {
        let mut editor = Box::new(parley::PlainEditor::new(16.0));
        editor.set_text(&text);
        configure_editor(
            &mut editor,
            parley_style,
            (alignment, base_direction),
            scale,
            is_multiline,
        );
        Placeholder { editor, style }
    });

    text_input_data.refresh_layout(
        &mut doc
            .font_ctx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        &mut doc.layout_ctx,
    );
}

fn placeholder_style(
    doc: &BaseDocument,
    input_element_id: NodeId,
    is_multiline: bool,
) -> Option<(
    String,
    parley::TextStyle<'static, 'static, TextBrush>,
    ServoArc<ComputedValues>,
)> {
    let node = &doc.nodes[input_element_id];
    let raw = node.attr(local_name!("placeholder"))?;
    let text: String = if is_multiline {
        raw.replace("\r\n", "\n")
    } else {
        raw.chars()
            .filter(|character| !matches!(character, '\n' | '\r'))
            .collect()
    };
    if text.is_empty() {
        return None;
    }
    let style = placeholder_computed_style(doc, input_element_id)?;
    Some((text, stylo_to_parley::style(node.id, &style), style))
}

fn placeholder_computed_style(
    doc: &BaseDocument,
    input_element_id: NodeId,
) -> Option<ServoArc<ComputedValues>> {
    let node = &doc.nodes[input_element_id];
    let styles = node.primary_styles()?;
    let read_guard = doc.guard.read();
    let pseudo = doc.stylist.lazily_compute_pseudo_element_style(
        &StylesheetGuards::same(&read_guard),
        node,
        &PseudoElement::Placeholder,
        RuleInclusion::All,
        &styles,
        true,
        None,
    );
    Some(pseudo.unwrap_or_else(|| ServoArc::clone(&styles)))
}

pub(crate) fn refresh_pseudo_styles(doc: &mut BaseDocument) {
    let mut hosts = std::mem::take(&mut doc.pending_pseudo_hosts);
    hosts.sort_unstable();
    hosts.dedup();
    for &host in &hosts {
        doc.refresh_custom_scrollbar(host);
    }
    for host in hosts {
        let Some(stored) = doc
            .nodes
            .get(host)
            .and_then(|node| node.element_data())
            .and_then(|element| element.text_input_data())
            .and_then(|input| input.placeholder.as_ref())
            .map(|placeholder| ServoArc::clone(&placeholder.style))
        else {
            continue;
        };
        let Some(current) = placeholder_computed_style(doc, host) else {
            continue;
        };
        let node = &mut doc.nodes[host];
        if placeholder_layout_changed(&stored, &current) {
            node.insert_damage(ALL_DAMAGE);
            node.mark_damaged();
        } else if stored.clone_color() != current.clone_color()
            && let Some(placeholder) = node
                .element_data_mut()
                .and_then(|element| element.text_input_data_mut())
                .and_then(|input| input.placeholder.as_mut())
        {
            placeholder.style = current;
        }
    }
}

fn placeholder_layout_changed(old: &ComputedValues, new: &ComputedValues) -> bool {
    old.get_font() != new.get_font()
        || old.get_inherited_text() != new.get_inherited_text()
        || old.get_text() != new.get_text()
        || old.get_box() != new.get_box()
}

fn configure_editor(
    editor: &mut parley::PlainEditor<TextBrush>,
    parley_style: parley::TextStyle<'static, 'static, TextBrush>,
    (alignment, base_direction): (parley::layout::Alignment, parley::BaseDirection),
    scale: f32,
    is_multiline: bool,
) {
    editor.set_scale(scale);

    let styles = editor.edit_styles();
    styles.retain(|_| false);
    styles.insert(StyleProperty::FontFamily(parley_style.font_family));
    styles.insert(StyleProperty::FontSize(parley_style.font_size));
    styles.insert(StyleProperty::FontWidth(parley_style.font_width));
    styles.insert(StyleProperty::FontStyle(parley_style.font_style));
    styles.insert(StyleProperty::FontWeight(parley_style.font_weight));
    styles.insert(StyleProperty::FontVariations(parley_style.font_variations));
    styles.insert(StyleProperty::FontFeatures(parley_style.font_features));
    styles.insert(StyleProperty::LineHeight(parley_style.line_height));
    styles.insert(StyleProperty::WordSpacing(parley_style.word_spacing));
    styles.insert(StyleProperty::LetterSpacing(parley_style.letter_spacing));
    styles.insert(StyleProperty::WordBreak(parley_style.word_break));
    styles.insert(StyleProperty::OverflowWrap(parley_style.overflow_wrap));
    styles.insert(StyleProperty::TextWrapMode(if is_multiline {
        parley_style.text_wrap_mode
    } else {
        parley::TextWrapMode::NoWrap
    }));
    styles.insert(StyleProperty::WhiteSpaceCollapse(
        parley_style.white_space_collapse,
    ));
    styles.insert(StyleProperty::TabSize(parley_style.tab_size));
    styles.insert(StyleProperty::UprightGlyphs(parley_style.upright_glyphs));
    styles.insert(StyleProperty::Brush(parley_style.brush));
    editor.set_alignment(alignment);
    editor.set_base_direction(base_direction);
}

fn create_checkbox_input(doc: &mut BaseDocument, input_element_id: NodeId) {
    let node = &mut doc.nodes[input_element_id];

    let Some(element) = node.data.downcast_element_mut() else {
        return;
    };
    if !matches!(element.special_data, SpecialElementData::CheckboxInput(_)) {
        let checked = element.has_attr(local_name!("checked"));
        element.special_data = SpecialElementData::CheckboxInput(checked);
        element.set_checkbox_input_checked(checked);
    }
}

/// Find and return the `layout_children` (inline boxes) for an inline layout
/// without actually constructing the layout. This allows us to defer the expensive
/// construction of the Parley layout (which invokes text shaping) to a paralell phase.
pub(crate) fn find_inline_layout_embedded_boxes(
    doc: &mut BaseDocument,
    inline_context_root_node_id: NodeId,
    layout_children: &mut ThinVec<NodeId>,
) {
    flush_inline_pseudos_recursive(doc, inline_context_root_node_id);

    iter_children_and_pseudos!(doc.nodes[inline_context_root_node_id], |child_id| {
        find_inline_layout_embedded_boxes_recursive(
            doc,
            inline_context_root_node_id,
            child_id,
            layout_children,
        );
    });
}

fn flush_inline_pseudos_recursive(doc: &mut BaseDocument, node_id: NodeId) {
    doc.iter_children_mut(node_id, |child_id, doc| {
        flush_pseudo_elements(doc, child_id);
        let display = doc.nodes[child_id]
            .display_style()
            .unwrap_or(Display::inline());
        let do_recurse = matches!(
            (display.outside(), display.inside()),
            (DisplayOutside::None, DisplayInside::Contents)
                | (DisplayOutside::Inline, DisplayInside::Flow)
        );
        if do_recurse {
            with_deep_stack(|| flush_inline_pseudos_recursive(doc, child_id));
        }
    });
}

fn find_inline_layout_embedded_boxes_recursive(
    doc: &mut BaseDocument,
    parent_id: NodeId,
    node_id: NodeId,
    layout_children: &mut ThinVec<NodeId>,
) {
    // Set layout_parent for node.
    doc.nodes[node_id].layout_parent.set(Some(parent_id));

    let tag_name = match &doc.nodes[node_id].data {
        NodeData::Element(element_data) | NodeData::AnonymousBlock(element_data) => {
            // if the input type is hidden, hide it
            if *element_data.name.local == *"input"
                && element_data.input_type().as_deref() == Some("hidden")
            {
                return;
            }
            element_data.name.local.clone()
        }
        NodeData::Comment { .. } | NodeData::Text(_) => {
            doc.nodes[node_id].remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            return;
        }
        NodeData::Document(_) => unreachable!(),
    };

    let display = doc.nodes[node_id]
        .display_style()
        .unwrap_or(Display::inline());
    let is_ruby_box = doc.nodes[node_id].is_ruby_box();

    match (display.outside(), display.inside()) {
        (DisplayOutside::None, DisplayInside::None) => {
            let node = &mut doc.nodes[node_id];
            *node.display_constructed_as_mut() = display;
            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            evict_display_none_subtree(doc, node_id);
        }
        (DisplayOutside::None, DisplayInside::Contents) => {
            let node = &mut doc.nodes[node_id];
            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            node.set_layout_children(None);
            iter_children!(doc.nodes[node_id], |child_id| {
                with_deep_stack(|| {
                    find_inline_layout_embedded_boxes_recursive(
                        doc,
                        parent_id,
                        child_id,
                        layout_children,
                    );
                });
            });
        }
        (DisplayOutside::Inline, DisplayInside::Flow) => {
            if is_inline_box_element(&tag_name) || is_ruby_box {
                layout_children.push(node_id);
            } else if tag_name == local_name!("br") {
                doc.nodes[node_id]
                    .remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            } else {
                let node = &mut doc.nodes[node_id];
                node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                node.set_layout_children(None);
                node.flags.reset_construction_flags();
                iter_children_and_pseudos!(doc.nodes[node_id], |child_id| {
                    with_deep_stack(|| {
                        find_inline_layout_embedded_boxes_recursive(
                            doc,
                            node_id,
                            child_id,
                            layout_children,
                        );
                    });
                });
            }
        }
        (_, _) => {
            layout_children.push(node_id);
        }
    }
}
