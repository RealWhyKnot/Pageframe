use crate::CopyStyleGetters;
use crate::convert::layout_unit_px;
use style::computed_value_flags::ComputedValueFlags;
use style::logical_geometry::PhysicalSide;
use style::properties::ComputedValues;
use style::properties::generated::longhands::box_sizing::computed_value::T as BoxSizing;
use style::values::specified::box_::{Overflow, ScrollbarGutter};
use style::values::specified::ui::ScrollbarWidth;
use taffy::CompactLength;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarSizes {
    width_bits: u32,
    height_bits: u32,
}

impl BarSizes {
    #[must_use]
    pub fn new(width: f32, height: f32) -> Self {
        Self {
            width_bits: width.max(0.0).to_bits(),
            height_bits: height.max(0.0).to_bits(),
        }
    }

    #[must_use]
    pub fn width(self) -> f32 {
        f32::from_bits(self.width_bits)
    }

    #[must_use]
    pub fn height(self) -> f32 {
        f32::from_bits(self.height_bits)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShownScrollbars {
    pub block: bool,
    pub inline: bool,
    pub custom: Option<BarSizes>,
}

impl ShownScrollbars {
    #[must_use]
    pub const fn hidden(self) -> Self {
        Self {
            block: false,
            inline: false,
            custom: self.custom,
        }
    }
}

#[must_use]
pub fn auto_scrollbars(style: &ComputedValues) -> ShownScrollbars {
    let none = ShownScrollbars::default();
    if style.writing_mode.is_vertical()
        || style.clone_scrollbar_width() == ScrollbarWidth::None
        || style
            .flags
            .contains(ComputedValueFlags::IS_ROOT_ELEMENT_STYLE)
    {
        return none;
    }
    ShownScrollbars {
        block: style.clone_overflow_y() == Overflow::Auto,
        inline: style.clone_overflow_x() == Overflow::Auto,
        custom: None,
    }
}

fn thickness(style: &ComputedValues) -> f32 {
    match style.clone_scrollbar_width() {
        ScrollbarWidth::Auto => 15.0,
        ScrollbarWidth::Thin => 10.0,
        ScrollbarWidth::None => 0.0,
    }
}

fn block_thickness(style: &ComputedValues, shown: ShownScrollbars) -> f32 {
    shown
        .custom
        .map_or_else(|| thickness(style), BarSizes::width)
}

fn inline_thickness(style: &ComputedValues, shown: ShownScrollbars) -> f32 {
    shown
        .custom
        .map_or_else(|| thickness(style), BarSizes::height)
}

#[must_use]
pub fn inline_bar(style: &ComputedValues, shown: ShownScrollbars) -> f32 {
    if style.writing_mode.is_vertical()
        || style
            .flags
            .contains(ComputedValueFlags::IS_ROOT_ELEMENT_STYLE)
    {
        return 0.0;
    }
    match style.clone_overflow_x() {
        Overflow::Scroll => inline_thickness(style, shown),
        Overflow::Auto if shown.inline => inline_thickness(style, shown),
        _ => 0.0,
    }
}

fn reserved(style: &ComputedValues, shown: ShownScrollbars) -> f32 {
    let is_stable = style
        .clone_scrollbar_gutter()
        .contains(ScrollbarGutter::STABLE);
    let has_scrollbar = !style.writing_mode.is_vertical()
        && match style.clone_overflow_y() {
            Overflow::Scroll => true,
            Overflow::Auto => shown.block,
            _ => false,
        };
    if !is_stable && !has_scrollbar {
        return 0.0;
    }
    block_thickness(style, shown)
}

#[must_use]
pub fn width(style: &ComputedValues, shown: ShownScrollbars) -> f32 {
    if style
        .flags
        .contains(ComputedValueFlags::IS_ROOT_ELEMENT_STYLE)
    {
        return 0.0;
    }
    let scrolls = |overflow: Overflow| {
        matches!(
            overflow,
            Overflow::Hidden | Overflow::Scroll | Overflow::Auto
        )
    };
    if !scrolls(style.clone_overflow_x()) && !scrolls(style.clone_overflow_y()) {
        return 0.0;
    }
    reserved(style, shown)
}

#[must_use]
pub fn viewport(style: &ComputedValues, shown: ShownScrollbars) -> taffy::Rect<f32> {
    let is_stable = style
        .clone_scrollbar_gutter()
        .contains(ScrollbarGutter::STABLE);
    let gutter = if is_stable || shown.block {
        block_thickness(style, shown)
    } else {
        0.0
    };
    let start = if both_edges(style) { gutter } else { 0.0 };
    if style.writing_mode.is_vertical() {
        taffy::Rect {
            left: 0.0,
            right: 0.0,
            top: start,
            bottom: gutter,
        }
    } else {
        taffy::Rect {
            left: start,
            right: gutter,
            top: 0.0,
            bottom: if shown.inline {
                inline_thickness(style, shown)
            } else {
                0.0
            },
        }
    }
}

#[must_use]
pub fn both_edges(style: &ComputedValues) -> bool {
    style
        .clone_scrollbar_gutter()
        .contains(ScrollbarGutter::BOTH_EDGES)
}

fn taffy_reserves_end(style: &ComputedValues) -> bool {
    matches!(
        style.writing_mode.inline_end_physical_side(),
        PhysicalSide::Right | PhysicalSide::Bottom
    )
}

fn taffy_block_gutter(style: &ComputedValues, shown: ShownScrollbars) -> f32 {
    if taffy_reserves_end(style) {
        width(style, shown)
    } else {
        0.0
    }
}

#[must_use]
pub fn taffy_width(style: &ComputedValues, shown: ShownScrollbars) -> f32 {
    let block = taffy_block_gutter(style, shown);
    let inline = inline_bar(style, shown);
    if block > 0.0 && inline > 0.0 {
        block.min(inline)
    } else {
        block.max(inline)
    }
}

#[must_use]
pub fn bar_beyond_gutter(style: &ComputedValues, shown: ShownScrollbars) -> f32 {
    let bar = if matches!(style.clone_overflow_y(), Overflow::Hidden | Overflow::Clip) {
        0.0
    } else {
        block_thickness(style, shown)
    };
    bar - total(style, shown)
}

#[must_use]
pub fn total(style: &ComputedValues, shown: ShownScrollbars) -> f32 {
    let gutter = width(style, shown);
    if both_edges(style) {
        gutter * 2.0
    } else {
        gutter
    }
}

fn padding_px(style: &ComputedValues, shown: ShownScrollbars) -> taffy::Rect<f32> {
    let mut extra = taffy::Rect {
        left: 0.0,
        right: 0.0,
        top: 0.0,
        bottom: 0.0,
    };
    let gutter = width(style, shown);
    if shown.custom.is_some() {
        let reserved = taffy_width(style, shown);
        let block = taffy_block_gutter(style, shown);
        let inline = inline_bar(style, shown);
        if block > reserved {
            extra.right += block - reserved;
        }
        if inline > reserved {
            extra.bottom += inline - reserved;
        }
    }
    if gutter <= 0.0 {
        return extra;
    }
    let mut add = |side: PhysicalSide| match side {
        PhysicalSide::Left => extra.left += gutter,
        PhysicalSide::Right => extra.right += gutter,
        PhysicalSide::Top => extra.top += gutter,
        PhysicalSide::Bottom => extra.bottom += gutter,
    };
    let wm = style.writing_mode;
    let (end, start) = if wm.is_vertical() {
        (PhysicalSide::Bottom, PhysicalSide::Top)
    } else {
        (
            wm.inline_end_physical_side(),
            wm.inline_start_physical_side(),
        )
    };
    if !taffy_reserves_end(style) {
        add(end);
    }
    if both_edges(style) {
        add(start);
    }
    extra
}

#[must_use]
pub fn overflow(style: &ComputedValues, shown: ShownScrollbars) -> taffy::Point<taffy::Overflow> {
    let settle = |overflow: Overflow| match crate::convert::overflow(overflow) {
        taffy::Overflow::Scroll => taffy::Overflow::Hidden,
        other => other,
    };
    let mut overflow = taffy::Point {
        x: settle(style.clone_overflow_x()),
        y: settle(style.clone_overflow_y()),
    };
    if taffy_block_gutter(style, shown) > 0.0 {
        if style.writing_mode.is_vertical() {
            overflow.x = taffy::Overflow::Scroll;
        } else {
            overflow.y = taffy::Overflow::Scroll;
        }
    }
    if inline_bar(style, shown) > 0.0 {
        overflow.x = taffy::Overflow::Scroll;
    }
    overflow
}

#[must_use]
pub fn pad(
    padding: taffy::Rect<taffy::LengthPercentage>,
    style: &ComputedValues,
    scale: f32,
    shown: ShownScrollbars,
) -> taffy::Rect<taffy::LengthPercentage> {
    let extra = padding_px(style, shown);
    let add = |value: taffy::LengthPercentage, px: f32| {
        let raw = value.into_raw();
        if px <= 0.0 || raw.tag() != CompactLength::LENGTH_TAG {
            return value;
        }
        taffy::LengthPercentage::length(raw.value() + layout_unit_px(px, scale))
    };
    taffy::Rect {
        left: add(padding.left, extra.left),
        right: add(padding.right, extra.right),
        top: add(padding.top, extra.top),
        bottom: add(padding.bottom, extra.bottom),
    }
}

fn content_box_shrink(
    style: &ComputedValues,
    scale: f32,
    shown: ShownScrollbars,
) -> taffy::Size<f32> {
    if style.get_position().box_sizing != BoxSizing::ContentBox {
        return taffy::Size {
            width: 0.0,
            height: 0.0,
        };
    }
    let extra = padding_px(style, shown);
    taffy::Size {
        width: layout_unit_px(extra.left + extra.right, scale),
        height: layout_unit_px(extra.top + extra.bottom, scale),
    }
}

fn is_length(raw: CompactLength) -> bool {
    raw.tag() == CompactLength::LENGTH_TAG
}

fn shrink<T>(value: T, raw: CompactLength, by: f32, length: fn(f32) -> T) -> T {
    if by <= 0.0 || !is_length(raw) {
        return value;
    }
    length((raw.value() - by).max(0.0))
}

pub fn shrink_size(
    size: taffy::Size<taffy::Dimension>,
    style: &ComputedValues,
    scale: f32,
    shown: ShownScrollbars,
) -> taffy::Size<taffy::Dimension> {
    if !is_length(size.width.into_raw()) && !is_length(size.height.into_raw()) {
        return size;
    }
    let by = content_box_shrink(style, scale, shown);
    taffy::Size {
        width: shrink(
            size.width,
            size.width.into_raw(),
            by.width,
            taffy::Dimension::length,
        ),
        height: shrink(
            size.height,
            size.height.into_raw(),
            by.height,
            taffy::Dimension::length,
        ),
    }
}

pub fn shrink_bounds(
    size: taffy::Size<taffy::LengthPercentageAuto>,
    style: &ComputedValues,
    scale: f32,
    shown: ShownScrollbars,
) -> taffy::Size<taffy::LengthPercentageAuto> {
    if !is_length(size.width.into_raw()) && !is_length(size.height.into_raw()) {
        return size;
    }
    let by = content_box_shrink(style, scale, shown);
    taffy::Size {
        width: shrink(
            size.width,
            size.width.into_raw(),
            by.width,
            taffy::LengthPercentageAuto::length,
        ),
        height: shrink(
            size.height,
            size.height.into_raw(),
            by.height,
            taffy::LengthPercentageAuto::length,
        ),
    }
}
