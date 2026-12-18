use taffy::{LayoutOutput, NodeId, RunMode};

use crate::dom_node_id;
use crate::layout::LayoutPassState;

impl LayoutPassState<'_> {
    pub(super) fn guard_size_probe(
        &mut self,
        node_id: NodeId,
        run_mode: RunMode,
        run: impl FnOnce(&mut Self) -> LayoutOutput,
    ) -> LayoutOutput {
        if run_mode == RunMode::ComputeSize {
            self.size_probe_depth += 1;
            let output = run(self);
            self.size_probe_depth -= 1;
            if self.size_probe_depth == 0 && !self.probe_released.is_empty() {
                self.probe_released.clear();
            }
            return output;
        }
        if run_mode == RunMode::PerformLayout && self.size_probe_depth > 0 {
            self.release_ancestor_final_layouts(dom_node_id(node_id));
        }
        run(self)
    }

    pub(crate) fn release_final_layouts(&mut self, node_id: crate::NodeId) {
        self.release_final_layout(node_id);
        self.release_ancestor_final_layouts(node_id);
    }

    fn release_ancestor_final_layouts(&mut self, node_id: crate::NodeId) {
        if self.settling == Some(node_id) {
            return;
        }
        let mut current = self.layout_ancestor(node_id);
        while let Some(ancestor) = current {
            if !self.release_final_layout(ancestor) || self.settling == Some(ancestor) {
                break;
            }
            current = self.layout_ancestor(ancestor);
        }
    }

    fn layout_ancestor(&self, node_id: crate::NodeId) -> Option<crate::NodeId> {
        let node = self.nodes.get(node_id)?;
        node.layout_parent.get().or(node.parent)
    }

    fn release_final_layout(&mut self, node_id: crate::NodeId) -> bool {
        let Some(node) = self.nodes.get_mut(node_id) else {
            return false;
        };
        let held_final = node.try_layout_data_mut().is_some_and(|data| {
            let held = data.cache.has_final_entry();
            data.cache.clear_final_layout();
            held
        });
        if self.size_probe_depth == 0 {
            return true;
        }
        self.probe_released.insert(node_id) || held_final
    }
}

#[cfg(test)]
mod tests;
