//! Conversion functions from Stylo types to Parley types
use pageframe_traits::node_id::NodeId;
use std::borrow::Cow;

use style::values::computed::Length;

use crate::node::TextBrush;

// Module of type aliases so we can refer to stylo types with nicer names
pub(crate) mod stylo {
    pub(crate) use style::computed_values::direction::T as Direction;
    pub(crate) use style::computed_values::font_variant_caps::T as FontVariantCaps;
    pub(crate) use style::computed_values::font_variant_position::T as FontVariantPosition;
    pub(crate) use style::computed_values::text_wrap_mode::T as TextWrapMode;
    pub(crate) use style::computed_values::unicode_bidi::T as UnicodeBidi;
    pub(crate) use style::computed_values::white_space_collapse::T as WhiteSpaceCollapse;
    pub(crate) use style::properties::ComputedValues;
    pub(crate) use style::properties::style_structs::Font;
    pub(crate) use style::values::computed::AlignmentBaseline;
    pub(crate) use style::values::computed::BaselineShift;
    pub(crate) use style::values::computed::Hyphens;
    pub(crate) use style::values::computed::LineBreak;
    pub(crate) use style::values::computed::OverflowWrap;
    pub(crate) use style::values::computed::WordBreak;
    pub(crate) use style::values::computed::font::FontFeatureSettings;
    pub(crate) use style::values::computed::font::FontOpticalSizing;
    pub(crate) use style::values::computed::font::FontStyle;
    pub(crate) use style::values::computed::font::FontVariantEastAsian;
    pub(crate) use style::values::computed::font::FontVariantLigatures;
    pub(crate) use style::values::computed::font::FontVariantNumeric;
    pub(crate) use style::values::computed::font::FontWeight;
    pub(crate) use style::values::computed::font::FontWidth;
    pub(crate) use style::values::computed::font::GenericFontFamily;
    pub(crate) use style::values::computed::font::LineHeight;
    pub(crate) use style::values::computed::font::SingleFontFamily;
    pub(crate) use style::values::generics::box_::BaselineShiftKeyword;
    pub(crate) use style::values::specified::TextAlignKeyword;
    pub(crate) use style::values::specified::TextAlignLast;
}

pub(crate) mod parley {
    pub(crate) use parley::BaseDirection;
    pub(crate) use parley::FontFeature;
    pub(crate) use parley::FontVariation;
    pub(crate) use parley::fontique::QueryFamily;
    pub(crate) use parley::layout::Alignment;
    pub(crate) use parley::setting::*;
    pub(crate) use parley::style::*;
}

pub(crate) fn generic_font_family(input: stylo::GenericFontFamily) -> parley::GenericFamily {
    match input {
        stylo::GenericFontFamily::None | stylo::GenericFontFamily::SansSerif => {
            parley::GenericFamily::SansSerif
        }
        stylo::GenericFontFamily::Serif => parley::GenericFamily::Serif,
        stylo::GenericFontFamily::Monospace => parley::GenericFamily::Monospace,
        stylo::GenericFontFamily::Cursive => parley::GenericFamily::Cursive,
        stylo::GenericFontFamily::Fantasy => parley::GenericFamily::Fantasy,
        stylo::GenericFontFamily::SystemUi => parley::GenericFamily::SystemUi,
    }
}

pub(crate) fn query_font_family<'a>(
    input: &'a stylo::SingleFontFamily,
    locale: &str,
    initial: bool,
) -> parley::QueryFamily<'a> {
    match input {
        stylo::SingleFontFamily::FamilyName(name) => {
            'ret: {
                let name = name.name.as_str();

                // Legacy web compatibility
                #[cfg(target_vendor = "apple")]
                if name == "-apple-system" {
                    break 'ret parley::QueryFamily::Generic(parley::GenericFamily::SystemUi);
                }
                #[cfg(target_os = "macos")]
                if name == "BlinkMacSystemFont" {
                    break 'ret parley::QueryFamily::Generic(parley::GenericFamily::SystemUi);
                }

                break 'ret parley::QueryFamily::Named(name);
            }
        }
        stylo::SingleFontFamily::Generic(generic) => {
            let family = generic_font_family(*generic);
            crate::script_fallback::browser_generic_family(family, locale, initial).map_or(
                parley::QueryFamily::Generic(family),
                parley::QueryFamily::Named,
            )
        }
    }
}

pub(crate) fn font_weight(input: stylo::FontWeight) -> parley::FontWeight {
    parley::FontWeight::new(input.value())
}

pub(crate) fn font_width(input: stylo::FontWidth) -> parley::FontWidth {
    parley::FontWidth::from_percentage(input.0.to_float())
}

pub(crate) fn font_style(input: stylo::FontStyle) -> parley::FontStyle {
    match input {
        stylo::FontStyle::NORMAL => parley::FontStyle::Normal,
        stylo::FontStyle::ITALIC => parley::FontStyle::Italic,
        val => parley::FontStyle::Oblique(Some(val.oblique_degrees())),
    }
}

/// Converts `font-variation-settings`, adding an `opsz` axis value equal to the font size in CSS
/// pixels when `font-optical-sizing` is `auto` (as browsers do), unless `opsz` is set explicitly.
pub(crate) fn font_variations(
    font_styles: &stylo::Font,
    font_size: f32,
) -> Vec<parley::FontVariation> {
    const OPSZ: parley::Tag = parley::Tag::new(b"opsz");
    let settings = &font_styles.font_variation_settings.0;
    let auto_opsz = font_styles.font_optical_sizing == stylo::FontOpticalSizing::Auto
        && !settings
            .iter()
            .any(|setting| setting.tag.0.to_be_bytes() == *b"opsz");
    let mut variations = Vec::with_capacity(settings.len() + usize::from(auto_opsz));
    if auto_opsz {
        variations.push(parley::FontVariation {
            tag: OPSZ,
            value: font_size,
        });
    }
    variations.extend(settings.iter().map(|setting| parley::FontVariation {
        tag: parley::Tag::from_bytes(setting.tag.0.to_be_bytes()),
        value: setting.value,
    }));
    variations
}

#[inline]
fn feature(tag: [u8; 4], value: u16) -> parley::FontFeature {
    parley::FontFeature {
        tag: parley::Tag::from_bytes(tag),
        value,
    }
}

/// Convert the `font-feature-settings` property (low-level OpenType feature control)
/// into a list of Parley font features.
pub(crate) fn font_feature_settings(
    input: &stylo::FontFeatureSettings,
    out: &mut Vec<parley::FontFeature>,
) {
    out.extend(input.0.iter().map(|setting| parley::FontFeature {
        tag: parley::Tag::from_bytes(setting.tag.0.to_be_bytes()),
        value: u16::try_from(setting.value.clamp(0, i32::from(u16::MAX))).unwrap_or(0),
    }));
}

/// Map the `font-variant-ligatures` property to OpenType features.
pub(crate) fn font_variant_ligatures(
    input: stylo::FontVariantLigatures,
    out: &mut Vec<parley::FontFeature>,
) {
    use stylo::FontVariantLigatures as Ligatures;

    // `none` disables all optional ligature and contextual features.
    if input.contains(Ligatures::NONE) {
        out.push(feature(*b"liga", 0));
        out.push(feature(*b"clig", 0));
        out.push(feature(*b"dlig", 0));
        out.push(feature(*b"hlig", 0));
        out.push(feature(*b"calt", 0));
        return;
    }

    if input.contains(Ligatures::COMMON_LIGATURES) {
        out.push(feature(*b"liga", 1));
        out.push(feature(*b"clig", 1));
    } else if input.contains(Ligatures::NO_COMMON_LIGATURES) {
        out.push(feature(*b"liga", 0));
        out.push(feature(*b"clig", 0));
    }
    if input.contains(Ligatures::DISCRETIONARY_LIGATURES) {
        out.push(feature(*b"dlig", 1));
    } else if input.contains(Ligatures::NO_DISCRETIONARY_LIGATURES) {
        out.push(feature(*b"dlig", 0));
    }
    if input.contains(Ligatures::HISTORICAL_LIGATURES) {
        out.push(feature(*b"hlig", 1));
    } else if input.contains(Ligatures::NO_HISTORICAL_LIGATURES) {
        out.push(feature(*b"hlig", 0));
    }
    if input.contains(Ligatures::CONTEXTUAL) {
        out.push(feature(*b"calt", 1));
    } else if input.contains(Ligatures::NO_CONTEXTUAL) {
        out.push(feature(*b"calt", 0));
    }
}

/// Map the `font-variant-caps` property to OpenType features.
pub(crate) fn font_variant_caps(input: stylo::FontVariantCaps, out: &mut Vec<parley::FontFeature>) {
    match input {
        stylo::FontVariantCaps::Normal => {}
        stylo::FontVariantCaps::SmallCaps => out.push(feature(*b"smcp", 1)),
        stylo::FontVariantCaps::AllSmallCaps => {
            out.push(feature(*b"smcp", 1));
            out.push(feature(*b"c2sc", 1));
        }
        stylo::FontVariantCaps::PetiteCaps => out.push(feature(*b"pcap", 1)),
        stylo::FontVariantCaps::AllPetiteCaps => {
            out.push(feature(*b"pcap", 1));
            out.push(feature(*b"c2pc", 1));
        }
        stylo::FontVariantCaps::Unicase => out.push(feature(*b"unic", 1)),
        stylo::FontVariantCaps::TitlingCaps => out.push(feature(*b"titl", 1)),
    }
}

/// Map the `font-variant-position` property to OpenType features.
pub(crate) fn font_variant_position(
    input: stylo::FontVariantPosition,
    out: &mut Vec<parley::FontFeature>,
) {
    match input {
        stylo::FontVariantPosition::Normal => {}
        stylo::FontVariantPosition::Sub => out.push(feature(*b"subs", 1)),
        stylo::FontVariantPosition::Super => out.push(feature(*b"sups", 1)),
    }
}

/// Map the `font-variant-numeric` property to OpenType features.
pub(crate) fn font_variant_numeric(
    input: stylo::FontVariantNumeric,
    out: &mut Vec<parley::FontFeature>,
) {
    use stylo::FontVariantNumeric as Numeric;

    if input.contains(Numeric::LINING_NUMS) {
        out.push(feature(*b"lnum", 1));
    }
    if input.contains(Numeric::OLDSTYLE_NUMS) {
        out.push(feature(*b"onum", 1));
    }
    if input.contains(Numeric::PROPORTIONAL_NUMS) {
        out.push(feature(*b"pnum", 1));
    }
    if input.contains(Numeric::TABULAR_NUMS) {
        out.push(feature(*b"tnum", 1));
    }
    if input.contains(Numeric::DIAGONAL_FRACTIONS) {
        out.push(feature(*b"frac", 1));
    }
    if input.contains(Numeric::STACKED_FRACTIONS) {
        out.push(feature(*b"afrc", 1));
    }
    if input.contains(Numeric::ORDINAL) {
        out.push(feature(*b"ordn", 1));
    }
    if input.contains(Numeric::SLASHED_ZERO) {
        out.push(feature(*b"zero", 1));
    }
}

/// Map the `font-variant-east-asian` property to OpenType features.
pub(crate) fn font_variant_east_asian(
    input: stylo::FontVariantEastAsian,
    out: &mut Vec<parley::FontFeature>,
) {
    use stylo::FontVariantEastAsian as EastAsian;

    if input.contains(EastAsian::JIS78) {
        out.push(feature(*b"jp78", 1));
    }
    if input.contains(EastAsian::JIS83) {
        out.push(feature(*b"jp83", 1));
    }
    if input.contains(EastAsian::JIS90) {
        out.push(feature(*b"jp90", 1));
    }
    if input.contains(EastAsian::JIS04) {
        out.push(feature(*b"jp04", 1));
    }
    if input.contains(EastAsian::SIMPLIFIED) {
        out.push(feature(*b"smpl", 1));
    }
    if input.contains(EastAsian::TRADITIONAL) {
        out.push(feature(*b"trad", 1));
    }
    if input.contains(EastAsian::FULL_WIDTH) {
        out.push(feature(*b"fwid", 1));
    }
    if input.contains(EastAsian::PROPORTIONAL_WIDTH) {
        out.push(feature(*b"pwid", 1));
    }
    if input.contains(EastAsian::RUBY) {
        out.push(feature(*b"ruby", 1));
    }
}

/// Build the full list of OpenType font features for a computed font style.
///
/// Per the CSS Fonts feature precedence rules
/// (<https://drafts.csswg.org/css-fonts/#feature-precedence>), features implied by the
/// high-level `font-variant-*` properties are applied first, and the low-level
/// `font-feature-settings` property is applied last so that it takes precedence.
///
/// Parley stably sorts the feature list by tag and `HarfBuzz` applies the last of any
/// duplicate tags, so appending `font-feature-settings` after the `font-variant-*`
/// features gives it the higher precedence required by the spec.
pub(crate) fn font_features(font_styles: &stylo::Font) -> Vec<parley::FontFeature> {
    let mut features = Vec::new();

    self::font_variant_ligatures(font_styles.font_variant_ligatures, &mut features);
    self::font_variant_caps(font_styles.font_variant_caps, &mut features);
    self::font_variant_numeric(font_styles.font_variant_numeric, &mut features);
    self::font_variant_east_asian(font_styles.font_variant_east_asian, &mut features);
    self::font_variant_position(font_styles.font_variant_position, &mut features);

    self::font_feature_settings(&font_styles.font_feature_settings, &mut features);

    features.sort_by_key(|feature| feature.tag);
    features.dedup_by_key(|feature| feature.tag);

    features
}

pub(crate) fn base_direction(
    direction: stylo::Direction,
    unicode_bidi: stylo::UnicodeBidi,
) -> parley::BaseDirection {
    if unicode_bidi == stylo::UnicodeBidi::Plaintext {
        return parley::BaseDirection::Auto;
    }
    match direction {
        stylo::Direction::Ltr => parley::BaseDirection::Ltr,
        stylo::Direction::Rtl => parley::BaseDirection::Rtl,
    }
}

pub(crate) fn inline_bidi_controls(
    direction: stylo::Direction,
    unicode_bidi: stylo::UnicodeBidi,
) -> Option<(&'static str, &'static str)> {
    let is_rtl = direction == stylo::Direction::Rtl;
    let pick = |rtl: &'static str, ltr: &'static str| if is_rtl { rtl } else { ltr };
    match unicode_bidi {
        stylo::UnicodeBidi::Normal => None,
        stylo::UnicodeBidi::Embed => Some((pick("\u{202b}", "\u{202a}"), "\u{202c}")),
        stylo::UnicodeBidi::Isolate => Some((pick("\u{2067}", "\u{2066}"), "\u{2069}")),
        stylo::UnicodeBidi::BidiOverride => Some((pick("\u{202e}", "\u{202d}"), "\u{202c}")),
        stylo::UnicodeBidi::IsolateOverride => Some((
            pick("\u{2068}\u{202e}", "\u{2068}\u{202d}"),
            "\u{202c}\u{2069}",
        )),
        stylo::UnicodeBidi::Plaintext => Some(("\u{2068}", "\u{2069}")),
    }
}

pub(crate) fn block_bidi_override(
    direction: stylo::Direction,
    unicode_bidi: stylo::UnicodeBidi,
) -> Option<&'static str> {
    match unicode_bidi {
        stylo::UnicodeBidi::BidiOverride | stylo::UnicodeBidi::IsolateOverride => {
            Some(match direction {
                stylo::Direction::Rtl => "\u{202e}",
                stylo::Direction::Ltr => "\u{202d}",
            })
        }
        _ => None,
    }
}

pub(crate) fn text_align(input: stylo::TextAlignKeyword) -> parley::Alignment {
    match input {
        stylo::TextAlignKeyword::Start => parley::Alignment::Start,
        stylo::TextAlignKeyword::Left | stylo::TextAlignKeyword::MozLeft => parley::Alignment::Left,
        stylo::TextAlignKeyword::Right | stylo::TextAlignKeyword::MozRight => {
            parley::Alignment::Right
        }
        stylo::TextAlignKeyword::Center | stylo::TextAlignKeyword::MozCenter => {
            parley::Alignment::Center
        }
        stylo::TextAlignKeyword::Justify => parley::Alignment::Justify,
        stylo::TextAlignKeyword::End => parley::Alignment::End,
    }
}

/// Returns `None` for `text-align-last: auto`
pub(crate) fn text_align_last(input: stylo::TextAlignLast) -> Option<parley::Alignment> {
    match input {
        stylo::TextAlignLast::Auto => None,
        stylo::TextAlignLast::Start => Some(parley::Alignment::Start),
        stylo::TextAlignLast::End => Some(parley::Alignment::End),
        stylo::TextAlignLast::Left => Some(parley::Alignment::Left),
        stylo::TextAlignLast::Right => Some(parley::Alignment::Right),
        stylo::TextAlignLast::Center => Some(parley::Alignment::Center),
        stylo::TextAlignLast::Justify => Some(parley::Alignment::Justify),
    }
}

pub(crate) fn text_wrap_mode(input: stylo::TextWrapMode) -> parley::TextWrapMode {
    match input {
        stylo::TextWrapMode::Wrap => parley::TextWrapMode::Wrap,
        stylo::TextWrapMode::Nowrap => parley::TextWrapMode::NoWrap,
    }
}

pub(crate) fn white_space_collapse(input: stylo::WhiteSpaceCollapse) -> parley::WhiteSpaceCollapse {
    match input {
        stylo::WhiteSpaceCollapse::Collapse => parley::WhiteSpaceCollapse::Collapse,
        // Parley has no mode that preserves spaces but converts segment breaks to spaces
        stylo::WhiteSpaceCollapse::Preserve | stylo::WhiteSpaceCollapse::PreserveSpaces => {
            parley::WhiteSpaceCollapse::Preserve
        }
        stylo::WhiteSpaceCollapse::PreserveBreaks => parley::WhiteSpaceCollapse::PreserveBreaks,
        stylo::WhiteSpaceCollapse::BreakSpaces => parley::WhiteSpaceCollapse::BreakSpaces,
    }
}

fn upright_glyphs(writing_mode: style::logical_geometry::WritingMode) -> parley::UprightGlyphs {
    if !writing_mode.is_vertical() || writing_mode.is_sideways() {
        parley::UprightGlyphs::None
    } else if writing_mode.is_upright() {
        parley::UprightGlyphs::All
    } else {
        parley::UprightGlyphs::Mixed
    }
}

pub(crate) fn tab_size(
    input: style::values::computed::NonNegativeLengthOrNumber,
) -> parley::TabSize {
    match input {
        style::values::generics::length::GenericLengthOrNumber::Number(count) => {
            parley::TabSize::Spaces(count.0)
        }
        style::values::generics::length::GenericLengthOrNumber::Length(length) => {
            parley::TabSize::Length(length.0.px())
        }
    }
}

/// Map the css-inline-3 `alignment-baseline` and `baseline-shift` longhands (which Stylo
/// stores in place of the `vertical-align` shorthand) to Parley's `VerticalAlign`.
///
/// Percentages are resolved against the element's own `line-height`.
pub(crate) fn vertical_align(style: &stylo::ComputedValues) -> parley::VerticalAlign {
    let box_styles = style.get_box();
    let alignment = match box_styles.slow_clone_alignment_baseline() {
        stylo::AlignmentBaseline::Baseline => parley::AlignmentBaseline::Baseline,
        stylo::AlignmentBaseline::TextTop => parley::AlignmentBaseline::TextTop,
        stylo::AlignmentBaseline::TextBottom => parley::AlignmentBaseline::TextBottom,
        stylo::AlignmentBaseline::Middle => parley::AlignmentBaseline::Middle,
    };
    let shift = match box_styles.get_baseline_shift() {
        stylo::BaselineShift::Keyword(stylo::BaselineShiftKeyword::Sub) => {
            parley::BaselineShift::Sub
        }
        stylo::BaselineShift::Keyword(stylo::BaselineShiftKeyword::Super) => {
            parley::BaselineShift::Super
        }
        stylo::BaselineShift::Keyword(stylo::BaselineShiftKeyword::Top) => {
            parley::BaselineShift::Top
        }
        stylo::BaselineShift::Keyword(stylo::BaselineShiftKeyword::Bottom) => {
            parley::BaselineShift::Bottom
        }
        // TODO: `center` (align the aligned subtree's centre with the line box's centre) is not
        // representable in Parley yet. Approximate it with `middle`.
        stylo::BaselineShift::Keyword(stylo::BaselineShiftKeyword::Center) => {
            return parley::VerticalAlign::MIDDLE;
        }
        stylo::BaselineShift::Length(lp) => {
            let shift = if lp.has_percentage() {
                let font_styles = style.get_font();
                let font_size = font_styles.font_size.used_size.0.px();
                let line_height = match font_styles.line_height {
                    // TODO: `normal` resolves against the first available font's metrics, which
                    // aren't available here; 1.2 is the usual approximation.
                    stylo::LineHeight::Normal => font_size * 1.2,
                    stylo::LineHeight::Number(num) => font_size * num.0,
                    stylo::LineHeight::Length(value) => value.0.px(),
                };
                lp.resolve(Length::new(line_height)).px()
            } else {
                lp.resolve(Length::new(0.0)).px()
            };
            parley::BaselineShift::Length(shift)
        }
    };
    parley::VerticalAlign::new(alignment, shift)
}

fn family_name(
    family: &stylo::SingleFontFamily,
    font_styles: &stylo::Font,
) -> parley::FontFamilyName<'static> {
    match family {
        stylo::SingleFontFamily::FamilyName(name) => {
            let name = name.name.as_str();

            #[cfg(target_vendor = "apple")]
            if name == "-apple-system" {
                return parley::FontFamilyName::Generic(parley::GenericFamily::SystemUi);
            }
            #[cfg(target_os = "macos")]
            if name == "BlinkMacSystemFont" {
                return parley::FontFamilyName::Generic(parley::GenericFamily::SystemUi);
            }

            parley::FontFamilyName::Named(Cow::Owned(name.to_string()))
        }
        stylo::SingleFontFamily::Generic(generic) => {
            let family = generic_font_family(*generic);
            crate::script_fallback::browser_generic_family(
                family,
                &font_styles._x_lang.0,
                font_styles.font_family.is_initial,
            )
            .map_or(
                parley::FontFamilyName::Generic(family),
                parley::FontFamilyName::named,
            )
        }
    }
}

struct SpanScalars {
    font_size: f32,
    font_width: parley::FontWidth,
    font_style: parley::FontStyle,
    font_weight: parley::FontWeight,
    line_height: parley::LineHeight,
    vertical_align: parley::VerticalAlign,
    word_spacing: f32,
    letter_spacing: f32,
    word_break: parley::WordBreak,
    line_break: parley::LineBreak,
    overflow_wrap: parley::OverflowWrap,
    text_wrap_mode: parley::TextWrapMode,
    white_space_collapse: parley::WhiteSpaceCollapse,
    tab_size: parley::TabSize,
    upright_glyphs: parley::UprightGlyphs,
    hyphens: parley::Hyphens,
}

fn span_scalars(style: &stylo::ComputedValues) -> SpanScalars {
    let font_styles = style.get_font();
    let itext_styles = style.get_inherited_text();

    // Convert font size and line height
    let font_size = font_styles.font_size.used_size.0.px();
    let line_height = match font_styles.line_height {
        stylo::LineHeight::Normal => parley::LineHeight::NORMAL,
        stylo::LineHeight::Number(num) => parley::LineHeight::FontSizeRelative(num.0),
        stylo::LineHeight::Length(value) => parley::LineHeight::Absolute(value.0.px()),
    };

    let letter_spacing = itext_styles
        .letter_spacing
        .0
        .resolve(Length::new(font_size))
        .px();

    let word_spacing = itext_styles
        .word_spacing
        .resolve(Length::new(font_size))
        .px();

    // Wrapping and breaking
    let word_break = match itext_styles.word_break {
        stylo::WordBreak::Normal | stylo::WordBreak::BreakWord => parley::WordBreak::Normal,
        stylo::WordBreak::BreakAll => parley::WordBreak::BreakAll,
        stylo::WordBreak::KeepAll => parley::WordBreak::KeepAll,
    };
    let line_break = match itext_styles.line_break {
        stylo::LineBreak::Loose => parley::LineBreak::Loose,
        stylo::LineBreak::Normal => parley::LineBreak::Normal,
        stylo::LineBreak::Auto | stylo::LineBreak::Strict => parley::LineBreak::Strict,
        stylo::LineBreak::Anywhere => parley::LineBreak::Anywhere,
    };
    // `word-break: break-word` implies `overflow-wrap: anywhere`
    let overflow_wrap = match itext_styles.overflow_wrap {
        _ if itext_styles.word_break == stylo::WordBreak::BreakWord => {
            parley::OverflowWrap::Anywhere
        }
        stylo::OverflowWrap::Normal => parley::OverflowWrap::Normal,
        stylo::OverflowWrap::BreakWord => parley::OverflowWrap::BreakWord,
        stylo::OverflowWrap::Anywhere => parley::OverflowWrap::Anywhere,
    };

    SpanScalars {
        font_size,
        font_width: self::font_width(font_styles.font_width),
        font_style: self::font_style(font_styles.font_style),
        font_weight: self::font_weight(font_styles.font_weight),
        line_height,
        vertical_align: self::vertical_align(style),
        word_spacing,
        letter_spacing,
        word_break,
        line_break,
        overflow_wrap,
        text_wrap_mode: text_wrap_mode(itext_styles.text_wrap_mode),
        white_space_collapse: white_space_collapse(itext_styles.white_space_collapse),
        tab_size: tab_size(itext_styles.tab_size),
        upright_glyphs: upright_glyphs(style.writing_mode),
        hyphens: match itext_styles.hyphens {
            stylo::Hyphens::Manual | stylo::Hyphens::Auto => parley::Hyphens::Manual,
            stylo::Hyphens::None => parley::Hyphens::None,
        },
    }
}

pub(crate) fn style(
    span_id: NodeId,
    style: &stylo::ComputedValues,
) -> parley::TextStyle<'static, 'static, TextBrush> {
    let font_styles = style.get_font();
    let scalars = span_scalars(style);

    let font_variations = self::font_variations(font_styles, scalars.font_size);
    let font_features = self::font_features(font_styles);

    let locale = parley::Language::parse(&font_styles._x_lang.0).ok();
    let families: Vec<_> = font_styles
        .font_family
        .families
        .list
        .iter()
        .flat_map(|family| {
            let substitutes = crate::script_fallback::metric_compatible_substitutes(family);
            std::iter::once(family_name(family, font_styles))
                .chain(substitutes.into_iter().map(parley::FontFamilyName::named))
        })
        .collect();

    parley::TextStyle {
        font_family: parley::FontFamily::List(Cow::Owned(families)),
        font_size: scalars.font_size,
        font_width: scalars.font_width,
        font_style: scalars.font_style,
        font_weight: scalars.font_weight,
        font_variations: parley::FontVariations::List(Cow::Owned(font_variations)),
        font_features: parley::FontFeatures::List(Cow::Owned(font_features)),
        locale,
        line_height: scalars.line_height,
        vertical_align: scalars.vertical_align,
        word_spacing: scalars.word_spacing,
        letter_spacing: scalars.letter_spacing,
        text_wrap_mode: scalars.text_wrap_mode,
        white_space_collapse: scalars.white_space_collapse,
        tab_size: scalars.tab_size,
        upright_glyphs: scalars.upright_glyphs,
        inline_edge: None,
        hyphens: scalars.hyphens,
        overflow_wrap: scalars.overflow_wrap,
        word_break: scalars.word_break,
        line_break: scalars.line_break,

        // Contains NodeId
        brush: TextBrush::from_id(span_id),

        // We avoid sending these styles through Parley because they don't affect layout
        // and handling them separately allows us to update them without rebuilding the Parley layout.
        //
        // Instead of setting them here we pass the NodeId in the `brush` field and use that to read these
        // styles lazily when rendering.
        has_underline: false,
        underline_offset: None,
        underline_size: None,
        underline_brush: None,
        has_strikethrough: false,
        strikethrough_offset: None,
        strikethrough_size: None,
        strikethrough_brush: None,
    }
}

const SPAN_MODIFICATION_LEN: usize = 26;

pub(crate) fn style_modification(
    span_id: NodeId,
    style: &stylo::ComputedValues,
) -> [parley::StyleProperty<'static, TextBrush>; SPAN_MODIFICATION_LEN] {
    use parley::StyleProperty as Prop;

    let scalars = span_scalars(style);
    [
        Prop::FontSize(scalars.font_size),
        Prop::FontWidth(scalars.font_width),
        Prop::FontStyle(scalars.font_style),
        Prop::FontWeight(scalars.font_weight),
        Prop::Brush(TextBrush::from_id(span_id)),
        Prop::Underline(false),
        Prop::UnderlineOffset(None),
        Prop::UnderlineSize(None),
        Prop::UnderlineBrush(None),
        Prop::Strikethrough(false),
        Prop::StrikethroughOffset(None),
        Prop::StrikethroughSize(None),
        Prop::StrikethroughBrush(None),
        Prop::LineHeight(scalars.line_height),
        Prop::VerticalAlign(scalars.vertical_align),
        Prop::WordSpacing(scalars.word_spacing),
        Prop::LetterSpacing(scalars.letter_spacing),
        Prop::WordBreak(scalars.word_break),
        Prop::LineBreak(scalars.line_break),
        Prop::OverflowWrap(scalars.overflow_wrap),
        Prop::TextWrapMode(scalars.text_wrap_mode),
        Prop::WhiteSpaceCollapse(scalars.white_space_collapse),
        Prop::TabSize(scalars.tab_size),
        Prop::UprightGlyphs(scalars.upright_glyphs),
        Prop::InlineEdge(None),
        Prop::Hyphens(scalars.hyphens),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use style::values::generics::font::{FeatureTagValue, FontSettings, FontTag};

    /// Collect the (tag, value) pairs from a feature list for easy assertions.
    fn pairs(features: &[parley::FontFeature]) -> Vec<([u8; 4], u16)> {
        features
            .iter()
            .map(|feat| (feat.tag.to_bytes(), feat.value))
            .collect()
    }

    fn feature_settings(tags: &[(&[u8; 4], i32)]) -> stylo::FontFeatureSettings {
        FontSettings(
            tags.iter()
                .map(|(tag, value)| FeatureTagValue {
                    tag: FontTag(u32::from_be_bytes(**tag)),
                    value: *value,
                })
                .collect(),
        )
    }

    #[test]
    fn ligatures_none_disables_all() {
        let mut out = Vec::new();
        font_variant_ligatures(stylo::FontVariantLigatures::NONE, &mut out);
        assert_eq!(
            pairs(&out),
            vec![
                (*b"liga", 0),
                (*b"clig", 0),
                (*b"dlig", 0),
                (*b"hlig", 0),
                (*b"calt", 0),
            ]
        );
    }

    #[test]
    fn ligatures_normal_emits_nothing() {
        let mut out = Vec::new();
        font_variant_ligatures(stylo::FontVariantLigatures::NORMAL, &mut out);
        assert_eq!(out, []);
    }

    #[test]
    fn ligatures_mixed_toggles() {
        let mut out = Vec::new();
        let input = stylo::FontVariantLigatures::COMMON_LIGATURES
            | stylo::FontVariantLigatures::NO_DISCRETIONARY_LIGATURES
            | stylo::FontVariantLigatures::HISTORICAL_LIGATURES;
        font_variant_ligatures(input, &mut out);
        assert_eq!(
            pairs(&out),
            vec![(*b"liga", 1), (*b"clig", 1), (*b"dlig", 0), (*b"hlig", 1)]
        );
    }

    #[test]
    fn caps_small_caps() {
        let mut out = Vec::new();
        font_variant_caps(stylo::FontVariantCaps::SmallCaps, &mut out);
        assert_eq!(pairs(&out), vec![(*b"smcp", 1)]);

        let mut out = Vec::new();
        font_variant_caps(stylo::FontVariantCaps::Normal, &mut out);
        assert_eq!(out, []);
    }

    #[test]
    fn position_sub_and_super() {
        let mut out = Vec::new();
        font_variant_position(stylo::FontVariantPosition::Sub, &mut out);
        assert_eq!(pairs(&out), vec![(*b"subs", 1)]);

        let mut out = Vec::new();
        font_variant_position(stylo::FontVariantPosition::Super, &mut out);
        assert_eq!(pairs(&out), vec![(*b"sups", 1)]);
    }

    #[test]
    fn numeric_features() {
        let mut out = Vec::new();
        let input = stylo::FontVariantNumeric::OLDSTYLE_NUMS
            | stylo::FontVariantNumeric::TABULAR_NUMS
            | stylo::FontVariantNumeric::SLASHED_ZERO;
        font_variant_numeric(input, &mut out);
        assert_eq!(
            pairs(&out),
            vec![(*b"onum", 1), (*b"tnum", 1), (*b"zero", 1)]
        );
    }

    #[test]
    fn east_asian_features() {
        let mut out = Vec::new();
        let input =
            stylo::FontVariantEastAsian::JIS04 | stylo::FontVariantEastAsian::PROPORTIONAL_WIDTH;
        font_variant_east_asian(input, &mut out);
        assert_eq!(pairs(&out), vec![(*b"jp04", 1), (*b"pwid", 1)]);
    }

    #[test]
    fn feature_settings_map_directly() {
        let mut out = Vec::new();
        font_feature_settings(&feature_settings(&[(b"smcp", 1), (b"tnum", 0)]), &mut out);
        assert_eq!(pairs(&out), vec![(*b"smcp", 1), (*b"tnum", 0)]);
    }

    /// `font-feature-settings` has a higher precedence than the `font-variant-*`
    /// properties, so its entries must be appended *after* the variant-derived ones.
    /// Parley stably sorts by tag and `HarfBuzz` applies the last of any duplicate tags,
    /// so the trailing `font-feature-settings` value wins.
    #[test]
    fn feature_settings_override_variant_features() {
        let mut out = Vec::new();
        // font-variant-numeric: tabular-nums => tnum=1
        font_variant_numeric(stylo::FontVariantNumeric::TABULAR_NUMS, &mut out);
        // font-feature-settings: "tnum" 0 (should override the variant)
        font_feature_settings(&feature_settings(&[(b"tnum", 0)]), &mut out);

        let flat = pairs(&out);
        // Both are present, and the feature-settings value comes last.
        assert_eq!(flat, vec![(*b"tnum", 1), (*b"tnum", 0)]);
        let last_tnum = flat
            .iter()
            .rev()
            .find(|(tag, _)| tag == b"tnum")
            .expect("tnum feature present");
        assert_eq!(last_tnum.1, 0);
    }

    #[test]
    fn unicode_bidi_maps_to_the_css_control_codes() {
        let rtl = stylo::Direction::Rtl;
        let ltr = stylo::Direction::Ltr;
        let controls = inline_bidi_controls;
        assert_eq!(controls(rtl, stylo::UnicodeBidi::Normal), None);
        assert_eq!(
            controls(ltr, stylo::UnicodeBidi::Embed),
            Some(("\u{202a}", "\u{202c}"))
        );
        assert_eq!(
            controls(rtl, stylo::UnicodeBidi::Isolate),
            Some(("\u{2067}", "\u{2069}"))
        );
        assert_eq!(
            controls(rtl, stylo::UnicodeBidi::BidiOverride),
            Some(("\u{202e}", "\u{202c}"))
        );
        assert_eq!(
            controls(ltr, stylo::UnicodeBidi::IsolateOverride),
            Some(("\u{2068}\u{202d}", "\u{202c}\u{2069}"))
        );
        assert_eq!(
            controls(rtl, stylo::UnicodeBidi::Plaintext),
            Some(("\u{2068}", "\u{2069}"))
        );
        assert_eq!(block_bidi_override(rtl, stylo::UnicodeBidi::Isolate), None);
        assert_eq!(
            block_bidi_override(rtl, stylo::UnicodeBidi::BidiOverride),
            Some("\u{202e}")
        );
        assert_eq!(
            block_bidi_override(ltr, stylo::UnicodeBidi::IsolateOverride),
            Some("\u{202d}")
        );
    }
}
