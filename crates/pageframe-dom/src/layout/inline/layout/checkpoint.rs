use pageframe_traits::node_id::NodeId;
use taffy::{LayoutInput, RequestedAxis, RunMode};

use crate::layout::LayoutPassState;
use crate::node::TextLayout;

pub(super) enum InlineCheckpoint {
    Lines {
        layout: Box<TextLayout>,
        ruby_borrows: Vec<(NodeId, f32)>,
    },
    BoxSizes(Vec<parley::InlineBox>),
}

impl LayoutPassState<'_> {
    pub(super) fn take_inline_checkpoint(
        &self,
        node_id: NodeId,
        inputs: &LayoutInput,
    ) -> Option<InlineCheckpoint> {
        if inputs.run_mode != RunMode::ComputeSize {
            return None;
        }
        let layout = self.nodes[node_id]
            .element_data()?
            .inline_layout_data
            .as_deref()
            .filter(|layout| layout.has_committed_lines)?;
        if inputs.axis == RequestedAxis::Horizontal && !layout.has_percent_edges {
            let boxes: Vec<parley::InlineBox> = layout.layout.inline_boxes().cloned().collect();
            return (!boxes.is_empty()).then_some(InlineCheckpoint::BoxSizes(boxes));
        }
        let ruby_borrows = layout
            .layout
            .inline_boxes()
            .map(|ibox| NodeId::from_u64(ibox.id))
            .filter(|&id| self.nodes[id].is_ruby_box())
            .map(|id| (id, self.nodes[id].layout_data().annotation().borrow))
            .collect();
        Some(InlineCheckpoint::Lines {
            layout: Box::new(layout.clone()),
            ruby_borrows,
        })
    }

    pub(super) fn restore_inline_checkpoint(
        &mut self,
        node_id: NodeId,
        checkpoint: InlineCheckpoint,
    ) {
        let Some(element) = self.nodes[node_id].element_data_mut() else {
            return;
        };
        match checkpoint {
            InlineCheckpoint::Lines {
                layout,
                ruby_borrows,
            } => {
                element.inline_layout_data = Some(layout);
                for (id, borrow) in ruby_borrows {
                    self.nodes[id]
                        .layout_data_mut()
                        .set_annotation_borrow(borrow);
                }
            }
            InlineCheckpoint::BoxSizes(boxes) => {
                if let Some(layout) = element.inline_layout_data.as_deref_mut() {
                    for (ibox, saved) in layout.layout.inline_boxes_mut().zip(boxes) {
                        *ibox = saved;
                    }
                }
            }
        }
    }
}
