use markup5ever::local_name;
use pageframe_traits::node_id::NodeId;
use std::sync::PoisonError;
use style_dom::ElementState;

use crate::BaseDocument;
use crate::node::{ElementData, SpecialElementData, TextInputData};
use crate::traversal::{AncestorTraverser, TreeTraverser};

const TEXT_INPUT_TYPES: [&str; 7] = [
    "text", "password", "email", "number", "search", "tel", "url",
];

impl ElementData {
    pub(crate) fn is_labelable(&self) -> bool {
        match self.name.local {
            local_name!("input") => self.input_type().as_deref() != Some("hidden"),
            local_name!("button")
            | local_name!("select")
            | local_name!("textarea")
            | local_name!("meter")
            | local_name!("output")
            | local_name!("progress") => true,
            _ => false,
        }
    }
}

impl BaseDocument {
    #[must_use]
    pub fn form_owner(&self, node_id: NodeId) -> Option<NodeId> {
        let element = self.get_node(node_id)?.element_data()?;
        let is_form = |id: NodeId| {
            self.get_node(id)
                .is_some_and(|node| node.data.is_element_with_tag_name(&local_name!("form")))
        };
        if let Some(form_id) = element.attr(local_name!("form")) {
            return self.get_element_by_id(form_id).filter(|id| is_form(*id));
        }
        AncestorTraverser::new(self, node_id).find(|ancestor_id| is_form(*ancestor_id))
    }

    #[must_use]
    pub fn form_controls(&self, form_id: NodeId) -> Vec<NodeId> {
        let root = self.tree_root(form_id);
        TreeTraverser::new_with_root(self, root)
            .filter(|&id| self.is_listed_element(id) && self.form_owner(id) == Some(form_id))
            .collect()
    }

    #[must_use]
    pub fn is_listed_element(&self, node_id: NodeId) -> bool {
        let Some(element) = self.get_node(node_id).and_then(|node| node.element_data()) else {
            return false;
        };
        match element.name.local {
            local_name!("input") => element.input_type().as_deref() != Some("image"),
            local_name!("button")
            | local_name!("fieldset")
            | local_name!("object")
            | local_name!("output")
            | local_name!("select")
            | local_name!("textarea") => true,
            _ => false,
        }
    }

    pub(crate) fn label_control(&self, label: NodeId) -> Option<NodeId> {
        let el = self.get_node(label)?.element_data()?;
        let labelable = |id| {
            self.get_node(id)
                .and_then(|node| node.element_data())
                .is_some_and(ElementData::is_labelable)
        };
        if let Some(name) = el.attr(local_name!("for")) {
            return self.get_element_by_id(name).filter(|&id| labelable(id));
        }
        TreeTraverser::new_with_root(self, label).find(|&id| labelable(id))
    }

    pub(crate) fn tree_root(&self, node_id: NodeId) -> NodeId {
        AncestorTraverser::new(self, node_id)
            .last()
            .unwrap_or(node_id)
    }

    #[must_use]
    pub fn is_text_control(&self, node_id: NodeId) -> bool {
        let Some(element) = self.get_node(node_id).and_then(|node| node.element_data()) else {
            return false;
        };
        match element.name.local {
            local_name!("textarea") => true,
            local_name!("input") => element.input_type().is_none_or(|kind| {
                TEXT_INPUT_TYPES
                    .iter()
                    .any(|text_kind| kind.eq_ignore_ascii_case(text_kind))
            }),
            _ => false,
        }
    }

    pub fn set_text_control_value(&mut self, node_id: NodeId, value: &str) -> bool {
        if !self.is_text_control(node_id) {
            return false;
        }
        let is_multiline = self.nodes[node_id]
            .data
            .is_element_with_tag_name(&local_name!("textarea"));
        let font_ctx = std::sync::Arc::clone(&self.font_ctx);
        let Some(element) = self.nodes[node_id].element_data_mut() else {
            return false;
        };
        match &mut element.special_data {
            SpecialElementData::TextInput(input_data) => {
                let mut fonts = font_ctx.lock().unwrap_or_else(PoisonError::into_inner);
                input_data.set_text(&mut fonts, &mut self.layout_ctx, value);
                drop(fonts);
                self.relayout_text_field(node_id);
            }
            SpecialElementData::None => {
                let mut input_data = TextInputData::new(is_multiline);
                input_data.editor.set_text(value);
                element.special_data = SpecialElementData::TextInput(Box::new(input_data));
            }
            _ => return false,
        }
        self.clear_user_edit(node_id);
        self.after_control_change(node_id);
        true
    }

    pub fn set_input_checkedness(&mut self, node_id: NodeId, checked: bool) -> bool {
        let current = self
            .get_node(node_id)
            .and_then(|node| node.element_data())
            .and_then(crate::ElementData::checkbox_input_checked);
        let Some(current) = current else {
            return false;
        };
        let is_radio = self
            .get_node(node_id)
            .and_then(|node| node.element_data())
            .is_some_and(|element| element.input_type().as_deref() == Some("radio"));
        if is_radio && checked {
            self.toggle_radio(node_id);
            self.after_control_change(node_id);
        } else if current != checked {
            self.snapshot_node_and(node_id, ElementState::CHECKED, |node| {
                if let Some(element) = node.element_data_mut() {
                    element.set_checkbox_input_checked(checked);
                }
            });
            self.after_control_change(node_id);
        }
        true
    }

    fn after_control_change(&mut self, node_id: NodeId) {
        self.nodes[node_id].mark_ancestors_dirty();
        self.refresh_radio_group_for_node(node_id);
        self.invalidate_paint_epochs_for_node(node_id);
        self.shell_provider.request_redraw();
    }

    pub fn reset_form(&mut self, form_id: NodeId) {
        for control_id in self.form_controls(form_id) {
            self.reset_control(control_id);
        }
    }

    fn reset_control(&mut self, node_id: NodeId) {
        let Some(element) = self.get_node(node_id).and_then(|node| node.element_data()) else {
            return;
        };
        let default_checked = element.has_attr(local_name!("checked"));
        let default_value = element
            .attr(local_name!("value"))
            .unwrap_or_default()
            .to_string();
        let is_range = element.is_range_input();
        let tag = element.name.local.clone();
        match tag {
            local_name!("select") => self.reset_select_to_defaults(node_id),
            local_name!("textarea") => {
                let text = self.nodes[node_id].text_content();
                self.set_text_control_value(node_id, &text);
            }
            local_name!("input") if is_range => {
                self.set_range_input_text(node_id, &default_value);
            }
            local_name!("input") => {
                if !self.set_input_checkedness(node_id, default_checked) {
                    self.set_text_control_value(node_id, &default_value);
                }
            }
            _ => {}
        }
    }

    fn reset_select_to_defaults(&mut self, select_id: NodeId) {
        let options = self.select_options(select_id);
        let multiple = self.nodes[select_id]
            .attr(local_name!("multiple"))
            .is_some();
        let mut picked = false;
        for &option in &options {
            let selected =
                self.nodes[option].attr(local_name!("selected")).is_some() && (multiple || !picked);
            picked |= selected;
            self.set_option_selected(option, selected);
        }
        if !picked && !multiple && !self.select_is_list(select_id) {
            let first = options
                .into_iter()
                .find(|&option| !self.option_is_disabled(option));
            if let Some(option) = first {
                self.set_option_selected(option, true);
            }
        }
    }
}
