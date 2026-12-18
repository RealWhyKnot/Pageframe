use markup5ever::LocalName;
#[cfg(feature = "devtools")]
use pageframe_traits::devtools::{
    AttributeChanged, CharacterDataChanged, MutationRecord, NodeInserted, NodeRemoved,
};
use pageframe_traits::node_id::NodeId;
use std::borrow::Cow;
use std::collections::HashSet;
use std::mem;
use std::ops::{Deref, DerefMut, Range};
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use crate::form_validation::RadioGroupKey;
use crate::layout::damage::ALL_DAMAGE;
use crate::net::{ImageHandler, ResourceHandler, StylesheetHandler};
use crate::node::{CanvasData, NodeFlags, SpecialElementData, is_inline_handler_attr};
use crate::stylo_device::DeviceChanges;
use crate::url::DocumentUrl;
use crate::util::ImageType;
use crate::{
    Attribute, BaseDocument, Document, ElementData, InlineStyle, Node, NodeData, QualName,
    local_name, qual_name,
};
use pageframe_traits::shell::Viewport;
use selectors::matching::ElementSelectorFlags;
use style::Atom;
use style::invalidation::element::relative_selector::DomMutationOperation;
use style::invalidation::element::restyle_hints::RestyleHint;
use style::properties::PropertyDeclarationBlock;
use style::servo_arc::Arc as ServoArc;
use style::shared_lock::SharedRwLock;
use style::stylesheets::OriginSet;
use style_dom::ElementState;
use thin_vec::ThinVec;

macro_rules! tag_and_attr {
    ($tag:tt, $attr:tt) => {
        (&local_name!($tag), &local_name!($attr))
    };
}

/// Buffer a mutation record for the document's devtools provider (if any).
/// The record is only built if there is a provider.
macro_rules! devtools {
    ($mutr:expr, $record:expr) => {
        #[cfg(feature = "devtools")]
        if $mutr.doc.devtools_provider.is_some() {
            $mutr.devtools_records.push($record);
        }
    };
}

#[derive(Debug, Clone)]
pub enum AppendTextErr {
    /// The node is not a text node
    NotTextNode,
}

/// Operations that happen almost immediately, but are deferred within a
/// function for borrow-checker reasons.
enum SpecialOp {
    LoadImage(NodeId),
    LoadIframe(NodeId),
    LoadStylesheet(NodeId),
    UnloadStylesheet(NodeId),
    LoadCustomPaintSource(NodeId),
    ProcessButtonInput(NodeId),
    UnloadSubDocument(NodeId),
    #[cfg(feature = "custom-widget")]
    UnloadCustomWidget(NodeId),
}

#[derive(Clone, Copy)]
enum BulkParseState {
    Off,
    Active { dirty: bool },
}

#[derive(Default)]
struct DeferredRefresh(u8);

impl DeferredRefresh {
    const SELECTS: u8 = 1 << 0;
    const URL_TARGET: u8 = 1 << 1;

    fn mark_selects(&mut self) {
        self.0 |= Self::SELECTS;
    }

    fn mark_url_target(&mut self) {
        self.0 |= Self::URL_TARGET;
    }

    fn take_selects(&mut self) -> bool {
        let hit = self.0 & Self::SELECTS != 0;
        self.0 &= !Self::SELECTS;
        hit
    }

    fn take_url_target(&mut self) -> bool {
        let hit = self.0 & Self::URL_TARGET != 0;
        self.0 &= !Self::URL_TARGET;
        hit
    }
}

pub struct DocumentMutator<'doc> {
    /// Document is public as an escape hatch, but users of this API should ideally avoid using it
    /// and prefer exposing additional functionality in `DocumentMutator`.
    pub doc: &'doc mut BaseDocument,

    eager_op_queue: Vec<SpecialOp>,

    // Tracked nodes for deferred processing when mutations have completed
    title_node: Option<NodeId>,
    style_nodes: HashSet<NodeId>,
    form_nodes: HashSet<NodeId>,
    form_state_nodes: HashSet<NodeId>,
    picked_options: Vec<NodeId>,
    disabled_roots: Vec<NodeId>,
    radio_groups: HashSet<RadioGroupKey>,
    radio_nodes: HashSet<NodeId>,
    changed_options: Vec<NodeId>,
    changed_selects: HashSet<NodeId>,
    deferred_refresh: DeferredRefresh,

    /// Whether an element/attribute that affect animation status has been seen
    recompute_is_animating: bool,

    /// Whether any mutation that affects rendered output has been performed
    mutations_occurred: bool,

    bulk_parse: BulkParseState,

    /// The (latest) node which has been mounted in and had autofocus=true, if any
    #[cfg(feature = "autofocus")]
    node_to_autofocus: Option<NodeId>,

    /// Mutations to report to the document's devtools provider on flush
    #[cfg(feature = "devtools")]
    devtools_records: Vec<MutationRecord>,
}

impl Drop for DocumentMutator<'_> {
    fn drop(&mut self) {
        self.flush(); // Defined at bottom of file
        if self.mutations_occurred {
            self.doc.shell_provider.request_redraw();
        }
    }
}

pub(crate) enum AttrSource {
    Reparse,
    Parsed(PropertyDeclarationBlock),
    Updated,
    Classes(ThinVec<Atom>),
}

fn apply_style_source(
    element: &mut ElementData,
    source: AttrSource,
    guard: &SharedRwLock,
    url: &DocumentUrl,
) {
    match source {
        AttrSource::Parsed(block) => {
            element.style_attribute = Some(ServoArc::new(guard.wrap(block)));
        }
        AttrSource::Reparse => element.flush_style_attribute(guard, &url.url_extra_data()),
        AttrSource::Updated | AttrSource::Classes(_) => {}
    }
}

fn is_named_anchor(node: &Node) -> bool {
    node.data.is_element_with_tag_name(&local_name!("a"))
        && node.attr(local_name!("name")).is_some()
}

fn attribute_change_status(element: &ElementData, name: &QualName, value: &str) -> (bool, bool) {
    let unchanged = element
        .attrs
        .iter()
        .find(|attr| attr.name == *name)
        .is_some_and(|attr| attr.value == value);
    let state_changed = unchanged
        && ((name.local == local_name!("value")
            && element
                .text_input_data()
                .is_some_and(|input_data| input_data.value() != value))
            || (element.name.local == local_name!("input")
                && name.local == local_name!("checked")
                && value
                    .parse::<bool>()
                    .ok()
                    .zip(element.checkbox_input_checked())
                    .is_some_and(|(next, cur)| next != cur)));
    (unchanged, !unchanged || state_changed)
}

fn flush_changed_element_attribute(
    element: &mut ElementData,
    attr: &LocalName,
    value: &str,
    classes: Option<ThinVec<Atom>>,
) {
    if *attr == local_name!("tabindex")
        || *attr == local_name!("href")
        || *attr == local_name!("disabled")
    {
        element.flush_is_focussable();
    }
    if *attr == local_name!("href") {
        element.flush_link_state();
    }
    if *attr == local_name!("open") {
        element.flush_open_state();
    }
    if *attr == local_name!("id") {
        element.id = Some(Atom::from(value));
    }
    if *attr == local_name!("class") {
        element.classes = classes.unwrap_or_else(|| crate::node::parse_classes(value));
    }
}

impl DocumentMutator<'_> {
    pub fn new(doc: &mut BaseDocument) -> DocumentMutator<'_> {
        DocumentMutator {
            doc,
            eager_op_queue: Vec::new(),
            title_node: None,
            style_nodes: HashSet::new(),
            form_nodes: HashSet::new(),
            form_state_nodes: HashSet::new(),
            picked_options: Vec::new(),
            disabled_roots: Vec::new(),
            radio_groups: HashSet::new(),
            radio_nodes: HashSet::new(),
            changed_options: Vec::new(),
            changed_selects: HashSet::new(),
            deferred_refresh: DeferredRefresh::default(),
            recompute_is_animating: false,
            mutations_occurred: false,
            bulk_parse: BulkParseState::Off,
            #[cfg(feature = "autofocus")]
            node_to_autofocus: None,
            #[cfg(feature = "devtools")]
            devtools_records: Vec::new(),
        }
    }

    pub fn set_bulk_parse(&mut self, enabled: bool) {
        match (self.bulk_parse, enabled) {
            (BulkParseState::Off, true) => {
                self.bulk_parse = BulkParseState::Active { dirty: false };
            }
            (BulkParseState::Active { dirty }, false) => {
                self.bulk_parse = BulkParseState::Off;
                if dirty {
                    self.finalize_bulk_parse();
                }
            }
            _ => {}
        }
    }

    #[inline]
    fn is_bulk_parse(&self) -> bool {
        matches!(self.bulk_parse, BulkParseState::Active { .. })
    }

    #[inline]
    fn mark_bulk_parse_dirty(&mut self) {
        if let BulkParseState::Active { dirty } = &mut self.bulk_parse {
            *dirty = true;
        }
    }

    fn finalize_bulk_parse(&mut self) {
        let doc_node_id = self.doc.root_node_id;
        self.doc.nodes[doc_node_id].set_dirty_descendants();
        self.doc.nodes[doc_node_id].insert_damage(ALL_DAMAGE);
        if let Some(root_el_id) = self.doc.try_root_element().map(|node| node.id) {
            self.doc.nodes[root_el_id].set_dirty_descendants();
            self.doc.nodes[root_el_id].insert_damage(ALL_DAMAGE);
        }
        self.doc.generated_content_dirty = true;
        self.doc.resolve_dirty = true;
    }

    // Query methods

    #[must_use]
    pub fn node_has_parent(&self, node_id: NodeId) -> bool {
        self.doc.nodes[node_id].parent.is_some()
    }

    #[must_use]
    pub fn previous_sibling_id(&self, node_id: NodeId) -> Option<NodeId> {
        self.doc.nodes[node_id].backward(1).map(|node| node.id)
    }

    #[must_use]
    pub fn next_sibling_id(&self, node_id: NodeId) -> Option<NodeId> {
        self.doc.nodes[node_id].forward(1).map(|node| node.id)
    }

    #[must_use]
    pub fn parent_id(&self, node_id: NodeId) -> Option<NodeId> {
        self.doc.nodes[node_id].parent
    }

    #[must_use]
    pub fn last_child_id(&self, node_id: NodeId) -> Option<NodeId> {
        self.doc.nodes[node_id].children.last().copied()
    }

    #[must_use]
    pub fn child_ids(&self, node_id: NodeId) -> ThinVec<NodeId> {
        self.doc.nodes[node_id].children.clone()
    }

    #[must_use]
    pub fn element_name(&self, node_id: NodeId) -> Option<&QualName> {
        self.doc.nodes[node_id].element_data().map(|el| &el.name)
    }

    #[must_use]
    pub fn node_at_path(&self, start_node_id: NodeId, path: &[u8]) -> NodeId {
        let mut current = &self.doc.nodes[start_node_id];
        for &index in path {
            let new_id = current.children[usize::from(index)];
            current = &self.doc.nodes[new_id];
        }
        current.id
    }

    // Node creation methods

    pub fn create_comment_node(&mut self, contents: &str) -> NodeId {
        self.doc.create_node(NodeData::Comment {
            contents: contents.to_string(),
        })
    }

    pub fn create_text_node(&mut self, text: &str) -> NodeId {
        self.doc.create_text_node(text)
    }

    pub fn create_element(&mut self, name: QualName, attrs: Vec<Attribute>) -> NodeId {
        let mut data = ElementData::new(name, attrs);
        data.flush_style_attribute(self.doc.guard(), &self.doc.url.url_extra_data());

        let id = self.doc.create_node(NodeData::Element(Box::new(data)));
        let node = self
            .doc
            .get_node_mut(id)
            .expect("newly created node must exist");

        // Initialise style data
        *node.stylo_element_data_mut().ensure_init_mut() = style::data::ElementData {
            damage: ALL_DAMAGE,
            ..Default::default()
        };

        id
    }

    pub fn create_fragment_document(&mut self) -> NodeId {
        self.doc.create_node(NodeData::Document(Box::default()))
    }

    pub fn deep_clone_node(&mut self, node_id: NodeId) -> NodeId {
        self.doc.deep_clone_node(node_id)
    }

    /// Create (or return the existing) "template contents" fragment node for a
    /// `<template>` element. The contents node is detached from the tree (so it
    /// is inert: never styled or rendered) and is exposed to JavaScript as the
    /// template's `content` `DocumentFragment`.
    pub fn template_contents(&mut self, template_id: NodeId) -> NodeId {
        if let Some(contents_id) = self.try_template_contents(template_id) {
            return contents_id;
        }
        let name = QualName::new(
            None,
            markup5ever::ns!(html),
            markup5ever::LocalName::from("#document-fragment"),
        );
        let contents_id = self.create_element(name, Vec::new());
        if let Some(element) = self
            .doc
            .get_node_mut(template_id)
            .and_then(|node| node.element_data_mut())
        {
            element.set_template_contents(Some(contents_id));
        }
        contents_id
    }

    /// The "template contents" fragment node of a `<template>` element (if any)
    #[must_use]
    pub fn try_template_contents(&self, template_id: NodeId) -> Option<NodeId> {
        self.doc
            .get_node(template_id)
            .and_then(|node| node.element_data())
            .and_then(ElementData::template_contents)
    }

    // Node mutation methods

    /// Set the text of a text or comment node
    pub fn set_node_text(&mut self, node_id: NodeId, value: &str) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        let bulk = self.is_bulk_parse();
        let node = &mut self.doc.nodes[node_id];

        let text = match node.data {
            NodeData::Text(ref mut text) => text,
            // Comments are not rendered, so changing one doesn't damage anything
            NodeData::Comment { ref mut contents } => {
                if *contents != value {
                    *contents = value.to_string();
                    if node_is_in_document {
                        devtools!(
                            self,
                            MutationRecord::CharacterDataChanged(CharacterDataChanged { node_id })
                        );
                    }
                }
                return;
            }
            // TODO: otherwise this is basically element.textContent which is a bit different - need to parse as html
            _ => return,
        };

        let changed = text.content != value;
        if changed {
            let emptiness_changed = text.content.is_empty() != value.is_empty();
            self.mutations_occurred |= node_is_in_document;
            text.content.clear();
            text.content.push_str(value);
            let parent_id = node.parent;
            if bulk {
                self.mark_bulk_parse_dirty();
            } else {
                node.insert_damage(ALL_DAMAGE);
                node.mark_ancestors_dirty();
                if let Some(parent_id) = parent_id {
                    self.doc.insert_child_list_damage(parent_id);
                }
            }
            if node_is_in_document {
                devtools!(
                    self,
                    MutationRecord::CharacterDataChanged(CharacterDataChanged { node_id })
                );
            }

            self.maybe_record_node(parent_id);
            self.invalidate_inline_svg(parent_id);
            if node_is_in_document && !self.is_bulk_parse() {
                self.restyle_auto_direction_ancestors(parent_id);
                if emptiness_changed {
                    self.restyle_for_emptiness_change(parent_id);
                }
            }
        }
    }

    pub fn append_text_to_node(
        &mut self,
        node_id: NodeId,
        text: &str,
    ) -> Result<(), AppendTextErr> {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        let bulk = self.is_bulk_parse();
        let node = &mut self.doc.nodes[node_id];
        if !bulk {
            node.insert_damage(ALL_DAMAGE);
            node.mark_ancestors_dirty();
        }
        let parent_id = node.parent;
        match node.text_data_mut() {
            Some(data) => {
                let emptiness_changed = data.content.is_empty() && !text.is_empty();
                data.content += text;
                self.mutations_occurred |= node_is_in_document;
                if node_is_in_document {
                    devtools!(
                        self,
                        MutationRecord::CharacterDataChanged(CharacterDataChanged { node_id })
                    );
                }
                if bulk {
                    self.mark_bulk_parse_dirty();
                } else {
                    if let Some(parent_id) = parent_id {
                        self.doc.insert_child_list_damage(parent_id);
                    }
                    if node_is_in_document {
                        self.restyle_auto_direction_ancestors(parent_id);
                        self.invalidate_inline_svg(parent_id);
                        if emptiness_changed {
                            self.restyle_for_emptiness_change(parent_id);
                        }
                    }
                }
                Ok(())
            }
            None => Err(AppendTextErr::NotTextNode),
        }
    }

    pub fn add_attrs_if_missing(&mut self, node_id: NodeId, attrs: Vec<Attribute>) {
        let bulk = self.is_bulk_parse();
        let node = &mut self.doc.nodes[node_id];
        if !bulk {
            node.insert_damage(ALL_DAMAGE);
        }
        let element_data = node.element_data_mut().expect("Not an element");

        let existing_names = element_data
            .attrs
            .iter()
            .map(|attr| attr.name.clone())
            .collect::<HashSet<_>>();

        for attr in attrs
            .into_iter()
            .filter(|attr| !existing_names.contains(&attr.name))
        {
            self.set_attribute(node_id, attr.name, &attr.value);
        }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "preserving public DocumentMutator::set_attribute signature"
    )]
    pub fn set_attribute(&mut self, node_id: NodeId, name: QualName, value: &str) {
        if is_inline_handler_attr(&name.local) {
            self.doc.nodes[node_id]
                .flags
                .insert(NodeFlags::HAS_INLINE_ON_ATTR);
        }
        self.queue_radio_attr_change(node_id, &name.local);
        let popover = (name.local == local_name!("popover"))
            .then(|| self.doc.popover_mode(node_id))
            .flatten();
        self.write_attribute(node_id, &name, value, AttrSource::Reparse);
        self.queue_derived_state(node_id, &name.local);
        if popover.is_some() && self.doc.popover_mode(node_id) != popover {
            self.doc.hide_popover(node_id, crate::FocusReturn::Stay);
        }
    }

    fn queue_radio_attr_change(&mut self, node_id: NodeId, attr: &LocalName) {
        if *attr == local_name!("id")
            && self
                .doc
                .get_node(node_id)
                .is_some_and(|node| node.data.is_element_with_tag_name(&local_name!("form")))
        {
            let root = self.doc.tree_root(node_id);
            self.doc
                .collect_radio_group_keys(root, &mut self.radio_groups);
            self.doc.collect_radio_inputs(root, &mut self.radio_nodes);
            return;
        }
        if !matches!(
            *attr,
            local_name!("name")
                | local_name!("type")
                | local_name!("required")
                | local_name!("disabled")
                | local_name!("checked")
                | local_name!("form")
        ) {
            return;
        }
        if let Some(key) = self.doc.radio_group_key(node_id) {
            self.radio_groups.insert(key);
        }
        self.radio_nodes.insert(node_id);
    }

    fn queue_radio_removal(&mut self, node_id: NodeId) {
        self.doc
            .collect_radio_group_keys(node_id, &mut self.radio_groups);
    }

    fn refresh_radio_groups(&mut self) {
        let mut keys = mem::take(&mut self.radio_groups);
        for node_id in mem::take(&mut self.radio_nodes) {
            keys.extend(self.doc.radio_group_key(node_id));
        }
        if !keys.is_empty() {
            self.doc.refresh_radio_groups(&keys);
        }
    }

    fn queue_derived_state(&mut self, node_id: NodeId, attr: &LocalName) {
        if matches!(*attr, local_name!("id") | local_name!("name")) {
            self.deferred_refresh.mark_url_target();
        }
        if matches!(
            *attr,
            local_name!("type")
                | local_name!("value")
                | local_name!("placeholder")
                | local_name!("required")
                | local_name!("readonly")
                | local_name!("contenteditable")
                | local_name!("form")
                | local_name!("checked")
                | local_name!("multiple")
                | local_name!("size")
                | local_name!("min")
                | local_name!("max")
                | local_name!("step")
                | local_name!("minlength")
                | local_name!("maxlength")
        ) {
            self.form_state_nodes.insert(node_id);
        }
    }

    pub fn set_inline_style(&mut self, node_id: NodeId, style: InlineStyle) {
        let (block, css) = style.into_parts();
        let name = QualName::new(None, markup5ever::ns!(), local_name!("style"));
        self.write_attribute(node_id, &name, &css, AttrSource::Parsed(block));
    }

    pub(crate) fn write_attribute(
        &mut self,
        node_id: NodeId,
        name: &QualName,
        value: &str,
        source: AttrSource,
    ) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        let Some(element) = self.doc.nodes[node_id].element_data() else {
            return;
        };
        let (unchanged, needs_restyle) = attribute_change_status(element, name, value);
        let bulk = self.is_bulk_parse();

        if node_is_in_document && needs_restyle {
            self.restyle_for_written_attribute(node_id, &name.local, value, unchanged);
        }

        if !unchanged
            && name.local == local_name!("id")
            && node_is_in_document
            && let Some(old_id) = self.doc.nodes[node_id]
                .element_data()
                .map(|element| element.id.clone())
        {
            if let Some(old_id) = old_id {
                self.doc.remove_from_id_map(&old_id, node_id);
            }
            self.doc.add_to_id_map(value, node_id);
        }

        if !unchanged {
            self.doc
                .date_attribute_changed(node_id, &name.local, Some(value));
        }
        let node = &mut self.doc.nodes[node_id];
        let NodeData::Element(ref mut element) = node.data else {
            return;
        };

        self.mutations_occurred |= node_is_in_document && needs_restyle;
        if !unchanged {
            #[cfg(feature = "custom-widget")]
            if let SpecialElementData::CustomWidget(widget_data) = &mut element.special_data {
                let old_value = element.attrs.get(name).as_ref().map(|attr| &*attr.value);
                widget_data
                    .widget
                    .attribute_changed(&name.local, old_value, Some(value));
            }
            element.attrs.set(name.clone(), value);
        }
        if node_is_in_document {
            devtools!(
                self,
                MutationRecord::AttributeChanged(AttributeChanged {
                    node_id,
                    name: pageframe_traits::SmolStr::new(&*name.local),
                })
            );
        }

        let attr = &name.local;
        let (style_source, classes) = match source {
            AttrSource::Classes(classes) => (AttrSource::Updated, Some(classes)),
            other => (other, None),
        };
        if !unchanged {
            flush_changed_element_attribute(element, attr, value, classes);
        }

        if *attr == local_name!("value") {
            let is_form_control = element.text_input_data().is_some()
                || matches!(
                    element.name.local,
                    local_name!("input") | local_name!("progress") | local_name!("meter")
                );
            if let Some(input_data) = element.text_input_data_mut() {
                input_data.set_text(
                    &mut self
                        .doc
                        .font_ctx
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner),
                    &mut self.doc.layout_ctx,
                    value,
                );
            }
            if is_form_control && node_is_in_document {
                self.doc.invalidate_paint_epochs_for_node(node_id);
            }
            return;
        }
        if *attr == local_name!("style") {
            if !unchanged {
                apply_style_source(element, style_source, &self.doc.guard, &self.doc.url);
                if !bulk {
                    node.set_restyle_hint(RestyleHint::RESTYLE_STYLE_ATTRIBUTE);
                }
            }
            return;
        }
        if *attr == local_name!("disabled") && element.can_be_disabled() {
            if !unchanged {
                self.disabled_roots.push(node_id);
            }
            return;
        }

        self.apply_set_attribute_side_effects(node_id, attr, value, unchanged);
    }

    fn restyle_for_written_attribute(
        &mut self,
        node_id: NodeId,
        attr: &LocalName,
        value: &str,
        unchanged: bool,
    ) {
        if self.is_bulk_parse() {
            self.mark_bulk_parse_dirty();
        } else {
            let attr_ident = style::values::GenericAtomIdent::cast(attr);
            let selector_dependent = *attr != local_name!("style")
                || self.doc.stylist.iter_origins().any(|(data, _)| {
                    data.might_have_attribute_dependency(attr_ident)
                        || data.might_have_nth_of_attribute_dependency(attr_ident)
                });
            if selector_dependent {
                self.doc.snapshot_node(node_id, attr);
            }
            self.restyle_for_attribute_change(node_id, attr);
            if selector_dependent && !unchanged {
                self.doc
                    .restyle_siblings_for_nth_of_attr(node_id, attr, Some(value));
            }
        }
        if !unchanged
            && matches!(
                *attr,
                local_name!("start") | local_name!("reversed") | local_name!("lang")
            )
        {
            self.doc.generated_content_dirty = true;
        }
    }

    fn apply_set_attribute_side_effects(
        &mut self,
        node_id: NodeId,
        attr: &LocalName,
        value: &str,
        unchanged: bool,
    ) {
        let node = &mut self.doc.nodes[node_id];
        let NodeData::Element(ref mut element) = node.data else {
            return;
        };
        let tag = &element.name.local;

        // If node is not in the document, then don't apply any special behaviours
        // and simply set the attribute value
        if !node.flags.is_in_document() {
            // Except checkedness, which is read back from the checkbox state once it exists
            if (tag, attr) == tag_and_attr!("input", "checked")
                && element.checkbox_input_checked().is_some()
            {
                set_input_checked_state(element, value);
            } else if (tag, attr) == tag_and_attr!("img", "src") {
                self.load_image(node_id);
            }
            return;
        }

        // Custom widgets replace the element's built-in tag-specific behaviour
        #[cfg(feature = "custom-widget")]
        if element.custom_widget_data().is_some() {
            return;
        }

        if (tag, attr) == tag_and_attr!("input", "checked") {
            if !unchanged || element.checkbox_input_checked().is_some() {
                set_input_checked_state(element, value);
                self.doc.invalidate_paint_epochs_for_node(node_id);
            }
        } else if !unchanged
            && matches!(
                *tag,
                local_name!("input") | local_name!("progress") | local_name!("meter")
            )
            && matches!(
                *attr,
                local_name!("min")
                    | local_name!("max")
                    | local_name!("low")
                    | local_name!("high")
                    | local_name!("optimum")
            )
        {
            self.doc.invalidate_paint_epochs_for_node(node_id);
        } else if (tag, attr) == tag_and_attr!("option", "selected") {
            self.picked_options.push(node_id);
        } else if (tag, attr) == tag_and_attr!("select", "multiple")
            || (tag, attr) == tag_and_attr!("select", "size")
            || (tag, attr) == tag_and_attr!("option", "disabled")
        {
            if !unchanged {
                self.deferred_refresh.mark_selects();
            }
        } else if (tag, attr) == tag_and_attr!("img", "src")
            || (tag, attr) == tag_and_attr!("video", "poster")
        {
            self.mutations_occurred = true;
            self.load_image(node_id);
        } else if (tag, attr) == tag_and_attr!("img", "alt") {
            if !unchanged {
                node.clear_layout_cache();
                node.insert_damage(ALL_DAMAGE);
            }
        } else if (tag, attr) == tag_and_attr!("canvas", "src") {
            self.mutations_occurred = true;
            self.load_custom_paint_src(node_id);
        } else if (tag, attr) == tag_and_attr!("link", "href")
            || (tag, attr) == tag_and_attr!("link", "rel")
        {
            self.load_linked_stylesheet(node_id);
        } else if (tag, attr) == tag_and_attr!("iframe", "src")
            || (tag, attr) == tag_and_attr!("iframe", "srcdoc")
        {
            self.load_iframe(node_id);
        }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "preserving public DocumentMutator::clear_attribute signature"
    )]
    pub fn clear_attribute(&mut self, node_id: NodeId, name: QualName) {
        self.queue_radio_attr_change(node_id, &name.local);
        self.queue_derived_state(node_id, &name.local);
        self.doc.date_attribute_changed(node_id, &name.local, None);
        self.doc.top_layer_attribute_removed(node_id, &name.local);
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        if node_is_in_document {
            if self.is_bulk_parse() {
                self.mark_bulk_parse_dirty();
            } else {
                self.doc.snapshot_node(node_id, &name.local);
                self.restyle_for_attribute_change(node_id, &name.local);
                self.doc
                    .restyle_siblings_for_nth_of_attr(node_id, &name.local, None);
            }
            if matches!(
                name.local,
                local_name!("start") | local_name!("reversed") | local_name!("lang")
            ) {
                self.doc.generated_content_dirty = true;
            }
        }

        if name.local == local_name!("id")
            && node_is_in_document
            && let Some(old_id) = self.doc.nodes[node_id]
                .element_data()
                .and_then(|element| element.id.clone())
        {
            self.doc.remove_from_id_map(&old_id, node_id);
        }

        let node = &mut self.doc.nodes[node_id];
        let Some(element) = node.element_data_mut() else {
            return;
        };

        let removed_attr = element.attrs.remove(&name);
        if removed_attr.is_none() {
            return;
        }
        self.mutations_occurred |= node_is_in_document;
        if node_is_in_document {
            devtools!(
                self,
                MutationRecord::AttributeChanged(AttributeChanged {
                    node_id,
                    name: pageframe_traits::SmolStr::new(&*name.local),
                })
            );
        }

        // If element is a CustomWidget, then call attribute_changed on it
        #[cfg(feature = "custom-widget")]
        if let SpecialElementData::CustomWidget(widget_data) = &mut element.special_data {
            let old_value = removed_attr.as_ref().map(|attr| &*attr.value);
            widget_data
                .widget
                .attribute_changed(&name.local, old_value, None);
        }

        let attr = &name.local;
        if *attr == local_name!("id") {
            element.id = None;
        }
        if *attr == local_name!("class") {
            element.classes.clear();
        }
        if *attr == local_name!("tabindex")
            || *attr == local_name!("href")
            || *attr == local_name!("disabled")
        {
            element.flush_is_focussable();
        }
        if *attr == local_name!("href") {
            element.flush_link_state();
        }
        if *attr == local_name!("open") {
            element.flush_open_state();
        }
        let is_form_value = *attr == local_name!("value")
            && (element.text_input_data().is_some()
                || matches!(
                    element.name.local,
                    local_name!("input") | local_name!("progress") | local_name!("meter")
                ));
        if *attr == local_name!("value")
            && let Some(input_data) = element.text_input_data_mut()
        {
            input_data.set_text(
                &mut self
                    .doc
                    .font_ctx
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
                &mut self.doc.layout_ctx,
                "",
            );
        }
        if is_form_value && node_is_in_document {
            self.doc.invalidate_paint_epochs_for_node(node_id);
        }

        self.apply_clear_attribute_side_effects(node_id, attr, node_is_in_document);
    }

    fn apply_clear_attribute_side_effects(
        &mut self,
        node_id: NodeId,
        attr: &LocalName,
        node_is_in_document: bool,
    ) {
        let bulk = self.is_bulk_parse();
        let node = &mut self.doc.nodes[node_id];
        let Some(element) = node.element_data_mut() else {
            return;
        };
        let tag = &element.name.local;

        if *attr == local_name!("disabled") && element.can_be_disabled() {
            self.disabled_roots.push(node_id);
            return;
        }

        if *attr == local_name!("style") {
            element.flush_style_attribute(&self.doc.guard, &self.doc.url.url_extra_data());
            if !bulk {
                node.set_restyle_hint(RestyleHint::RESTYLE_STYLE_ATTRIBUTE);
            }
        } else if (tag, attr) == tag_and_attr!("input", "checked") {
            element.set_checkbox_input_checked(false);
            if node_is_in_document {
                self.doc.invalidate_paint_epochs_for_node(node_id);
            }
        } else if node_is_in_document
            && matches!(
                *tag,
                local_name!("input") | local_name!("progress") | local_name!("meter")
            )
            && matches!(
                *attr,
                local_name!("min")
                    | local_name!("max")
                    | local_name!("low")
                    | local_name!("high")
                    | local_name!("optimum")
            )
        {
            self.doc.invalidate_paint_epochs_for_node(node_id);
        } else if (tag, attr) == tag_and_attr!("select", "multiple")
            || (tag, attr) == tag_and_attr!("select", "size")
            || (tag, attr) == tag_and_attr!("option", "disabled")
        {
            self.deferred_refresh.mark_selects();
        } else if (tag, attr) == tag_and_attr!("img", "src")
            || (tag, attr) == tag_and_attr!("video", "poster")
        {
            self.load_image(node_id);
        } else if (tag, attr) == tag_and_attr!("img", "alt") {
            node.clear_layout_cache();
            node.insert_damage(ALL_DAMAGE);
        } else if (tag, attr) == tag_and_attr!("canvas", "src") {
            if matches!(element.special_data, SpecialElementData::Canvas(_)) {
                element.special_data = SpecialElementData::None;
            }
            self.recompute_is_animating = true;
        } else if (tag, attr) == tag_and_attr!("link", "href") {
            self.unload_stylesheet(node_id);
        } else if (tag, attr) == tag_and_attr!("iframe", "srcdoc") && node_is_in_document {
            // Fall back to loading from the `src` attribute (if any)
            self.load_iframe(node_id);
        }
    }

    pub fn set_style_property(&mut self, node_id: NodeId, name: &str, value: &str) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        self.doc.set_style_property(node_id, name, value);
        self.mutations_occurred |= node_is_in_document;
    }

    pub fn remove_style_property(&mut self, node_id: NodeId, name: &str) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        self.doc.remove_style_property(node_id, name);
        self.mutations_occurred |= node_is_in_document;
    }

    pub fn set_sub_document(&mut self, node_id: NodeId, sub_document: Box<dyn Document>) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        self.doc.set_sub_document(node_id, sub_document);
        self.mutations_occurred |= node_is_in_document;
    }

    pub fn remove_sub_document(&mut self, node_id: NodeId) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        self.doc.remove_sub_document(node_id);
        self.mutations_occurred |= node_is_in_document;
    }

    #[cfg(feature = "custom-widget")]
    pub fn set_custom_widget(&mut self, node_id: NodeId, widget: Box<dyn crate::Widget>) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        self.doc.set_custom_widget(node_id, widget);
        self.mutations_occurred |= node_is_in_document;
    }

    #[cfg(feature = "custom-widget")]
    pub fn remove_custom_widget(&mut self, node_id: NodeId) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        self.doc.remove_custom_widget(node_id);
        self.mutations_occurred |= node_is_in_document;
    }

    /// Remove the node from it's parent but don't drop it
    pub fn remove_node(&mut self, node_id: NodeId) {
        let bulk = self.is_bulk_parse();
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        if !bulk {
            self.doc
                .invalidate_relative_selectors_for_mutation(node_id, DomMutationOperation::Remove);
        }
        // Process the subtree *before* severing the parent link so that
        // interaction state referencing removed nodes can retarget to the
        // nearest surviving ancestor.
        self.queue_radio_removal(node_id);
        self.process_removed_subtree(node_id);

        let parent_id = self.doc.nodes[node_id].parent;

        // Update child_idx values
        if let Some(parent_id) = parent_id {
            let index = self.doc.nodes[parent_id].index_of_child(node_id);
            let node = &mut self.doc.nodes[node_id];
            node.parent = None;
            node.sibling_index.store(u32::MAX, Ordering::Relaxed);
            self.queue_disabled_refresh(node_id, parent_id);
            self.mutations_occurred |= node_is_in_document;
            if node_is_in_document && self.doc.nodes[node_id].is_element() {
                self.doc.generated_content_dirty = true;
            }
            if !bulk {
                self.doc.insert_child_list_damage(parent_id);
            }
            let parent = &mut self.doc.nodes[parent_id];
            let index = index.unwrap_or(0);
            if parent.children.get(index) == Some(&node_id) {
                parent.children.remove(index);
            } else {
                parent.children.retain(|id| *id != node_id);
            }
            self.doc.nodes.sync_sibling_indices(parent_id, index);
            if bulk {
                self.mark_bulk_parse_dirty();
            } else if node_is_in_document {
                self.restyle_for_child_list_change(parent_id, index..index);
            }
            if node_is_in_document {
                devtools!(
                    self,
                    MutationRecord::NodeRemoved(NodeRemoved { parent_id, node_id })
                );
            }
            self.maybe_record_node(parent_id);
            self.invalidate_inline_svg(Some(parent_id));
        } else {
            self.doc.nodes[node_id]
                .sibling_index
                .store(u32::MAX, Ordering::Relaxed);
        }
    }

    pub fn remove_and_drop_node(&mut self, node_id: NodeId) -> Option<Node> {
        self.remove_and_drop_node_with(node_id, &mut |_| {})
    }

    /// Like [`Self::remove_and_drop_node`], but calls `on_drop` with the id of
    /// every dropped node (the node itself and all of its descendants).
    pub fn remove_and_drop_node_with(
        &mut self,
        node_id: NodeId,
        on_drop: &mut dyn FnMut(NodeId),
    ) -> Option<Node> {
        let bulk = self.is_bulk_parse();
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        if !bulk {
            self.doc
                .invalidate_relative_selectors_for_mutation(node_id, DomMutationOperation::Remove);
        }
        self.queue_radio_removal(node_id);
        self.process_removed_subtree(node_id);

        let node = self.doc.drop_node_ignoring_parent_with(node_id, on_drop);
        self.mutations_occurred |= node_is_in_document;

        // Update child_idx values
        if let Some(parent_id) = node.as_ref().and_then(|node| node.parent) {
            let was_legend = node
                .as_ref()
                .is_some_and(|node| node.data.is_element_with_tag_name(&local_name!("legend")));
            let parent = &mut self.doc.nodes[parent_id];
            if was_legend
                && parent
                    .data
                    .is_element_with_tag_name(&local_name!("fieldset"))
            {
                self.disabled_roots.push(parent_id);
            }
            if !bulk {
                self.doc.insert_child_list_damage(parent_id);
            }
            let parent = &mut self.doc.nodes[parent_id];
            let parent_is_in_doc = parent.flags.is_in_document();
            let cached_index = node
                .as_ref()
                .map(|dropped| dropped.sibling_index.load(Ordering::Relaxed))
                .filter(|&idx| idx != u32::MAX)
                .and_then(|idx| usize::try_from(idx).ok())
                .filter(|&idx| parent.children.get(idx) == Some(&node_id));
            let index = cached_index
                .or_else(|| parent.index_of_child(node_id))
                .unwrap_or(0);
            if parent.children.get(index) == Some(&node_id) {
                parent.children.remove(index);
            } else {
                parent.children.retain(|id| *id != node_id);
            }
            self.doc.nodes.sync_sibling_indices(parent_id, index);

            if bulk {
                self.mark_bulk_parse_dirty();
            } else if parent_is_in_doc {
                self.restyle_for_child_list_change(parent_id, index..index);
            }
            if parent_is_in_doc {
                self.doc.generated_content_dirty |= node.as_ref().is_some_and(Node::is_element);
                devtools!(
                    self,
                    MutationRecord::NodeRemoved(NodeRemoved { parent_id, node_id })
                );
            }

            self.maybe_record_node(parent_id);
            self.invalidate_inline_svg(Some(parent_id));
        }

        node
    }

    pub fn remove_and_drop_all_children(&mut self, node_id: NodeId) {
        let bulk = self.is_bulk_parse();
        if !bulk {
            for child_id in self.doc.nodes[node_id].children.clone() {
                self.doc.invalidate_relative_selectors_for_mutation(
                    child_id,
                    DomMutationOperation::Remove,
                );
            }
        }
        let parent = &mut self.doc.nodes[node_id];
        let parent_is_in_doc = parent.flags.is_in_document();
        let children = mem::take(&mut parent.children);
        if !bulk && !children.is_empty() {
            self.doc.insert_child_list_damage(node_id);
        }
        self.mutations_occurred |= parent_is_in_doc && !children.is_empty();

        if bulk {
            self.mark_bulk_parse_dirty();
        } else if parent_is_in_doc {
            self.restyle_for_child_list_change(node_id, 0..0);
        }
        if parent_is_in_doc && children.iter().any(|id| self.doc.nodes[*id].is_element()) {
            self.doc.generated_content_dirty = true;
        }

        for child_id in children {
            self.queue_radio_removal(child_id);
            self.process_removed_subtree(child_id);
            let _ = self.doc.drop_node_ignoring_parent(child_id);
            if parent_is_in_doc {
                devtools!(
                    self,
                    MutationRecord::NodeRemoved(NodeRemoved {
                        parent_id: node_id,
                        node_id: child_id,
                    })
                );
            }
        }
        self.maybe_record_node(node_id);
        self.invalidate_inline_svg(Some(node_id));
    }

    /// Restyle an in-document element whose attribute is about to change. Only the element
    /// is hinted: its snapshot lets Stylo's invalidator find the siblings and descendants
    /// whose selectors depend on the attribute. `style`, `class` and `id` reach layout only
    /// through the computed style (whose diff yields the damage); other attributes may not.
    fn restyle_for_attribute_change(&mut self, node_id: NodeId, attr: &LocalName) {
        if *attr == local_name!("dir") {
            self.restyle_auto_direction_ancestors(self.doc.nodes[node_id].parent);
        }
        let node = &mut self.doc.nodes[node_id];
        let is_style = *attr == local_name!("style");
        // Attributes that box construction or layout read directly. Any other attribute only
        // reaches layout through the cascade, so its damage comes from the computed-style diff.
        // Inline SVG is rendered from its serialized source, so every SVG attribute counts.
        let is_svg = node
            .element_data()
            .is_some_and(|element| element.name.ns == markup5ever::ns!(svg));
        let read_by_layout = is_svg
            || matches!(
                *attr,
                local_name!("type")
                    | local_name!("value")
                    | local_name!("checked")
                    | local_name!("width")
                    | local_name!("height")
                    | local_name!("colspan")
                    | local_name!("rowspan")
                    | local_name!("rows")
                    | local_name!("cols")
                    | local_name!("start")
                    | local_name!("reversed")
                    | local_name!("src")
                    | local_name!("srcdoc")
                    | local_name!("span")
                    | local_name!("open")
                    | local_name!("placeholder")
            )
            || (matches!(
                *attr,
                local_name!("disabled") | local_name!("readonly") | local_name!("step")
            ) && node.element_data().is_some_and(|element| {
                matches!(element.special_data, SpecialElementData::DateField(_))
            }));
        // A table's `cellpadding` is a presentational hint on its cells, not on the table.
        let restyles_descendants = matches!(*attr, local_name!("dir") | local_name!("lang"))
            || (*attr == local_name!("cellpadding")
                && node.data.is_element_with_tag_name(&local_name!("table")));
        if let Some(mut data) = node
            .try_stylo_element_data_mut()
            .and_then(crate::node::StyloData::get_mut)
        {
            data.hint |= if is_style {
                RestyleHint::RESTYLE_STYLE_ATTRIBUTE
            } else {
                RestyleHint::RESTYLE_SELF
            };
            if restyles_descendants {
                data.hint |= RestyleHint::RESTYLE_DESCENDANTS;
            }
            if read_by_layout {
                data.damage.insert(ALL_DAMAGE);
            }
        }
        if read_by_layout {
            node.mark_damaged();
        }
        // Mark ancestors dirty so the style traversal visits this subtree.
        node.mark_ancestors_dirty();
        if is_svg {
            self.doc.invalidate_inline_svg_root(node_id);
        }
    }

    fn invalidate_inline_svg(&mut self, node_id: Option<NodeId>) {
        if let Some(node_id) = node_id
            && !self.is_bulk_parse()
            && self.doc.nodes[node_id].flags.is_in_document()
        {
            self.doc.invalidate_inline_svg_root(node_id);
        }
    }

    /// Restyle an in-document element whose child list changed, `changed` being the position
    /// of the inserted children (empty, at the former position of a removed child). New
    /// children are styled by the traversal regardless; the element and its other children
    /// only need restyling where its selector flags record a selector that depends on them.
    fn restyle_for_child_list_change(&mut self, parent_id: NodeId, changed: Range<usize>) {
        let parent = &self.doc.nodes[parent_id];
        let flags = parent.selector_flags().get();
        let mut hint = RestyleHint::empty();
        if flags.intersects(
            ElementSelectorFlags::HAS_EMPTY_SELECTOR
                | ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR
                | ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT,
        ) {
            hint |= RestyleHint::RESTYLE_SELF;
        }
        // A change with no earlier element sibling restyles all children with one hint rather
        // than hinting each later sibling, so inserting or removing at the front stays linear.
        let front_change = flags.contains(ElementSelectorFlags::HAS_SLOW_SELECTOR_LATER_SIBLINGS)
            && !parent.children[..changed.start]
                .iter()
                .any(|id| self.doc.nodes[*id].is_element());
        if front_change
            || flags.intersects(
                ElementSelectorFlags::HAS_SLOW_SELECTOR
                    | ElementSelectorFlags::HAS_SLOW_SELECTOR_NTH_OF
                    | ElementSelectorFlags::MAY_HAVE_TREE_COUNTING_FUNCTION,
            )
        {
            hint |= RestyleHint::RESTYLE_DESCENDANTS;
        } else {
            let children = mem::take(&mut self.doc.nodes[parent_id].children);
            let later = if flags.contains(ElementSelectorFlags::HAS_SLOW_SELECTOR_LATER_SIBLINGS) {
                changed.end..children.len()
            } else {
                0..0
            };
            // The element children that were first/last before an insertion, or are after a
            // removal; text nodes don't count for `:first-child`/`:last-child`.
            let mut edge = [None, None];
            if flags.contains(ElementSelectorFlags::HAS_EDGE_CHILD_SELECTOR) {
                let is_element = |id: &NodeId| self.doc.nodes[*id].is_element();
                if !children[..changed.start].iter().any(is_element) {
                    edge[0] = children[changed.end..].iter().copied().find(is_element);
                }
                if !children[changed.end..].iter().any(is_element) {
                    edge[1] = children[..changed.start]
                        .iter()
                        .rev()
                        .copied()
                        .find(is_element);
                }
            }
            for id in children[later].iter().chain(edge.iter().flatten()) {
                self.doc.nodes[*id].set_restyle_hint(RestyleHint::restyle_subtree());
            }
            self.doc.nodes[parent_id].children = children;
        }

        let parent = &mut self.doc.nodes[parent_id];
        if !hint.is_empty()
            && let Some(mut data) = parent
                .try_stylo_element_data_mut()
                .and_then(crate::node::StyloData::get_mut)
        {
            data.hint |= hint;
        }
        // The traversal only descends into an element flagged as having dirty descendants.
        parent.set_dirty_descendants();
        parent.mark_ancestors_dirty();
        self.restyle_auto_direction_ancestors(Some(parent_id));
    }

    fn restyle_for_emptiness_change(&mut self, parent_id: Option<NodeId>) {
        let Some(parent_id) = parent_id else {
            return;
        };
        self.doc
            .invalidate_relative_selectors_for_emptiness(parent_id);
        let parent = &mut self.doc.nodes[parent_id];
        if parent
            .selector_flags()
            .get()
            .contains(ElementSelectorFlags::HAS_EMPTY_SELECTOR)
        {
            parent.set_restyle_hint(RestyleHint::RESTYLE_SELF);
        }
    }

    fn restyle_auto_direction_ancestors(&mut self, start_id: Option<NodeId>) {
        let mut current = start_id;
        while let Some(id) = current {
            let node = &mut self.doc.nodes[id];
            let Some(element) = node.element_data() else {
                break;
            };
            let is_auto = crate::dir_auto::has_auto_direction(element);
            let blocks = crate::dir_auto::blocks_auto_direction(element);
            if is_auto {
                node.set_restyle_hint(RestyleHint::RESTYLE_SELF);
            }
            if blocks {
                break;
            }
            current = node.parent;
        }
    }

    // Tree mutation methods
    pub fn remove_node_if_unparented(&mut self, node_id: NodeId) {
        self.remove_node_if_unparented_with(node_id, &mut |_| {});
    }

    /// Like [`Self::remove_node_if_unparented`], but calls `on_drop` with the id of
    /// every dropped node (the node itself and all of its descendants).
    pub fn remove_node_if_unparented_with(
        &mut self,
        node_id: NodeId,
        on_drop: &mut dyn FnMut(NodeId),
    ) {
        if let Some(node) = self.doc.get_node(node_id)
            && node.parent.is_none()
        {
            self.remove_and_drop_node_with(node_id, on_drop);
        }
    }

    /// Remove all of the children from `old_parent_id` and append them to `new_parent_id`
    pub fn append_children(&mut self, parent_id: NodeId, child_ids: &[NodeId]) {
        self.add_children_to_parent(parent_id, child_ids, &|parent, child_ids| {
            let index = parent.children.len();
            parent.children.extend_from_slice(child_ids);
            index
        });
    }

    pub fn insert_nodes_before(&mut self, anchor_node_id: NodeId, new_node_ids: &[NodeId]) {
        let parent_id = self.doc.nodes[anchor_node_id]
            .parent
            .expect("anchor node must have a parent");
        self.add_children_to_parent(parent_id, new_node_ids, &|parent, child_ids| {
            let node_child_idx = parent
                .index_of_child(anchor_node_id)
                .expect("anchor node must be in parent's children");
            parent
                .children
                .splice(node_child_idx..node_child_idx, child_ids.iter().copied());
            node_child_idx
        });
    }

    fn detach_children_before_insert(
        &mut self,
        child_ids: &[NodeId],
        bulk: bool,
    ) -> Option<Vec<NodeId>> {
        let mut focus_within_old_chain: Option<Vec<NodeId>> = None;
        for child_id in child_ids.iter().copied() {
            let child = &self.doc.nodes[child_id];
            if child.contains_focus() {
                focus_within_old_chain = Some(self.doc.maybe_node_element_ancestors(child.parent));
            }
            let child_was_in_doc = child.flags.is_in_document();
            if !bulk && child_was_in_doc {
                self.doc.invalidate_relative_selectors_for_mutation(
                    child_id,
                    DomMutationOperation::Remove,
                );
            }
            let child = &self.doc.nodes[child_id];
            let old_parent_id = child.parent;
            self.mutations_occurred |= child_was_in_doc;
            let Some(old_parent_id) = old_parent_id else {
                self.doc.nodes[child_id]
                    .sibling_index
                    .store(u32::MAX, Ordering::Relaxed);
                continue;
            };
            self.queue_radio_removal(child_id);
            let index = self.doc.nodes[old_parent_id].index_of_child(child_id);
            let child = &mut self.doc.nodes[child_id];
            child.parent = None;
            child.sibling_index.store(u32::MAX, Ordering::Relaxed);
            self.queue_disabled_refresh(child_id, old_parent_id);

            if !bulk {
                self.doc.insert_child_list_damage(old_parent_id);
            }
            let old_parent = &mut self.doc.nodes[old_parent_id];
            let index = index.unwrap_or(0);
            if old_parent.children.get(index) == Some(&child_id) {
                old_parent.children.remove(index);
            } else {
                old_parent.children.retain(|id| *id != child_id);
            }
            self.doc.nodes.sync_sibling_indices(old_parent_id, index);

            if child_was_in_doc {
                if !bulk {
                    self.restyle_for_child_list_change(old_parent_id, index..index);
                }
                devtools!(
                    self,
                    MutationRecord::NodeRemoved(NodeRemoved {
                        parent_id: old_parent_id,
                        node_id: child_id,
                    })
                );
            }

            self.maybe_record_node(old_parent_id);
            self.invalidate_inline_svg(Some(old_parent_id));
        }
        focus_within_old_chain
    }

    fn add_children_to_parent(
        &mut self,
        parent_id: NodeId,
        child_ids: &[NodeId],
        insert_children_fn: &dyn Fn(&mut Node, &[NodeId]) -> usize,
    ) {
        let bulk = self.is_bulk_parse();
        let new_parent_is_in_document = self.doc.nodes[parent_id].flags.is_in_document();
        self.mutations_occurred |= new_parent_is_in_document && !child_ids.is_empty();
        if new_parent_is_in_document && child_ids.iter().any(|id| self.doc.nodes[*id].is_element())
        {
            self.doc.generated_content_dirty = true;
        }

        let focus_within_old_chain = self.detach_children_before_insert(child_ids, bulk);

        if !bulk {
            self.doc.insert_child_list_damage(parent_id);
        }
        let new_parent = &mut self.doc.nodes[parent_id];
        let index = insert_children_fn(new_parent, child_ids);
        self.doc.nodes.sync_sibling_indices(parent_id, index);

        if bulk {
            self.mark_bulk_parse_dirty();
        } else if new_parent_is_in_document {
            self.restyle_for_child_list_change(parent_id, index..index + child_ids.len());
        }

        for child_id in child_ids.iter().copied() {
            let child = &mut self.doc.nodes[child_id];
            let child_was_in_doc = child.flags.is_in_document();
            child.parent = Some(parent_id);
            // A moved or re-attached subtree keeps its styles, but everything above it changed.
            if !bulk && new_parent_is_in_document && child.primary_styles().is_some() {
                child.set_restyle_hint(RestyleHint::restyle_subtree());
            }
            self.queue_disabled_refresh(child_id, parent_id);
            self.doc
                .collect_radio_inputs(child_id, &mut self.radio_nodes);

            if new_parent_is_in_document {
                devtools!(
                    self,
                    MutationRecord::NodeInserted(NodeInserted {
                        parent_id,
                        node_id: child_id,
                        previous_sibling_id: self.devtools_previous_sibling(parent_id, child_id),
                    })
                );
            }

            if new_parent_is_in_document && !child_was_in_doc {
                self.process_added_subtree(child_id);
            } else if !new_parent_is_in_document && child_was_in_doc {
                self.process_removed_subtree(child_id);
            }
            if !bulk && new_parent_is_in_document {
                self.doc.inserted_subtrees.push(child_id);
            }
        }

        // Transfer :focus-within from the old ancestor chain to the new one (the
        // shared prefix stays). If the subtree left the document, the focus was
        // cleared with it and only the old chain needs the state removed.
        if let Some(old_chain) = focus_within_old_chain {
            let new_chain = match self.doc.focus_node_id {
                Some(_) => self.doc.node_element_ancestors(parent_id),
                None => Vec::new(),
            };
            let same_count = old_chain
                .iter()
                .zip(&new_chain)
                .take_while(|(old, new)| old == new)
                .count();
            for &id in old_chain.iter().skip(same_count) {
                self.doc
                    .snapshot_node_and(id, ElementState::FOCUS_WITHIN, |node| {
                        node.remove_focus_within();
                    });
            }
            for &id in new_chain.iter().skip(same_count) {
                self.doc
                    .snapshot_node_and(id, ElementState::FOCUS_WITHIN, |node| {
                        node.add_focus_within();
                    });
            }
        }

        self.maybe_record_node(parent_id);
        self.invalidate_inline_svg(Some(parent_id));
    }

    /// The nearest preceding sibling of `node_id` in `parent_id`'s children
    /// that devtools show (not a whitespace-only text node or anonymous block)
    #[cfg(feature = "devtools")]
    fn devtools_previous_sibling(&self, parent_id: NodeId, node_id: NodeId) -> Option<NodeId> {
        let parent = &self.doc.nodes[parent_id];
        let index = parent.index_of_child(node_id)?;
        parent.children[..index].iter().rev().copied().find(|id| {
            let node = &self.doc.nodes[*id];
            !node.is_whitespace_node() && !node.is_anonymous()
        })
    }

    // Tree mutation methods (that defer to other methods)
    pub fn insert_nodes_after(&mut self, anchor_node_id: NodeId, new_node_ids: &[NodeId]) {
        if let Some(id) = self.next_sibling_id(anchor_node_id) {
            self.insert_nodes_before(id, new_node_ids);
        } else {
            let parent_id = self
                .parent_id(anchor_node_id)
                .expect("anchor node must have a parent");
            self.append_children(parent_id, new_node_ids);
        }
    }

    pub fn reparent_children(&mut self, old_parent_id: NodeId, new_parent_id: NodeId) {
        let old_in_doc = self.doc.nodes[old_parent_id].flags.is_in_document();
        let child_ids = std::mem::take(&mut self.doc.nodes[old_parent_id].children);
        if !old_in_doc {
            for child_id in child_ids.iter().copied() {
                let child = &mut self.doc.nodes[child_id];
                child.parent = None;
                child.sibling_index.store(u32::MAX, Ordering::Relaxed);
            }
            self.invalidate_inline_svg(Some(old_parent_id));
        }
        self.maybe_record_node(old_parent_id);
        self.append_children(new_parent_id, &child_ids);
    }

    pub fn replace_node_with(&mut self, anchor_node_id: NodeId, new_node_ids: &[NodeId]) {
        self.insert_nodes_before(anchor_node_id, new_node_ids);
        self.remove_node(anchor_node_id);
    }

    // === ParentNode / ChildNode mixin mutation methods ===
    //
    // These implement the DOM spec's mutation semantics for the ParentNode and
    // ChildNode mixins (`append`/`prepend`/`replaceChildren` and
    // `before`/`after`/`replaceWith`). Callers pass lists of node ids with
    // string arguments already converted to (detached) text nodes and
    // DocumentFragment arguments already expanded into their children (per the
    // DOM spec's "insert a node" steps).

    /// Detach (rather than drop) any already-parented nodes, so that references
    /// to them (and their descendants) remain valid
    fn detach_all(&mut self, node_ids: &[NodeId]) {
        for node_id in node_ids {
            if self.node_has_parent(*node_id) {
                self.remove_node(*node_id);
            }
        }
    }

    /// The nearest sibling of `anchor_id` (in the direction given by `offset`:
    /// +1 = following, -1 = preceding) which is not in `excluded` — the spec's
    /// "viable next/previous sibling" for `ChildNode` mutation methods
    fn viable_sibling(
        &self,
        anchor_id: NodeId,
        offset: isize,
        excluded: &[NodeId],
    ) -> Option<NodeId> {
        let node = self.doc.get_node(anchor_id)?;
        let parent = self.doc.get_node(node.parent?)?;
        let mut index = parent.index_of_child(anchor_id)?;
        loop {
            index = index.checked_add_signed(offset)?;
            let sibling_id = *parent.children.get(index)?;
            if !excluded.contains(&sibling_id) {
                return Some(sibling_id);
            }
        }
    }

    /// `ParentNode`'s `prepend()`: insert the nodes at the start of `parent_id`'s
    /// children (`ParentNode`'s `append()` is [`append_children`](Self::append_children))
    pub fn prepend_nodes(&mut self, parent_id: NodeId, node_ids: &[NodeId]) {
        self.detach_all(node_ids);
        match self.child_ids(parent_id).first().copied() {
            Some(first_child_id) => self.insert_nodes_before(first_child_id, node_ids),
            None => self.append_children(parent_id, node_ids),
        }
    }

    /// `ParentNode`'s `replaceChildren()`: replace all of `parent_id`'s children
    /// with the given nodes. The existing children are detached rather than
    /// dropped, so that references to them remain valid.
    pub fn replace_children(&mut self, parent_id: NodeId, node_ids: &[NodeId]) {
        self.detach_all(node_ids);
        for child_id in self.child_ids(parent_id) {
            self.remove_node(child_id);
        }
        self.append_children(parent_id, node_ids);
    }

    /// `ChildNode`'s `before()`: insert the nodes before `anchor_id`. The
    /// insertion point is after the nearest preceding sibling which isn't
    /// itself being inserted (or at the start of the parent if there is none).
    /// Does nothing if the anchor has no parent.
    pub fn before_node(&mut self, anchor_id: NodeId, node_ids: &[NodeId]) {
        let Some(parent_id) = self.parent_id(anchor_id) else {
            return;
        };
        let viable_prev = self.viable_sibling(anchor_id, -1, node_ids);
        self.detach_all(node_ids);
        match viable_prev {
            Some(prev_id) => self.insert_nodes_after(prev_id, node_ids),
            None => match self.child_ids(parent_id).first().copied() {
                Some(first_child_id) => self.insert_nodes_before(first_child_id, node_ids),
                None => self.append_children(parent_id, node_ids),
            },
        }
    }

    /// `ChildNode`'s `after()`: insert the nodes after `anchor_id`. The insertion
    /// point is before the nearest following sibling which isn't itself being
    /// inserted (or at the end of the parent if there is none). Does nothing if
    /// the anchor has no parent.
    pub fn after_node(&mut self, anchor_id: NodeId, node_ids: &[NodeId]) {
        let Some(parent_id) = self.parent_id(anchor_id) else {
            return;
        };
        let viable_next = self.viable_sibling(anchor_id, 1, node_ids);
        self.detach_all(node_ids);
        match viable_next {
            Some(next_id) => self.insert_nodes_before(next_id, node_ids),
            None => self.append_children(parent_id, node_ids),
        }
    }

    /// `ChildNode`'s `replaceWith()`: replace `anchor_id` with the nodes in its
    /// parent's child list. If the anchor is itself one of the inserted nodes,
    /// they are inserted at its old position (the spec's "viable next sibling"
    /// handling). The anchor is detached rather than dropped, so references to
    /// it remain valid. Does nothing if the anchor has no parent.
    pub fn replace_with_nodes(&mut self, anchor_id: NodeId, node_ids: &[NodeId]) {
        let Some(parent_id) = self.parent_id(anchor_id) else {
            return;
        };
        let viable_next = self.viable_sibling(anchor_id, 1, node_ids);
        self.detach_all(node_ids);
        if self.node_has_parent(anchor_id) {
            self.replace_node_with(anchor_id, node_ids);
        } else {
            match viable_next {
                Some(next_id) => self.insert_nodes_before(next_id, node_ids),
                None => self.append_children(parent_id, node_ids),
            }
        }
    }
}

impl DocumentMutator<'_> {
    pub fn flush(&mut self) {
        if let BulkParseState::Active { dirty } = &mut self.bulk_parse
            && *dirty
        {
            *dirty = false;
            self.finalize_bulk_parse();
        }
        if self.mutations_occurred {
            self.doc.mark_accessibility_dirty();
            self.doc.resolve_dirty = true;
        }
        for root in mem::take(&mut self.disabled_roots) {
            if self.doc.get_node(root).is_some() {
                self.doc.refresh_disabled(root);
            }
        }

        if self.recompute_is_animating {
            self.doc.has_canvas = self.doc.compute_has_canvas();
        }

        if let Some(id) = self.title_node {
            let title = self.doc.nodes[id].text_content();
            self.doc.shell_provider.set_window_title(title);
        }

        // Add/Update inline stylesheets (<style> elements)
        for id in self.style_nodes.drain() {
            self.doc.process_style_element(id);
        }

        for id in self.form_nodes.drain() {
            self.doc.reset_form_owner(id);
        }

        for option in self.picked_options.drain(..) {
            let picked = self.doc.get_node(option).is_some_and(|node| {
                node.flags.is_in_document() && node.attr(local_name!("selected")).is_some()
            });
            if let Some(select) = self.doc.option_select(option).filter(|_| picked) {
                self.doc.set_selected_option(select, option);
            }
        }
        for node in self.changed_options.drain(..) {
            let parent = self.doc.get_node(node).and_then(|node| node.parent);
            let owner = self.doc.option_select(node).or(parent);
            match owner.filter(|&owner| self.doc.is_select(owner)) {
                Some(select) => {
                    self.changed_selects.insert(select);
                }
                None => self.deferred_refresh.mark_selects(),
            }
        }
        if self.deferred_refresh.take_selects() {
            self.changed_selects.clear();
            self.doc.reset_selects();
        }
        for select in self.changed_selects.drain() {
            if self.doc.is_select(select) {
                self.doc.reset_select(select);
            }
        }
        for node_id in mem::take(&mut self.form_state_nodes) {
            self.doc.flush_form_state(node_id);
        }
        self.refresh_radio_groups();
        if self.deferred_refresh.take_url_target() && self.doc.url_target.is_active() {
            self.doc.refresh_url_target();
        }

        #[cfg(feature = "autofocus")]
        if let Some(node_id) = self.node_to_autofocus.take()
            && self.doc.get_node(node_id).is_some()
        {
            self.doc.set_focus_to(node_id);
        }

        #[cfg(feature = "devtools")]
        if !self.devtools_records.is_empty() {
            if let Some(provider) = &self.doc.devtools_provider {
                provider.mutations(&self.devtools_records);
            }
            self.devtools_records.clear();
        }
    }

    pub fn set_inner_html(&mut self, node_id: NodeId, html: &str) {
        self.remove_and_drop_all_children(node_id);
        Arc::clone(&self.doc.html_parser_provider).parse_inner_html(self, node_id, html);
    }

    fn flush_eager_ops(&mut self) {
        let mut ops = mem::take(&mut self.eager_op_queue);
        for op in ops.drain(0..) {
            match op {
                SpecialOp::LoadImage(node_id) => self.load_image(node_id),
                SpecialOp::LoadIframe(node_id) => self.load_iframe(node_id),
                SpecialOp::LoadStylesheet(node_id) => self.load_linked_stylesheet(node_id),
                SpecialOp::UnloadStylesheet(node_id) => self.unload_stylesheet(node_id),
                SpecialOp::LoadCustomPaintSource(node_id) => self.load_custom_paint_src(node_id),
                SpecialOp::ProcessButtonInput(node_id) => self.process_button_input(node_id),
                SpecialOp::UnloadSubDocument(node_id) => self.remove_sub_document(node_id),
                #[cfg(feature = "custom-widget")]
                SpecialOp::UnloadCustomWidget(node_id) => self.remove_custom_widget(node_id),
            }
        }

        // Queue is empty, but put Vec back anyway so allocation can be reused.
        self.eager_op_queue = ops;
    }

    fn process_added_subtree(&mut self, node_id: NodeId) {
        let bulk = self.is_bulk_parse();
        self.doc.iter_subtree_mut(node_id, |node_id, doc| {
            let node = &mut doc.nodes[node_id];
            node.flags.set(NodeFlags::IS_IN_DOCUMENT, true);
            if !bulk {
                node.insert_damage(ALL_DAMAGE);
            }

            // If the node has an "id" attribute, store it in the ID map.
            if let Some(id_attr) = node.attr(local_name!("id")).map(ToString::to_string) {
                doc.add_to_id_map(&id_attr, node_id);
                self.deferred_refresh.mark_url_target();
            } else if is_named_anchor(node) {
                self.deferred_refresh.mark_url_target();
            }

            let node = &mut doc.nodes[node_id];
            let NodeData::Element(ref mut element) = node.data else {
                if let Some(parent) = node.parent
                    && doc.nodes[parent]
                        .data
                        .is_element_with_tag_name(&local_name!("textarea"))
                {
                    self.form_state_nodes.insert(parent);
                }
                return;
            };

            // Custom widgets replace the element's built-in tag-specific behaviour
            #[cfg(feature = "custom-widget")]
            let has_custom_widget = element.custom_widget_data().is_some();
            #[cfg(not(feature = "custom-widget"))]
            let has_custom_widget = false;

            // Custom post-processing by element tag name
            let tag = element.name.local.as_ref();
            match tag {
                "title" => self.title_node = Some(node_id),
                "style" => {
                    self.style_nodes.insert(node_id);
                }
                _ if has_custom_widget => {}
                "link" => self.eager_op_queue.push(SpecialOp::LoadStylesheet(node_id)),
                "img" | "video" => self.eager_op_queue.push(SpecialOp::LoadImage(node_id)),
                "iframe" => self.eager_op_queue.push(SpecialOp::LoadIframe(node_id)),
                "canvas" => self
                    .eager_op_queue
                    .push(SpecialOp::LoadCustomPaintSource(node_id)),
                "button" | "fieldset" | "input" | "select" | "textarea" | "object" | "output" => {
                    self.eager_op_queue
                        .push(SpecialOp::ProcessButtonInput(node_id));
                    self.form_nodes.insert(node_id);
                    self.form_state_nodes.insert(node_id);
                    if tag == "select" {
                        self.changed_selects.insert(node_id);
                    }
                }
                "option" | "optgroup" => self.changed_options.push(node_id),
                "progress" => {
                    self.form_state_nodes.insert(node_id);
                }
                _ => {}
            }

            #[cfg(feature = "autofocus")]
            if node.is_focussable()
                && let NodeData::Element(ref element) = node.data
                && element.attr(local_name!("autofocus")).is_some()
            {
                self.node_to_autofocus = Some(node_id);
            }
        });

        self.flush_eager_ops();
    }

    fn queue_disabled_refresh(&mut self, node_id: NodeId, parent_id: NodeId) {
        self.disabled_roots.push(node_id);
        let is_legend = self.doc.nodes[node_id]
            .data
            .is_element_with_tag_name(&local_name!("legend"));
        let in_fieldset = self.doc.nodes[parent_id]
            .data
            .is_element_with_tag_name(&local_name!("fieldset"));
        if is_legend && in_fieldset {
            self.disabled_roots.push(parent_id);
        }
    }

    fn process_removed_subtree(&mut self, node_id: NodeId) {
        let mut openers = Vec::new();
        self.doc.iter_subtree_mut(node_id, |node_id, doc| {
            doc.nodes[node_id]
                .flags
                .set(NodeFlags::IS_IN_DOCUMENT, false);

            // Clear any interaction state that references this node, running
            // the usual teardown steps (unhover/unactive the surviving
            // ancestor chain, IME disable on blur of a focused input).
            doc.clear_interaction_state_for_removed_node(node_id);
            if doc.nodes[node_id].flags.is_in_top_layer()
                && let Some(opener) = doc.remove_detached_modal(node_id)
            {
                openers.push(opener);
            }

            let node = &mut doc.nodes[node_id];

            // Clear the text selection if one of its endpoints references this node.
            // This prevents stale selection endpoint references.
            if doc.text_selection.anchor.node_or_parent == Some(node_id)
                || doc.text_selection.focus.node_or_parent == Some(node_id)
            {
                doc.text_selection.clear();
            }

            // Remove any snapshot for this node to prevent stale snapshot references
            // during style invalidation.
            if node.has_snapshot() {
                let opaque_id = style::dom::TNode::opaque(&&*node);
                doc.snapshots.remove(&opaque_id);
                node.set_has_snapshot(false);
            }

            // If the node has an "id" attribute remove it from the ID map.
            if let Some(id_attr) = node.attr(local_name!("id")).map(ToString::to_string) {
                doc.remove_from_id_map(&id_attr, node_id);
                self.deferred_refresh.mark_url_target();
            } else if is_named_anchor(node) {
                self.deferred_refresh.mark_url_target();
            }

            if let Some(previous_url) = doc.pending_image_urls.remove(&node_id)
                && let Some(waiting) = doc.pending_images.get_mut(&previous_url)
            {
                waiting.retain(|(waiting_id, kind)| {
                    *waiting_id != node_id || !matches!(kind, ImageType::Image)
                });
            }

            let node = &mut doc.nodes[node_id];
            let NodeData::Element(ref mut element) = node.data else {
                return;
            };

            if matches!(element.name.local.as_ref(), "option" | "optgroup") {
                self.deferred_refresh.mark_selects();
            }

            match &element.special_data {
                SpecialElementData::SubDocument(_) => {
                    self.eager_op_queue
                        .push(SpecialOp::UnloadSubDocument(node_id));
                }
                #[cfg(feature = "custom-widget")]
                SpecialElementData::CustomWidget(_) => {
                    self.eager_op_queue
                        .push(SpecialOp::UnloadCustomWidget(node_id));
                }
                SpecialElementData::Stylesheet(_) => self
                    .eager_op_queue
                    .push(SpecialOp::UnloadStylesheet(node_id)),
                SpecialElementData::Image(_) | SpecialElementData::ImageFallback(_) => {}
                SpecialElementData::Canvas(_) => {
                    self.recompute_is_animating = true;
                }
                SpecialElementData::TableRoot(_) => {}
                SpecialElementData::TextInput(_) => {}
                SpecialElementData::CheckboxInput(_)
                | SpecialElementData::RangeInput(_)
                | SpecialElementData::DateField(_) => {}
                #[cfg(feature = "file-input")]
                SpecialElementData::FileInput(_) => {}
                SpecialElementData::None => {}
            }
        });
        for opener in openers.into_iter().rev() {
            self.doc.restore_modal_opener(opener);
        }

        self.flush_eager_ops();
    }

    fn maybe_record_node(&mut self, node_id: impl Into<Option<NodeId>>) {
        let Some(node_id) = node_id.into() else {
            return;
        };

        let Some(tag_name) = self.doc.nodes[node_id]
            .data
            .downcast_element()
            .map(|elem| &elem.name.local)
        else {
            return;
        };

        match tag_name.as_ref() {
            "title" => self.title_node = Some(node_id),
            "style" => {
                self.style_nodes.insert(node_id);
            }
            _ => {}
        }
    }

    fn load_linked_stylesheet(&mut self, target_id: NodeId) {
        let node = &self.doc.nodes[target_id];

        let mut is_in_head = false;
        let mut parent_id = node.parent;
        while let Some(id) = parent_id
            && !is_in_head
        {
            let parent = &self.doc.nodes[id];
            is_in_head |= parent.data.is_element_with_tag_name(&local_name!("head"));
            parent_id = parent.parent;
        }

        let rel_attr = node.attr(local_name!("rel"));
        let href_attr = node.attr(local_name!("href"));

        let (Some(rels), Some(href)) = (rel_attr, href_attr) else {
            return;
        };
        if !rels
            .split_ascii_whitespace()
            .any(|rel| rel.eq_ignore_ascii_case("stylesheet"))
        {
            return;
        }

        let Some(url) = self.doc.url.resolve_relative(href) else {
            return;
        };
        let handler = ResourceHandler::new(
            self.doc.tx.clone(),
            self.doc.id(),
            Some(node.id),
            Arc::clone(&self.doc.shell_provider),
            StylesheetHandler {
                source_url: url.clone(),
                guard: self.doc.guard.clone(),
                net_provider: Arc::clone(&self.doc.net_provider),
                abort_signal: self.doc.abort_signal.clone(),
            },
        );

        if is_in_head && !self.doc.net_provider.is_noop() {
            self.doc
                .pending_critical_resources
                .insert(handler.request_id());
        }

        self.doc.net_provider.fetch(
            self.doc.id(),
            self.doc.build_request(url),
            Box::new(handler),
        );
    }

    fn unload_stylesheet(&mut self, node_id: NodeId) {
        let node = &mut self.doc.nodes[node_id];
        let Some(element) = node.element_data_mut() else {
            unreachable!();
        };
        // An icon link never holds a stylesheet, and a stylesheet link holds none
        // until its fetch has completed.
        let stylesheet = match element.special_data.take() {
            SpecialElementData::Stylesheet(stylesheet) => stylesheet,
            other => {
                element.special_data = other;
                return;
            }
        };

        let guard = self.doc.guard.read();
        self.doc.stylist.remove_stylesheet(stylesheet, &guard);
        self.doc
            .stylist
            .force_stylesheet_origins_dirty(OriginSet::all());

        self.doc.nodes_to_stylesheet.remove(&node_id);
        self.doc.stylesheet_generation += 1;
    }

    fn load_image(&mut self, target_id: NodeId) {
        let node = &self.doc.nodes[target_id];
        let is_video = node
            .element_data()
            .is_some_and(|element| element.name.local == local_name!("video"));
        let source = if is_video {
            local_name!("poster")
        } else {
            local_name!("src")
        };
        let loading = node
            .attr(source.clone())
            .is_some_and(|src| !src.is_empty() && self.doc.resolve_url(src).is_some());
        if let Some(previous_url) = self.doc.pending_image_urls.remove(&target_id)
            && let Some(waiting) = self.doc.pending_images.get_mut(&previous_url)
        {
            waiting.retain(|(node_id, kind)| {
                *node_id != target_id || !matches!(kind, ImageType::Image)
            });
        }
        let node = &mut self.doc.nodes[target_id];
        if let Some(element) = node.element_data_mut() {
            element.special_data = if is_video {
                SpecialElementData::None
            } else {
                SpecialElementData::ImageFallback(Box::new(crate::node::ImageFallback {
                    loading,
                    ..Default::default()
                }))
            };
        }
        node.clear_layout_cache();
        node.insert_damage(ALL_DAMAGE);
        let node = &self.doc.nodes[target_id];
        if let Some(raw_src) = node.attr(source)
            && !raw_src.is_empty()
            && let Some(src) = self.doc.resolve_url(raw_src)
        {
            let src_string = src.as_str();

            // Check cache first
            if let Some(cached_image) = self.doc.image_cache.get(src_string) {
                #[cfg(feature = "tracing")]
                tracing::info!("Loading image {src_string} from cache");
                let node = &mut self.doc.nodes[target_id];
                node.element_data_mut()
                    .expect("image node must be an element")
                    .special_data = SpecialElementData::Image(Box::new(cached_image.clone()));
                node.clear_layout_cache();
                node.insert_damage(ALL_DAMAGE);
                return;
            }

            if let Some(waiting_list) = self.doc.pending_images.get_mut(src_string) {
                #[cfg(feature = "tracing")]
                tracing::info!("Image {src_string} already pending, queueing node {target_id}");
                waiting_list.push((target_id, ImageType::Image));
                self.doc
                    .pending_image_urls
                    .insert(target_id, src_string.to_owned());
                return;
            }

            #[cfg(feature = "tracing")]
            tracing::info!("Fetching image {src_string}");
            self.doc
                .pending_image_urls
                .insert(target_id, src_string.to_owned());
            self.doc
                .pending_images
                .insert(src_string.to_string(), vec![(target_id, ImageType::Image)]);

            self.doc.net_provider.fetch(
                self.doc.id(),
                self.doc.build_request(src),
                ResourceHandler::boxed(
                    self.doc.tx.clone(),
                    self.doc.id(),
                    None, // Don't pass node_id, we'll handle it via pending_images
                    Arc::clone(&self.doc.shell_provider),
                    ImageHandler::new(ImageType::Image),
                ),
            );
        }
    }

    fn load_iframe(&mut self, target_id: NodeId) {
        if self.doc.subdocument_depth >= crate::iframe::MAX_SUBDOCUMENT_DEPTH {
            #[cfg(feature = "tracing")]
            tracing::warn!(
                "Not loading iframe: max sub-document nesting depth ({}) reached",
                crate::iframe::MAX_SUBDOCUMENT_DEPTH
            );
            return;
        }

        let node = &self.doc.nodes[target_id];
        let Some(element) = node.element_data() else {
            return;
        };

        // `srcdoc` takes precedence over `src`
        if let Some(srcdoc) = element.attr(local_name!("srcdoc")) {
            let srcdoc = srcdoc.to_string();
            self.doc.load_iframe_srcdoc(target_id, &srcdoc);
            return;
        }

        let Some(raw_src) = element.attr(local_name!("src")) else {
            return;
        };
        if raw_src.is_empty() {
            return;
        }
        let Some(url) = self.doc.url.resolve_relative(raw_src) else {
            #[cfg(feature = "tracing")]
            tracing::warn!("Not loading iframe: could not resolve url {raw_src}");
            return;
        };
        self.doc.start_iframe_load(target_id, url);
    }

    fn load_custom_paint_src(&mut self, target_id: NodeId) {
        let node = &mut self.doc.nodes[target_id];
        let custom_paint_source_id = node
            .attr(local_name!("src"))
            .and_then(|raw_src| raw_src.parse::<u64>().ok());
        let element = node
            .element_data_mut()
            .expect("canvas node must be an element");
        if let Some(custom_paint_source_id) = custom_paint_source_id {
            self.recompute_is_animating = true;
            element.special_data = SpecialElementData::Canvas(CanvasData {
                custom_paint_source_id,
            });
        } else if matches!(element.special_data, SpecialElementData::Canvas(_)) {
            self.recompute_is_animating = true;
            element.special_data = SpecialElementData::None;
        }
    }

    fn process_button_input(&mut self, target_id: NodeId) {
        let node = &self.doc.nodes[target_id];
        let Some(data) = node.element_data() else {
            return;
        };

        let tagname = data.name.local.as_ref();
        let type_attr = data.input_type().map(Cow::into_owned);
        let type_attr = type_attr.as_deref();
        let value = data.attr(local_name!("value"));

        // Checkbox state must exist even if the input never gets a box (e.g. `display: none`
        // inside a `<label>`), so that it can be toggled and matched by `:checked`.
        if let ("input", Some("checkbox" | "radio")) = (tagname, type_attr) {
            let element = self.doc.nodes[target_id]
                .element_data_mut()
                .expect("input node must be an element");
            if element.checkbox_input_checked().is_none() {
                let checked = element.has_attr(local_name!("checked"));
                element.special_data = SpecialElementData::CheckboxInput(checked);
                element.set_checkbox_input_checked(checked);
            }
            return;
        }

        // Add content of "value" attribute as a text node child if:
        //   - Tag name is
        if let ("input", Some("button" | "submit" | "reset"), Some(value)) =
            (tagname, type_attr, value)
        {
            let value = value.to_string();
            let id = self.create_text_node(&value);
            self.append_children(target_id, &[id]);
            #[cfg(feature = "file-input")]
            return;
        }
        #[cfg(feature = "file-input")]
        if let ("input", Some("file")) = (tagname, type_attr) {
            let button_id = self.create_element(
                qual_name!("button", html),
                vec![
                    Attribute {
                        name: qual_name!("type", html),
                        value: "button".to_string(),
                    },
                    Attribute {
                        name: qual_name!("tabindex", html),
                        value: "-1".to_string(),
                    },
                ],
            );
            let label_id = self.create_element(qual_name!("label", html), vec![]);
            let text_id = self.create_text_node("No File Selected");
            let button_text_id = self.create_text_node("Browse");
            self.append_children(target_id, &[button_id, label_id]);
            self.append_children(label_id, &[text_id]);
            self.append_children(button_id, &[button_text_id]);
        }
    }
}

/// Set 'checked' state on an input based on given attributevalue
fn set_input_checked_state(element: &mut ElementData, value: &str) {
    let checked = !value.eq_ignore_ascii_case("false");
    match element.special_data {
        SpecialElementData::CheckboxInput(_) => element.set_checkbox_input_checked(checked),
        // If we have just constructed the element, set the node attribute,
        // and NodeSpecificData will be created from that later
        // this simulates the checked attribute being set in html,
        // and the element's checked property being set from that
        SpecialElementData::None => element.attrs.push(Attribute {
            name: qual_name!("checked", html),
            value: checked.to_string(),
        }),
        _ => {}
    }
}

/// Type that allows mutable access to the viewport
/// And syncs it back to stylist on drop.
pub struct ViewportMut<'doc> {
    doc: &'doc mut BaseDocument,
    initial_viewport: Viewport,
}
impl ViewportMut<'_> {
    pub fn new(doc: &mut BaseDocument) -> ViewportMut<'_> {
        let initial_viewport = doc.viewport.clone();
        ViewportMut {
            doc,
            initial_viewport,
        }
    }
}
impl Deref for ViewportMut<'_> {
    type Target = Viewport;

    fn deref(&self) -> &Self::Target {
        &self.doc.viewport
    }
}
impl DerefMut for ViewportMut<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.doc.viewport
    }
}
impl Drop for ViewportMut<'_> {
    fn drop(&mut self) {
        if self.doc.viewport == self.initial_viewport {
            return;
        }

        let changes = DeviceChanges::from_viewports(&self.initial_viewport, &self.doc.viewport);
        self.doc.queue_device_changes(changes);
    }
}

#[cfg(test)]
mod test {
    use style::media_queries::MediaType;
    use style::servo_arc::Arc as ServoArc;
    use style_dom::ElementState;

    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use pageframe_traits::shell::{ColorScheme, ShellProvider, Viewport};

    use super::{DocumentMutator, NodeId};
    use crate::{Attribute, BaseDocument, DocumentConfig, ElementData, NodeData, qual_name};

    #[test]
    fn unresolvable_relative_urls_are_skipped() {
        // Without a base url, relative urls cannot be resolved against the default
        // `data:` document url. Loading such resources should be skipped, not panic.
        let mut document = BaseDocument::new(DocumentConfig::default());
        let root_id = document.root_node().id;
        let attr = |name, value: &str| Attribute {
            name,
            value: value.to_string(),
        };

        let mut mutator = document.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let img = mutator.create_element(
            qual_name!("img"),
            vec![attr(qual_name!("src"), "image.png")],
        );
        let link = mutator.create_element(
            qual_name!("link"),
            vec![
                attr(qual_name!("rel"), "stylesheet"),
                attr(qual_name!("href"), "style.css"),
            ],
        );
        mutator.append_children(html, &[img, link]);
        mutator.append_children(root_id, &[html]);
        mutator.set_attribute(img, qual_name!("src"), "other.png");
        drop(mutator);

        document.resolve(0.0);
    }

    #[test]
    fn removing_href_from_a_link_without_a_loaded_stylesheet() {
        // An icon link never holds a stylesheet, and a stylesheet link holds none
        // until its fetch completes (here it never starts, as the url is unresolvable).
        let mut document = BaseDocument::new(DocumentConfig::default());
        let root_id = document.root_node().id;
        let attr = |name, value: &str| Attribute {
            name,
            value: value.to_string(),
        };

        let mut mutator = document.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let icon = mutator.create_element(
            qual_name!("link"),
            vec![
                attr(qual_name!("rel"), "icon"),
                attr(qual_name!("href"), "favicon.png"),
            ],
        );
        let stylesheet = mutator.create_element(
            qual_name!("link"),
            vec![
                attr(qual_name!("rel"), "stylesheet"),
                attr(qual_name!("href"), "style.css"),
            ],
        );
        mutator.append_children(html, &[icon, stylesheet]);
        mutator.append_children(root_id, &[html]);
        mutator.clear_attribute(icon, qual_name!("href"));
        mutator.clear_attribute(stylesheet, qual_name!("href"));
        drop(mutator);

        document.resolve(0.0);
    }

    #[cfg(feature = "custom-widget")]
    #[test]
    fn custom_widget_replays_initial_attributes() {
        use std::sync::Mutex;

        type AttributeChange = (String, Option<String>, Option<String>);
        struct RecordingWidget(Arc<Mutex<Vec<AttributeChange>>>);

        impl crate::Widget for RecordingWidget {
            fn attribute_changed(&mut self, name: &str, old: Option<&str>, new: Option<&str>) {
                self.0.lock().unwrap().push((
                    name.to_owned(),
                    old.map(str::to_owned),
                    new.map(str::to_owned),
                ));
            }
        }

        for via_mutator in [false, true] {
            for initially_empty in [false, true] {
                let mut document = BaseDocument::new(DocumentConfig::default());
                let attrs = if initially_empty {
                    vec![]
                } else {
                    vec![
                        Attribute {
                            name: qual_name!("title"),
                            value: "initial".into(),
                        },
                        Attribute {
                            name: qual_name!("lang"),
                            value: String::new(),
                        },
                    ]
                };
                let id = document.create_node(NodeData::Element(Box::new(ElementData::new(
                    qual_name!("div"),
                    attrs,
                ))));
                let calls = Arc::new(Mutex::new(Vec::new()));
                let widget = Box::new(RecordingWidget(Arc::clone(&calls)));
                if via_mutator {
                    document.mutate().set_custom_widget(id, widget);
                } else {
                    document.set_custom_widget(id, widget);
                }

                let mut expected = if initially_empty {
                    vec![]
                } else {
                    vec![
                        ("title".into(), None, Some("initial".into())),
                        ("lang".into(), None, Some(String::new())),
                    ]
                };
                assert_eq!(*calls.lock().unwrap(), expected);

                let mut mutator = document.mutate();
                mutator.set_attribute(id, qual_name!("title"), "updated");
                mutator.clear_attribute(id, qual_name!("title"));
                expected.extend([
                    (
                        "title".into(),
                        (!initially_empty).then(|| "initial".into()),
                        Some("updated".into()),
                    ),
                    ("title".into(), Some("updated".into()), None),
                ]);
                assert_eq!(*calls.lock().unwrap(), expected);
            }
        }
    }

    #[test]
    fn media_type_defaults_to_screen() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        assert_eq!(*document.media_type(), MediaType::screen());
        assert_eq!(document.stylist_device().media_type(), MediaType::screen());
    }

    #[test]
    fn media_type_honors_config() {
        let mut document = BaseDocument::new(DocumentConfig {
            media_type: Some(MediaType::print()),
            ..Default::default()
        });
        assert_eq!(*document.media_type(), MediaType::print());
        assert_eq!(document.stylist_device().media_type(), MediaType::print());
    }

    #[test]
    fn set_media_type_updates_stylist_device() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        assert_eq!(document.stylist_device().media_type(), MediaType::screen());

        document.set_media_type(MediaType::print());
        assert_eq!(*document.media_type(), MediaType::print());
        assert_eq!(document.stylist_device().media_type(), MediaType::print());
    }

    #[test]
    fn mutator_remove_disabled() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let id = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("button"),
            vec![Attribute {
                name: qual_name!("disabled"),
                value: String::new(),
            }],
        ))));

        let node = document.get_node(id).unwrap();
        assert!(
            node.element_state().contains(ElementState::DISABLED),
            "form node is disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "form node is not enabled yet"
        );

        let mut mutator = document.mutate();
        mutator.clear_attribute(id, qual_name!("disabled"));
        drop(mutator);

        let node = document.get_node(id).unwrap();
        assert!(
            !node.element_state().contains(ElementState::DISABLED),
            "form node is no longer disabled"
        );
        assert!(
            node.element_state().contains(ElementState::ENABLED),
            "form node is enabled"
        );
    }

    #[test]
    fn mutator_set_disabled() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let id = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("button"),
            vec![],
        ))));

        let node = document.get_node(id).unwrap();
        assert!(
            !node.element_state().contains(ElementState::DISABLED),
            "form node is not disabled"
        );
        assert!(
            node.element_state().contains(ElementState::ENABLED),
            "form node is enabled"
        );

        let mut mutator = document.mutate();
        mutator.set_attribute(id, qual_name!("disabled"), "");
        drop(mutator);

        let node = document.get_node(id).unwrap();

        assert!(
            node.element_state().contains(ElementState::DISABLED),
            "form node is disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "form node is no longer enabled enabled"
        );
    }

    #[test]
    fn mutator_set_disabled_invalid_node() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let id = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("a"),
            vec![],
        ))));

        let node = document.get_node(id).unwrap();
        assert!(
            !node.element_state().contains(ElementState::DISABLED),
            "form node is not disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "form node is enabled"
        );

        let mut mutator = document.mutate();
        mutator.set_attribute(id, qual_name!("disabled"), "");
        drop(mutator);

        let node = document.get_node(id).unwrap();
        assert!(
            !node.element_state().contains(ElementState::DISABLED),
            "form node is not disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "form node is enabled"
        );
    }

    #[test]
    fn mutator_id_attribute_updates_id_map() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let root_id = document.root_node().id;

        let node_id = {
            let mut mutator = document.mutate();
            let node_id = mutator.create_element(
                qual_name!("div"),
                vec![Attribute {
                    name: qual_name!("id"),
                    value: "old".into(),
                }],
            );
            mutator.append_children(root_id, &[node_id]);
            node_id
        };
        assert_eq!(document.get_element_by_id("old"), Some(node_id));

        {
            let mut mutator = document.mutate();
            mutator.set_attribute(node_id, qual_name!("id"), "new");
        }
        assert_eq!(document.get_element_by_id("new"), Some(node_id));
        assert_eq!(document.get_element_by_id("old"), None);

        {
            let mut mutator = document.mutate();
            mutator.clear_attribute(node_id, qual_name!("id"));
        }
        assert_eq!(document.get_element_by_id("new"), None);
    }

    #[test]
    fn get_element_by_id_duplicate_ids_first_in_tree_order_wins() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let root_id = document.root_node().id;

        let (first_id, second_id) = {
            let mut mutator = document.mutate();
            let first_id = mutator.create_element(qual_name!("div"), vec![]);
            let second_id = mutator.create_element(qual_name!("div"), vec![]);
            mutator.append_children(root_id, &[first_id, second_id]);
            // Assign the id to the later node first so that insertion order
            // differs from tree order
            mutator.set_attribute(second_id, qual_name!("id"), "dup");
            mutator.set_attribute(first_id, qual_name!("id"), "dup");
            (first_id, second_id)
        };
        assert_eq!(document.get_element_by_id("dup"), Some(first_id));

        {
            let mut mutator = document.mutate();
            mutator.remove_node(first_id);
        }
        assert_eq!(document.get_element_by_id("dup"), Some(second_id));
    }

    #[derive(Default)]
    struct RedrawShell {
        redraw_requests: AtomicUsize,
    }

    impl ShellProvider for RedrawShell {
        fn request_redraw(&self) {
            self.redraw_requests.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn mutator_requests_redraw_only_after_mutation() {
        let shell = Arc::new(RedrawShell::default());
        let mut document = BaseDocument::new(DocumentConfig {
            shell_provider: Some(Arc::<RedrawShell>::clone(&shell)),
            ..Default::default()
        });
        let root_id = document.root_node().id;

        {
            let mut mutator = document.mutate();
            let parent_id = mutator.create_element(qual_name!("div"), vec![]);
            let child_id = mutator.create_element(qual_name!("span"), vec![]);
            mutator.append_children(parent_id, &[child_id]);
            mutator.remove_and_drop_all_children(parent_id);
            mutator.set_attribute(parent_id, qual_name!("id"), "detached");
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 0);

        {
            let mutator = document.mutate();
            assert_eq!(mutator.child_ids(root_id).len(), 0);
        }

        {
            let mut mutator = document.mutate();
            let node_id = mutator.create_element(qual_name!("div"), vec![]);
            mutator.append_children(root_id, &[node_id]);
            mutator.set_attribute(node_id, qual_name!("id"), "in-document");
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 1);

        {
            let mut mutator = document.mutate();
            let parent_id = mutator.create_element(qual_name!("div"), vec![]);
            let child_id = mutator.create_element(qual_name!("span"), vec![]);
            mutator.append_children(root_id, &[parent_id]);
            mutator.append_children(parent_id, &[child_id]);
            mutator.remove_and_drop_all_children(parent_id);
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 2);

        {
            let mut mutator = document.mutate();
            let parent_id = mutator.create_element(qual_name!("div"), vec![]);
            let child_id = mutator.create_element(qual_name!("span"), vec![]);
            let detached_target_id = mutator.create_element(qual_name!("div"), vec![]);
            mutator.append_children(root_id, &[parent_id]);
            mutator.append_children(parent_id, &[child_id]);
            assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 2);
            mutator.append_children(detached_target_id, &[child_id]);
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 3);
    }

    #[cfg(feature = "devtools")]
    #[derive(Default)]
    struct MutationRecorder(std::sync::Mutex<Vec<pageframe_traits::devtools::MutationRecord>>);

    #[cfg(feature = "devtools")]
    impl pageframe_traits::devtools::DevtoolsProvider for MutationRecorder {
        fn mutations(&self, records: &[pageframe_traits::devtools::MutationRecord]) {
            self.0.lock().unwrap().extend_from_slice(records);
        }
    }

    #[cfg(feature = "devtools")]
    fn record_inserted(
        parent_id: NodeId,
        node_id: NodeId,
        previous_sibling_id: Option<NodeId>,
    ) -> pageframe_traits::devtools::MutationRecord {
        pageframe_traits::devtools::MutationRecord::NodeInserted(
            pageframe_traits::devtools::NodeInserted {
                parent_id,
                node_id,
                previous_sibling_id,
            },
        )
    }

    #[cfg(feature = "devtools")]
    fn record_removed(
        parent_id: NodeId,
        node_id: NodeId,
    ) -> pageframe_traits::devtools::MutationRecord {
        pageframe_traits::devtools::MutationRecord::NodeRemoved(
            pageframe_traits::devtools::NodeRemoved { parent_id, node_id },
        )
    }

    #[cfg(feature = "devtools")]
    fn record_attr_changed(
        node_id: NodeId,
        name: &str,
    ) -> pageframe_traits::devtools::MutationRecord {
        pageframe_traits::devtools::MutationRecord::AttributeChanged(
            pageframe_traits::devtools::AttributeChanged {
                node_id,
                name: name.into(),
            },
        )
    }

    #[cfg(feature = "devtools")]
    fn record_text_changed(node_id: NodeId) -> pageframe_traits::devtools::MutationRecord {
        pageframe_traits::devtools::MutationRecord::CharacterDataChanged(
            pageframe_traits::devtools::CharacterDataChanged { node_id },
        )
    }

    #[cfg(feature = "devtools")]
    #[test]
    fn devtools_provider_records_in_document_mutations() {
        use pageframe_traits::devtools::MutationRecord;

        let recorder = Arc::new(MutationRecorder::default());
        let mut document = BaseDocument::new(DocumentConfig {
            devtools_provider: Some(Arc::<MutationRecorder>::clone(&recorder)),
            ..Default::default()
        });
        let root_id = document.root_node().id;
        let take = || std::mem::take(&mut *recorder.0.lock().unwrap());

        // Building a detached subtree is not reported; inserting it reports its root only
        let mut mutator = document.mutate();
        let div = mutator.create_element(qual_name!("div"), vec![]);
        let text = mutator.create_text_node("a");
        mutator.append_children(div, &[text]);
        mutator.set_attribute(div, qual_name!("id"), "x");
        mutator.set_node_text(text, "b");
        mutator.flush();
        assert_eq!(take(), Vec::<MutationRecord>::new());
        // Mutations are delivered when the mutator is flushed
        mutator.append_children(root_id, &[div]);
        assert_eq!(take(), Vec::<MutationRecord>::new());
        mutator.flush();
        assert_eq!(take(), [record_inserted(root_id, div, None)]);

        mutator.set_attribute(div, qual_name!("class"), "c");
        mutator.clear_attribute(div, qual_name!("class"));
        mutator.clear_attribute(div, qual_name!("class"));
        mutator.set_node_text(text, "c");
        mutator.set_node_text(text, "c");
        mutator.append_text_to_node(text, "d").unwrap();
        let comment = mutator.create_comment_node("e");
        mutator.set_node_text(comment, "f");
        mutator.append_children(div, &[comment]);
        mutator.set_node_text(comment, "g");
        mutator.set_node_text(comment, "g");
        mutator.flush();
        assert_eq!(
            take(),
            [
                record_attr_changed(div, "class"),
                record_attr_changed(div, "class"),
                record_text_changed(text),
                record_text_changed(text),
                record_inserted(div, comment, Some(text)),
                record_text_changed(comment),
            ]
        );
        assert!(matches!(
            &mutator.doc.get_node(comment).unwrap().data,
            NodeData::Comment { contents } if contents == "g"
        ));

        // Moving a node reports its removal and insertion
        let span = mutator.create_element(qual_name!("span"), vec![]);
        mutator.append_children(root_id, &[span]);
        mutator.append_children(span, &[text]);
        mutator.remove_node(span);
        mutator.append_children(root_id, &[span]);
        mutator.remove_and_drop_all_children(span);
        mutator.remove_and_drop_node(div);
        mutator.flush();
        assert_eq!(
            take(),
            [
                record_inserted(root_id, span, Some(div)),
                record_removed(div, text),
                record_inserted(span, text, None),
                record_removed(root_id, span),
                record_inserted(root_id, span, Some(div)),
                record_removed(span, text),
                record_removed(root_id, div),
            ]
        );

        // Whitespace-only text is skipped when finding the previous sibling
        let ws = mutator.create_text_node(" ");
        let bold = mutator.create_element(qual_name!("b"), vec![]);
        mutator.append_children(span, &[ws, bold]);
        mutator.flush();
        assert_eq!(
            take(),
            [
                record_inserted(span, ws, None),
                record_inserted(span, bold, None),
            ]
        );
        drop(mutator);
    }

    #[test]
    fn moving_subtree_out_of_document_clears_in_document_flag() {
        let shell = Arc::new(RedrawShell::default());
        let mut document = BaseDocument::new(DocumentConfig {
            shell_provider: Some(Arc::<RedrawShell>::clone(&shell)),
            ..Default::default()
        });
        let root_id = document.root_node().id;
        let (child_id, grandchild_id, detached_parent_id) = {
            let mut mutator = document.mutate();
            let in_document_parent_id = mutator.create_element(qual_name!("div"), vec![]);
            let child_id = mutator.create_element(qual_name!("div"), vec![]);
            let grandchild_id = mutator.create_element(qual_name!("span"), vec![]);
            let detached_parent_id = mutator.create_element(qual_name!("section"), vec![]);
            mutator.append_children(root_id, &[in_document_parent_id]);
            mutator.append_children(in_document_parent_id, &[child_id]);
            mutator.append_children(child_id, &[grandchild_id]);
            (child_id, grandchild_id, detached_parent_id)
        };
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 1);
        assert!(document.get_node(child_id).unwrap().flags.is_in_document());
        assert!(
            document
                .get_node(grandchild_id)
                .unwrap()
                .flags
                .is_in_document()
        );

        {
            let mut mutator = document.mutate();
            mutator.append_children(detached_parent_id, &[child_id]);
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 2);
        assert!(!document.get_node(child_id).unwrap().flags.is_in_document());
        assert!(
            !document
                .get_node(grandchild_id)
                .unwrap()
                .flags
                .is_in_document()
        );

        {
            let mut mutator = document.mutate();
            mutator.set_attribute(child_id, qual_name!("id"), "detached");
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 2);

        {
            let mut mutator = document.mutate();
            mutator.append_children(root_id, &[child_id]);
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 3);
        assert!(document.get_node(child_id).unwrap().flags.is_in_document());
        assert!(
            document
                .get_node(grandchild_id)
                .unwrap()
                .flags
                .is_in_document()
        );
    }

    #[test]
    fn style_property_updates_nested_layout() {
        let mut document = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let root_id = document.root_node().id;

        let mover_id = {
            let mut mutator = document.mutate();
            let parent_id = mutator.create_element(qual_name!("div"), vec![]);
            let mover_id = mutator.create_element(qual_name!("div"), vec![]);
            mutator.set_style_property(parent_id, "position", "relative");
            mutator.set_style_property(parent_id, "width", "800px");
            mutator.set_style_property(parent_id, "height", "600px");
            mutator.set_style_property(mover_id, "position", "absolute");
            mutator.set_style_property(mover_id, "left", "0px");
            mutator.set_style_property(mover_id, "top", "0px");
            mutator.append_children(parent_id, &[mover_id]);
            mutator.append_children(root_id, &[parent_id]);
            mover_id
        };

        document.resolve(0.0);
        assert_eq!(
            document
                .get_node(mover_id)
                .unwrap()
                .final_layout()
                .location
                .x,
            0.0
        );

        {
            let mut mutator = document.mutate();
            mutator.set_style_property(mover_id, "left", "120px");
        }

        document.resolve(0.0);
        assert_eq!(
            document
                .get_node(mover_id)
                .unwrap()
                .final_layout()
                .location
                .x,
            120.0
        );
    }

    /// Hit testing before the first resolve reaches elements that have no computed styles
    /// yet: a pointer already over a window as it opens.
    #[test]
    fn hit_testing_before_the_first_resolve() {
        let mut document = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let root_id = document.root_node().id;
        {
            let mut mutator = document.mutate();
            let html = mutator.create_element(qual_name!("html", html), vec![]);
            mutator.append_children(root_id, &[html]);
        }
        // Nothing is laid out yet, so nothing is hit; what matters is that it doesn't panic.
        assert!(document.hit(10.0, 10.0).is_none());
    }

    #[test]
    fn style_property_mutation_copies_blocks_in_rule_tree() {
        let mut document = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let root_id = document.root_node().id;

        let div_id = {
            let mut mutator = document.mutate();
            let div_id = mutator.create_element(qual_name!("div"), vec![]);
            mutator.set_style_property(div_id, "width", "100px");
            mutator.set_style_property(div_id, "height", "50px");
            mutator.append_children(root_id, &[div_id]);
            div_id
        };

        let style_block = |document: &BaseDocument| {
            document
                .get_node(div_id)
                .unwrap()
                .element_data()
                .unwrap()
                .style_attribute
                .clone()
                .unwrap()
        };

        let before_resolve = style_block(&document);
        {
            let mut mutator = document.mutate();
            mutator.set_style_property(div_id, "height", "60px");
        }
        // Not yet in the rule tree: mutated in place.
        assert!(ServoArc::ptr_eq(&before_resolve, &style_block(&document)));

        document.resolve(0.0);
        let in_rule_tree = style_block(&document);
        assert!(
            in_rule_tree
                .read_with(&document.guard.read())
                .immutable
                .load(Ordering::Relaxed)
        );

        {
            let mut mutator = document.mutate();
            mutator.set_style_property(div_id, "width", "200px");
        }
        let after_set = style_block(&document);
        assert!(!ServoArc::ptr_eq(&in_rule_tree, &after_set));
        {
            let guard = document.guard.read();
            let old = in_rule_tree.read_with(&guard);
            let new = after_set.read_with(&guard);
            assert_eq!(old.declarations().len(), 2);
            assert_eq!(new.declarations().len(), 2);
            assert_ne!(old, new);
        }

        document.resolve(0.0);
        assert_eq!(
            document.get_node(div_id).unwrap().final_layout().size.width,
            200.0
        );

        let in_rule_tree = style_block(&document);
        {
            let mut mutator = document.mutate();
            mutator.remove_style_property(div_id, "height");
        }
        let after_remove = style_block(&document);
        assert!(!ServoArc::ptr_eq(&in_rule_tree, &after_remove));
        {
            let guard = document.guard.read();
            assert_eq!(in_rule_tree.read_with(&guard).declarations().len(), 2);
            assert_eq!(after_remove.read_with(&guard).declarations().len(), 1);
        }
    }

    fn qual_name(name: &str) -> crate::QualName {
        crate::QualName::new(None, crate::ns!(), crate::LocalName::from(name))
    }

    fn attr(name: &str, value: &str) -> Attribute {
        Attribute {
            name: qual_name(name),
            value: value.to_string(),
        }
    }

    fn div(mutator: &mut DocumentMutator<'_>, attrs: &[(&str, &str)]) -> NodeId {
        let attrs = attrs.iter().map(|(key, val)| attr(key, val)).collect();
        mutator.create_element(qual_name!("div"), attrs)
    }

    /// Tag, layout and resolved style of every element and `::before`/`::after`, in tree order.
    type Snapshot = Vec<(String, [f32; 4], Vec<String>)>;

    fn snapshot(doc: &BaseDocument) -> Snapshot {
        let mut out = Vec::new();
        let mut stack = vec![(doc.root_node().id, "")];
        while let Some((id, pseudo)) = stack.pop() {
            let node = doc.get_node(id).unwrap();
            if let Some(el) = node.element_data() {
                let layout = node.final_layout();
                let rect = [
                    layout.location.x,
                    layout.location.y,
                    layout.size.width,
                    layout.size.height,
                ];
                let style = crate::resolved_style_property_names()
                    .iter()
                    .map(|name| doc.resolved_style_value(id, name))
                    .collect();
                out.push((format!("{}{pseudo}", el.name.local), rect, style));
            }
            stack.extend(node.after().map(|id| (id, "::after")));
            stack.extend(node.children.iter().rev().map(|id| (*id, "")));
            stack.extend(node.before().map(|id| (id, "::before")));
        }
        out
    }

    /// Asserts that the incremental result matches the fresh one, element by element,
    /// naming the first differing property.
    fn assert_matches_fresh(incremental: &Snapshot, fresh: &Snapshot) {
        let boxes = |snap: &Snapshot| -> Vec<(String, [f32; 4])> {
            snap.iter()
                .map(|(name, rect, _)| (name.clone(), *rect))
                .collect()
        };
        assert_eq!(
            boxes(incremental),
            boxes(fresh),
            "incremental layout differs from a fresh layout of the mutated document"
        );
        for (idx, ((name, _, inc), (_, _, fre))) in incremental.iter().zip(fresh).enumerate() {
            let differing: Vec<String> = crate::resolved_style_property_names()
                .iter()
                .zip(inc.iter().zip(fre))
                .filter(|(_, (inc_val, fresh_val))| inc_val != fresh_val)
                .map(|(property, (inc_val, fresh_val))| {
                    format!("{property}: {inc_val:?} vs {fresh_val:?}")
                })
                .collect();
            assert!(
                differing.is_empty(),
                "resolved style of {name} (element {idx}) differs from a fresh layout of the mutated document: {}",
                differing.join(", ")
            );
        }
    }

    /// Checks that a document mutated after its first layout ends up with the same layout
    /// and styles as a document built directly in the mutated state. `build` returns the
    /// node ids that `mutate` operates on; the mutation must change the layout or styles.
    fn check_incremental_restyle(
        css: &str,
        build: impl Fn(&mut DocumentMutator<'_>) -> Vec<NodeId>,
        mutate: impl Fn(&mut DocumentMutator<'_>, &[NodeId]),
    ) {
        check_incremental_restyle_steps(css, build, &[&mutate]);
    }

    /// One mutation batch of [`check_incremental_restyle_steps`].
    type Step<'a> = &'a dyn Fn(&mut DocumentMutator<'_>, &[NodeId]);

    /// Like [`check_incremental_restyle`], but each step is a separate mutation batch
    /// with a layout in between; the fresh document applies all steps before its layout.
    fn check_incremental_restyle_steps(
        css: &str,
        build: impl Fn(&mut DocumentMutator<'_>) -> Vec<NodeId>,
        steps: &[Step<'_>],
    ) {
        let new_document = || {
            let mut doc = BaseDocument::new(DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            });
            doc.add_user_agent_stylesheet(crate::UserAgentStylesheet::parse(&format!(
                "html, div {{ display: block }} {css}"
            )));
            let root_id = doc.root_node().id;
            let ids = {
                let mut mutator = doc.mutate();
                let html = mutator.create_element(qual_name!("html"), vec![]);
                mutator.append_children(root_id, &[html]);
                build(&mut mutator)
            };
            (doc, ids)
        };

        let (mut incremental, ids) = new_document();
        incremental.resolve(0.0);
        let before = snapshot(&incremental);
        for mutate in steps {
            mutate(&mut incremental.mutate(), &ids);
            incremental.resolve(0.0);
        }
        let after = snapshot(&incremental);

        let (mut fresh, ids) = new_document();
        for mutate in steps {
            mutate(&mut fresh.mutate(), &ids);
        }
        fresh.resolve(0.0);
        assert_matches_fresh(&after, &snapshot(&fresh));
        assert_ne!(
            before, after,
            "the mutation should change the layout or styles"
        );
    }

    fn parent_with_children(mutator: &mut DocumentMutator<'_>, count: usize) -> Vec<NodeId> {
        let root_id = mutator.doc.root_element().id;
        let parent = div(mutator, &[]);
        let children: Vec<NodeId> = (0..count).map(|_| div(mutator, &[])).collect();
        mutator.append_children(parent, &children);
        mutator.append_children(root_id, &[parent]);
        std::iter::once(parent).chain(children).collect()
    }

    /// `html > parent.hidden > [child, child]`, ids in that order; `.hidden` is `display: none`.
    fn hidden_parent_with_children(mutator: &mut DocumentMutator<'_>, count: usize) -> Vec<NodeId> {
        let ids = parent_with_children(mutator, count);
        mutator.set_attribute(ids[0], qual_name!("class"), "hidden");
        ids
    }

    const HIDDEN_CSS: &str = "div { height: 10px; width: 100px } .hidden { display: none }";

    fn unhide(mutator: &mut DocumentMutator<'_>, ids: &[NodeId]) {
        mutator.clear_attribute(ids[0], qual_name!("class"));
    }

    #[test]
    fn attribute_change_in_hidden_subtree_then_unhide() {
        check_incremental_restyle_steps(
            &format!("{HIDDEN_CSS} [data-a] ~ div {{ width: 200px; color: red }}"),
            |mutator| hidden_parent_with_children(mutator, 3),
            &[
                &|mutator, ids| mutator.set_attribute(ids[1], qual_name("data-a"), "1"),
                &unhide,
            ],
        );
    }

    #[test]
    fn class_change_in_hidden_subtree_then_unhide() {
        check_incremental_restyle_steps(
            &format!("{HIDDEN_CSS} .x {{ width: 200px }} .x div {{ color: red }}"),
            |mutator| {
                let ids = hidden_parent_with_children(mutator, 1);
                let grandchild = div(mutator, &[]);
                mutator.append_children(ids[1], &[grandchild]);
                ids
            },
            &[
                &|mutator, ids| mutator.set_attribute(ids[1], qual_name!("class"), "x"),
                &unhide,
            ],
        );
    }

    #[test]
    fn style_change_in_hidden_subtree_then_unhide() {
        check_incremental_restyle_steps(
            &format!("{HIDDEN_CSS} .half {{ width: 50% }}"),
            |mutator| {
                let ids = hidden_parent_with_children(mutator, 1);
                let grandchild = div(mutator, &[("class", "half")]);
                mutator.append_children(ids[1], &[grandchild]);
                ids
            },
            &[
                &|mutator, ids| mutator.set_attribute(ids[1], qual_name!("style"), "width: 400px"),
                &unhide,
            ],
        );
    }

    #[test]
    fn insert_in_hidden_subtree_then_unhide() {
        check_incremental_restyle_steps(
            &format!("{HIDDEN_CSS} div:last-child {{ height: 30px }} div:empty {{ width: 20px }}"),
            |mutator| hidden_parent_with_children(mutator, 1),
            &[
                &|mutator, ids| {
                    let child = div(mutator, &[]);
                    mutator.append_children(ids[0], &[child]);
                },
                &unhide,
            ],
        );
    }

    #[test]
    fn remove_in_hidden_subtree_then_unhide() {
        check_incremental_restyle_steps(
            &format!("{HIDDEN_CSS} div:first-child {{ height: 30px }}"),
            |mutator| hidden_parent_with_children(mutator, 2),
            &[
                &|mutator, ids| {
                    mutator.remove_and_drop_node(ids[1]);
                },
                &unhide,
            ],
        );
    }

    #[test]
    fn pseudo_rule_matched_in_hidden_subtree_then_unhide() {
        check_incremental_restyle_steps(
            &format!(
                "{HIDDEN_CSS} .x > div::before {{ content: 'a'; display: block; height: 20px }}"
            ),
            |mutator| {
                let ids = hidden_parent_with_children(mutator, 1);
                let grandchild = div(mutator, &[]);
                mutator.append_children(ids[1], &[grandchild]);
                ids
            },
            &[
                &|mutator, ids| mutator.set_attribute(ids[1], qual_name!("class"), "x"),
                &unhide,
            ],
        );
    }

    #[test]
    fn unhide_and_attribute_change_in_one_batch() {
        check_incremental_restyle(
            &format!("{HIDDEN_CSS} [data-a] ~ div {{ width: 200px; color: red }}"),
            |mutator| hidden_parent_with_children(mutator, 3),
            |mutator, ids| {
                unhide(mutator, ids);
                mutator.set_attribute(ids[1], qual_name("data-a"), "1");
            },
        );
    }

    #[test]
    fn hide_and_attribute_change_then_unhide() {
        check_incremental_restyle_steps(
            &format!("{HIDDEN_CSS} [data-a] ~ div {{ width: 200px; color: red }}"),
            |mutator| parent_with_children(mutator, 3),
            &[
                &|mutator, ids| {
                    mutator.set_attribute(ids[0], qual_name!("class"), "hidden");
                    mutator.set_attribute(ids[1], qual_name("data-a"), "1");
                },
                &unhide,
            ],
        );
    }

    #[test]
    fn hide_then_mutate_then_unhide() {
        check_incremental_restyle_steps(
            &format!("{HIDDEN_CSS} .x {{ color: red }} div:empty {{ width: 20px }}"),
            |mutator| parent_with_children(mutator, 2),
            &[
                &|mutator, ids| mutator.set_attribute(ids[0], qual_name!("class"), "hidden"),
                &|mutator, ids| {
                    mutator.set_attribute(ids[1], qual_name!("class"), "x");
                    mutator.remove_and_drop_node(ids[2]);
                },
                &unhide,
            ],
        );
    }

    #[test]
    fn class_change_restyles_descendants() {
        check_incremental_restyle(
            "div { height: 10px; width: 100px } .wide div { width: 300px }",
            |mutator| parent_with_children(mutator, 1),
            |mutator, ids| mutator.set_attribute(ids[0], qual_name!("class"), "wide"),
        );
    }

    #[test]
    fn class_removal_restyles_descendants() {
        check_incremental_restyle(
            "div { height: 10px; width: 100px } .wide div { width: 300px }",
            |mutator| {
                let ids = parent_with_children(mutator, 1);
                mutator.set_attribute(ids[0], qual_name!("class"), "wide");
                ids
            },
            |mutator, ids| mutator.clear_attribute(ids[0], qual_name!("class")),
        );
    }

    #[test]
    fn id_change_restyles_children() {
        check_incremental_restyle(
            "div { height: 10px; width: 100px } #x > div { height: 50px }",
            |mutator| parent_with_children(mutator, 2),
            |mutator, ids| mutator.set_attribute(ids[0], qual_name!("id"), "x"),
        );
    }

    #[test]
    fn attribute_change_restyles_later_siblings() {
        check_incremental_restyle(
            "div { height: 10px; width: 50px } [data-a] ~ div { width: 200px }",
            |mutator| parent_with_children(mutator, 3),
            |mutator, ids| mutator.set_attribute(ids[1], qual_name("data-a"), "1"),
        );
    }

    #[test]
    fn style_attribute_change_restyles_inheriting_descendants() {
        check_incremental_restyle(
            "div { height: 10px } .em { width: 2em }",
            |mutator| {
                let root_id = mutator.doc.root_element().id;
                let parent = div(mutator, &[]);
                let child = div(mutator, &[("class", "em")]);
                mutator.append_children(parent, &[child]);
                mutator.append_children(root_id, &[parent]);
                vec![parent, child]
            },
            |mutator, ids| mutator.set_attribute(ids[0], qual_name!("style"), "font-size: 40px"),
        );
    }

    #[test]
    fn style_width_change_relayouts_descendants() {
        check_incremental_restyle(
            "div { height: 10px } .half { width: 50% }",
            |mutator| {
                let root_id = mutator.doc.root_element().id;
                let parent = div(mutator, &[("style", "width: 400px")]);
                let child = div(mutator, &[("class", "half")]);
                mutator.append_children(parent, &[child]);
                mutator.append_children(root_id, &[parent]);
                vec![parent, child]
            },
            |mutator, ids| mutator.set_style_property(ids[0], "width", "200px"),
        );
    }

    #[test]
    fn appending_a_child_restyles_empty_parent() {
        check_incremental_restyle(
            "div { height: 10px; width: 100px } div:empty { height: 30px }",
            |mutator| parent_with_children(mutator, 0),
            |mutator, ids| {
                let child = div(mutator, &[]);
                mutator.append_children(ids[0], &[child]);
            },
        );
    }

    #[test]
    fn removing_the_last_child_restyles_empty_parent() {
        check_incremental_restyle(
            "div { height: 10px; width: 100px } div:empty { height: 30px }",
            |mutator| parent_with_children(mutator, 1),
            |mutator, ids| {
                mutator.remove_and_drop_node(ids[1]);
            },
        );
    }

    #[test]
    fn inserting_a_child_restyles_nth_child_siblings() {
        check_incremental_restyle(
            "div { height: 10px; width: 50px } div:nth-child(2n) { width: 200px }",
            |mutator| parent_with_children(mutator, 3),
            |mutator, ids| {
                let child = div(mutator, &[]);
                mutator.insert_nodes_before(ids[1], &[child]);
            },
        );
    }

    #[test]
    fn removing_a_child_restyles_nth_child_siblings() {
        check_incremental_restyle(
            "div { height: 10px; width: 50px } div:nth-child(2n) { width: 200px }",
            |mutator| parent_with_children(mutator, 3),
            |mutator, ids| {
                mutator.remove_and_drop_node(ids[1]);
            },
        );
    }

    #[test]
    fn appending_a_child_restyles_previous_last_child() {
        check_incremental_restyle(
            "div { height: 10px; width: 50px } div:last-child { width: 200px }",
            |mutator| parent_with_children(mutator, 2),
            |mutator, ids| {
                let child = div(mutator, &[]);
                mutator.append_children(ids[0], &[child]);
            },
        );
    }

    #[test]
    fn removing_the_first_child_restyles_new_first_child() {
        check_incremental_restyle(
            "div { height: 10px; width: 50px } div:first-child { width: 200px }",
            |mutator| parent_with_children(mutator, 2),
            |mutator, ids| {
                mutator.remove_and_drop_node(ids[1]);
            },
        );
    }

    #[test]
    fn inserting_a_sibling_restyles_later_siblings() {
        check_incremental_restyle(
            "div { height: 10px; width: 50px } .a ~ div { width: 200px }",
            |mutator| parent_with_children(mutator, 2),
            |mutator, ids| {
                let child = div(mutator, &[("class", "a")]);
                mutator.insert_nodes_before(ids[1], &[child]);
            },
        );
    }

    #[test]
    fn style_change_on_inline_element_rebuilds_inline_layout() {
        check_incremental_restyle(
            "div { width: 300px; font-size: 20px }",
            |mutator| {
                let root_id = mutator.doc.root_element().id;
                let block = div(mutator, &[]);
                let before = mutator.create_text_node("Text is available under the ");
                let link = mutator.create_element(qual_name!("a"), vec![]);
                let link_text =
                    mutator.create_text_node("Creative Commons Attribution-ShareAlike 4.0 License");
                let after = mutator.create_text_node("; additional terms may apply.");
                mutator.append_children(link, &[link_text]);
                mutator.append_children(block, &[before, link, after]);
                mutator.append_children(root_id, &[block]);
                vec![block, link]
            },
            |mutator, ids| mutator.set_attribute(ids[1], qual_name!("style"), "font-size: 40px"),
        );
    }

    #[test]
    fn moving_a_child_restyles_both_parents() {
        check_incremental_restyle(
            "div { height: 10px; width: 50px } div:empty { height: 30px } div:last-child { width: 200px }",
            |mutator| {
                let root_id = mutator.doc.root_element().id;
                let first = div(mutator, &[]);
                let second = div(mutator, &[]);
                let child = div(mutator, &[]);
                let other = div(mutator, &[]);
                mutator.append_children(first, &[child, other]);
                mutator.append_children(root_id, &[first, second]);
                vec![first, second, child]
            },
            |mutator, ids| mutator.append_children(ids[1], &[ids[2]]),
        );
    }

    #[test]
    fn class_change_recolors_descendants() {
        check_incremental_restyle(
            "div { height: 10px; width: 100px } .x div { color: red }",
            |mutator| parent_with_children(mutator, 1),
            |mutator, ids| mutator.set_attribute(ids[0], qual_name!("class"), "x"),
        );
    }

    const PSEUDO_CSS: &str = "div { height: 10px; width: 100px } \
        .x > div::before { content: 'a'; display: block; height: 20px }";

    #[test]
    fn class_change_creates_before_pseudo_on_children() {
        check_incremental_restyle(
            PSEUDO_CSS,
            |mutator| parent_with_children(mutator, 1),
            |mutator, ids| mutator.set_attribute(ids[0], qual_name!("class"), "x"),
        );
    }

    #[test]
    fn class_removal_removes_before_pseudo_on_children() {
        check_incremental_restyle(
            PSEUDO_CSS,
            |mutator| {
                let ids = parent_with_children(mutator, 1);
                mutator.set_attribute(ids[0], qual_name!("class"), "x");
                ids
            },
            |mutator, ids| mutator.clear_attribute(ids[0], qual_name!("class")),
        );
    }

    #[test]
    fn attribute_change_creates_after_pseudo_on_later_siblings() {
        check_incremental_restyle(
            "div { height: 10px; width: 100px } \
             [data-a] ~ div::after { content: 'a'; display: block; height: 20px }",
            |mutator| parent_with_children(mutator, 2),
            |mutator, ids| mutator.set_attribute(ids[1], qual_name("data-a"), ""),
        );
    }

    #[test]
    fn class_change_recolors_before_pseudo_on_children() {
        check_incremental_restyle(
            "div { height: 10px; width: 100px } \
             div::before { content: 'a'; display: block; height: 20px } \
             .x > div::before { color: red }",
            |mutator| parent_with_children(mutator, 1),
            |mutator, ids| mutator.set_attribute(ids[0], qual_name!("class"), "x"),
        );
    }

    #[test]
    fn attribute_change_recolors_after_pseudo_on_later_siblings() {
        check_incremental_restyle(
            "div { height: 10px; width: 100px } \
             div::after { content: 'a'; display: block; height: 20px } \
             [data-a] ~ div::after { color: red }",
            |mutator| parent_with_children(mutator, 2),
            |mutator, ids| mutator.set_attribute(ids[1], qual_name("data-a"), ""),
        );
    }

    /// Like `check_incremental_restyle`, with the focus on `ids[focus]` before the first layout.
    fn check_incremental_restyle_with_focus(
        css: &str,
        focus: usize,
        build: impl Fn(&mut DocumentMutator<'_>) -> Vec<NodeId>,
        mutate: impl Fn(&mut DocumentMutator<'_>, &[NodeId]),
    ) {
        let new_document = || {
            let mut doc = BaseDocument::new(DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            });
            doc.add_user_agent_stylesheet(crate::UserAgentStylesheet::parse(&format!(
                "html, div {{ display: block }} {css}"
            )));
            let root_id = doc.root_node().id;
            let ids = {
                let mut mutator = doc.mutate();
                let html = mutator.create_element(qual_name!("html"), vec![]);
                mutator.append_children(root_id, &[html]);
                build(&mut mutator)
            };
            doc.set_focus_to(ids[focus]);
            (doc, ids)
        };

        let (mut incremental, ids) = new_document();
        incremental.resolve(0.0);
        let before = snapshot(&incremental);
        mutate(&mut incremental.mutate(), &ids);
        incremental.resolve(0.0);
        let after = snapshot(&incremental);

        let (mut fresh, ids) = new_document();
        mutate(&mut fresh.mutate(), &ids);
        fresh.resolve(0.0);
        assert_matches_fresh(&after, &snapshot(&fresh));
        assert_ne!(
            before, after,
            "the mutation should change the layout or styles"
        );
    }

    /// `html > [container > [sibling, holder > [input]], other]`, ids in that order.
    fn focus_tree(mutator: &mut DocumentMutator<'_>) -> Vec<NodeId> {
        let root_id = mutator.doc.root_element().id;
        let container = div(mutator, &[]);
        let sibling = div(mutator, &[]);
        let holder = div(mutator, &[]);
        let input = mutator.create_element(qual_name!("input"), vec![]);
        let other = div(mutator, &[]);
        mutator.append_children(holder, &[input]);
        mutator.append_children(container, &[sibling, holder]);
        mutator.append_children(root_id, &[container, other]);
        vec![container, sibling, holder, input, other]
    }

    #[test]
    fn removing_the_focused_subtree_restyles_focus_within_ancestors() {
        check_incremental_restyle_with_focus(
            "div { height: 10px; width: 100px } div:focus-within { height: 30px }",
            3,
            focus_tree,
            |mutator, ids| {
                mutator.remove_and_drop_node(ids[0]);
            },
        );
    }

    #[test]
    fn moving_the_focused_element_restyles_focus_within_ancestors() {
        check_incremental_restyle_with_focus(
            "div { height: 10px; width: 100px } div:focus-within { height: 30px }",
            3,
            focus_tree,
            |mutator, ids| mutator.append_children(ids[4], &[ids[3]]),
        );
    }

    /// `html > parent > [" ", child, child, " "]`, ids `[parent, child, child]`.
    fn parent_with_text_and_children(
        mutator: &mut DocumentMutator<'_>,
        count: usize,
    ) -> Vec<NodeId> {
        let root_id = mutator.doc.root_element().id;
        let parent = div(mutator, &[]);
        let leading = mutator.create_text_node(" ");
        let children: Vec<NodeId> = (0..count).map(|_| div(mutator, &[])).collect();
        let trailing = mutator.create_text_node(" ");
        mutator.append_children(parent, &[leading]);
        mutator.append_children(parent, &children);
        mutator.append_children(parent, &[trailing]);
        mutator.append_children(root_id, &[parent]);
        std::iter::once(parent).chain(children).collect()
    }

    #[test]
    fn inserting_before_the_first_element_child_restyles_it_across_text() {
        check_incremental_restyle(
            "div > div:first-child { width: 200px }",
            |mutator| parent_with_text_and_children(mutator, 2),
            |mutator, ids| {
                let new = div(mutator, &[]);
                mutator.insert_nodes_before(ids[1], &[new]);
            },
        );
    }

    #[test]
    fn inserting_after_the_last_element_child_restyles_it_across_text() {
        check_incremental_restyle(
            "div > div:last-child { width: 200px }",
            |mutator| parent_with_text_and_children(mutator, 2),
            |mutator, ids| {
                let new = div(mutator, &[]);
                mutator.insert_nodes_after(ids[2], &[new]);
            },
        );
    }

    #[test]
    fn removing_the_first_element_child_restyles_the_next_across_text() {
        check_incremental_restyle(
            "div > div:first-child { width: 200px }",
            |mutator| parent_with_text_and_children(mutator, 2),
            |mutator, ids| mutator.remove_node(ids[1]),
        );
    }

    #[test]
    fn removing_the_last_element_child_restyles_the_previous_across_text() {
        check_incremental_restyle(
            "div > div:last-child { width: 200px }",
            |mutator| parent_with_text_and_children(mutator, 2),
            |mutator, ids| mutator.remove_node(ids[2]),
        );
    }

    #[test]
    fn removing_the_first_child_restyles_nth_child_siblings() {
        check_incremental_restyle(
            "div > div:nth-child(2) { width: 200px }",
            |mutator| parent_with_children(mutator, 3),
            |mutator, ids| mutator.remove_node(ids[1]),
        );
    }

    #[test]
    fn removing_children_front_to_back_restyles_nth_child_siblings() {
        check_incremental_restyle(
            "div > div:nth-child(2) { width: 200px } div + div { color: red }",
            |mutator| parent_with_text_and_children(mutator, 4),
            |mutator, ids| {
                mutator.remove_node(ids[1]);
                mutator.remove_node(ids[2]);
            },
        );
    }

    #[test]
    fn inserting_at_the_front_restyles_adjacent_sibling_rules() {
        check_incremental_restyle(
            "div + div { color: red } div > div:nth-child(2) { width: 200px }",
            |mutator| parent_with_text_and_children(mutator, 3),
            |mutator, ids| {
                let new = div(mutator, &[("class", "a")]);
                mutator.insert_nodes_before(ids[1], &[new]);
            },
        );
    }

    #[test]
    fn unchanged_attribute_short_circuits_restyle_and_dirty_marking() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        doc.add_user_agent_stylesheet(crate::UserAgentStylesheet::parse(
            "html, div { display: block } [data-a='1'] { width: 100px }",
        ));
        let root_id = doc.root_node().id;
        let (parent, child) = {
            let mut mutator = doc.mutate();
            let html = mutator.create_element(qual_name!("html"), vec![]);
            mutator.append_children(root_id, &[html]);
            let parent = div(&mut mutator, &[]);
            let child = div(
                &mut mutator,
                &[
                    ("data-a", "1"),
                    ("data-foo", "bar"),
                    ("aria-valuenow", "50"),
                    ("style", "color: red"),
                ],
            );
            mutator.append_children(parent, &[child]);
            mutator.append_children(html, &[parent]);
            (parent, child)
        };
        doc.resolve(0.0);
        assert!(!doc.nodes[parent].has_dirty_descendants());
        assert!(!doc.nodes[child].element_data().unwrap().has_snapshot);
        assert!(
            doc.nodes[child]
                .try_stylo_element_data()
                .unwrap()
                .get()
                .unwrap()
                .hint
                .is_empty()
        );

        {
            let mut mutator = doc.mutate();
            mutator.set_attribute(child, qual_name("data-a"), "1");
            mutator.set_attribute(child, qual_name("data-foo"), "bar");
            mutator.set_attribute(child, qual_name("aria-valuenow"), "50");
            mutator.set_attribute(child, qual_name!("style"), "color: red");
        }
        assert!(!doc.nodes[parent].has_dirty_descendants());
        assert!(!doc.nodes[child].element_data().unwrap().has_snapshot);
        assert!(
            doc.nodes[child]
                .try_stylo_element_data()
                .unwrap()
                .get()
                .unwrap()
                .hint
                .is_empty()
        );

        {
            let mut mutator = doc.mutate();
            mutator.set_attribute(child, qual_name("data-a"), "2");
        }
        assert!(doc.nodes[parent].has_dirty_descendants());
        assert!(doc.nodes[child].element_data().unwrap().has_snapshot);
        assert!(
            !doc.nodes[child]
                .try_stylo_element_data()
                .unwrap()
                .get()
                .unwrap()
                .hint
                .is_empty()
        );
    }

    #[test]
    fn unchanged_value_attribute_resets_text_input_after_typing() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        doc.add_user_agent_stylesheet(crate::UserAgentStylesheet::parse(
            "html, body { display: block } input { display: inline-block; width: 100px; height: 20px }",
        ));
        let root_id = doc.root_node().id;
        let input = {
            let mut mutator = doc.mutate();
            let html = mutator.create_element(qual_name!("html"), vec![]);
            let body = mutator.create_element(qual_name!("body"), vec![]);
            let input = mutator.create_element(
                qual_name!("input"),
                vec![attr("type", "text"), attr("value", "")],
            );
            mutator.append_children(body, &[input]);
            mutator.append_children(html, &[body]);
            mutator.append_children(root_id, &[html]);
            input
        };
        doc.resolve(0.0);

        {
            let font_ctx = Arc::clone(&doc.font_ctx);
            let mut font_ctx = font_ctx.lock().unwrap();
            let input_data = doc.nodes[input]
                .element_data_mut()
                .unwrap()
                .text_input_data_mut()
                .unwrap();
            input_data.set_text(&mut font_ctx, &mut doc.layout_ctx, "typed");
        }
        assert_eq!(
            doc.nodes[input]
                .element_data()
                .unwrap()
                .text_input_data()
                .unwrap()
                .value(),
            "typed"
        );

        {
            let mut mutator = doc.mutate();
            mutator.set_attribute(input, qual_name!("value"), "");
        }
        assert_eq!(
            doc.nodes[input]
                .element_data()
                .unwrap()
                .text_input_data()
                .unwrap()
                .value(),
            ""
        );
    }

    #[test]
    fn unchanged_checked_attribute_syncs_checkbox_after_toggle() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        doc.add_user_agent_stylesheet(crate::UserAgentStylesheet::parse(
            "html, body { display: block } input { display: inline-block; width: 20px; height: 20px }",
        ));
        let root_id = doc.root_node().id;
        let checkbox = {
            let mut mutator = doc.mutate();
            let html = mutator.create_element(qual_name!("html"), vec![]);
            let body = mutator.create_element(qual_name!("body"), vec![]);
            let checkbox = mutator.create_element(
                qual_name!("input"),
                vec![attr("type", "checkbox"), attr("checked", "true")],
            );
            mutator.append_children(body, &[checkbox]);
            mutator.append_children(html, &[body]);
            mutator.append_children(root_id, &[html]);
            checkbox
        };
        doc.resolve(0.0);
        assert_eq!(
            doc.nodes[checkbox]
                .element_data()
                .unwrap()
                .checkbox_input_checked(),
            Some(true)
        );
        assert!(
            doc.nodes[checkbox]
                .element_state()
                .contains(ElementState::CHECKED)
        );

        let toggled =
            BaseDocument::toggle_checkbox(doc.nodes[checkbox].element_data_mut().unwrap());
        assert!(!toggled);
        assert_eq!(
            doc.nodes[checkbox]
                .element_data()
                .unwrap()
                .checkbox_input_checked(),
            Some(false)
        );
        assert!(
            !doc.nodes[checkbox]
                .element_state()
                .contains(ElementState::CHECKED)
        );

        {
            let mut mutator = doc.mutate();
            mutator.set_attribute(checkbox, qual_name!("checked"), "true");
        }
        assert_eq!(
            doc.nodes[checkbox]
                .element_data()
                .unwrap()
                .checkbox_input_checked(),
            Some(true)
        );
        assert!(
            doc.nodes[checkbox]
                .element_state()
                .contains(ElementState::CHECKED)
        );
    }
}
