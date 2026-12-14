use super::{BaseDocument, NodeId, SpecialElementData};
use crate::events::{dispatch_input_and_change, focus_node};
use keyboard_types::{Key, Modifiers, NamedKey};
use markup5ever::{QualName, local_name, ns};
use pageframe_traits::events::{DomEvent, PageframeKeyEvent};

impl BaseDocument {
    pub(crate) fn date_attribute_changed(
        &mut self,
        id: NodeId,
        name: &markup5ever::LocalName,
        value: Option<&str>,
    ) {
        if matches!(
            *name,
            local_name!("readonly")
                | local_name!("type")
                | local_name!("step")
                | local_name!("value")
        ) && (value.is_some() || self.nodes[id].attr(name.clone()).is_some())
            && let Some(element) = self.nodes[id].element_data_mut()
            && let SpecialElementData::DateField(field) = &mut element.special_data
            && (*name != local_name!("value")
                || value.is_none_or(|next| field.edit.value() != next))
        {
            field.edit.close();
            self.set_picker_open(id, false);
        }
    }
    fn sync_date_picker(&mut self, id: NodeId) {
        let open=self.nodes[id].element_data().is_some_and(|element|{
            matches!(&element.special_data,SpecialElementData::DateField(field) if field.edit.picker.is_some())
        });
        self.set_picker_open(id, open);
    }
    fn date_changed(
        &mut self,
        id: NodeId,
        old: &str,
        next: String,
        dispatch: &mut dyn FnMut(DomEvent),
    ) {
        self.sync_date_picker(id);
        let changed = old != next;
        if changed {
            let name = QualName::new(None, ns!(), local_name!("value"));
            self.mutate().set_attribute(id, name, &next);
        }
        super::prepare(self, id);
        self.invalidate_paint_epochs_for_node(id);
        self.shell_provider.request_redraw();
        if changed {
            dispatch_input_and_change(id, next, dispatch);
        }
    }
    pub(crate) fn date_click(
        &mut self,
        id: NodeId,
        pos_x: f32,
        pos_y: f32,
        dispatch: &mut dyn FnMut(DomEvent),
    ) {
        let Some(choice) = self
            .date_popup_layout()
            .and_then(|popup| popup.hit(pos_x, pos_y))
        else {
            return;
        };
        let Some(el) = self.nodes[id].element_data_mut() else {
            return;
        };
        let SpecialElementData::DateField(field) = &mut el.special_data else {
            return;
        };
        let before = field.edit.value();
        field.edit.choose(choice);
        let next = field.edit.value();
        self.bump_global_paint_epoch();
        self.date_changed(id, &before, next, dispatch);
    }
    pub(crate) fn date_pointer(
        &mut self,
        id: NodeId,
        pos_x: f32,
        pos_y: f32,
        dispatch: &mut dyn FnMut(DomEvent),
    ) -> bool {
        let node = &self.nodes[id];
        let Some(element) = node.element_data() else {
            return false;
        };
        if !matches!(element.special_data, SpecialElementData::DateField(_))
            || element.is_disabled()
        {
            return false;
        }
        let layout = node.final_layout();
        let origin = node.absolute_position(0., 0.);
        let offset = pos_x - origin.x - layout.border.left - layout.padding.left;
        let width = layout.content_box_width();
        let choice = self
            .date_popup_layout()
            .and_then(|popup| popup.hit(pos_x, pos_y));
        let Some(el) = self.nodes[id].element_data_mut() else {
            return false;
        };
        let SpecialElementData::DateField(field) = &mut el.special_data else {
            return false;
        };
        if choice.is_some() {
            return true;
        }
        if field.indicator.visible && offset >= width - field.indicator_width() {
            field.edit.toggle_picker();
            self.bump_global_paint_epoch();
        } else {
            let index = field
                .segments
                .iter()
                .position(|span| offset <= span.end)
                .unwrap_or_else(|| field.edit.last());
            field.edit.select(index);
            if field.edit.picker.take().is_some() {
                self.bump_global_paint_epoch();
            }
        }
        self.sync_date_picker(id);
        focus_node(self, id, dispatch);
        self.clear_text_selection();
        self.invalidate_paint_epochs_for_node(id);
        self.shell_provider.request_redraw();
        true
    }
    pub(crate) fn date_edge(&mut self, id: NodeId, back: bool) {
        if let Some(el) = self.nodes[id].element_data_mut()
            && let SpecialElementData::DateField(field) = &mut el.special_data
        {
            let edge = if back { field.edit.last() } else { 0 };
            field.edit.select(edge);
        }
    }
    pub(crate) fn date_key(
        &mut self,
        id: NodeId,
        event: &PageframeKeyEvent,
        dispatch: &mut dyn FnMut(DomEvent),
    ) -> bool {
        if self.focus_node_id != Some(id)
            || event
                .modifiers
                .intersects(Modifiers::CONTROL | Modifiers::META)
        {
            return false;
        }
        let Some(el) = self.nodes.get(id).and_then(crate::Node::element_data) else {
            return false;
        };
        if !matches!(el.special_data, SpecialElementData::DateField(_))
            || el.is_disabled()
            || el.has_attr(local_name!("readonly"))
            || self.is_inert(id)
        {
            return false;
        }
        let Some(el) = self.nodes[id].element_data_mut() else {
            return false;
        };
        let SpecialElementData::DateField(field) = &mut el.special_data else {
            return false;
        };
        let alt = event.modifiers.contains(Modifiers::ALT);
        let close = field.edit.picker.is_some()
            && matches!(
                event.key,
                Key::Named(NamedKey::Escape | NamedKey::Enter | NamedKey::Tab)
            );
        let toggle = event.key == Key::Named(NamedKey::F4)
            || alt && event.key == Key::Named(NamedKey::ArrowDown)
            || matches!(&event.key,Key::Character(text) if text==" ");
        if toggle || close {
            field.edit.toggle_picker();
            self.sync_date_picker(id);
            self.bump_global_paint_epoch();
            self.shell_provider.request_redraw();
            return event.key != Key::Named(NamedKey::Tab);
        }
        let old = field.edit.value();
        if alt
            || !field
                .edit
                .key(&event.key, event.modifiers.contains(Modifiers::SHIFT))
        {
            return false;
        }
        let next = field.edit.value();
        if field.edit.picker.is_some() {
            field.edit.picker = None;
            field.edit.toggle_picker();
            self.bump_global_paint_epoch();
        }
        self.date_changed(id, &old, next, dispatch);
        true
    }
}
