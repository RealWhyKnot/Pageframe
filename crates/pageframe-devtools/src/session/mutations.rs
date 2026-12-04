//! Translation of buffered DOM mutation records into `DOM` domain events

use std::collections::{HashMap, HashSet};

use pageframe_dom::{BaseDocument, NodeData};
use pageframe_traits::devtools::{
    AttributeChanged, CharacterDataChanged, MutationRecord, NodeInserted, NodeRemoved,
};
use pageframe_traits::node_id::NodeId;
use serde_json::json;

use super::{Session, cdp_node_id, emit_child_count_updated, forget_subtree, is_known_to_frontend};
use crate::MessageWriter;

struct MutationBatch<'batch> {
    writer: &'batch mut MessageWriter,
    doc: &'batch BaseDocument,
    children_sent: &'batch mut HashSet<NodeId>,
    /// Roots of the subtrees sent in this batch
    sent_roots: HashSet<NodeId>,
    /// Inserted nodes that were not sent, with their previous sibling
    unsent: HashMap<NodeId, Option<NodeId>>,
    /// Known nodes whose unloaded children changed
    count_updates: Vec<NodeId>,
    /// Attributes/text already reported (with their current value)
    changed: HashSet<(NodeId, Option<&'batch str>)>,
}

impl<'batch> MutationBatch<'batch> {
    fn in_sent_subtree(&self, node_id: NodeId) -> bool {
        let mut current = Some(node_id);
        while let Some(id) = current {
            if self.sent_roots.contains(&id) {
                return true;
            }
            current = self.doc.get_node(id).and_then(|node| node.parent);
        }
        false
    }

    fn is_hidden(&self, node_id: NodeId) -> bool {
        self.doc
            .get_node(node_id)
            .is_some_and(|node| node.is_whitespace_node() || node.is_anonymous())
    }

    fn handle_node_inserted(&mut self, inserted: &NodeInserted) {
        let (parent_id, node_id) = (inserted.parent_id, inserted.node_id);
        if self.in_sent_subtree(parent_id) {
            return;
        }
        // The node is new to the frontend (its id may be reused)
        forget_subtree(self.doc, node_id, self.children_sent);
        if !self.children_sent.contains(&parent_id) {
            self.unsent.insert(node_id, inserted.previous_sibling_id);
            self.count_updates.push(parent_id);
            return;
        }
        let node = (!self.is_hidden(node_id))
            .then(|| crate::dom::node_json(self.doc, node_id, 0, self.children_sent))
            .flatten();
        let Some(node) = node else {
            self.unsent.insert(node_id, inserted.previous_sibling_id);
            return;
        };
        let mut previous = inserted.previous_sibling_id;
        while let Some(&before) = previous.and_then(|id| self.unsent.get(&id)) {
            previous = before;
        }
        self.unsent.remove(&node_id);
        self.sent_roots.insert(node_id);
        self.writer.event(
            "DOM.childNodeInserted",
            &json!({
                "parentNodeId": cdp_node_id(parent_id),
                "previousNodeId": previous.map_or(0, cdp_node_id),
                "node": node,
            }),
        );
    }

    fn handle_node_removed(&mut self, removed: &NodeRemoved) {
        let (parent_id, node_id) = (removed.parent_id, removed.node_id);
        if self.in_sent_subtree(parent_id) {
            return;
        }
        forget_subtree(self.doc, node_id, self.children_sent);
        self.sent_roots.remove(&node_id);
        if !self.children_sent.contains(&parent_id) {
            self.count_updates.push(parent_id);
        } else if !self.unsent.contains_key(&node_id) && !self.is_hidden(node_id) {
            self.writer.event(
                "DOM.childNodeRemoved",
                &json!({ "parentNodeId": cdp_node_id(parent_id), "nodeId": cdp_node_id(node_id) }),
            );
        }
    }

    fn handle_attribute_changed(&mut self, attr_change: &'batch AttributeChanged) {
        let node_id = attr_change.node_id;
        let name = attr_change.name.as_str();
        if self.in_sent_subtree(node_id)
            || self.unsent.contains_key(&node_id)
            || !is_known_to_frontend(self.doc, node_id, self.children_sent)
            || !self.changed.insert((node_id, Some(name)))
        {
            return;
        }
        let Some(element) = self
            .doc
            .get_node(node_id)
            .and_then(|node| node.element_data())
        else {
            return;
        };
        let value = element
            .attrs()
            .iter()
            .find(|attr| &*attr.name.local == name)
            .map(|attr| attr.value.clone());
        match value {
            Some(value) => self.writer.event(
                "DOM.attributeModified",
                &json!({ "nodeId": cdp_node_id(node_id), "name": name, "value": value }),
            ),
            None => self.writer.event(
                "DOM.attributeRemoved",
                &json!({ "nodeId": cdp_node_id(node_id), "name": name }),
            ),
        }
    }

    fn handle_character_data_changed(&mut self, data_change: CharacterDataChanged) {
        let node_id = data_change.node_id;
        if self.in_sent_subtree(node_id)
            || self.unsent.contains_key(&node_id)
            || !is_known_to_frontend(self.doc, node_id, self.children_sent)
            || !self.changed.insert((node_id, None))
        {
            return;
        }
        let data = match self.doc.get_node(node_id).map(|node| &node.data) {
            Some(NodeData::Text(text)) => &text.content,
            Some(NodeData::Comment { contents }) => contents,
            _ => return,
        };
        self.writer.event(
            "DOM.characterDataModified",
            &json!({ "nodeId": cdp_node_id(node_id), "characterData": data }),
        );
    }

    fn flush_count_updates(&mut self) {
        // Sent last, once the counted nodes themselves are known to the frontend
        self.count_updates.sort_unstable();
        self.count_updates.dedup();
        let updates = std::mem::take(&mut self.count_updates);
        for parent_id in updates {
            if !self.unsent.contains_key(&parent_id) && !self.in_sent_subtree(parent_id) {
                emit_child_count_updated(self.writer, self.doc, parent_id, self.children_sent);
            }
        }
    }
}

impl Session {
    /// Emit the events for a batch of mutations to this session's document,
    /// in the order they were made. Inserted nodes are serialized from the
    /// document's current state, so later records within a subtree sent in
    /// this batch are already reflected and skipped.
    pub(crate) fn emit_mutations<'a>(
        &mut self,
        writer: &mut MessageWriter,
        doc: &BaseDocument,
        records: impl Iterator<Item = &'a MutationRecord>,
    ) {
        // The frontend has no tree until it has requested the document
        if self.children_sent.is_empty() {
            return;
        }
        let mut batch = MutationBatch {
            writer,
            doc,
            children_sent: &mut self.children_sent,
            sent_roots: HashSet::new(),
            unsent: HashMap::new(),
            count_updates: Vec::new(),
            changed: HashSet::new(),
        };
        for record in records {
            match record {
                MutationRecord::NodeInserted(inserted) => batch.handle_node_inserted(inserted),
                MutationRecord::NodeRemoved(removed) => batch.handle_node_removed(removed),
                MutationRecord::AttributeChanged(attr_change) => {
                    batch.handle_attribute_changed(attr_change);
                }
                MutationRecord::CharacterDataChanged(data_change) => {
                    batch.handle_character_data_changed(*data_change);
                }
            }
        }
        batch.flush_count_updates();
    }
}
