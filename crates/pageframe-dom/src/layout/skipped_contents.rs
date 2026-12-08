use pageframe_traits::node_id::NodeId;
use style::{
    computed_values::content_visibility::T as ContentVisibility,
    properties::ComputedValues,
    values::{computed::Display, specified::box_::DisplayOutside},
};

use crate::{
    BaseDocument, Node,
    layout::damage::{ALL_DAMAGE, CONSTRUCT_BOX, CONSTRUCT_DESCENDENT, CONSTRUCT_FC},
    node::NodeFlags,
};

use super::construct::evict_display_none_subtree;

fn is_internal_table_display(display: Display) -> bool {
    matches!(
        display.outside(),
        DisplayOutside::InternalTable | DisplayOutside::TableCaption
    )
}

#[must_use]
pub fn skips_contents_for_style(style: &ComputedValues) -> bool {
    let box_style = style.get_box();
    let display = box_style.display;
    box_style.content_visibility == ContentVisibility::Hidden
        && !display.is_none()
        && !display.is_contents()
        && !display.is_inline_flow()
        && !is_internal_table_display(display)
}

pub(super) fn skips_contents(node: &Node) -> bool {
    node.primary_styles()
        .is_some_and(|style| skips_contents_for_style(&style))
}

pub(super) fn evict_skipped_contents(doc: &mut BaseDocument, container_node_id: NodeId) {
    for idx in [1, 0] {
        if let Some(pe_id) = doc.nodes[container_node_id].pe_by_index(idx) {
            doc.remove_and_drop_pe(pe_id);
            doc.nodes[container_node_id].set_pe_by_index(idx, None);
        }
    }
    doc.nodes[container_node_id]
        .flags
        .insert(NodeFlags::SKIPPED_CONTENTS);
    let children = doc.nodes[container_node_id].children.clone();
    for child_id in children {
        evict_display_none_subtree(doc, child_id);
        doc.iter_subtree_mut(child_id, |id: NodeId, doc: &mut BaseDocument| {
            doc.nodes[id].remove_damage(CONSTRUCT_BOX | CONSTRUCT_DESCENDENT | CONSTRUCT_FC);
        });
    }
}

pub(super) fn restore_skipped_contents(doc: &mut BaseDocument, container_node_id: NodeId) {
    if !doc.nodes[container_node_id]
        .flags
        .contains(NodeFlags::SKIPPED_CONTENTS)
    {
        return;
    }
    doc.nodes[container_node_id]
        .flags
        .remove(NodeFlags::SKIPPED_CONTENTS);
    let children = doc.nodes[container_node_id].children.clone();
    for child_id in children {
        doc.iter_subtree_mut(child_id, |id: NodeId, doc: &mut BaseDocument| {
            doc.nodes[id].insert_damage(ALL_DAMAGE);
        });
    }
}
