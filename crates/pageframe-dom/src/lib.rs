//! The core DOM abstraction in Pageframe
//!
//! This crate implements a flexible headless DOM ([`BaseDocument`]), which is designed to emebedded in and "driven" by external code. Most users will want
//! to use a wrapper:
//!
//!  - `HtmlDocument` from the pageframe-html crate.
//!    Allows you to parse HTML (or XHTML) into a Pageframe [`BaseDocument`], and can be combined with a markdown-to-html converter like [comrak](https://docs.rs/comrak)
//!    or [pulldown-cmark](https://docs.rs/pulldown-cmark) to render/process markdown.
//!
//! It includes: A DOM tree respresentation, CSS parsing and resolution, layout and event handling. Additional functionality is available in
//! separate crates, including html parsing (pageframe-html),
//! rendering (pageframe-paint) and windowing (pageframe-shell).
//!
//! Most of the functionality in this crates is provided through the  struct.
//!
//! `pageframe-dom` has a native Rust API that is designed for higher-level abstractions to be built on top (although it can also be used directly).
//!
//! The goal behind this crate is that any implementor can interact with the DOM and render it out using any renderer
//! they want.
//!

// TODO: Document features
// ## Feature flags
//  - `default`: Enables the features listed below.
//  - `tracing`: Enables tracing support.

pub const DEFAULT_CSS: &str = include_str!("../assets/default.css");
pub const DISCLOSURE_MARKER_SPACER: &str = util::INLINE_MARGIN_END;
pub const DISCLOSURE_MARKER_SIZE_EM: f64 = 0.66;

/// The DOM implementation.
///
/// This is the primary entry point for this crate.
mod document;

/// The nodes themsleves, and their data.
pub mod node;

mod button_label;
pub mod canvas;
mod class_tokens;
mod client_rect_transform;
mod clip_path;
mod config;
mod constructed_sheets;
/// CSSOM stylesheet access (`document.styleSheets`, `CSSStyleSheet`, `CSSRule`)
mod cssom;
mod cssom_attributes;
mod custom_scrollbar;
mod debug;
mod dialog;
mod dir_auto;
mod disabled;
mod events;
mod font_metrics;
mod font_metrics_cache;
mod form;
mod form_controls;
mod form_state;
mod form_validation;
mod html;
/// Loading of `<iframe>` elements into sub-documents.
mod iframe;
mod image_cache;
mod inline_style;
mod invoker;
/// Integration of taffy and the DOM.
mod layout;
pub mod media;
mod mutator;
mod number_input;
mod overlay;
mod popover;
mod pseudo_style;
mod query_selector;
mod radio_keys;
mod range_input;
mod relative_selectors;
mod resolve;
/// Computation of resolved CSS property values (`getComputedStyle()`)
mod resolved_grid;
mod resolved_style;
mod script_fallback;
/// Scrolling of nodes and the viewport, and scroll animations.
mod scroll_report;
mod scrolling;
mod scrolling_element;
mod select;
mod select_list;
mod select_popup;
mod selection;
mod sticky;
/// Implementations that interact with servo's style engine
mod stylo;
mod stylo_device;
mod stylo_to_cursor_icon;
mod stylo_to_kurbo;
mod stylo_to_parley;
#[cfg(feature = "svg")]
mod svg_cache;
mod svg_clip;
mod svg_invalidation;
#[cfg(feature = "svg")]
mod svg_references;
mod text_field;
mod tooltip;
mod top_layer;
pub mod traversal;
/// Versioned storage for the nodes of the DOM tree.
mod tree;

mod url;
mod url_target;
mod visibility_check;
mod web_animations;

pub use clip_path::ResolvedClipPath;
pub use constructed_sheets::{ConstructedSheetId, ConstructedSheetOptions, StylesheetKey};
pub use cssom::{CssRuleInfo, CssomError};
pub use custom_scrollbar::{BarLook, BarMoment, BarPiece, CustomScrollbar};
pub use form_validation::{PatternCheck, ValidityFlags};
pub use inline_style::InlineStyle;
pub use popover::{FocusReturn, PopoverAction, PopoverMode};
pub use resolved_style::{
    css_property_is_supported, parse_transform_matrix, resolved_style_property_names,
};
pub use stylo_taffy::CopyStyleGetters;
pub use stylo_taffy::writing_mode::WritingModeExt;
pub use stylo_to_kurbo::{
    resolve_2d_transform, resolve_projective_transform, transform_goes_beyond_a_shift,
};
pub use tooltip::TooltipLayout;
pub use visibility_check::VisibilityCheck;

pub mod inline_trim;
pub mod net;
pub mod util;

#[cfg(feature = "accessibility")]
mod accessibility;

pub use crate::layout::cache::CompactLayoutCache;
pub use crate::layout::fieldset::LegendGap;
pub use crate::layout::multicol::{ColumnAxes, ColumnFragment, ColumnLayout};
pub use crate::layout::paint_tree::{HoistedPaintChild, StackingContext, hoisted_child_position};
pub use crate::layout::replaced::IntrinsicSizes;
pub use crate::layout::skipped_contents::skips_contents_for_style;
pub use crate::layout::text_transform::{full_size_kana, full_width};
#[cfg(feature = "custom-widget")]
pub use crate::node::Widget;

pub use pageframe_traits::node_id::NodeId;
// Re-export taffy: it is part of pageframe-dom's public API (e.g. `Node::style`,
// `Node::final_layout`)
pub use class_tokens::{ClassTokenChange, ClassTokenEdit, is_plain_class_token};
pub use config::{DocumentConfig, StyleThreading};
pub use document::{
    BaseDocument, BoundingRect, DocGuard, DocGuardMut, Document, PlainDocument, UserAgentStylesheet,
};
pub use layout::date_field::{DateCell, DatePopup};
pub use markup5ever::{
    LocalName, Namespace, NamespaceStaticSet, Prefix, PrefixStaticSet, QualName, local_name,
    namespace_prefix, namespace_url, ns,
};
pub use mutator::DocumentMutator;
pub use node::{Attribute, DocumentData, ElementData, GaugeRegion, Node, NodeData, TextNodeData};
pub use parley::FontContext;
pub use pseudo_style::StylePseudo;
pub use range_input::{RANGE_THUMB_SIZE, RangeBounds, format_input_number};
pub use scrolling::{ScrollBehavior, ScrollLogicalPosition};
pub use select_list::select_list_rows;
pub use select_popup::{PopupLayout, PopupRow};
pub use tree::NodeTree;
pub use web_animations::{
    CompositeMode, ComputedTiming, Easing, EffectTiming, FillMode, KeyframeInput, PlayState,
    PlaybackCommand, PlaybackDirection, WebAnimationError, WebAnimationSpec, WebAnimationState,
};

/// Convert a Pageframe [`NodeId`] into a [`taffy::NodeId`] (which wraps a `u64`).
#[must_use]
#[inline]
pub fn taffy_node_id(id: NodeId) -> taffy::NodeId {
    taffy::NodeId::from(id.as_u64())
}

/// Convert a [`taffy::NodeId`] produced by [`taffy_node_id`] back into a Pageframe [`NodeId`].
#[must_use]
#[inline]
pub fn dom_node_id(id: taffy::NodeId) -> NodeId {
    NodeId::from_u64(u64::from(id))
}
pub use style::Atom;
pub use style::context::QuirksMode;
pub use style::invalidation::element::restyle_hints::RestyleHint;
pub use style::media_queries::MediaType;
pub use style::stylist::RegisterCustomPropertyResult;
pub type SelectorList = selectors::SelectorList<style::selector_parser::SelectorImpl>;
pub use events::{EventDriver, EventHandler, NoopEventHandler};
pub use html::{DummyHtmlParserProvider, HtmlParserProvider};
pub use util::{Point, decode_font_bytes};

/// Convenience builder for the one-font case: produces a [`FontContext`] with
/// system-font discovery disabled and the supplied font registered as the
/// fallback for every generic family. The standard setup for WASM, where
/// browsers don't expose system fonts. WOFF/WOFF2 inputs are decoded
/// automatically.
#[must_use]
pub fn build_single_font_ctx(font_data: &[u8]) -> FontContext {
    use parley::fontique::{Blob, Collection, CollectionOptions, GenericFamily, SourceCache};
    use std::sync::Arc;

    let mut ctx = FontContext {
        source_cache: SourceCache::new_shared(),
        collection: Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        }),
    };
    let decoded = decode_font_bytes(font_data).into_owned();
    let blob_data: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(decoded);
    let registered = ctx.collection.register_fonts(Blob::new(blob_data), None);
    let family_ids: Vec<_> = registered.iter().map(|(id, _)| *id).collect();
    for generic in [
        GenericFamily::SansSerif,
        GenericFamily::Serif,
        GenericFamily::Monospace,
        GenericFamily::SystemUi,
    ] {
        ctx.collection
            .append_generic_families(generic, family_ids.iter().copied());
    }
    ctx
}
