use pageframe_traits::node_id::NodeId;
use style::selector_parser::PseudoElement;
use style::values::specified::box_::{DisplayInside, DisplayOutside};
use thin_vec::ThinVec;

use super::construct::{LayoutChildren, is_table_part, new_anonymous};
use crate::BaseDocument;
use crate::node::style_is_out_of_flow;

enum TableChild {
    Part,
    Cell,
    Stray,
    Filler,
}

pub(super) fn with_stray_children_in_cells<T>(
    doc: &mut BaseDocument,
    table_id: NodeId,
    out: &mut LayoutChildren,
    build: impl FnOnce(&mut BaseDocument) -> T,
) -> T {
    let Some(wrapped) = wrap_stray_children(doc, table_id, out) else {
        return build(doc);
    };
    let dom_children = std::mem::replace(&mut doc.nodes[table_id].children, wrapped);
    let output = build(doc);
    doc.nodes[table_id].children = dom_children;
    output
}

fn table_child(doc: &BaseDocument, child_id: NodeId) -> TableChild {
    let node = &doc.nodes[child_id];
    if node.is_text_node() {
        return if node.is_collapsible_whitespace_node() {
            TableChild::Filler
        } else {
            TableChild::Stray
        };
    }
    if !node.is_element() {
        return TableChild::Filler;
    }
    let Some(style) = node.primary_styles() else {
        return TableChild::Part;
    };
    let display = style.get_box().display;
    if display.outside() == DisplayOutside::None
        || display.inside() == DisplayInside::Contents
        || style_is_out_of_flow(&style)
    {
        TableChild::Part
    } else if display.inside() == DisplayInside::TableCell {
        TableChild::Cell
    } else if is_table_part(display) {
        TableChild::Part
    } else {
        TableChild::Stray
    }
}

fn wrap_stray_children(
    doc: &mut BaseDocument,
    table_id: NodeId,
    out: &mut LayoutChildren,
) -> Option<ThinVec<NodeId>> {
    let has_strays = doc.nodes[table_id]
        .children
        .iter()
        .any(|&child_id| matches!(table_child(doc, child_id), TableChild::Stray));
    if !has_strays {
        return None;
    }
    let children = doc.nodes[table_id].children.clone();
    let mut wrapped = ThinVec::with_capacity(children.len());
    let mut open_row = None;
    let mut open_cell = None;
    for child_id in children {
        let kind = table_child(doc, child_id);
        if matches!(kind, TableChild::Part) {
            open_row = None;
            open_cell = None;
            wrapped.push(child_id);
            continue;
        }
        if matches!(kind, TableChild::Filler) {
            if let Some(cell_id) = open_cell {
                doc.nodes[cell_id].children.push(child_id);
            }
            continue;
        }
        let row_id = open_row.unwrap_or_else(|| {
            let row_id = new_anonymous(doc, table_id, PseudoElement::ServoAnonymousTableRow);
            out.anonymous_blocks.push(row_id);
            wrapped.push(row_id);
            row_id
        });
        open_row = Some(row_id);
        if matches!(kind, TableChild::Cell) {
            open_cell = None;
            doc.nodes[row_id].children.push(child_id);
            continue;
        }
        let cell_id = open_cell.unwrap_or_else(|| {
            let cell_id = new_anonymous(doc, row_id, PseudoElement::ServoAnonymousTableCell);
            out.anonymous_blocks.push(cell_id);
            doc.nodes[row_id].children.push(cell_id);
            cell_id
        });
        open_cell = Some(cell_id);
        doc.nodes[cell_id].children.push(child_id);
    }
    Some(wrapped)
}
