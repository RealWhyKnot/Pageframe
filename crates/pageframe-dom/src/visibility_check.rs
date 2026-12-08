use crate::document::BaseDocument;
use crate::layout::skipped_contents::skips_contents_for_style;
use crate::node::Node;
use pageframe_traits::node_id::NodeId;
use style::computed_values::visibility::T as Visibility;
use stylo_taffy::CopyStyleGetters as _;

#[derive(Clone, Copy, Debug, Default)]
pub struct VisibilityCheck {
    pub opacity: bool,
    pub visibility_css: bool,
}

enum AncestorState {
    Hidden,
    Transparent,
    Shown,
}

fn ancestor_state(node: &Node) -> AncestorState {
    let Some(style) = node.primary_styles() else {
        return AncestorState::Hidden;
    };
    if style.get_box().display.is_none() || skips_contents_for_style(&style) {
        AncestorState::Hidden
    } else if style.clone_opacity() <= 0.0 {
        AncestorState::Transparent
    } else {
        AncestorState::Shown
    }
}

impl BaseDocument {
    #[must_use]
    pub fn check_visibility(&self, node_id: NodeId, check: VisibilityCheck) -> bool {
        let Some(node) = self.get_node(node_id) else {
            return false;
        };
        if !node.flags.is_in_document() || !Self::own_box_visible(node, check) {
            return false;
        }
        let mut current = node.parent;
        while let Some(id) = current {
            let ancestor = &self.nodes[id];
            if ancestor.is_element() {
                match ancestor_state(ancestor) {
                    AncestorState::Hidden => return false,
                    AncestorState::Transparent if check.opacity => return false,
                    AncestorState::Transparent | AncestorState::Shown => {}
                }
            }
            current = ancestor.parent;
        }
        true
    }

    fn own_box_visible(node: &Node, check: VisibilityCheck) -> bool {
        let Some(style) = node.primary_styles() else {
            return false;
        };
        let display = style.get_box().display;
        if display.is_none() || display.is_contents() {
            return false;
        }
        if check.visibility_css && style.clone_visibility() != Visibility::Visible {
            return false;
        }
        !(check.opacity && style.clone_opacity() <= 0.0)
    }
}
