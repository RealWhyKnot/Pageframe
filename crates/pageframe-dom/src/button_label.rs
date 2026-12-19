use markup5ever::local_name;
use pageframe_traits::node_id::NodeId;

use crate::mutator::DocumentMutator;
use crate::node::{ElementData, NodeData};

const EMPTY_LABEL: &str = "\u{200b}";

fn label(element: &ElementData) -> Option<String> {
    if element.name.local != local_name!("input") {
        return None;
    }
    let default = match element.input_type().as_deref() {
        Some("submit") => "Submit",
        Some("reset") => "Reset",
        Some("button") => "",
        _ => return None,
    };
    let label = element.attr(local_name!("value")).unwrap_or(default);
    let shown = if label.is_empty() { EMPTY_LABEL } else { label };
    Some(shown.to_string())
}

impl DocumentMutator<'_> {
    pub(crate) fn label_button_input(&mut self, input: NodeId) {
        let node = &self.doc.nodes[input];
        let Some(label) = node.element_data().and_then(label) else {
            return;
        };
        let text = node
            .children
            .iter()
            .copied()
            .find(|&child| matches!(self.doc.nodes[child].data, NodeData::Text(_)));
        if let Some(text) = text {
            self.set_node_text(text, &label);
        } else {
            let text = self.create_text_node(&label);
            self.append_children(input, &[text]);
        }
    }
}
