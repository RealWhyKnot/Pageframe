use std::collections::HashMap;

use cssparser::Parser;
use pageframe_traits::node_id::NodeId;
use selectors::matching::QuirksMode;
use style::media_queries::MediaList;
use style::parser::ParserContext;
use style::servo_arc::Arc as ServoArc;
use style::stylesheets::{
    AllowImportRules, CssRuleType, DocumentStyleSheet, Origin, OriginSet, Stylesheet,
    StylesheetContents, StylesheetInDocument, UrlExtraData,
};
use style_traits::ParsingMode;

use crate::BaseDocument;
use crate::cssom::CssomError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConstructedSheetId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StylesheetKey {
    Node(NodeId),
    Constructed(ConstructedSheetId),
}

impl From<NodeId> for StylesheetKey {
    fn from(node_id: NodeId) -> Self {
        Self::Node(node_id)
    }
}

impl From<ConstructedSheetId> for StylesheetKey {
    fn from(id: ConstructedSheetId) -> Self {
        Self::Constructed(id)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ConstructedSheetOptions {
    pub base_url: Option<String>,
    pub media: String,
    pub disabled: bool,
}

#[derive(Default)]
pub(crate) struct ConstructedSheets {
    sheets: HashMap<ConstructedSheetId, DocumentStyleSheet>,
    adopted: Vec<ConstructedSheetId>,
    next_id: u64,
}

impl ConstructedSheets {
    pub(crate) fn get(&self, id: ConstructedSheetId) -> Option<&DocumentStyleSheet> {
        self.sheets.get(&id)
    }

    pub(crate) fn is_adopted(&self, id: ConstructedSheetId) -> bool {
        self.adopted.contains(&id)
    }

    fn stylist_order(&self) -> Vec<DocumentStyleSheet> {
        let mut order: Vec<ConstructedSheetId> = Vec::with_capacity(self.adopted.len());
        for &id in self.adopted.iter().rev() {
            if !order.contains(&id) {
                order.push(id);
            }
        }
        order
            .iter()
            .rev()
            .filter_map(|id| self.sheets.get(id).cloned())
            .collect()
    }

    pub(crate) fn first_in_stylist(&self) -> Option<DocumentStyleSheet> {
        self.stylist_order().into_iter().next()
    }
}

fn parse_media_list(url_data: &UrlExtraData, media: &str) -> MediaList {
    let mut context = ParserContext::new(
        Origin::Author,
        url_data,
        Some(CssRuleType::Media),
        ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        std::borrow::Cow::default(),
        None,
        None,
        style::custom_properties::AttrTaint::default(),
    );
    let mut parser = Parser::new(media);
    MediaList::parse(&mut context, &mut parser)
}

impl BaseDocument {
    pub(crate) fn sheet_for_key(&self, key: StylesheetKey) -> Option<&DocumentStyleSheet> {
        match key {
            StylesheetKey::Node(node_id) => self.nodes_to_stylesheet.get(&node_id),
            StylesheetKey::Constructed(id) => self.constructed_sheets.get(id),
        }
    }

    pub(crate) fn key_in_stylist(&self, key: StylesheetKey) -> bool {
        match key {
            StylesheetKey::Node(_) => true,
            StylesheetKey::Constructed(id) => self.constructed_sheets.is_adopted(id),
        }
    }

    pub fn create_constructed_stylesheet(
        &mut self,
        options: &ConstructedSheetOptions,
    ) -> Option<ConstructedSheetId> {
        let url_data = match &options.base_url {
            Some(raw) => UrlExtraData::from(self.url.resolve_relative(raw)?),
            None => self.url.url_extra_data(),
        };
        let media = parse_media_list(&url_data, &options.media);
        let sheet = Stylesheet::from_str(
            "",
            url_data,
            Origin::Author,
            ServoArc::new(self.guard.wrap(media)),
            self.guard.clone(),
            None,
            None,
            QuirksMode::NoQuirks,
            AllowImportRules::No,
        );
        sheet.set_disabled(options.disabled);
        let sheets = &mut self.constructed_sheets;
        sheets.next_id += 1;
        let id = ConstructedSheetId(sheets.next_id);
        sheets
            .sheets
            .insert(id, DocumentStyleSheet(ServoArc::new(sheet)));
        Some(id)
    }

    pub fn release_constructed_stylesheet(&mut self, id: ConstructedSheetId) -> bool {
        if self.constructed_sheets.is_adopted(id) {
            return false;
        }
        self.constructed_sheets.sheets.remove(&id).is_some()
    }

    #[must_use]
    pub fn constructed_stylesheet_count(&self) -> usize {
        self.constructed_sheets.sheets.len()
    }

    pub fn constructed_stylesheet_media(&self, id: ConstructedSheetId) -> Option<String> {
        let sheet = self.constructed_sheets.get(id)?;
        let guard = self.guard.read();
        Some(style_traits::ToCss::to_css_string(
            sheet.0.media.read_with(&guard),
        ))
    }

    pub fn constructed_stylesheet_base_url(&self, id: ConstructedSheetId) -> Option<String> {
        let sheet = self.constructed_sheets.get(id)?;
        let guard = self.guard.read();
        Some(sheet.contents(&guard).url_data.0.as_str().to_owned())
    }

    pub fn replace_constructed_stylesheet(
        &mut self,
        id: ConstructedSheetId,
        css: &str,
    ) -> Result<(), CssomError> {
        let sheet = self
            .constructed_sheets
            .get(id)
            .cloned()
            .ok_or(CssomError::NotFound)?;
        let url_data = sheet.contents(&self.guard.read()).url_data.clone();
        let contents = StylesheetContents::from_str(
            css,
            url_data,
            Origin::Author,
            &self.guard,
            None,
            None,
            QuirksMode::NoQuirks,
            AllowImportRules::No,
            None,
        );
        *sheet.0.contents.write_with(&mut self.guard.write()) = contents;
        let adopted = self.key_in_stylist(id.into());
        self.after_constructed_sheet_change(Some(&sheet), adopted);
        Ok(())
    }

    pub fn adopted_stylesheets(&self) -> &[ConstructedSheetId] {
        &self.constructed_sheets.adopted
    }

    pub fn set_adopted_stylesheets(
        &mut self,
        ids: Vec<ConstructedSheetId>,
    ) -> Result<(), CssomError> {
        if ids
            .iter()
            .any(|id| self.constructed_sheets.get(*id).is_none())
        {
            return Err(CssomError::NotFound);
        }
        if ids == self.constructed_sheets.adopted {
            return Ok(());
        }
        let previous = self.constructed_sheets.stylist_order();
        self.constructed_sheets.adopted = ids;
        let next = self.constructed_sheets.stylist_order();
        {
            let guard = self.guard.read();
            for sheet in previous {
                self.stylist.remove_stylesheet(sheet, &guard);
            }
            for sheet in &next {
                self.stylist.append_stylesheet(sheet.clone(), &guard);
            }
        }
        for sheet in &next {
            self.fetch_constructed_fonts(sheet);
        }
        self.after_constructed_sheet_change(None, true);
        Ok(())
    }

    fn fetch_constructed_fonts(&self, sheet: &DocumentStyleSheet) {
        crate::net::fetch_font_face(
            &crate::net::FontFaceFetchCtx {
                tx: &self.tx,
                doc_id: self.id(),
                node_id: None,
                network_provider: &self.net_provider,
                shell_provider: &self.shell_provider,
                abort_signal: self.abort_signal.as_ref(),
            },
            &sheet.0,
            &self.guard.read(),
        );
    }

    fn after_constructed_sheet_change(
        &mut self,
        replaced: Option<&DocumentStyleSheet>,
        affects_cascade: bool,
    ) {
        self.stylesheet_generation += 1;
        if !affects_cascade {
            return;
        }
        if let Some(sheet) = replaced {
            self.fetch_constructed_fonts(sheet);
        }
        self.stylist
            .force_stylesheet_origins_dirty(OriginSet::from(Origin::Author));
        self.resolve_dirty = true;
        self.bump_global_paint_epoch();
    }
}
