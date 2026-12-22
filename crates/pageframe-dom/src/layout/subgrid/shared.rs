use pageframe_traits::node_id::NodeId;
use style::FxHashMap;

use super::item::Adopted;

#[derive(Default)]
pub(crate) struct SharedTracks {
    adopted: FxHashMap<NodeId, Adopted>,
    item_widths: FxHashMap<NodeId, f32>,
}

impl SharedTracks {
    pub(crate) fn forget(&mut self, id: NodeId) -> bool {
        if !self.item_widths.is_empty() {
            self.item_widths.remove(&id);
        }
        !self.adopted.is_empty() && self.adopted.remove(&id).is_some()
    }

    pub(crate) fn is_adopting(&self, id: NodeId) -> bool {
        !self.adopted.is_empty() && self.adopted.contains_key(&id)
    }

    pub(super) fn adopted_by(&self, id: NodeId) -> Option<&Adopted> {
        self.adopted.get(&id)
    }

    pub(super) fn adopt(&mut self, id: NodeId, adopted: Adopted) {
        self.adopted.insert(id, adopted);
    }

    pub(super) fn item_width(&self, id: NodeId) -> Option<f32> {
        self.item_widths.get(&id).copied()
    }

    pub(super) fn note_item_width(&mut self, id: NodeId, width: f32) {
        self.item_widths.insert(id, width);
    }
}
