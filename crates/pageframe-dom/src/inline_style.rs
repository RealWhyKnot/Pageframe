use std::sync::atomic::Ordering;

use style::properties::declaration_block::{Importance, parse_style_attribute};
use style::properties::{
    PropertyDeclarationBlock, PropertyId, SourcePropertyDeclaration, parse_one_declaration_into,
};
use style::servo_arc::Arc as ServoArc;
use style::shared_lock::Locked;
use style::stylesheets::{CssRuleType, Origin};
use style_traits::{CssStringWriter, ParsingMode};

use pageframe_traits::node_id::NodeId;

use crate::mutator::AttrSource;
use crate::{BaseDocument, DocumentMutator, Node, QualName, local_name};

pub struct InlineStyle {
    block: PropertyDeclarationBlock,
    css: String,
}

impl InlineStyle {
    fn new(block: PropertyDeclarationBlock) -> Self {
        let css = serialize_block(&block);
        Self { block, css }
    }

    #[must_use]
    pub fn css(&self) -> &str {
        &self.css
    }

    pub(crate) fn into_parts(self) -> (PropertyDeclarationBlock, String) {
        (self.block, self.css)
    }
}

fn serialize_block(block: &PropertyDeclarationBlock) -> String {
    let mut css = CssStringWriter::new();
    let _ = block.to_css(&mut css);
    css
}

fn importance_of(important: bool) -> Importance {
    if important {
        Importance::Important
    } else {
        Importance::Normal
    }
}

fn remove_declaration(block: &mut PropertyDeclarationBlock, property_id: &PropertyId) {
    if let Some(first_declaration) = block.first_declaration_to_remove(property_id) {
        block.remove_property(property_id, first_declaration);
    }
}

impl BaseDocument {
    fn parse_style_attr_block(&self, style_attr: &str) -> PropertyDeclarationBlock {
        parse_style_attribute(
            style_attr,
            &self.url.url_extra_data(),
            None,
            self.stylist.quirks_mode(),
            CssRuleType::Style,
        )
    }

    pub fn style_attr_serialize(&self, style_attr: &str) -> String {
        serialize_block(&self.parse_style_attr_block(style_attr))
    }

    pub fn style_attr_get_property(&self, style_attr: &str, property: &str) -> String {
        let Ok(property_id) = PropertyId::parse_enabled_for_all_content(property) else {
            return String::new();
        };
        let block = self.parse_style_attr_block(style_attr);
        let mut css = CssStringWriter::new();
        let _ = block.property_value_to_css(&property_id, &mut css);
        css
    }

    fn inline_style_attr(&self, node_id: NodeId) -> Option<&str> {
        self.get_node(node_id)?.attr(local_name!("style"))
    }

    fn inline_style_block(&self, node_id: NodeId) -> PropertyDeclarationBlock {
        let Some(element) = self.get_node(node_id).and_then(Node::element_data) else {
            return PropertyDeclarationBlock::new();
        };
        let Some(style_attr) = element.attr(local_name!("style")) else {
            return PropertyDeclarationBlock::new();
        };
        match &element.style_attribute {
            Some(block) => {
                let read = self.guard.read();
                block.read_with(&read).clone()
            }
            None => self.parse_style_attr_block(style_attr),
        }
    }

    fn editable_style_attribute(
        &self,
        node_id: NodeId,
    ) -> Option<ServoArc<Locked<PropertyDeclarationBlock>>> {
        let element = self.get_node(node_id).and_then(Node::element_data)?;
        element.attr(local_name!("style"))?;
        let shared = element
            .style_attribute
            .as_ref()
            .filter(|shared| shared.is_unique())?;
        let immutable = shared
            .read_with(&self.guard.read())
            .immutable
            .load(Ordering::Relaxed);
        (!immutable).then(|| ServoArc::clone(shared))
    }

    fn parse_declaration(
        &self,
        property_id: PropertyId,
        value: &str,
    ) -> Option<SourcePropertyDeclaration> {
        let mut source = SourcePropertyDeclaration::default();
        parse_one_declaration_into(
            &mut source,
            property_id,
            value,
            Origin::Author,
            &self.url.url_extra_data(),
            None,
            ParsingMode::DEFAULT,
            self.stylist.quirks_mode(),
            CssRuleType::Style,
        )
        .ok()?;
        Some(source)
    }

    #[must_use]
    pub fn parse_inline_style(&self, css_text: &str) -> InlineStyle {
        InlineStyle::new(self.parse_style_attr_block(css_text))
    }

    #[must_use]
    pub fn inline_style_with_property(
        &self,
        node_id: NodeId,
        property: &str,
        value: &str,
        important: bool,
    ) -> Option<InlineStyle> {
        let property_id = PropertyId::parse_enabled_for_all_content(property).ok()?;
        let mut block = self.inline_style_block(node_id);

        if value.trim().is_empty() {
            remove_declaration(&mut block, &property_id);
        } else {
            let mut source = self.parse_declaration(property_id, value)?;
            block.extend(source.drain(), importance_of(important));
        }

        Some(InlineStyle::new(block))
    }

    #[must_use]
    pub fn inline_style_without_property(
        &self,
        node_id: NodeId,
        property: &str,
    ) -> Option<(InlineStyle, String)> {
        let property_id = PropertyId::parse_enabled_for_all_content(property).ok()?;
        let mut block = self.inline_style_block(node_id);

        let mut removed_value = CssStringWriter::new();
        let _ = block.property_value_to_css(&property_id, &mut removed_value);
        remove_declaration(&mut block, &property_id);

        Some((InlineStyle::new(block), removed_value))
    }
}

impl DocumentMutator<'_> {
    pub fn set_inline_style_property(
        &mut self,
        node_id: NodeId,
        property: &str,
        value: &str,
        important: bool,
    ) -> bool {
        let Ok(property_id) = PropertyId::parse_enabled_for_all_content(property) else {
            return false;
        };
        let trimmed = value.trim();
        if trimmed.is_empty() {
            if self
                .doc
                .inline_style_attr(node_id)
                .unwrap_or_default()
                .is_empty()
            {
                return false;
            }
            return self.edit_inline_style(node_id, |block| {
                remove_declaration(block, &property_id);
            });
        }
        if let Some(element) = self.doc.get_node(node_id).and_then(Node::element_data)
            && let Some(shared) = element.style_attribute.as_ref()
        {
            let guard = self.doc.guard.read();
            let block = shared.read_with(&guard);
            if block.property_priority(&property_id) == importance_of(important) {
                let mut current = CssStringWriter::new();
                if block
                    .property_value_to_css(&property_id, &mut current)
                    .is_ok()
                    && !current.is_empty()
                    && current.trim() == trimmed
                {
                    return false;
                }
            }
        }
        let Some(mut source) = self.doc.parse_declaration(property_id, value) else {
            return false;
        };
        self.edit_inline_style(node_id, |block| {
            block.extend(source.drain(), importance_of(important));
        })
    }

    pub fn remove_inline_style_property(
        &mut self,
        node_id: NodeId,
        property: &str,
    ) -> (String, bool) {
        if self
            .doc
            .inline_style_attr(node_id)
            .unwrap_or_default()
            .is_empty()
        {
            return (String::new(), false);
        }
        let Ok(property_id) = PropertyId::parse_enabled_for_all_content(property) else {
            return (String::new(), false);
        };
        let mut removed_value = CssStringWriter::new();
        let changed = self.edit_inline_style(node_id, |block| {
            let _ = block.property_value_to_css(&property_id, &mut removed_value);
            remove_declaration(block, &property_id);
        });
        (removed_value, changed)
    }

    fn edit_inline_style(
        &mut self,
        node_id: NodeId,
        edit: impl FnOnce(&mut PropertyDeclarationBlock),
    ) -> bool {
        let (css, source) = if let Some(shared) = self.doc.editable_style_attribute(node_id) {
            let mut guard = self.doc.guard.write();
            let block = shared.write_with(&mut guard);
            edit(block);
            (serialize_block(block), AttrSource::Updated)
        } else {
            let mut block = self.doc.inline_style_block(node_id);
            edit(&mut block);
            (serialize_block(&block), AttrSource::Parsed(block))
        };
        let existing = self.doc.inline_style_attr(node_id);
        if existing == Some(css.as_str()) || (existing.is_none() && css.is_empty()) {
            return false;
        }
        let name = QualName::new(None, markup5ever::ns!(), local_name!("style"));
        self.write_attribute(node_id, &name, &css, source);
        true
    }
}
