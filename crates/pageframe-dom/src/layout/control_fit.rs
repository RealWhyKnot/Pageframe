use markup5ever::local_name;

use crate::node::{Node, style_is_out_of_flow};

fn is_fitted_control(node: &Node) -> bool {
    node.element_data().is_some_and(|element| {
        element.name.local == local_name!("button")
            || element.name.local == local_name!("select")
            || element.is_button_input()
    })
}

pub(crate) fn may_shape_block_box(node: &Node) -> bool {
    is_fitted_control(node)
}

pub(super) fn fits_its_content(node: &Node) -> bool {
    is_fitted_control(node)
        && node
            .primary_styles()
            .is_some_and(|style| !style_is_out_of_flow(&style))
}
