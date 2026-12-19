//! Conversion functions from Stylo computed style types to Taffy equivalents

/// Private module of type aliases so we can refer to stylo types with nicer names
pub(crate) mod stylo {
    pub(crate) use style::Atom;
    pub(crate) use style::computed_values::border_collapse::T as BorderCollapse;
    pub(crate) use style::logical_geometry::WritingMode;
    pub(crate) use style::properties::ComputedValues;
    pub(crate) use style::properties::generated::longhands::box_sizing::computed_value::T as BoxSizing;
    pub(crate) use style::properties::generated::longhands::direction::computed_value::T as Direction;
    pub(crate) use style::properties::longhands::aspect_ratio::computed_value::T as AspectRatio;
    pub(crate) use style::properties::longhands::position::computed_value::T as Position;
    pub(crate) use style::values::computed::CSSPixelLength;
    pub(crate) use style::values::computed::length_percentage::CalcLengthPercentage;
    pub(crate) use style::values::computed::length_percentage::Unpacked as UnpackedLengthPercentage;
    pub(crate) use style::values::computed::{
        BorderSideWidth, Contain, LengthPercentage, Percentage,
    };
    pub(crate) use style::values::generics::NonNegative;
    pub(crate) use style::values::generics::length::{
        GenericLengthPercentageOrNormal, GenericMargin, GenericMaxSize, GenericSize,
    };
    pub(crate) use style::values::generics::position::{Inset as GenericInset, PreferredRatio};
    pub(crate) use style::values::specified::align::{AlignFlags, ContentDistribution};
    pub(crate) use style::values::specified::border::BorderStyle;
    pub(crate) use style::values::specified::box_::{
        Display, DisplayInside, DisplayOutside, Overflow,
    };
    pub(crate) use style::values::specified::position::GridTemplateAreas;
    pub(crate) use style::values::specified::position::NamedArea;
    pub(crate) use style_atoms::atom;
    pub(crate) type MarginVal = GenericMargin<LengthPercentage>;
    pub(crate) type InsetVal = GenericInset<Percentage, LengthPercentage>;
    pub(crate) type Size = GenericSize<NonNegative<LengthPercentage>>;
    pub(crate) type MaxSize = GenericMaxSize<NonNegative<LengthPercentage>>;

    pub(crate) type Gap = GenericLengthPercentageOrNormal<NonNegative<LengthPercentage>>;

    #[cfg(feature = "floats")]
    pub(crate) use style::values::computed::{Clear, Float};

    #[cfg(feature = "flexbox")]
    pub(crate) use style::{
        computed_values::{flex_direction::T as FlexDirection, flex_wrap::T as FlexWrap},
        values::generics::flex::GenericFlexBasis,
    };
    #[cfg(feature = "flexbox")]
    pub(crate) type FlexBasis = GenericFlexBasis<Size>;

    #[cfg(feature = "block")]
    pub(crate) use style::values::computed::text::TextAlign;
    #[cfg(feature = "block")]
    pub(crate) use style::values::computed::{AlignmentBaseline, BaselineShift};
    #[cfg(feature = "block")]
    pub(crate) use style::values::generics::box_::BaselineShiftKeyword;
    #[cfg(feature = "grid")]
    pub(crate) use style::{
        computed_values::grid_auto_flow::T as GridAutoFlow,
        values::{
            computed::{GridLine, GridTemplateComponent, ImplicitGridTracks},
            generics::grid::{RepeatCount, TrackBreadth, TrackListValue, TrackSize},
            specified::GenericGridTemplateComponent,
        },
    };
}

use crate::CopyStyleGetters;
use stylo::Atom;
use taffy::CompactLength;
use taffy::style_helpers::{TaffyAuto, TaffyFitContent, TaffyZero, length, percent};

#[inline]
#[cfg(any(feature = "flexbox", feature = "grid"))]
pub(crate) fn saturating_i16(input: i32) -> i16 {
    i16::try_from(input).unwrap_or(if input < 0 { i16::MIN } else { i16::MAX })
}

#[inline]
#[cfg(any(feature = "flexbox", feature = "grid"))]
/// Clamps unsigned counts to the nonnegative i16 range.
pub(crate) fn saturating_u16<T: Ord + From<u16> + TryInto<i32>>(input: T) -> u16 {
    let input = input.max(u16::MIN.into()).try_into().unwrap_or(i32::MAX);
    u16::try_from(saturating_i16(input)).unwrap_or(0)
}

#[inline]
#[must_use]
pub fn length_percentage(val: &stylo::LengthPercentage) -> taffy::LengthPercentage {
    match val.unpack() {
        stylo::UnpackedLengthPercentage::Calc(calc_ptr) => {
            let val = CompactLength::calc(
                std::ptr::from_ref::<stylo::CalcLengthPercentage>(calc_ptr).cast::<()>(),
            );
            // SAFETY: calc is a valid value for LengthPercentage
            unsafe { taffy::LengthPercentage::from_raw(val) }
        }
        stylo::UnpackedLengthPercentage::Length(len) => length(len.px()),
        stylo::UnpackedLengthPercentage::Percentage(percentage) => percent(percentage.0),
    }
}

#[inline]
#[must_use]
pub fn dimension(val: &stylo::Size) -> taffy::Dimension {
    match val {
        stylo::Size::LengthPercentage(val) => length_percentage(&val.0).into(),
        stylo::Size::Auto => taffy::Dimension::AUTO,

        stylo::Size::MaxContent => taffy::Dimension::max_content(),
        stylo::Size::MinContent => taffy::Dimension::min_content(),
        stylo::Size::FitContent => taffy::Dimension::fit_content(),
        stylo::Size::FitContentFunction(val) => match val.0.unpack() {
            stylo::UnpackedLengthPercentage::Length(len) => {
                taffy::Dimension::fit_content_px(len.px())
            }
            stylo::UnpackedLengthPercentage::Percentage(percentage) => {
                taffy::Dimension::fit_content_percent(percentage.0)
            }
            stylo::UnpackedLengthPercentage::Calc(calc_ptr) => taffy::Dimension::fit_content_calc(
                std::ptr::from_ref::<stylo::CalcLengthPercentage>(calc_ptr).cast::<()>(),
            ),
        },

        stylo::Size::Stretch | stylo::Size::WebkitFillAvailable => taffy::Dimension::stretch(),

        // Anchor positioning will be flagged off for time being
        stylo::Size::AnchorSizeFunction(_) | stylo::Size::AnchorContainingCalcFunction(_) => {
            unreachable!()
        }
    }
}

#[inline]
#[must_use]
pub fn min_size(val: &stylo::Size) -> taffy::LengthPercentageAuto {
    match val {
        stylo::Size::LengthPercentage(val) => length_percentage(&val.0).into(),

        // Sizing keywords are not supported for min/max size properties in Taffy
        stylo::Size::Auto
        | stylo::Size::MaxContent
        | stylo::Size::MinContent
        | stylo::Size::FitContent
        | stylo::Size::FitContentFunction(_)
        | stylo::Size::Stretch
        | stylo::Size::WebkitFillAvailable => taffy::LengthPercentageAuto::AUTO,

        // Anchor positioning will be flagged off for time being
        stylo::Size::AnchorSizeFunction(_) | stylo::Size::AnchorContainingCalcFunction(_) => {
            unreachable!()
        }
    }
}

#[inline]
#[must_use]
pub fn max_size(val: &stylo::MaxSize) -> taffy::LengthPercentageAuto {
    match val {
        stylo::MaxSize::LengthPercentage(val) => length_percentage(&val.0).into(),

        // Sizing keywords are not supported for min/max size properties in Taffy
        stylo::MaxSize::None
        | stylo::MaxSize::MaxContent
        | stylo::MaxSize::MinContent
        | stylo::MaxSize::FitContent
        | stylo::MaxSize::FitContentFunction(_)
        | stylo::MaxSize::Stretch
        | stylo::MaxSize::WebkitFillAvailable => taffy::LengthPercentageAuto::AUTO,

        // Anchor positioning will be flagged off for time being
        stylo::MaxSize::AnchorSizeFunction(_) | stylo::MaxSize::AnchorContainingCalcFunction(_) => {
            unreachable!()
        }
    }
}

#[inline]
#[must_use]
pub fn margin(val: &stylo::MarginVal) -> taffy::LengthPercentageAuto {
    match val {
        stylo::MarginVal::Auto => taffy::LengthPercentageAuto::AUTO,
        stylo::MarginVal::LengthPercentage(val) => length_percentage(val).into(),

        // Anchor positioning will be flagged off for time being
        stylo::MarginVal::AnchorSizeFunction(_)
        | stylo::MarginVal::AnchorContainingCalcFunction(_) => unreachable!(),
    }
}

#[must_use]
pub fn layout_unit_px(px: f32, scale: f32) -> f32 {
    if px == 0.0 || !px.is_finite() || !scale.is_finite() || scale <= 0.0 {
        return px;
    }
    let steps = scale * 64.0;
    let units = px * steps;
    if !units.is_finite() {
        return px;
    }
    let slack = units.abs() * 4.0 * f32::EPSILON;
    (units.abs() + slack).floor().copysign(units) / steps
}

pub trait InLayoutUnits: Sized {
    #[must_use]
    fn in_layout_units(self, scale: f32) -> Self;
}

impl InLayoutUnits for taffy::LengthPercentage {
    fn in_layout_units(self, scale: f32) -> Self {
        let raw = self.into_raw();
        if raw.tag() == CompactLength::LENGTH_TAG {
            Self::length(layout_unit_px(raw.value(), scale))
        } else {
            self
        }
    }
}

impl InLayoutUnits for taffy::LengthPercentageAuto {
    fn in_layout_units(self, scale: f32) -> Self {
        let raw = self.into_raw();
        if raw.tag() == CompactLength::LENGTH_TAG {
            Self::length(layout_unit_px(raw.value(), scale))
        } else {
            self
        }
    }
}

impl InLayoutUnits for taffy::Dimension {
    fn in_layout_units(self, scale: f32) -> Self {
        let raw = self.into_raw();
        if raw.tag() == CompactLength::LENGTH_TAG {
            Self::length(layout_unit_px(raw.value(), scale))
        } else {
            self
        }
    }
}

#[must_use]
pub fn device_border_px(px: f32, scale: f32) -> f32 {
    if px <= 0.0 || !scale.is_finite() || scale <= 0.0 {
        return px;
    }
    (px * scale).round().max(1.0) / scale
}

#[inline]
#[must_use]
pub fn border(
    width: &stylo::BorderSideWidth,
    style: stylo::BorderStyle,
    scale: f32,
) -> taffy::LengthPercentage {
    if style.none_or_hidden() {
        return taffy::style_helpers::zero();
    }
    taffy::style_helpers::length(device_border_px(width.0.to_f32_px(), scale))
}

#[must_use]
pub fn is_table_cell(style: &stylo::ComputedValues) -> bool {
    style.clone_display().inside() == stylo::DisplayInside::TableCell
}

#[must_use]
pub fn is_collapsed_cell(style: &stylo::ComputedValues) -> bool {
    is_table_cell(style) && style.clone_border_collapse() == stylo::BorderCollapse::Collapse
}

#[inline]
#[must_use]
pub fn inset(val: &stylo::InsetVal) -> taffy::LengthPercentageAuto {
    match val {
        stylo::InsetVal::Auto => taffy::LengthPercentageAuto::AUTO,
        stylo::InsetVal::LengthPercentage(val) => length_percentage(val).into(),

        // Anchor positioning will be flagged off for time being
        stylo::InsetVal::AnchorSizeFunction(_)
        | stylo::InsetVal::AnchorFunction(_)
        | stylo::InsetVal::AnchorContainingCalcFunction(_) => unreachable!(),
    }
}

#[inline]
#[must_use]
pub fn button_input_display(input: stylo::Display) -> stylo::Display {
    match input.outside() {
        stylo::DisplayOutside::None => input,
        stylo::DisplayOutside::Inline => stylo::Display::InlineBlock,
        _ => stylo::Display::Block,
    }
}

#[inline]
#[must_use]
pub fn is_block(input: stylo::Display) -> bool {
    self::display(input) == taffy::Display::Block
}

#[inline]
#[must_use]
pub fn is_table(input: stylo::Display) -> bool {
    matches!(input.inside(), stylo::DisplayInside::Table)
}

#[inline]
#[must_use]
pub fn display(input: stylo::Display) -> taffy::Display {
    let mut display = match input.inside() {
        stylo::DisplayInside::None => taffy::Display::None,
        #[cfg(feature = "flexbox")]
        stylo::DisplayInside::Flex => taffy::Display::Flex,
        #[cfg(feature = "grid")]
        stylo::DisplayInside::Grid => taffy::Display::Grid,
        #[cfg(feature = "block")]
        stylo::DisplayInside::Flow => taffy::Display::Block,
        #[cfg(feature = "block")]
        stylo::DisplayInside::FlowRoot => taffy::Display::FlowRoot,
        #[cfg(feature = "block")]
        stylo::DisplayInside::TableCell => taffy::Display::Block,
        // TODO: Support display:contents in Taffy
        // TODO: Support table layout in Taffy
        #[cfg(feature = "grid")]
        stylo::DisplayInside::Table => taffy::Display::Grid,
        _ => {
            // println!("FALLBACK {:?} {:?}", input.inside(), input.outside());
            taffy::Display::DEFAULT
        }
    };

    match input.outside() {
        // This is probably redundant as I suspect display.inside() is always None
        // when display.outside() is None.
        stylo::DisplayOutside::None => display = taffy::Display::None,

        // TODO: Support flow and table layout
        stylo::DisplayOutside::Inline
        | stylo::DisplayOutside::Block
        | stylo::DisplayOutside::TableCaption
        | stylo::DisplayOutside::InternalTable => {}
    }

    display
}

#[inline]
#[must_use]
pub fn box_generation_mode(input: stylo::Display) -> taffy::BoxGenerationMode {
    match input.inside() {
        stylo::DisplayInside::None => taffy::BoxGenerationMode::None,
        // stylo::DisplayInside::Contents => display = taffy::BoxGenerationMode::Contents,
        _ => taffy::BoxGenerationMode::Normal,
    }
}

#[inline]
#[must_use]
pub fn box_sizing(input: stylo::BoxSizing) -> taffy::BoxSizing {
    match input {
        stylo::BoxSizing::BorderBox => taffy::BoxSizing::BorderBox,
        stylo::BoxSizing::ContentBox => taffy::BoxSizing::ContentBox,
    }
}

/// Resolve a `calc()` length-percentage (as stored in a [`taffy::LengthPercentage`] created by
/// [`length_percentage`]) against `parent_size`.
#[inline]
#[must_use]
pub fn resolve_calc_value(calc_ptr: *const (), parent_size: f32) -> f32 {
    // SAFETY: `calc_ptr` is produced from a `&stylo::CalcLengthPercentage` reference in
    // `length_percentage` or `dimension`, which remains alive for the duration of layout.
    let calc = unsafe { &*calc_ptr.cast::<stylo::CalcLengthPercentage>() };
    calc.resolve(stylo::CSSPixelLength::new(parent_size)).px()
}

/// Convert the inset properties to a Taffy `Rect`. Insets have no effect on
/// `position: static` boxes, so they are reported as `auto` in that case.
#[must_use]
pub fn inset_rect(style: &stylo::ComputedValues) -> taffy::Rect<taffy::LengthPercentageAuto> {
    if style.get_box().position == stylo::Position::Static {
        return taffy::Rect::auto();
    }
    let pos = style.get_position();
    taffy::Rect {
        left: self::inset(&pos.left),
        right: self::inset(&pos.right),
        top: self::inset(&pos.top),
        bottom: self::inset(&pos.bottom),
    }
}

#[must_use]
pub fn position(input: stylo::Position) -> taffy::Position {
    match input {
        stylo::Position::Static => taffy::Position::Static,
        stylo::Position::Relative => taffy::Position::Relative,
        stylo::Position::Absolute => taffy::Position::Absolute,
        stylo::Position::Fixed => taffy::Position::Fixed,
        stylo::Position::Sticky => taffy::Position::Sticky,
    }
}

/// Whether a style establishes a containing block for `position: fixed` (and therefore also
/// `position: absolute`) descendants, independently of its `position` value.
///
/// <https://developer.mozilla.org/en-US/docs/Web/CSS/CSS_positioned_layout/Containing_block#identifying_the_containing_block>
#[must_use]
pub fn establishes_fixed_containing_block(style: &stylo::ComputedValues) -> bool {
    use style::values::computed::{Perspective, Rotate, Scale, Translate};
    use style::values::specified::box_::{Contain, ContainerType, WillChangeBits};

    let box_style = style.get_box();
    if !box_style.transform.0.is_empty()
        || !matches!(box_style.translate, Translate::None)
        || !matches!(box_style.rotate, Rotate::None)
        || !matches!(box_style.scale, Scale::None)
        || !matches!(box_style.perspective, Perspective::None)
    {
        return true;
    }
    if box_style.will_change.bits.intersects(
        WillChangeBits::TRANSFORM
            | WillChangeBits::PERSPECTIVE
            | WillChangeBits::FIXPOS_CB_NON_SVG
            | WillChangeBits::CONTAIN,
    ) {
        return true;
    }
    if box_style
        .contain
        .intersects(Contain::LAYOUT | Contain::PAINT)
    {
        return true;
    }
    if box_style
        .container_type
        .intersects(ContainerType::SIZE | ContainerType::INLINE_SIZE)
    {
        return true;
    }

    let effects = style.get_effects();
    !effects.filter.0.is_empty() || !effects.backdrop_filter.0.is_empty()
}

/// Whether a style establishes a containing block for `position: absolute` descendants even
/// when it is not positioned (e.g. `will-change: position`).
///
/// <https://drafts.csswg.org/css-will-change/#will-change>
#[must_use]
pub fn establishes_absolute_containing_block(style: &stylo::ComputedValues) -> bool {
    use style::values::specified::box_::WillChangeBits;

    style
        .get_box()
        .will_change
        .bits
        .intersects(WillChangeBits::POSITION)
}

/// Which out-of-flow positions a style establishes a containing block for.
///
/// Positioned (non-`static`) elements are containing blocks for `absolute` boxes; elements that
/// establish a fixed containing block (transforms, filters, `will-change`, `contain`, ...) are
/// containing blocks for both `absolute` and `fixed` boxes.
#[must_use]
pub fn containing_block_claims(style: &stylo::ComputedValues) -> taffy::ContainingBlockClaims {
    let is_positioned = style.get_box().position != stylo::Position::Static;
    let fixed = establishes_fixed_containing_block(style);
    taffy::ContainingBlockClaims {
        absolute: is_positioned || fixed || establishes_absolute_containing_block(style),
        fixed,
    }
}

/// [`containing_block_claims`] for a non-atomic inline box, to which transforms and containment
/// do not apply.
#[must_use]
pub fn inline_containing_block_claims(
    style: &stylo::ComputedValues,
) -> taffy::ContainingBlockClaims {
    use style::values::specified::box_::WillChangeBits;

    let box_style = style.get_box();
    let effects = style.get_effects();
    let fixed = !effects.filter.0.is_empty()
        || !effects.backdrop_filter.0.is_empty()
        || box_style
            .will_change
            .bits
            .intersects(WillChangeBits::FIXPOS_CB_NON_SVG);
    taffy::ContainingBlockClaims {
        absolute: box_style.position != stylo::Position::Static
            || fixed
            || establishes_absolute_containing_block(style),
        fixed,
    }
}

#[inline]
#[must_use]
pub fn overflow(input: stylo::Overflow) -> taffy::Overflow {
    match input {
        stylo::Overflow::Visible => taffy::Overflow::Visible,
        stylo::Overflow::Clip => taffy::Overflow::Clip,
        stylo::Overflow::Hidden => taffy::Overflow::Hidden,
        // TODO: Support Overflow::Auto in Taffy
        stylo::Overflow::Scroll | stylo::Overflow::Auto => taffy::Overflow::Scroll,
    }
}

#[inline]
#[must_use]
pub fn contain(input: stylo::Contain, display: stylo::Display) -> taffy::Contain {
    // Layout and paint containment do not apply to non-atomic inline-level boxes
    // (https://drafts.csswg.org/css-contain-1/#containment-layout)
    if display.outside() == stylo::DisplayOutside::Inline
        && display.inside() == stylo::DisplayInside::Flow
    {
        return taffy::Contain::NONE;
    }
    let mut result = taffy::Contain::NONE;
    if input.contains(stylo::Contain::LAYOUT) {
        result |= taffy::Contain::LAYOUT;
    }
    if input.contains(stylo::Contain::PAINT) {
        result |= taffy::Contain::PAINT;
    }
    result
}

#[inline]
#[must_use]
pub fn direction(input: stylo::Direction) -> taffy::Direction {
    match input {
        stylo::Direction::Ltr => taffy::Direction::Ltr,
        stylo::Direction::Rtl => taffy::Direction::Rtl,
    }
}

#[inline]
#[must_use]
pub fn aspect_ratio(input: stylo::AspectRatio) -> Option<f32> {
    match input.ratio {
        // A degenerate ratio (either side zero) behaves as `auto`:
        // <https://drafts.csswg.org/css-sizing-4/#aspect-ratio>
        stylo::PreferredRatio::Ratio(val) if !val.is_degenerate() => Some(val.0.0 / val.1.0),
        _ => None,
    }
}

/// Convert `align-content`/`justify-content` for a container with the given `display`.
///
/// In a block container the whole in-flow content is a single alignment subject, and positional
/// keywords default to `safe` overflow alignment, only opted out of by an explicit `unsafe`
/// (<https://github.com/w3c/csswg-drafts/issues/10154>).
#[inline]
#[must_use]
pub fn content_alignment(
    input: stylo::ContentDistribution,
    display: stylo::Display,
) -> taffy::AlignContent {
    let primary = input.primary();
    let mut align = match primary.value() {
        // Baseline content-alignment is not supported: it falls back to start/end
        // (<https://www.w3.org/TR/css-align-3/#baseline-align-self>)
        stylo::AlignFlags::START | stylo::AlignFlags::LEFT | stylo::AlignFlags::BASELINE => {
            taffy::AlignContent::START
        }
        stylo::AlignFlags::END | stylo::AlignFlags::RIGHT | stylo::AlignFlags::LAST_BASELINE => {
            taffy::AlignContent::END
        }
        stylo::AlignFlags::FLEX_START => taffy::AlignContent::FLEX_START,
        stylo::AlignFlags::STRETCH => taffy::AlignContent::STRETCH,
        stylo::AlignFlags::FLEX_END => taffy::AlignContent::FLEX_END,
        stylo::AlignFlags::CENTER => taffy::AlignContent::CENTER,
        stylo::AlignFlags::SPACE_BETWEEN => taffy::AlignContent::SPACE_BETWEEN,
        stylo::AlignFlags::SPACE_AROUND => taffy::AlignContent::SPACE_AROUND,
        stylo::AlignFlags::SPACE_EVENLY => taffy::AlignContent::SPACE_EVENLY,
        // NORMAL, AUTO, or any unrecognized flag.
        _ => return taffy::AlignContent::NORMAL,
    };
    let is_block_container = matches!(
        display.inside(),
        stylo::DisplayInside::Flow
            | stylo::DisplayInside::FlowRoot
            | stylo::DisplayInside::TableCell
    );
    let safe = primary.flags().contains(stylo::AlignFlags::SAFE)
        || (is_block_container && !primary.flags().contains(stylo::AlignFlags::UNSAFE));
    if safe {
        align.safety = taffy::AlignmentSafety::Safe;
    }
    align
}

/// The `align-content` value that a table cell's `vertical-align` is equivalent to when the
/// cell's own `align-content` is `normal`: `top`, `middle` and `bottom` behave as
/// `safe start`, `safe center` and `safe end` respectively
/// (<https://drafts.csswg.org/css-align-3/#distribution-block>). Baseline alignment is left
/// to the table's row layout.
#[cfg(feature = "block")]
#[inline]
#[must_use]
pub fn table_cell_vertical_align(style: &stylo::ComputedValues) -> Option<taffy::AlignContent> {
    let box_styles = style.get_box();
    let mut align = match (
        box_styles.slow_clone_alignment_baseline(),
        box_styles.get_baseline_shift(),
    ) {
        (_, stylo::BaselineShift::Keyword(stylo::BaselineShiftKeyword::Top)) => {
            taffy::AlignContent::START
        }
        (_, stylo::BaselineShift::Keyword(stylo::BaselineShiftKeyword::Bottom)) => {
            taffy::AlignContent::END
        }
        (stylo::AlignmentBaseline::Middle, _) => taffy::AlignContent::CENTER,
        _ => return None,
    };
    align.safety = taffy::AlignmentSafety::Safe;
    Some(align)
}

/// Convert `justify-content`, resolving the physical `left`/`right` keywords against the
/// container's flex main axis and text direction. `left`/`right` behave as `start` when the
/// main axis is not the inline axis (<https://www.w3.org/TR/css-align-3/#positional-values>).
#[inline]
#[must_use]
pub fn justify_content(
    input: stylo::ContentDistribution,
    flex_direction: stylo::FlexDirection,
    direction: stylo::Direction,
    display: stylo::Display,
) -> taffy::AlignContent {
    let is_row = matches!(
        flex_direction,
        stylo::FlexDirection::Row | stylo::FlexDirection::RowReverse
    );
    let is_rtl = matches!(direction, stylo::Direction::Rtl);
    justify_content_in(input, is_row.then_some(is_rtl), display)
}

/// Convert `justify-content`. `left_is_end` is how the physical `left` keyword resolves when the
/// main axis is parallel to the left/right axis; `None` makes `left`/`right` behave as `start`.
#[inline]
#[must_use]
pub fn justify_content_in(
    input: stylo::ContentDistribution,
    left_is_end: Option<bool>,
    display: stylo::Display,
) -> taffy::AlignContent {
    let primary = input.primary();
    let is_right = match primary.value() {
        stylo::AlignFlags::LEFT => false,
        stylo::AlignFlags::RIGHT => true,
        _ => return self::content_alignment(input, display),
    };
    let mut align = match left_is_end {
        Some(left_is_end) if is_right != left_is_end => taffy::AlignContent::END,
        _ => taffy::AlignContent::START,
    };
    if primary.flags().contains(stylo::AlignFlags::SAFE) {
        align.safety = taffy::AlignmentSafety::Safe;
    }
    align
}

/// Convert item alignment values (`align-items`/`align-self`/`justify-items`/`justify-self`),
/// resolving the physical `left`/`right` keywords against `is_horiz_rtl`: whether the axis being
/// aligned is a horizontal axis with right-to-left text direction. Pass `false` for the vertical
/// axis (<https://www.w3.org/TR/css-align-3/#positional-values>).
///
/// `auto` maps to `None` (for the `*-self` properties Taffy then defers to the container's
/// `*-items` value). `normal` maps to Taffy's `NORMAL` keyword, which Taffy resolves according
/// to the layout mode of the box being aligned.
#[inline]
#[must_use]
pub fn item_alignment(input: stylo::AlignFlags, is_horiz_rtl: bool) -> Option<taffy::AlignItems> {
    let mut align = match input.value() {
        stylo::AlignFlags::NORMAL => return Some(taffy::AlignItems::NORMAL),
        stylo::AlignFlags::STRETCH => taffy::AlignItems::STRETCH,
        stylo::AlignFlags::FLEX_START => taffy::AlignItems::FLEX_START,
        stylo::AlignFlags::FLEX_END => taffy::AlignItems::FLEX_END,
        stylo::AlignFlags::SELF_START => taffy::AlignItems::SELF_START,
        stylo::AlignFlags::SELF_END => taffy::AlignItems::SELF_END,
        stylo::AlignFlags::START => taffy::AlignItems::START,
        // Taffy does not support last-baseline alignment, so map it to its
        // fallback alignment of `self-end` (https://www.w3.org/TR/css-align-3/#baseline-values)
        stylo::AlignFlags::END | stylo::AlignFlags::LAST_BASELINE => taffy::AlignItems::END,
        stylo::AlignFlags::LEFT => {
            if is_horiz_rtl {
                taffy::AlignItems::END
            } else {
                taffy::AlignItems::START
            }
        }
        stylo::AlignFlags::RIGHT => {
            if is_horiz_rtl {
                taffy::AlignItems::START
            } else {
                taffy::AlignItems::END
            }
        }
        stylo::AlignFlags::CENTER => taffy::AlignItems::CENTER,
        stylo::AlignFlags::BASELINE => taffy::AlignItems::BASELINE,
        // AUTO or any unrecognized flag.
        _ => return None,
    };
    if input.flags().contains(stylo::AlignFlags::SAFE) {
        align.safety = taffy::AlignmentSafety::Safe;
    } else if input.flags().contains(stylo::AlignFlags::UNSAFE) {
        align.safety = taffy::AlignmentSafety::Unsafe;
    }
    Some(align)
}

/// Convert the `align-self`/`justify-self` value of an absolutely positioned box. This only
/// differs from [`item_alignment`] in its handling of the physical `left`/`right` keywords.
///
/// `inline_item_rtl` is `None` when the property aligns the box in its block axis (where physical
/// `left`/`right` keywords behave as `start`), and `Some(is_item_rtl)` when aligning in the
/// inline axis, indicating whether the box's own `direction` is `rtl`. Taffy resolves alignment
/// relative to the *containing block's* direction, which is not known here, so the physical
/// `left`/`right` keywords are expressed in terms of the box's own direction as
/// `self-start`/`self-end` (which Taffy resolves against the containing block's direction).
#[inline]
#[must_use]
pub fn oof_item_alignment(
    input: stylo::AlignFlags,
    inline_item_rtl: Option<bool>,
) -> Option<taffy::AlignItems> {
    let mut align = match (input.value(), inline_item_rtl) {
        (stylo::AlignFlags::LEFT | stylo::AlignFlags::RIGHT, None) => taffy::AlignItems::START,
        (stylo::AlignFlags::LEFT, Some(is_item_rtl)) => {
            if is_item_rtl {
                taffy::AlignItems::SELF_END
            } else {
                taffy::AlignItems::SELF_START
            }
        }
        (stylo::AlignFlags::RIGHT, Some(is_item_rtl)) => {
            if is_item_rtl {
                taffy::AlignItems::SELF_START
            } else {
                taffy::AlignItems::SELF_END
            }
        }
        _ => return item_alignment(input, false),
    };
    if input.flags().contains(stylo::AlignFlags::SAFE) {
        align.safety = taffy::AlignmentSafety::Safe;
    } else if input.flags().contains(stylo::AlignFlags::UNSAFE) {
        align.safety = taffy::AlignmentSafety::Unsafe;
    }
    Some(align)
}

/// Convert a container's `align-items`/`justify-items`. `auto` is not a valid value of these
/// properties, so it is treated as `normal`.
#[inline]
#[must_use]
pub fn default_item_alignment(input: stylo::AlignFlags, is_horiz_rtl: bool) -> taffy::AlignItems {
    item_alignment(input, is_horiz_rtl).unwrap_or(taffy::AlignItems::NORMAL)
}

#[inline]
#[must_use]
pub fn gap(input: &stylo::Gap) -> taffy::LengthPercentage {
    match input {
        // For Flexbox and CSS Grid the "normal" value is 0px. This may need to be updated
        // if we ever implement multi-column layout.
        stylo::Gap::Normal => taffy::LengthPercentage::ZERO,
        stylo::Gap::LengthPercentage(val) => length_percentage(&val.0),
    }
}

#[inline]
#[cfg(feature = "block")]
pub(crate) fn text_align(input: stylo::TextAlign) -> taffy::TextAlign {
    match input {
        stylo::TextAlign::MozLeft => taffy::TextAlign::LegacyLeft,
        stylo::TextAlign::MozRight => taffy::TextAlign::LegacyRight,
        stylo::TextAlign::MozCenter => taffy::TextAlign::LegacyCenter,
        _ => taffy::TextAlign::Auto,
    }
}

#[inline]
#[cfg(feature = "flexbox")]
#[must_use]
pub fn flex_basis(input: &stylo::FlexBasis) -> taffy::Dimension {
    match input {
        stylo::FlexBasis::Content => taffy::Dimension::content(),
        stylo::FlexBasis::Size(size) => dimension(size),
    }
}

#[inline]
#[cfg(feature = "flexbox")]
#[must_use]
pub fn flex_direction(input: stylo::FlexDirection) -> taffy::FlexDirection {
    match input {
        stylo::FlexDirection::Row => taffy::FlexDirection::Row,
        stylo::FlexDirection::RowReverse => taffy::FlexDirection::RowReverse,
        stylo::FlexDirection::Column => taffy::FlexDirection::Column,
        stylo::FlexDirection::ColumnReverse => taffy::FlexDirection::ColumnReverse,
    }
}

#[inline]
#[cfg(feature = "flexbox")]
#[must_use]
pub fn flex_wrap(input: stylo::FlexWrap) -> taffy::FlexWrap {
    if input.contains(stylo::FlexWrap::BALANCE) {
        if input.contains(stylo::FlexWrap::WRAP_REVERSE) {
            taffy::FlexWrap::BalanceReverse
        } else {
            taffy::FlexWrap::Balance
        }
    } else if input.contains(stylo::FlexWrap::WRAP_REVERSE) {
        taffy::FlexWrap::WrapReverse
    } else if input.contains(stylo::FlexWrap::WRAP) {
        taffy::FlexWrap::Wrap
    } else {
        taffy::FlexWrap::NoWrap
    }
}

#[inline]
#[cfg(feature = "flexbox")]
#[must_use]
pub fn flex_line_count(input: i32) -> u16 {
    saturating_u16(input).max(1)
}

#[inline]
#[cfg(feature = "floats")]
#[must_use]
pub fn float(input: stylo::Float) -> taffy::Float {
    match input {
        stylo::Float::Left | stylo::Float::InlineStart => taffy::Float::Left,
        stylo::Float::Right | stylo::Float::InlineEnd => taffy::Float::Right,
        stylo::Float::None => taffy::Float::None,
    }
}

#[inline]
#[cfg(feature = "floats")]
#[must_use]
pub fn clear(input: stylo::Clear) -> taffy::Clear {
    match input {
        stylo::Clear::Left | stylo::Clear::InlineStart => taffy::Clear::Left,
        stylo::Clear::Right | stylo::Clear::InlineEnd => taffy::Clear::Right,
        stylo::Clear::Both => taffy::Clear::Both,
        stylo::Clear::None => taffy::Clear::None,
    }
}

// CSS Grid styles
// ===============

#[inline]
#[cfg(feature = "grid")]
#[must_use]
pub fn grid_auto_flow(input: stylo::GridAutoFlow) -> taffy::GridAutoFlow {
    let is_row = input.contains(stylo::GridAutoFlow::ROW);
    let is_dense = input.contains(stylo::GridAutoFlow::DENSE);

    match (is_row, is_dense) {
        (true, false) => taffy::GridAutoFlow::Row,
        (true, true) => taffy::GridAutoFlow::RowDense,
        (false, false) => taffy::GridAutoFlow::Column,
        (false, true) => taffy::GridAutoFlow::ColumnDense,
    }
}

#[inline]
#[cfg(feature = "grid")]
#[must_use]
pub fn grid_line(input: &stylo::GridLine) -> taffy::GridPlacement<Atom> {
    if input.is_auto() {
        taffy::GridPlacement::Auto
    } else if input.is_span {
        if input.ident.0 == stylo::atom!("") {
            taffy::GridPlacement::Span(saturating_u16(input.line_num))
        } else {
            taffy::GridPlacement::NamedSpan(input.ident.0.clone(), saturating_u16(input.line_num))
        }
    } else if input.ident.0 != stylo::atom!("") {
        taffy::GridPlacement::NamedLine(input.ident.0.clone(), saturating_i16(input.line_num))
    } else if input.line_num != 0 {
        taffy::style_helpers::line(saturating_i16(input.line_num))
    } else {
        taffy::GridPlacement::Auto
    }
}

#[inline]
#[cfg(feature = "grid")]
#[must_use]
pub fn grid_template_tracks(
    input: &stylo::GridTemplateComponent,
    scale: f32,
) -> Vec<taffy::GridTemplateComponent<Atom>> {
    match input {
        // TODO: Implement subgrid
        stylo::GenericGridTemplateComponent::None
        | stylo::GenericGridTemplateComponent::Subgrid(_) => Vec::new(),
        stylo::GenericGridTemplateComponent::TrackList(list) => list
            .values
            .iter()
            .map(|track| match track {
                stylo::TrackListValue::TrackSize(size) => {
                    taffy::GridTemplateComponent::Single(track_size(size, scale))
                }
                stylo::TrackListValue::TrackRepeat(repeat) => {
                    taffy::GridTemplateComponent::Repeat(taffy::GridTemplateRepetition {
                        count: track_repeat(repeat.count),
                        tracks: repeat
                            .track_sizes
                            .iter()
                            .map(|size| track_size(size, scale))
                            .collect(),
                        line_names: repeat
                            .line_names
                            .iter()
                            .map(|line_name_set| {
                                line_name_set
                                    .iter()
                                    .map(|ident| ident.0.clone())
                                    .collect::<Vec<_>>()
                            })
                            .collect::<Vec<_>>(),
                    })
                }
            })
            .collect(),
    }
}

#[inline]
#[cfg(feature = "grid")]
#[must_use]
pub fn grid_template_line_names(
    input: &stylo::GridTemplateComponent,
) -> Option<crate::wrapper::StyloLineNameIter<'_>> {
    match input {
        // TODO: Implement subgrid
        stylo::GenericGridTemplateComponent::None
        | stylo::GenericGridTemplateComponent::Subgrid(_) => None,
        stylo::GenericGridTemplateComponent::TrackList(list) => {
            Some(crate::wrapper::StyloLineNameIter::new(&list.line_names))
        }
    }
}

#[inline]
#[cfg(feature = "grid")]
#[must_use]
pub fn grid_template_area(input: &stylo::NamedArea) -> taffy::GridTemplateArea<Atom> {
    taffy::GridTemplateArea {
        name: input.name.clone(),
        row_start: saturating_u16(input.rows.start),
        row_end: saturating_u16(input.rows.end),
        column_start: saturating_u16(input.columns.start),
        column_end: saturating_u16(input.columns.end),
    }
}

#[inline]
#[cfg(feature = "grid")]
fn grid_template_areas(input: &stylo::GridTemplateAreas) -> Option<taffy::GridTemplateAreas<Atom>> {
    match input {
        stylo::GridTemplateAreas::None => None,
        stylo::GridTemplateAreas::Areas(template_areas_arc) => {
            let template = &template_areas_arc.0;
            Some(taffy::GridTemplateAreas {
                areas: crate::wrapper::GridAreaWrapper(&template.areas)
                    .into_iter()
                    .collect(),
                row_count: saturating_u16(template.strings.len()),
                column_count: saturating_u16(template.width),
            })
        }
    }
}

#[inline]
#[cfg(feature = "grid")]
#[must_use]
pub fn grid_auto_tracks(
    input: &stylo::ImplicitGridTracks,
    scale: f32,
) -> Vec<taffy::TrackSizingFunction> {
    input.0.iter().map(|size| track_size(size, scale)).collect()
}

#[inline]
#[cfg(feature = "grid")]
#[must_use]
pub fn track_repeat(input: stylo::RepeatCount<i32>) -> taffy::RepetitionCount {
    match input {
        stylo::RepeatCount::Number(val) => taffy::RepetitionCount::Count(saturating_u16(val)),
        stylo::RepeatCount::AutoFill => taffy::RepetitionCount::AutoFill,
        stylo::RepeatCount::AutoFit => taffy::RepetitionCount::AutoFit,
    }
}

#[inline]
#[cfg(feature = "grid")]
#[must_use]
pub fn track_size(
    input: &stylo::TrackSize<stylo::LengthPercentage>,
    scale: f32,
) -> taffy::TrackSizingFunction {
    use taffy::MaxTrackSizingFunction;

    match input {
        stylo::TrackSize::Breadth(breadth) => taffy::MinMax {
            min: min_track(breadth, scale),
            max: max_track(breadth, scale),
        },
        stylo::TrackSize::Minmax(min, max) => taffy::MinMax {
            min: min_track(min, scale),
            max: max_track(max, scale),
        },
        stylo::TrackSize::FitContent(limit) => taffy::MinMax {
            min: taffy::MinTrackSizingFunction::AUTO,
            max: match limit {
                stylo::TrackBreadth::Breadth(lp) => MaxTrackSizingFunction::fit_content(
                    length_percentage(lp).in_layout_units(scale),
                ),

                // Are these valid? Taffy doesn't support this in any case
                stylo::TrackBreadth::Flex(_)
                | stylo::TrackBreadth::Auto
                | stylo::TrackBreadth::MinContent
                | stylo::TrackBreadth::MaxContent => unreachable!(),
            },
        },
    }
}

#[inline]
#[cfg(feature = "grid")]
#[must_use]
pub fn min_track(
    input: &stylo::TrackBreadth<stylo::LengthPercentage>,
    scale: f32,
) -> taffy::MinTrackSizingFunction {
    use taffy::prelude::*;
    match input {
        stylo::TrackBreadth::Breadth(lp) => {
            taffy::MinTrackSizingFunction::from(length_percentage(lp).in_layout_units(scale))
        }
        stylo::TrackBreadth::Flex(_) | stylo::TrackBreadth::Auto => {
            taffy::MinTrackSizingFunction::AUTO
        }
        stylo::TrackBreadth::MinContent => taffy::MinTrackSizingFunction::MIN_CONTENT,
        stylo::TrackBreadth::MaxContent => taffy::MinTrackSizingFunction::MAX_CONTENT,
    }
}

#[inline]
#[cfg(feature = "grid")]
#[must_use]
pub fn max_track(
    input: &stylo::TrackBreadth<stylo::LengthPercentage>,
    scale: f32,
) -> taffy::MaxTrackSizingFunction {
    use taffy::prelude::*;

    match input {
        stylo::TrackBreadth::Breadth(lp) => {
            taffy::MaxTrackSizingFunction::from(length_percentage(lp).in_layout_units(scale))
        }
        stylo::TrackBreadth::Flex(val) => taffy::MaxTrackSizingFunction::from_fr(val.0),
        stylo::TrackBreadth::Auto => taffy::MaxTrackSizingFunction::AUTO,
        stylo::TrackBreadth::MinContent => taffy::MaxTrackSizingFunction::MIN_CONTENT,
        stylo::TrackBreadth::MaxContent => taffy::MaxTrackSizingFunction::MAX_CONTENT,
    }
}

/// Eagerly convert an entire [`stylo::ComputedValues`] into a [`taffy::Style`]
/// Convert a stylo style into a concrete [`taffy::Style`] expressed in the axes of `layout_wm`, the
/// writing mode of the algorithm laying the box out (see [`crate::writing_mode`]).
#[must_use]
pub fn to_taffy_style_in(
    style: &stylo::ComputedValues,
    layout_wm: stylo::WritingMode,
    scale: f32,
) -> taffy::Style<Atom> {
    use crate::writing_mode::WritingModeExt;
    let mut taffy_style = to_taffy_style(style, scale);
    layout_wm.transpose_style(&mut taffy_style);
    taffy_style
}

#[must_use]
pub fn border_in(
    style: &stylo::ComputedValues,
    layout_wm: stylo::WritingMode,
    scale: f32,
) -> taffy::Rect<taffy::LengthPercentage> {
    use crate::writing_mode::WritingModeExt;
    layout_wm.logical_rect(style_border(style, scale))
}

pub struct SizeBounds {
    pub size: taffy::Size<taffy::Dimension>,
    pub min_size: taffy::Size<taffy::LengthPercentageAuto>,
    pub max_size: taffy::Size<taffy::LengthPercentageAuto>,
}

#[must_use]
pub fn size_bounds_in(
    style: &stylo::ComputedValues,
    layout_wm: stylo::WritingMode,
    scale: f32,
) -> SizeBounds {
    use crate::writing_mode::WritingModeExt;
    let bounds = SizeBounds {
        size: style_size(style, scale),
        min_size: style_min_size(style, scale),
        max_size: style_max_size(style, scale),
    };
    if !layout_wm.swaps_axes() {
        return bounds;
    }
    SizeBounds {
        size: bounds.size.transpose(),
        min_size: bounds.min_size.transpose(),
        max_size: bounds.max_size.transpose(),
    }
}

fn style_size(style: &stylo::ComputedValues, scale: f32) -> taffy::Size<taffy::Dimension> {
    let pos = style.get_position();
    crate::gutter::shrink_size(
        taffy::Size {
            width: self::dimension(&pos.width),
            height: self::dimension(&pos.height),
        }
        .map(|value| value.in_layout_units(scale)),
        style,
        scale,
        crate::gutter::ShownScrollbars::default(),
    )
}

fn style_min_size(
    style: &stylo::ComputedValues,
    scale: f32,
) -> taffy::Size<taffy::LengthPercentageAuto> {
    let pos = style.get_position();
    crate::gutter::shrink_bounds(
        taffy::Size {
            width: self::min_size(&pos.min_width),
            height: self::min_size(&pos.min_height),
        }
        .map(|value| value.in_layout_units(scale)),
        style,
        scale,
        crate::gutter::ShownScrollbars::default(),
    )
}

fn style_max_size(
    style: &stylo::ComputedValues,
    scale: f32,
) -> taffy::Size<taffy::LengthPercentageAuto> {
    let pos = style.get_position();
    crate::gutter::shrink_bounds(
        taffy::Size {
            width: self::max_size(&pos.max_width),
            height: self::max_size(&pos.max_height),
        }
        .map(|value| value.in_layout_units(scale)),
        style,
        scale,
        crate::gutter::ShownScrollbars::default(),
    )
}

fn style_margin(
    style: &stylo::ComputedValues,
    scale: f32,
) -> taffy::Rect<taffy::LengthPercentageAuto> {
    let margin = style.get_margin();
    taffy::Rect {
        left: self::margin(&margin.margin_left),
        right: self::margin(&margin.margin_right),
        top: self::margin(&margin.margin_top),
        bottom: self::margin(&margin.margin_bottom),
    }
    .map(|value| value.in_layout_units(scale))
}

fn style_padding(
    style: &stylo::ComputedValues,
    scale: f32,
) -> taffy::Rect<taffy::LengthPercentage> {
    let padding = style.get_padding();
    crate::gutter::pad(
        taffy::Rect {
            left: self::length_percentage(&padding.padding_left.0),
            right: self::length_percentage(&padding.padding_right.0),
            top: self::length_percentage(&padding.padding_top.0),
            bottom: self::length_percentage(&padding.padding_bottom.0),
        }
        .map(|value| value.in_layout_units(scale)),
        style,
        scale,
        crate::gutter::ShownScrollbars::default(),
    )
}

fn style_border(style: &stylo::ComputedValues, scale: f32) -> taffy::Rect<taffy::LengthPercentage> {
    let border = style.get_border();
    taffy::Rect {
        left: self::border(&border.border_left_width, border.border_left_style, scale),
        right: self::border(&border.border_right_width, border.border_right_style, scale),
        top: self::border(&border.border_top_width, border.border_top_style, scale),
        bottom: self::border(
            &border.border_bottom_width,
            border.border_bottom_style,
            scale,
        ),
    }
}

#[cfg(any(feature = "flexbox", feature = "grid"))]
fn style_gap(style: &stylo::ComputedValues, scale: f32) -> taffy::Size<taffy::LengthPercentage> {
    let pos = style.get_position();
    taffy::Size {
        width: self::gap(&pos.column_gap),
        height: self::gap(&pos.row_gap),
    }
    .map(|value| value.in_layout_units(scale))
}

#[cfg(feature = "grid")]
fn grid_template_names(input: &stylo::GridTemplateComponent) -> Vec<Vec<Atom>> {
    match self::grid_template_line_names(input) {
        Some(iter) => iter
            .map(|line_name_set| line_name_set.cloned().collect::<Vec<_>>())
            .collect::<Vec<_>>(),
        None => Vec::new(),
    }
}

#[cfg(feature = "grid")]
fn grid_line_pair(
    start: &stylo::GridLine,
    end: &stylo::GridLine,
) -> taffy::Line<taffy::GridPlacement<Atom>> {
    taffy::Line {
        start: self::grid_line(start),
        end: self::grid_line(end),
    }
}

#[cfg(feature = "grid")]
#[derive(Default)]
struct GridTemplates {
    template_rows: Vec<taffy::GridTemplateComponent<Atom>>,
    template_columns: Vec<taffy::GridTemplateComponent<Atom>>,
    template_row_names: Vec<Vec<Atom>>,
    template_column_names: Vec<Vec<Atom>>,
    template_areas: Option<taffy::GridTemplateAreas<Atom>>,
    auto_rows: Vec<taffy::TrackSizingFunction>,
    auto_columns: Vec<taffy::TrackSizingFunction>,
}

#[cfg(feature = "grid")]
impl GridTemplates {
    fn from_style(style: &stylo::ComputedValues, scale: f32) -> Self {
        let pos = style.get_position();
        Self {
            template_rows: self::grid_template_tracks(&pos.grid_template_rows, scale),
            template_columns: self::grid_template_tracks(&pos.grid_template_columns, scale),
            template_row_names: self::grid_template_names(&pos.grid_template_rows),
            template_column_names: self::grid_template_names(&pos.grid_template_columns),
            template_areas: self::grid_template_areas(&pos.grid_template_areas),
            auto_rows: self::grid_auto_tracks(&pos.grid_auto_rows, scale),
            auto_columns: self::grid_auto_tracks(&pos.grid_auto_columns, scale),
        }
    }
}

#[must_use]
pub fn to_taffy_style(style: &stylo::ComputedValues, scale: f32) -> taffy::Style<Atom> {
    let display = style.clone_display();
    let pos = style.get_position();
    let direction = style.clone_direction();
    let taffy_display = self::display(display);
    #[cfg(feature = "grid")]
    let is_rtl = direction == stylo::Direction::Rtl;
    #[cfg(feature = "grid")]
    let grid = if taffy_display == taffy::Display::Grid {
        GridTemplates::from_style(style, scale)
    } else {
        GridTemplates::default()
    };

    taffy::Style {
        dummy: core::marker::PhantomData,
        display: taffy_display,
        box_sizing: self::box_sizing(style.clone_box_sizing()),
        item_is_table: display.inside() == stylo::DisplayInside::Table,
        item_is_replaced: false,
        item_is_compressible_replaced: false,
        position: self::position(style.clone_position()),
        overflow: crate::gutter::overflow(style, crate::gutter::ShownScrollbars::default()),
        direction: self::direction(direction),
        scrollbar_width: layout_unit_px(
            crate::gutter::taffy_width(style, crate::gutter::ShownScrollbars::default()),
            scale,
        ),
        contain: self::contain(style.clone_contain(), display),

        #[cfg(feature = "floats")]
        float: self::float(style.clone_float()),
        #[cfg(feature = "floats")]
        clear: self::clear(style.clone_clear()),

        size: style_size(style, scale),
        min_size: style_min_size(style, scale),
        max_size: style_max_size(style, scale),
        aspect_ratio: self::aspect_ratio(pos.aspect_ratio),
        inset: self::inset_rect(style).map(|value| value.in_layout_units(scale)),
        margin: style_margin(style, scale),
        padding: style_padding(style, scale),
        border: style_border(style, scale),

        // Gap
        #[cfg(any(feature = "flexbox", feature = "grid"))]
        gap: style_gap(style, scale),

        // Alignment
        #[cfg(any(feature = "flexbox", feature = "block", feature = "grid"))]
        align_content: self::content_alignment(pos.align_content, display),
        #[cfg(any(feature = "flexbox", feature = "grid"))]
        justify_content: self::justify_content(
            pos.justify_content,
            pos.flex_direction,
            direction,
            display,
        ),
        #[cfg(any(feature = "flexbox", feature = "grid"))]
        align_items: self::default_item_alignment(pos.align_items.0, false),
        #[cfg(any(feature = "flexbox", feature = "grid"))]
        align_self: self::item_alignment(pos.align_self.0, false),
        #[cfg(feature = "grid")]
        justify_items: self::default_item_alignment((pos.justify_items.computed.0).0, is_rtl),
        #[cfg(feature = "grid")]
        justify_self: self::item_alignment(pos.justify_self.0, is_rtl),
        #[cfg(feature = "block")]
        text_align: self::text_align(style.clone_text_align()),

        // Flexbox
        #[cfg(feature = "flexbox")]
        flex_direction: self::flex_direction(pos.flex_direction),
        #[cfg(feature = "flexbox")]
        flex_wrap: self::flex_wrap(pos.flex_wrap),
        #[cfg(feature = "flexbox")]
        flex_line_count: self::flex_line_count(pos.flex_line_count),
        #[cfg(feature = "flexbox")]
        flex_grow: pos.flex_grow.0,
        #[cfg(feature = "flexbox")]
        flex_shrink: pos.flex_shrink.0,
        #[cfg(feature = "flexbox")]
        flex_basis: self::flex_basis(&pos.flex_basis).in_layout_units(scale),

        // Grid
        #[cfg(feature = "grid")]
        grid_auto_flow: self::grid_auto_flow(pos.grid_auto_flow),
        #[cfg(feature = "grid")]
        grid_template_rows: grid.template_rows,
        #[cfg(feature = "grid")]
        grid_template_columns: grid.template_columns,
        #[cfg(feature = "grid")]
        grid_template_row_names: grid.template_row_names,
        #[cfg(feature = "grid")]
        grid_template_column_names: grid.template_column_names,
        #[cfg(feature = "grid")]
        grid_template_areas: grid.template_areas,
        #[cfg(feature = "grid")]
        grid_auto_rows: grid.auto_rows,
        #[cfg(feature = "grid")]
        grid_auto_columns: grid.auto_columns,
        #[cfg(feature = "grid")]
        grid_row: grid_line_pair(&pos.grid_row_start, &pos.grid_row_end),
        #[cfg(feature = "grid")]
        grid_column: grid_line_pair(&pos.grid_column_start, &pos.grid_column_end),
    }
}
