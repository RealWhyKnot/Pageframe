use crate::node::{Node, NodeData};
use color::{AlphaColor, Srgb};
use keyboard_types::Modifiers;
use std::borrow::Cow;
use style::color::AbsoluteColor;

#[cfg(target_os = "macos")]
pub(crate) const ACTION_MOD: Modifiers = Modifiers::META;
#[cfg(not(target_os = "macos"))]
pub(crate) const ACTION_MOD: Modifiers = Modifiers::CONTROL;

pub type Color = AlphaColor<Srgb>;

/// Decode raw font bytes, decompressing WOFF/WOFF2 if the `woff` feature is enabled.
/// Returns the original slice unchanged for TTF/OTF input, and also on decompression
/// failure. With the `woff` feature disabled, all input passes through unchanged.
#[must_use]
pub fn decode_font_bytes(bytes: &[u8]) -> Cow<'_, [u8]> {
    if bytes.len() < 4 {
        return Cow::Borrowed(bytes);
    }
    match &bytes[0..4] {
        #[cfg(feature = "woff")]
        b"wOFF" => wuff::decompress_woff1(bytes).map_or_else(
            |_| {
                #[cfg(feature = "tracing")]
                tracing::warn!("Failed to decompress woff1 font");
                Cow::Borrowed(bytes)
            },
            Cow::Owned,
        ),
        #[cfg(feature = "woff")]
        b"wOF2" => wuff::decompress_woff2(bytes).map_or_else(
            |_| {
                #[cfg(feature = "tracing")]
                tracing::warn!("Failed to decompress woff2 font");
                Cow::Borrowed(bytes)
            },
            Cow::Owned,
        ),
        _ => Cow::Borrowed(bytes),
    }
}

use parley::fontique::GenericFamily;
#[cfg(feature = "svg")]
use std::sync::{Arc, LazyLock};
#[cfg(feature = "svg")]
use usvg::fontdb;

pub(crate) fn generic_family_name(generic: GenericFamily) -> Option<&'static str> {
    crate::document::shared_generic_family_names()
        .iter()
        .find(|(candidate, _)| *candidate == generic)
        .map(|(_, name)| name.as_str())
}

#[cfg(feature = "svg")]
static EMPTY_FONT_DB: LazyLock<Arc<fontdb::Database>> =
    LazyLock::new(|| Arc::new(fontdb::Database::new()));

#[cfg(feature = "svg")]
fn contains_ascii_ignore_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

#[cfg(feature = "svg")]
fn svg_may_contain_text(source: &[u8]) -> bool {
    source.starts_with(&[0x1f, 0x8b])
        || source.starts_with(&[0xff, 0xfe])
        || source.starts_with(&[0xfe, 0xff])
        || contains_ascii_ignore_case(source, b"<text")
        || contains_ascii_ignore_case(source, b":text")
        || contains_ascii_ignore_case(source, b"textpath")
        || contains_ascii_ignore_case(source, b"data:image/svg")
}

#[cfg(feature = "svg")]
pub(crate) static FONT_DB: LazyLock<Arc<fontdb::Database>> = LazyLock::new(|| {
    type SetFamily = fn(&mut fontdb::Database, String);

    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let generics: [(GenericFamily, SetFamily); 5] = [
        (GenericFamily::Serif, fontdb::Database::set_serif_family),
        (
            GenericFamily::SansSerif,
            fontdb::Database::set_sans_serif_family,
        ),
        (
            GenericFamily::Monospace,
            fontdb::Database::set_monospace_family,
        ),
        (GenericFamily::Cursive, fontdb::Database::set_cursive_family),
        (GenericFamily::Fantasy, fontdb::Database::set_fantasy_family),
    ];
    for (generic, set_family) in generics {
        if let Some(name) = generic_family_name(generic) {
            set_family(&mut db, name.to_owned());
        }
    }
    Arc::new(db)
});

/// Which kind of CSS image layer list (`background-image`, `mask-image` or
/// `border-image-source`) to flush from style to dedicated storage on the node.
#[derive(Clone, Copy, Debug)]
pub enum ImageLayerKind {
    Background,
    Mask,
    Border,
}

impl ImageLayerKind {
    #[must_use]
    pub fn image_type(self, idx: usize) -> ImageType {
        match self {
            Self::Background => ImageType::Background(idx),
            Self::Mask => ImageType::Mask(idx),
            Self::Border => ImageType::Border(idx),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ImageType {
    Image,
    Background(usize),
    Mask(usize),
    Border(usize),
}

/// A point
#[derive(Clone, Debug, Copy, Eq, PartialEq)]
#[expect(
    clippy::min_ident_chars,
    reason = "public Point coordinate fields use conventional x/y names"
)]
pub struct Point<T> {
    /// The x coordinate
    pub x: T,
    /// The y coordinate
    pub y: T,
}

impl Point<f64> {
    pub const ZERO: Self = Point { x: 0.0, y: 0.0 };
}

pub fn walk_tree(indent: usize, node: &Node) {
    let mut out = std::io::stdout().lock();
    write_tree(&mut out, indent, node);
}

fn write_tree(out: &mut impl std::io::Write, indent: usize, node: &Node) {
    if let NodeData::Text(data) = &node.data
        && data.content.chars().all(|ch| ch.is_ascii_whitespace())
    {
        return;
    }

    let _ = write!(out, "{}", " ".repeat(indent));
    let id = node.id;
    match &node.data {
        NodeData::Document(_) => {
            let _ = writeln!(out, "#Document {id}");
        }

        NodeData::Text(data) => {
            if data.content.chars().all(|ch| ch.is_ascii_whitespace()) {
                let _ = writeln!(out, "{id} #text: <whitespace>");
            } else {
                let content = data.content.trim();
                if content.len() > 10 {
                    if let Some((split_idx, _)) = content.char_indices().take(10).last() {
                        let _ = writeln!(
                            out,
                            "#text {id}: {}...",
                            content.split_at(split_idx).0.escape_default()
                        );
                    }
                } else {
                    let _ = writeln!(out, "#text {id}: {}", data.content.trim().escape_default());
                }
            }
        }

        NodeData::Comment { .. } => {
            let _ = writeln!(out, "<!-- COMMENT {id} -->");
        }

        NodeData::AnonymousBlock(_) => {
            let _ = writeln!(out, "{id} AnonymousBlock");
        }

        NodeData::Element(data) => {
            let _ = write!(out, "<{} {id}", data.name.local);
            for attr in data.attrs.iter() {
                let _ = write!(out, " {}=\"{}\"", attr.name.local, attr.value);
            }
            if node.children.is_empty() {
                let _ = writeln!(out, "/>");
            } else {
                let _ = writeln!(out, ">");
            }
        }
    }

    if !node.children.is_empty() {
        for child_id in &node.children {
            write_tree(out, indent + 2, node.with(*child_id));
        }

        if let NodeData::Element(data) = &node.data {
            let _ = writeln!(out, "{}</{}>", " ".repeat(indent), data.name.local);
        }
    }
}

/// Parse an SVG image.
#[cfg(feature = "svg")]
pub(crate) fn parse_svg_image(source: &[u8]) -> Result<crate::node::SvgImageData, usvg::Error> {
    let fontdb = if svg_may_contain_text(source) {
        Arc::clone(&*FONT_DB)
    } else {
        Arc::clone(&*EMPTY_FONT_DB)
    };
    let options = usvg::Options {
        fontdb,
        ..Default::default()
    };
    crate::node::SvgImageData::from_data(source, &options)
}

pub trait ToColorColor {
    /// Converts a color into the `AlphaColor<Srgb>` type from the `color` crate
    fn as_color_color(&self) -> Color;
}
impl ToColorColor for AbsoluteColor {
    fn as_color_color(&self) -> Color {
        Color::new(
            *self
                .to_color_space(style::color::ColorSpace::Srgb)
                .raw_components(),
        )
    }
}

#[cfg(all(test, feature = "svg"))]
mod svg_tests {
    use super::parse_svg_image;

    #[test]
    fn svg_without_xmlns_parses() {
        let src = br#"<svg viewBox="0 0 24 24"><path d="M0 0h24v24H0z"/></svg>"#;
        let svg = parse_svg_image(src).unwrap();
        assert!(!svg.tree.root().children().is_empty());
    }

    #[test]
    fn missing_height_is_computed_from_width_and_viewbox_ratio() {
        let src = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="200"><rect width="100%" height="100%" fill="green"/></svg>"#;
        let svg = parse_svg_image(src).unwrap();
        assert_eq!(svg.intrinsic_width(), Some(200.0));
        assert_eq!(svg.intrinsic_height(), None);
        assert_eq!(svg.viewbox_aspect_ratio(), Some(1.0));
        assert_eq!(svg.tree.size().width(), 200.0);
        assert_eq!(svg.intrinsic_size(), (200.0, 200.0));
    }

    #[test]
    fn viewbox_only_has_no_intrinsic_dimensions() {
        let src = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 485 58"></svg>"#;
        let svg = parse_svg_image(src).unwrap();
        assert_eq!(svg.intrinsic_width(), None);
        assert_eq!(svg.intrinsic_height(), None);
        // The aspect ratio is still available from the viewBox.
        assert!((svg.aspect_ratio() - (485.0 / 58.0)).abs() < 1e-3);
    }

    #[test]
    fn absolute_dimensions_are_intrinsic() {
        let src = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="16" viewBox="0 0 48 32"></svg>"#;
        let svg = parse_svg_image(src).unwrap();
        assert_eq!(svg.intrinsic_width(), Some(24.0));
        assert_eq!(svg.intrinsic_height(), Some(16.0));
    }

    #[test]
    fn percentage_dimensions_are_not_intrinsic() {
        let src = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100%" height="50%" viewBox="0 0 200 100"></svg>"#;
        let svg = parse_svg_image(src).unwrap();
        assert_eq!(svg.intrinsic_width(), None);
        assert_eq!(svg.intrinsic_height(), None);
    }

    #[test]
    fn unit_lengths_are_intrinsic() {
        let src = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24px" height="1.5em" viewBox="0 0 48 32"></svg>"#;
        let svg = parse_svg_image(src).unwrap();
        assert!(svg.intrinsic_width().is_some());
        assert!(svg.intrinsic_height().is_some());
    }

    #[test]
    fn non_numeric_dimensions_are_not_intrinsic() {
        let src = br#"<svg xmlns="http://www.w3.org/2000/svg" width="auto" height="foo" viewBox="0 0 200 100"></svg>"#;
        let svg = parse_svg_image(src).unwrap();
        assert_eq!(svg.intrinsic_width(), None);
        assert_eq!(svg.intrinsic_height(), None);
    }

    #[test]
    fn svg_text_detection_skips_plain_vector_icons() {
        assert!(!super::svg_may_contain_text(
            br#"<svg viewBox="0 0 24 24"><path d="M0 0h24v24H0z"/></svg>"#
        ));
        assert!(super::svg_may_contain_text(
            br#"<svg><text x="0" y="10">hi</text></svg>"#
        ));
        assert!(super::svg_may_contain_text(
            br#"<SVG><TEXT x="0" y="10">hi</TEXT></SVG>"#
        ));
        assert!(super::svg_may_contain_text(
            br##"<svg><textPath href="#p">hi</textPath></svg>"##
        ));
        assert!(super::svg_may_contain_text(
            br#"<svg xmlns:s="http://www.w3.org/2000/svg"><s:text>hi</s:text></svg>"#
        ));
        assert!(super::svg_may_contain_text(&[0x1f, 0x8b, 0x08, 0x00]));
        assert!(super::svg_may_contain_text(&[0xff, 0xfe, b'<', 0x00]));
        assert!(super::svg_may_contain_text(&[0xfe, 0xff, 0x00, b'<']));
        assert!(super::svg_may_contain_text(
            br#"<svg><image href="DATA:IMAGE/SVG+XML;base64,PHN2Zz48L3N2Zz4="/></svg>"#
        ));
    }
}

/// Creates a `markup5ever::QualName`.
/// Given a local name and an optional namespace
#[macro_export]
macro_rules! qual_name {
    ($local:tt $(, $ns:ident)?) => {
        $crate::QualName {
            prefix: None,
            ns: $crate::ns!($($ns)?),
            local: $crate::local_name!($local),
        }
    };
}

/// The number of lines `line-clamp` keeps visible in an inline layout, or `None` when the
/// property is unset or the content already fits within the limit.
#[must_use]
pub fn clamped_line_count(
    style: &style::properties::ComputedValues,
    layout: &parley::Layout<crate::node::TextBrush>,
) -> Option<usize> {
    let max_lines = max_clamped_lines(style)?;
    (line_count(layout) > max_lines).then_some(max_lines)
}

pub(crate) fn max_clamped_lines(style: &style::properties::ComputedValues) -> Option<usize> {
    let max_lines = style.get_box().line_clamp.max_lines.lines_value()?;
    Some(usize::try_from(max_lines.0).ok()?.max(1))
}

pub(crate) fn line_count(layout: &parley::Layout<crate::node::TextBrush>) -> usize {
    match layout.get(layout.len().wrapping_sub(1)) {
        Some(last) if last.text_range().is_empty() && last.items().next().is_none() => {
            layout.len() - 1
        }
        _ => layout.len(),
    }
}

pub fn inherited_clamp_line(node: &crate::Node) -> Option<usize> {
    let budget = node
        .element_data()?
        .inline_layout_data
        .as_ref()?
        .line_budget()?;
    let mut ancestor = node.parent;
    while let Some(ancestor_id) = ancestor {
        let ancestor_node = node.tree().get(ancestor_id)?;
        if ancestor_id == budget.container {
            let style = ancestor_node.primary_styles()?;
            return max_clamped_lines(&style).and(budget.lines.checked_sub(1));
        }
        ancestor = ancestor_node.parent;
    }
    None
}

pub const INLINE_EDGE_START: &str = "\u{2063}";
pub const INLINE_EDGE_END: &str = "\u{2060}";
pub const INLINE_MARGIN_START: &str = "\u{2064}";
pub const INLINE_MARGIN_END: &str = "\u{feff}";
pub const INLINE_BREAK: &str = "\u{200b}";

#[must_use]
pub fn is_bidi_control(ch: char) -> bool {
    matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[must_use]
pub fn is_inline_spacer(ch: char) -> bool {
    is_bidi_control(ch)
        || [
            INLINE_EDGE_START,
            INLINE_EDGE_END,
            INLINE_MARGIN_START,
            INLINE_MARGIN_END,
            INLINE_BREAK,
        ]
        .iter()
        .any(|spacer| spacer.contains(ch))
}

const LINE_BREAK_OVERRIDE_FN: fn(parley::LineBreakContext) -> Option<bool> = line_break_override;

pub(crate) static LINE_BREAK_OVERRIDE: &parley::LineBreakOverrideFn = &LINE_BREAK_OVERRIDE_FN;

fn line_break_override(context: parley::LineBreakContext) -> Option<bool> {
    if INLINE_BREAK.contains(context.before) {
        return Some(context.after != ' ' && !INLINE_BREAK.contains(context.after));
    }
    if is_inline_spacer(context.before) || is_inline_spacer(context.after) {
        return None;
    }
    parley::CHROMIUM_LINE_BREAK_OVERRIDE(context)
}

#[derive(Clone, Copy)]
pub struct InsetBasis {
    pub width: f32,
    pub height: Option<f32>,
    pub scale: f32,
}

#[must_use]
pub fn inline_relative_offset(
    style: &style::properties::ComputedValues,
    basis: InsetBasis,
) -> (f32, f32) {
    use style::values::computed::{CSSPixelLength, Inset};
    use style::values::generics::position::GenericInset;
    use stylo_taffy::CopyStyleGetters as _;
    if style.get_box().position != style::computed_values::position::T::Relative
        || style.get_box().display.is_contents()
    {
        return (0.0, 0.0);
    }
    let position = style.get_position();
    let resolve = |inset: &Inset, length: Option<f32>| match inset {
        GenericInset::LengthPercentage(value) => {
            let px = match length {
                Some(length) => value.resolve(CSSPixelLength::new(length)).px(),
                None => value.to_length()?.px(),
            };
            Some(stylo_taffy::layout_unit_px(px, basis.scale))
        }
        _ => None,
    };
    let width = Some(basis.width);
    let (left, right) = (
        resolve(&position.left, width),
        resolve(&position.right, width),
    );
    let offset_x = if style.clone_direction() == style::computed_values::direction::T::Rtl {
        right.map(|value| -value).or(left)
    } else {
        left.or(right.map(|value| -value))
    };
    let offset_y = resolve(&position.top, basis.height)
        .or(resolve(&position.bottom, basis.height).map(|value| -value));
    (offset_x.unwrap_or(0.0), offset_y.unwrap_or(0.0))
}

#[must_use]
pub fn inline_box_is_decorated(style: &style::properties::ComputedValues) -> bool {
    let border = style.get_border();
    let padding = style.get_padding();
    let has_border = [
        (border.border_top_style, &border.border_top_width),
        (border.border_right_style, &border.border_right_width),
        (border.border_bottom_style, &border.border_bottom_width),
        (border.border_left_style, &border.border_left_width),
    ]
    .iter()
    .any(|(line, width)| !line.none_or_hidden() && width.0.to_f32_px() > 0.0);
    let has_padding = [
        &padding.padding_top,
        &padding.padding_right,
        &padding.padding_bottom,
        &padding.padding_left,
    ]
    .iter()
    .any(|value| !style::Zero::is_zero(&value.0));
    let has_radius = [
        &border.border_top_left_radius,
        &border.border_top_right_radius,
        &border.border_bottom_right_radius,
        &border.border_bottom_left_radius,
    ]
    .iter()
    .any(|radius| {
        !style::Zero::is_zero(&radius.0.width.0) && !style::Zero::is_zero(&radius.0.height.0)
    });
    let has_image = style
        .get_background()
        .background_image
        .0
        .iter()
        .any(|image| !matches!(image, style::values::generics::image::GenericImage::None));
    let outline = style.get_outline();
    let has_outline = match outline.outline_style {
        style::values::computed::OutlineStyle::Auto => false,
        style::values::computed::OutlineStyle::BorderStyle(line) => {
            !line.none_or_hidden() && outline.outline_width.0.to_f32_px() > 0.0
        }
    };
    let has_shadow = !style.get_effects().box_shadow.0.is_empty();
    has_border || has_padding || has_radius || has_image || has_outline || has_shadow
}

pub(crate) fn inline_box_paints(style: &style::properties::ComputedValues) -> bool {
    use stylo_taffy::CopyStyleGetters;
    inline_box_is_decorated(style)
        || style
            .get_background()
            .background_color
            .resolve_to_absolute(&style.clone_color())
            .alpha
            > 0.0
}

pub(crate) fn inline_box_has_fragment(style: &style::properties::ComputedValues) -> bool {
    use style::values::generics::length::GenericMargin;
    let margins = style.get_margin();
    let has_margin = [
        &margins.margin_top,
        &margins.margin_right,
        &margins.margin_bottom,
        &margins.margin_left,
    ]
    .iter()
    .any(|margin| match margin {
        GenericMargin::LengthPercentage(value) => !style::Zero::is_zero(value),
        _ => false,
    });
    has_margin || inline_box_paints(style)
}

#[must_use]
pub fn clamp_hides_lines(style: &style::properties::ComputedValues) -> bool {
    let style_box = style.get_box();
    !style_box.line_clamp.webkit_legacy
        || style_box.overflow_y != style::values::computed::Overflow::Visible
}

pub(crate) struct InlineSide {
    pub(crate) margin: f32,
    pub(crate) inset: f32,
    pub(crate) has_percent_margin: bool,
}

pub(crate) fn inline_side(
    style: &style::properties::ComputedValues,
    side: style::logical_geometry::PhysicalSide,
    basis: f32,
    scale: f32,
) -> InlineSide {
    use style::logical_geometry::PhysicalSide;
    use style::values::computed::CSSPixelLength;
    use style::values::generics::length::GenericMargin;

    let basis = CSSPixelLength::new(basis);
    let margins = style.get_margin();
    let border = style.get_border();
    let paddings = style.get_padding();
    let (margin, width, line, padding) = match side {
        PhysicalSide::Top => (
            &margins.margin_top,
            &border.border_top_width,
            border.border_top_style,
            &paddings.padding_top,
        ),
        PhysicalSide::Right => (
            &margins.margin_right,
            &border.border_right_width,
            border.border_right_style,
            &paddings.padding_right,
        ),
        PhysicalSide::Bottom => (
            &margins.margin_bottom,
            &border.border_bottom_width,
            border.border_bottom_style,
            &paddings.padding_bottom,
        ),
        PhysicalSide::Left => (
            &margins.margin_left,
            &border.border_left_width,
            border.border_left_style,
            &paddings.padding_left,
        ),
    };
    let border_px = if line.none_or_hidden() {
        0.0
    } else {
        stylo_taffy::device_border_px(width.0.to_f32_px(), scale)
    };
    let (margin, has_percent_margin) = match margin {
        GenericMargin::LengthPercentage(value) => (
            stylo_taffy::layout_unit_px(value.resolve(basis).px(), scale),
            value.has_percentage(),
        ),
        _ => (0.0, false),
    };
    InlineSide {
        margin,
        inset: border_px + stylo_taffy::layout_unit_px(padding.0.resolve(basis).px(), scale),
        has_percent_margin,
    }
}

pub(crate) fn has_percent_padding(style: &style::properties::ComputedValues) -> bool {
    let padding = style.get_padding();
    [
        &padding.padding_top,
        &padding.padding_right,
        &padding.padding_bottom,
        &padding.padding_left,
    ]
    .iter()
    .any(|side| side.0.has_percentage())
}

#[derive(Clone, Copy)]
pub struct CloneInsets {
    pub start: f32,
    pub end: f32,
    pub margin_start: f32,
    pub margin_end: f32,
    pub is_rtl: bool,
}

impl CloneInsets {
    #[must_use]
    pub fn start(&self) -> f32 {
        self.start
    }

    #[must_use]
    pub fn end(&self) -> f32 {
        self.end
    }

    #[must_use]
    pub fn outer_start(&self) -> f32 {
        self.start + self.margin_start
    }

    #[must_use]
    pub fn outer_end(&self) -> f32 {
        self.end + self.margin_end
    }
}

pub fn inline_clone_insets(node: &Node, basis: f32) -> Option<CloneInsets> {
    use style::values::computed::BoxDecorationBreak;
    use style::values::specified::box_::{DisplayInside, DisplayOutside};
    use stylo_taffy::CopyStyleGetters as _;

    let style = node.primary_styles()?;
    let display = style.clone_display();
    if style.get_border().box_decoration_break != BoxDecorationBreak::Clone
        || display.outside() != DisplayOutside::Inline
        || display.inside() != DisplayInside::Flow
    {
        return None;
    }
    let scale = node.tree().device_scale();
    let writing_mode = style.writing_mode;
    let start = inline_side(
        &style,
        writing_mode.inline_start_physical_side(),
        basis,
        scale,
    );
    let end = inline_side(
        &style,
        writing_mode.inline_end_physical_side(),
        basis,
        scale,
    );
    let has_insets =
        start.inset > 0.0 || end.inset > 0.0 || start.margin != 0.0 || end.margin != 0.0;
    has_insets.then_some(CloneInsets {
        start: start.inset,
        end: end.inset,
        margin_start: start.margin,
        margin_end: end.margin,
        is_rtl: style.clone_direction() == style::computed_values::direction::T::Rtl,
    })
}
