use crate::CopyStyleGetters;
use crate::convert;
use crate::convert::InLayoutUnits as _;
use crate::writing_mode::WritingModeExt;
use bitflags::bitflags;
use convert::stylo;
use std::ops::Deref;
use style::logical_geometry::WritingMode;
use style::properties::ComputedValues;
use style::values::CustomIdent;
use style::{Atom, OwnedSlice};
use taffy::ResolveOrZero;

#[cfg(feature = "grid")]
use style::values::{
    computed::{GridTemplateAreas, LengthPercentage},
    generics::grid::{TrackListValue, TrackRepeat, TrackSize},
    specified::position::NamedArea,
};

bitflags! {
    /// Flags for style information that Taffy needs but which is not part of the
    /// stylo [`ComputedValues`]
    #[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
    pub struct StyleFlags: u32 {
        /// Whether the node is a replaced element (e.g. an image or form control)
        const IS_REPLACED = 1 << 0;
        /// Whether an inline span laid out by the node (an inline root) is a containing block
        /// for `position: absolute` boxes
        const SPAN_ABSOLUTE_CB = 1 << 1;
        /// Whether an inline span laid out by the node (an inline root) is a containing block
        /// for `position: fixed` boxes
        const SPAN_FIXED_CB = 1 << 2;
        /// Whether the node is a button element
        const IS_BUTTON = 1 << 3;
        /// Whether the node is a button-type input whose label always uses block layout
        const IS_BUTTON_INPUT = 1 << 4;
        const IS_COMPRESSIBLE_REPLACED = 1 << 5;
        const IS_FIELDSET = 1 << 6;
        const IS_NATIVE_TOGGLE = 1 << 7;
        const OVERFLOW_TO_VIEWPORT = 1 << 8;
        const IGNORE_ASPECT_RATIO = 1 << 9;
        const IGNORE_SIZE_LIMITS = 1 << 10;
        const SIZES_PARENT_ROW = 1 << 11;
        const MARGINS_ADDED_BY_ROW = 1 << 12;
        const FITS_ITS_CONTENT = 1 << 13;
        const HOLDS_SIZE_LIMITS = 1 << 14;
        const SHOWS_BLOCK_SCROLLBAR = 1 << 15;
        const SHOWS_INLINE_SCROLLBAR = 1 << 16;
    }
}

const UNBOUNDED: f32 = 16_777_216.0;

#[must_use]
pub fn holds_size_limits(style: &ComputedValues) -> bool {
    let position_styles = style.get_position();
    let is_capped = !convert::max_size(&position_styles.max_width).is_auto()
        || !convert::max_size(&position_styles.max_height).is_auto();
    if convert::is_table_cell(style) {
        return is_capped;
    }
    let is_floored = !convert::min_size(&position_styles.min_width).is_auto()
        || !convert::min_size(&position_styles.min_height).is_auto();
    (is_capped || is_floored) && convert::aspect_ratio(position_styles.aspect_ratio).is_some()
}

#[cfg(feature = "flexbox")]
#[derive(Clone, Copy)]
enum RowBound {
    Floor,
    Ceiling,
}

/// A wrapper struct for anything that `Deref`s to a [`stylo::ComputedValues`](ComputedValues) (can be pointed to by an `&` reference, [`Arc`](std::sync::Arc),
/// [`Ref`](std::cell::Ref), etc). It implements [`taffy`]'s [layout traits](taffy::traits) and can used with Taffy's [layout algorithms](taffy::compute).
pub struct TaffyStyloStyle<T: Deref<Target = ComputedValues>> {
    /// The stylo style
    pub style: T,
    /// Extra node-derived flags that are not part of the stylo style
    pub flags: StyleFlags,
    pub collapsed_border: Option<taffy::Rect<f32>>,
    pub custom_bars: Option<crate::gutter::BarSizes>,
    pub device_scale: f32,
    /// The writing mode of the algorithm laying this box out, whose inline/block axes the Taffy
    /// getters are expressed in (see [`crate::writing_mode`]). Defaults to the style's own.
    #[cfg(feature = "writing-mode")]
    pub layout_wm: WritingMode,
    /// Whether `align-self` of this node is applied in the layout writing mode's inline axis (the node is an item
    /// or out-of-flow child of a column flex container) rather than its block axis.
    #[cfg(feature = "writing-mode")]
    pub align_axis_is_inline: bool,
    /// When set, percentages in `padding` resolve against this length instead of being passed to
    /// Taffy. Used for a box in an orthogonal flow, whose padding percentages resolve against its
    /// containing block's inline size while Taffy would resolve them against the (transposed)
    /// `parent_size.width`, i.e. the containing block's block size.
    #[cfg(feature = "writing-mode")]
    pub percent_basis: Option<f32>,
    pub min_limit: taffy::Size<Option<f32>>,
    pub max_limit: taffy::Size<Option<f32>>,
}

impl<T: Deref<Target = ComputedValues>> TaffyStyloStyle<T> {
    /// The display used for contents layout, including button-input fixups.
    #[inline]
    pub fn effective_display(&self) -> stylo::Display {
        let display = self.style.clone_display();
        if self.flags.contains(StyleFlags::IS_BUTTON_INPUT) {
            convert::button_input_display(display)
        } else {
            display
        }
    }

    /// Create a new [`TaffyStyloStyle`] from a stylo style and [`StyleFlags`], expressed in the
    /// style's own writing mode
    pub fn new(style: T, flags: StyleFlags) -> Self {
        #[cfg(feature = "writing-mode")]
        let layout_wm = style.writing_mode;
        Self {
            style,
            flags,
            collapsed_border: None,
            custom_bars: None,
            device_scale: 0.0,
            #[cfg(feature = "writing-mode")]
            layout_wm,
            #[cfg(feature = "writing-mode")]
            align_axis_is_inline: false,
            #[cfg(feature = "writing-mode")]
            percent_basis: None,
            min_limit: taffy::Size::NONE,
            max_limit: taffy::Size::NONE,
        }
    }

    /// Create a new [`TaffyStyloStyle`] expressed in the axes of `layout_wm`, the writing mode of
    /// the algorithm laying this box out. Without the `writing-mode` feature it is ignored.
    pub fn new_in(style: T, flags: StyleFlags, layout_wm: WritingMode) -> Self {
        #[cfg(not(feature = "writing-mode"))]
        let _ = layout_wm;
        Self {
            style,
            flags,
            collapsed_border: None,
            custom_bars: None,
            device_scale: 0.0,
            #[cfg(feature = "writing-mode")]
            layout_wm,
            #[cfg(feature = "writing-mode")]
            align_axis_is_inline: false,
            #[cfg(feature = "writing-mode")]
            percent_basis: None,
            min_limit: taffy::Size::NONE,
            max_limit: taffy::Size::NONE,
        }
    }

    /// The writing mode the getters are expressed in (the style's own without the feature)
    #[inline]
    fn layout_wm(&self) -> WritingMode {
        #[cfg(feature = "writing-mode")]
        {
            self.layout_wm
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            self.style.writing_mode
        }
    }

    #[inline]
    fn align_axis_is_inline(this: &Self) -> bool {
        #[cfg(feature = "writing-mode")]
        {
            this.align_axis_is_inline
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let _ = this;
            false
        }
    }

    #[inline]
    fn percent_basis(this: &Self) -> Option<f32> {
        #[cfg(feature = "writing-mode")]
        {
            this.percent_basis
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let _ = this;
            None
        }
    }

    /// Map a physical rect into the layout writing mode's axes
    #[inline]
    fn rect<U>(&self, physical: taffy::Rect<U>) -> taffy::Rect<U> {
        self.layout_wm().logical_rect(physical)
    }

    #[inline]
    fn shown_scrollbars(&self) -> crate::gutter::ShownScrollbars {
        crate::gutter::ShownScrollbars {
            block: self.flags.contains(StyleFlags::SHOWS_BLOCK_SCROLLBAR),
            inline: self.flags.contains(StyleFlags::SHOWS_INLINE_SCROLLBAR),
            custom: self.custom_bars,
        }
    }

    fn gutter_padding(
        &self,
        padding: taffy::Rect<taffy::LengthPercentage>,
    ) -> taffy::Rect<taffy::LengthPercentage> {
        if self.flags.contains(StyleFlags::OVERFLOW_TO_VIEWPORT) {
            return padding;
        }
        crate::gutter::pad(
            padding,
            &self.style,
            self.device_scale,
            self.shown_scrollbars(),
        )
    }

    #[inline]
    fn gutter_size(&self, size: taffy::Size<taffy::Dimension>) -> taffy::Size<taffy::Dimension> {
        if self
            .flags
            .intersects(StyleFlags::OVERFLOW_TO_VIEWPORT | StyleFlags::FITS_ITS_CONTENT)
        {
            return self.gutter_size_apart(size);
        }
        crate::gutter::shrink_size(
            size,
            &self.style,
            self.device_scale,
            self.shown_scrollbars(),
        )
    }

    #[cold]
    #[inline(never)]
    fn gutter_size_apart(
        &self,
        size: taffy::Size<taffy::Dimension>,
    ) -> taffy::Size<taffy::Dimension> {
        let mut size = if self.flags.contains(StyleFlags::OVERFLOW_TO_VIEWPORT) {
            size
        } else {
            crate::gutter::shrink_size(
                size,
                &self.style,
                self.device_scale,
                self.shown_scrollbars(),
            )
        };
        if self.flags.contains(StyleFlags::FITS_ITS_CONTENT) {
            let inline_is_width = self
                .size(taffy::Size {
                    width: true,
                    height: false,
                })
                .width;
            let inline = if inline_is_width {
                &mut size.width
            } else {
                &mut size.height
            };
            if inline.is_auto() {
                *inline = taffy::Dimension::fit_content();
            }
        }
        size
    }

    fn gutter_bounds(
        &self,
        size: taffy::Size<taffy::LengthPercentageAuto>,
    ) -> taffy::Size<taffy::LengthPercentageAuto> {
        if self.flags.contains(StyleFlags::OVERFLOW_TO_VIEWPORT) {
            return size;
        }
        crate::gutter::shrink_bounds(
            size,
            &self.style,
            self.device_scale,
            self.shown_scrollbars(),
        )
    }

    /// Map a physical size into the layout writing mode's axes
    #[inline]
    fn size<U>(&self, physical: taffy::Size<U>) -> taffy::Size<U> {
        self.layout_wm().logical_size(physical)
    }

    #[inline]
    fn styled_min_size(&self) -> taffy::Size<taffy::LengthPercentageAuto> {
        let position_styles = self.style.get_position();
        let size = self.size(
            self.gutter_bounds(
                taffy::Size {
                    width: convert::min_size(&position_styles.min_width),
                    height: if convert::is_table_cell(&self.style) {
                        let height = convert::dimension(&position_styles.height);
                        if height.tag() == taffy::CompactLength::LENGTH_TAG {
                            taffy::style_helpers::length(height.value())
                        } else {
                            taffy::style_helpers::auto()
                        }
                    } else {
                        convert::min_size(&position_styles.min_height)
                    },
                }
                .map(|value| value.in_layout_units(self.device_scale)),
            ),
        );
        self.limited(size, self.min_limit, false)
    }

    #[inline]
    fn styled_max_size(&self) -> taffy::Size<taffy::LengthPercentageAuto> {
        let position_styles = self.style.get_position();
        let size = self.size(
            self.gutter_bounds(
                taffy::Size {
                    width: convert::max_size(&position_styles.max_width),
                    height: convert::max_size(&position_styles.max_height),
                }
                .map(|value| value.in_layout_units(self.device_scale)),
            ),
        );
        self.limited(size, self.max_limit, true)
    }

    #[cfg(feature = "flexbox")]
    #[inline]
    fn bounded_by_basis(
        &self,
        limits: taffy::Size<taffy::LengthPercentageAuto>,
        bound: RowBound,
    ) -> taffy::Size<taffy::LengthPercentageAuto> {
        if !self.flags.contains(StyleFlags::SIZES_PARENT_ROW) {
            return limits;
        }
        let position = self.style.get_position();
        let holds_basis = match bound {
            RowBound::Floor => position.flex_shrink.0 == 0.0,
            RowBound::Ceiling => position.flex_grow.0 == 0.0,
        };
        let basis = convert::flex_basis(&position.flex_basis)
            .in_layout_units(self.device_scale)
            .into_option();
        let (true, Some(basis)) = (holds_basis, basis) else {
            return limits;
        };
        let length = |limit: taffy::LengthPercentageAuto| {
            let raw = limit.into_raw();
            (raw.tag() == taffy::CompactLength::LENGTH_TAG).then(|| raw.value())
        };
        let floor = length(self.styled_min_size().width).unwrap_or(0.0);
        let ceiling = length(self.styled_max_size().width).unwrap_or(f32::INFINITY);
        taffy::Size {
            width: taffy::LengthPercentageAuto::length(basis.min(ceiling).max(floor)),
            height: limits.height,
        }
    }

    #[inline]
    fn limited(
        &self,
        style: taffy::Size<taffy::LengthPercentageAuto>,
        limit: taffy::Size<Option<f32>>,
        is_ceiling: bool,
    ) -> taffy::Size<taffy::LengthPercentageAuto> {
        if self
            .flags
            .intersects(StyleFlags::IGNORE_SIZE_LIMITS | StyleFlags::HOLDS_SIZE_LIMITS)
        {
            return self.limited_apart(style, limit, is_ceiling);
        }
        style.zip_map(limit, |style, limit| {
            limit.map_or(style, taffy::LengthPercentageAuto::length)
        })
    }

    #[cold]
    #[inline(never)]
    fn limited_apart(
        &self,
        style: taffy::Size<taffy::LengthPercentageAuto>,
        limit: taffy::Size<Option<f32>>,
        is_ceiling: bool,
    ) -> taffy::Size<taffy::LengthPercentageAuto> {
        if self.flags.contains(StyleFlags::IGNORE_SIZE_LIMITS) {
            return taffy::Size::auto();
        }
        let held = if is_ceiling && convert::is_table_cell(&self.style) {
            taffy::Size::auto()
        } else {
            self.kept_off_sized_axes(style, is_ceiling)
        };
        held.zip_map(limit, |style, limit| {
            limit.map_or(style, taffy::LengthPercentageAuto::length)
        })
    }

    fn sized_axes(&self) -> taffy::Size<bool> {
        let position_styles = self.style.get_position();
        if convert::aspect_ratio(position_styles.aspect_ratio).is_none() {
            return taffy::Size {
                width: false,
                height: false,
            };
        }
        self.size(taffy::Size {
            width: !convert::dimension(&position_styles.width).is_auto(),
            height: convert::dimension(&position_styles.height).tag()
                == taffy::CompactLength::LENGTH_TAG,
        })
    }

    fn kept_off_sized_axes(
        &self,
        limits: taffy::Size<taffy::LengthPercentageAuto>,
        is_ceiling: bool,
    ) -> taffy::Size<taffy::LengthPercentageAuto> {
        let sized = self.sized_axes();
        let inert = taffy::LengthPercentageAuto::length(if is_ceiling { UNBOUNDED } else { 0.0 });
        taffy::Size {
            width: if sized.width && limits.width.is_auto() && !limits.height.is_auto() {
                inert
            } else {
                limits.width
            },
            height: if sized.height && limits.height.is_auto() && !limits.width.is_auto() {
                inert
            } else {
                limits.height
            },
        }
    }
}

// Deref<stylo::ComputedValues> impl
impl<T: Deref<Target = ComputedValues>> From<T> for TaffyStyloStyle<T> {
    fn from(value: T) -> Self {
        Self::new(value, StyleFlags::empty())
    }
}

// Into<taffy::Style> impl
impl<T: Deref<Target = ComputedValues>> From<TaffyStyloStyle<T>> for taffy::Style<Atom> {
    fn from(value: TaffyStyloStyle<T>) -> Self {
        let mut style = convert::to_taffy_style(&value.style, value.device_scale);
        value.layout_wm().transpose_style(&mut style);
        style.item_is_replaced = value.flags.contains(StyleFlags::IS_REPLACED);
        if value.flags.contains(StyleFlags::OVERFLOW_TO_VIEWPORT) {
            style.overflow = taffy::Point {
                x: taffy::Overflow::Visible,
                y: taffy::Overflow::Visible,
            };
        }
        style.item_is_compressible_replaced = value
            .flags
            .intersects(StyleFlags::IS_REPLACED | StyleFlags::IS_COMPRESSIBLE_REPLACED);
        style
    }
}

// CoreStyle impl
impl<T: Deref<Target = ComputedValues>> taffy::CoreStyle for TaffyStyloStyle<T> {
    type CustomIdent = Atom;

    #[inline]
    fn box_generation_mode(&self) -> taffy::BoxGenerationMode {
        convert::box_generation_mode(self.style.get_box().display)
    }

    #[inline]
    fn is_block(&self) -> bool {
        // Button inputs always establish an independent formatting context.
        !self
            .flags
            .intersects(StyleFlags::IS_BUTTON_INPUT | StyleFlags::IS_FIELDSET)
            && convert::is_block(self.effective_display())
    }

    #[inline]
    fn is_compressible_replaced(&self) -> bool {
        self.flags
            .intersects(StyleFlags::IS_REPLACED | StyleFlags::IS_COMPRESSIBLE_REPLACED)
    }

    #[inline]
    fn is_replaced(&self) -> bool {
        self.flags.contains(StyleFlags::IS_REPLACED)
    }

    #[inline]
    fn box_sizing(&self) -> taffy::BoxSizing {
        convert::box_sizing(self.style.get_position().box_sizing)
    }

    #[inline]
    fn direction(&self) -> taffy::Direction {
        self.layout_wm().direction_of(self.style.writing_mode)
    }

    #[inline]
    fn overflow(&self) -> taffy::Point<taffy::Overflow> {
        if self
            .flags
            .intersects(StyleFlags::OVERFLOW_TO_VIEWPORT | StyleFlags::SIZES_PARENT_ROW)
        {
            return taffy::Point {
                x: taffy::Overflow::Visible,
                y: taffy::Overflow::Visible,
            };
        }
        self.layout_wm().logical_point(crate::gutter::overflow(
            &self.style,
            self.shown_scrollbars(),
        ))
    }

    #[inline]
    fn scrollbar_width(&self) -> f32 {
        if self.flags.contains(StyleFlags::OVERFLOW_TO_VIEWPORT) {
            return 0.0;
        }
        convert::layout_unit_px(
            crate::gutter::taffy_width(&self.style, self.shown_scrollbars()),
            self.device_scale,
        )
    }

    #[inline]
    fn contain(&self) -> taffy::Contain {
        let box_styles = self.style.get_box();
        convert::contain(box_styles.contain, self.effective_display())
    }

    #[inline]
    fn position(&self) -> taffy::Position {
        convert::position(self.style.get_box().position)
    }

    #[inline]
    fn is_containing_block(&self) -> taffy::ContainingBlockClaims {
        let mut claims = convert::containing_block_claims(&self.style);
        claims.absolute |= self.flags.contains(StyleFlags::SPAN_ABSOLUTE_CB);
        claims.fixed |= self.flags.contains(StyleFlags::SPAN_FIXED_CB);
        claims
    }

    #[inline]
    fn inset(&self) -> taffy::Rect<taffy::LengthPercentageAuto> {
        self.rect(
            convert::inset_rect(&self.style).map(|value| value.in_layout_units(self.device_scale)),
        )
    }

    #[inline]
    fn size(&self) -> taffy::Size<taffy::Dimension> {
        let position_styles = self.style.get_position();
        self.size(
            self.gutter_size(
                taffy::Size {
                    width: convert::dimension(&position_styles.width),
                    height: if convert::is_table_cell(&self.style) {
                        taffy::style_helpers::auto()
                    } else {
                        convert::dimension(&position_styles.height)
                    },
                }
                .map(|value| value.in_layout_units(self.device_scale)),
            ),
        )
    }

    #[inline]
    fn min_size(&self) -> taffy::Size<taffy::LengthPercentageAuto> {
        let limits = self.styled_min_size();
        #[cfg(feature = "flexbox")]
        let limits = self.bounded_by_basis(limits, RowBound::Floor);
        limits
    }

    #[inline]
    fn max_size(&self) -> taffy::Size<taffy::LengthPercentageAuto> {
        let limits = self.styled_max_size();
        #[cfg(feature = "flexbox")]
        let limits = self.bounded_by_basis(limits, RowBound::Ceiling);
        limits
    }

    #[inline]
    fn aspect_ratio(&self) -> Option<f32> {
        if self.flags.contains(StyleFlags::IGNORE_ASPECT_RATIO) {
            return None;
        }
        let ratio = convert::aspect_ratio(self.style.get_position().aspect_ratio);
        self.layout_wm().logical_aspect_ratio(ratio)
    }

    #[inline]
    fn margin(&self) -> taffy::Rect<taffy::LengthPercentageAuto> {
        let margin_styles = self.style.get_margin();
        let mut margin = self.rect(
            taffy::Rect {
                left: convert::margin(&margin_styles.margin_left),
                right: convert::margin(&margin_styles.margin_right),
                top: convert::margin(&margin_styles.margin_top),
                bottom: convert::margin(&margin_styles.margin_bottom),
            }
            .map(|value| value.in_layout_units(self.device_scale)),
        );
        if self.flags.contains(StyleFlags::MARGINS_ADDED_BY_ROW) {
            margin.left = taffy::LengthPercentageAuto::length(0.0);
            margin.right = taffy::LengthPercentageAuto::length(0.0);
        }
        margin
    }

    #[inline]
    fn padding(&self) -> taffy::Rect<taffy::LengthPercentage> {
        if self.flags.contains(StyleFlags::IS_NATIVE_TOGGLE) {
            return taffy::style_helpers::zero();
        }
        let padding_styles = self.style.get_padding();
        if let Some(basis) = Self::percent_basis(self) {
            let resolve = |value: &stylo::LengthPercentage| {
                taffy::LengthPercentage::length(
                    convert::length_percentage(value)
                        .resolve_or_zero(Some(basis), convert::resolve_calc_value),
                )
            };
            return self.rect(
                self.gutter_padding(
                    taffy::Rect {
                        left: resolve(&padding_styles.padding_left.0),
                        right: resolve(&padding_styles.padding_right.0),
                        top: resolve(&padding_styles.padding_top.0),
                        bottom: resolve(&padding_styles.padding_bottom.0),
                    }
                    .map(|value| value.in_layout_units(self.device_scale)),
                ),
            );
        }
        self.rect(
            self.gutter_padding(
                taffy::Rect {
                    left: convert::length_percentage(&padding_styles.padding_left.0),
                    right: convert::length_percentage(&padding_styles.padding_right.0),
                    top: convert::length_percentage(&padding_styles.padding_top.0),
                    bottom: convert::length_percentage(&padding_styles.padding_bottom.0),
                }
                .map(|value| value.in_layout_units(self.device_scale)),
            ),
        )
    }

    #[inline]
    fn border(&self) -> taffy::Rect<taffy::LengthPercentage> {
        if self.flags.contains(StyleFlags::IS_NATIVE_TOGGLE) {
            return taffy::style_helpers::zero();
        }
        let border_styles = self.style.get_border();
        let border = self.rect(taffy::Rect {
            left: convert::border(
                &border_styles.border_left_width,
                border_styles.border_left_style,
                self.device_scale,
            ),
            right: convert::border(
                &border_styles.border_right_width,
                border_styles.border_right_style,
                self.device_scale,
            ),
            top: convert::border(
                &border_styles.border_top_width,
                border_styles.border_top_style,
                self.device_scale,
            ),
            bottom: convert::border(
                &border_styles.border_bottom_width,
                border_styles.border_bottom_style,
                self.device_scale,
            ),
        });
        match self.collapsed_border {
            Some(half) if convert::is_collapsed_cell(&self.style) => {
                self.rect(half.map(taffy::style_helpers::length))
            }
            _ => border,
        }
    }
}

// BlockContainerStyle impl
#[cfg(feature = "block")]
impl<T: Deref<Target = ComputedValues>> taffy::BlockContainerStyle for TaffyStyloStyle<T> {
    #[inline]
    fn text_align(&self) -> taffy::TextAlign {
        let align = convert::text_align(self.style.clone_text_align());
        self.layout_wm().logical_text_align(align)
    }

    #[inline]
    fn align_content(&self) -> taffy::AlignContent {
        let display = self.effective_display();
        let align_content =
            convert::content_alignment(self.style.get_position().align_content, display);
        if align_content.keyword() == taffy::AlignContentKeyword::Normal
            && self
                .flags
                .intersects(StyleFlags::IS_BUTTON | StyleFlags::IS_BUTTON_INPUT)
            && matches!(
                display.inside(),
                stylo::DisplayInside::Flow | stylo::DisplayInside::FlowRoot
            )
        {
            taffy::AlignContent::SAFE_CENTER
        } else if align_content.keyword() == taffy::AlignContentKeyword::Normal
            && display.inside() == stylo::DisplayInside::TableCell
        {
            convert::table_cell_vertical_align(&self.style).unwrap_or(align_content)
        } else if align_content.keyword() == taffy::AlignContentKeyword::Normal
            && !self.style.get_box().container_type.is_normal()
        {
            taffy::AlignContent::START
        } else {
            align_content
        }
    }

    #[inline]
    fn justify_items(&self) -> taffy::AlignItems {
        self.inline_item_alignment((self.style.get_position().justify_items.computed.0).0)
            .unwrap_or(taffy::AlignItems::NORMAL)
    }
}

impl<T: Deref<Target = ComputedValues>> TaffyStyloStyle<T> {
    /// Item alignment in the layout writing mode's inline axis; `left`/`right` resolve against it.
    #[inline]
    fn inline_item_alignment(&self, input: stylo::AlignFlags) -> Option<taffy::AlignItems> {
        convert::item_alignment(input, self.layout_wm().inline_left_is_end())
    }

    /// How `left` resolves for content distributed along the layout writing mode's inline or block axis
    /// (`None`: the block axis of a horizontal writing mode, where `left`/`right` behave as `start`).
    #[inline]
    fn content_left_is_end(&self, main_is_inline: bool) -> Option<bool> {
        if main_is_inline {
            Some(self.layout_wm().inline_left_is_end())
        } else if self.layout_wm().swaps_axes() {
            Some(self.layout_wm().block_left_is_end())
        } else {
            None
        }
    }

    /// `align-self`/`justify-self` of a flex or grid item in the layout writing mode's block axis
    /// (`block_axis`) or inline axis.
    #[inline]
    fn self_alignment(
        &self,
        input: stylo::AlignFlags,
        block_axis: bool,
    ) -> Option<taffy::AlignItems> {
        if block_axis {
            self.block_item_alignment(input)
        } else {
            self.inline_item_alignment(input)
        }
    }

    /// `align-self`/`justify-self` of a block-level or out-of-flow box in the layout writing mode's
    /// block axis (`block_axis`) or inline axis.
    #[inline]
    fn oof_self_alignment(
        &self,
        input: stylo::AlignFlags,
        block_axis: bool,
    ) -> Option<taffy::AlignItems> {
        if block_axis {
            self.block_item_alignment(input)
        } else {
            self.oof_inline_item_alignment(input)
        }
    }

    /// Inline-axis alignment of a block-level or out-of-flow box: `left`/`right` resolve to the
    /// box's own `self-start`/`self-end`, which Taffy maps back through [`direction`](Self::direction).
    #[inline]
    fn oof_inline_item_alignment(&self, input: stylo::AlignFlags) -> Option<taffy::AlignItems> {
        let layout_wm = self.layout_wm();
        let own_is_rtl = layout_wm.direction_of(self.style.writing_mode) == taffy::Direction::Rtl;
        convert::oof_item_alignment(input, Some(own_is_rtl != layout_wm.line_left_is_bottom()))
    }

    /// Resolve percentage padding against `basis` instead of the parent's inline size (a box laid
    /// out in an orthogonal flow). No-op without the `writing-mode` feature.
    #[inline]
    pub fn set_percent_basis(&mut self, basis: Option<f32>) {
        #[cfg(feature = "writing-mode")]
        {
            self.percent_basis = basis;
        }
        #[cfg(not(feature = "writing-mode"))]
        let _ = (self, basis);
    }

    /// Item alignment in the layout writing mode's block axis. With the feature on, `self-start`/`self-end`
    /// are resolved here against
    /// the node's own writing mode because Taffy treats its block axis as having no direction.
    #[inline]
    fn block_item_alignment(&self, input: stylo::AlignFlags) -> Option<taffy::AlignItems> {
        let mut align = if self.layout_wm().swaps_axes() {
            convert::item_alignment(input, self.layout_wm().block_left_is_end())?
        } else {
            convert::oof_item_alignment(input, None)?
        };
        if cfg!(feature = "writing-mode") {
            let reversed = self
                .layout_wm()
                .block_start_is_reversed(self.style.writing_mode);
            align.keyword = match align.keyword {
                taffy::AlignItemsKeyword::SelfStart if reversed => taffy::AlignItemsKeyword::End,
                taffy::AlignItemsKeyword::SelfStart => taffy::AlignItemsKeyword::Start,
                taffy::AlignItemsKeyword::SelfEnd if reversed => taffy::AlignItemsKeyword::Start,
                taffy::AlignItemsKeyword::SelfEnd => taffy::AlignItemsKeyword::End,
                keyword => keyword,
            };
        }
        Some(align)
    }
}

// BlockItemStyle impl
#[cfg(feature = "block")]
impl<T: Deref<Target = ComputedValues>> taffy::BlockItemStyle for TaffyStyloStyle<T> {
    #[inline]
    fn is_table(&self) -> bool {
        convert::is_table(self.effective_display())
    }

    #[inline]
    fn align_self(&self) -> Option<taffy::AlignSelf> {
        self.oof_self_alignment(
            self.style.get_position().align_self.0,
            !Self::align_axis_is_inline(self),
        )
    }

    #[inline]
    fn justify_self(&self) -> Option<taffy::AlignSelf> {
        self.oof_self_alignment(
            self.style.get_position().justify_self.0,
            Self::align_axis_is_inline(self),
        )
    }

    #[inline]
    fn align_content(&self) -> taffy::AlignContent {
        taffy::BlockContainerStyle::align_content(self)
    }

    #[cfg(feature = "floats")]
    #[inline]
    fn float(&self) -> taffy::Float {
        let float = convert::float(self.style.clone_float());
        self.layout_wm().logical_float(float)
    }

    #[cfg(feature = "floats")]
    #[inline]
    fn clear(&self) -> taffy::Clear {
        let clear = convert::clear(self.style.clone_clear());
        self.layout_wm().logical_clear(clear)
    }
}

// FlexboxContainerStyle impl
#[cfg(feature = "flexbox")]
impl<T: Deref<Target = ComputedValues>> taffy::FlexboxContainerStyle for TaffyStyloStyle<T> {
    #[inline]
    fn flex_direction(&self) -> taffy::FlexDirection {
        convert::flex_direction(self.style.get_position().flex_direction)
    }

    #[inline]
    fn flex_wrap(&self) -> taffy::FlexWrap {
        convert::flex_wrap(self.style.get_position().flex_wrap)
    }

    #[inline]
    fn flex_line_count(&self) -> u16 {
        convert::flex_line_count(self.style.get_position().flex_line_count)
    }

    #[inline]
    fn gap(&self) -> taffy::Size<taffy::LengthPercentage> {
        let position_styles = self.style.get_position();
        taffy::Size {
            width: convert::gap(&position_styles.column_gap),
            height: convert::gap(&position_styles.row_gap),
        }
        .map(|value| value.in_layout_units(self.device_scale))
    }

    #[inline]
    fn align_content(&self) -> taffy::AlignContent {
        convert::content_alignment(
            self.style.get_position().align_content,
            self.style.clone_display(),
        )
    }

    #[inline]
    fn align_items(&self) -> taffy::AlignItems {
        convert::default_item_alignment(self.style.get_position().align_items.0, false)
    }

    #[inline]
    fn justify_content(&self) -> taffy::JustifyContent {
        let position_styles = self.style.get_position();
        {
            let main_is_inline = matches!(
                position_styles.flex_direction,
                stylo::FlexDirection::Row | stylo::FlexDirection::RowReverse
            );
            convert::justify_content_in(
                position_styles.justify_content,
                self.content_left_is_end(main_is_inline),
                self.style.clone_display(),
            )
        }
    }
}

// FlexboxItemStyle impl
#[cfg(feature = "flexbox")]
impl<T: Deref<Target = ComputedValues>> taffy::FlexboxItemStyle for TaffyStyloStyle<T> {
    #[inline]
    fn flex_basis(&self) -> taffy::Dimension {
        convert::flex_basis(&self.style.get_position().flex_basis)
            .in_layout_units(self.device_scale)
    }

    #[inline]
    fn flex_grow(&self) -> f32 {
        self.style.get_position().flex_grow.0
    }

    #[inline]
    fn flex_shrink(&self) -> f32 {
        let shrink = self.style.get_position().flex_shrink.0;
        if shrink == 0.0 && self.flags.contains(StyleFlags::SIZES_PARENT_ROW) {
            1.0
        } else {
            shrink
        }
    }

    #[inline]
    fn align_self(&self) -> Option<taffy::AlignSelf> {
        self.self_alignment(
            self.style.get_position().align_self.0,
            !Self::align_axis_is_inline(self),
        )
    }
}

#[cfg(feature = "grid")]
pub(crate) struct GridAreaWrapper<'a>(pub &'a [NamedArea]);
#[cfg(feature = "grid")]
impl<'a> IntoIterator for GridAreaWrapper<'a> {
    type Item = taffy::GridTemplateArea<Atom>;

    type IntoIter = std::iter::Map<
        std::slice::Iter<'a, NamedArea>,
        for<'b> fn(&'b NamedArea) -> taffy::GridTemplateArea<Atom>,
    >;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter().map(convert::grid_template_area)
    }
}

#[cfg(feature = "grid")]
type SliceMapIter<'a, Input, Output> =
    core::iter::Map<core::slice::Iter<'a, Input>, for<'c> fn(&'c Input) -> Output>;
#[cfg(feature = "grid")]
type SliceMapRefIter<'a, Input, Output> =
    core::iter::Map<core::slice::Iter<'a, Input>, for<'c> fn(&'c Input) -> &'c Output>;

// Line name iterator type aliases
#[cfg(feature = "grid")]
type LineNameSetIter<'a> = SliceMapRefIter<'a, CustomIdent, Atom>;
#[cfg(feature = "grid")]
type LineNameIter<'a> = core::iter::Map<
    core::slice::Iter<'a, OwnedSlice<CustomIdent>>,
    fn(&OwnedSlice<CustomIdent>) -> LineNameSetIter<'_>,
>;

#[derive(Clone)]
#[cfg(feature = "grid")]
pub struct StyloLineNameIter<'a>(LineNameIter<'a>);
#[cfg(feature = "grid")]
impl<'a> StyloLineNameIter<'a> {
    /// Create a new `StyloLineNameIter`
    pub fn new(names: &'a OwnedSlice<OwnedSlice<CustomIdent>>) -> Self {
        Self(names.iter().map(|names| names.iter().map(|ident| &ident.0)))
    }
}
#[cfg(feature = "grid")]
impl<'a> Iterator for StyloLineNameIter<'a> {
    type Item = core::iter::Map<core::slice::Iter<'a, CustomIdent>, fn(&CustomIdent) -> &Atom>;
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next()
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}
#[cfg(feature = "grid")]
impl ExactSizeIterator for StyloLineNameIter<'_> {}
#[cfg(feature = "grid")]
impl<'a> taffy::TemplateLineNames<'a, Atom> for StyloLineNameIter<'a> {
    type LineNameSet<'b>
        = SliceMapRefIter<'b, CustomIdent, Atom>
    where
        Self: 'b;
}
#[cfg(feature = "grid")]
#[derive(Clone)]
pub struct TrackSizes<'a> {
    tracks: core::slice::Iter<'a, TrackSize<LengthPercentage>>,
    scale: f32,
}

#[cfg(feature = "grid")]
impl Iterator for TrackSizes<'_> {
    type Item = taffy::TrackSizingFunction;

    fn next(&mut self) -> Option<Self::Item> {
        self.tracks
            .next()
            .map(|track| convert::track_size(track, self.scale))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.tracks.size_hint()
    }
}

#[cfg(feature = "grid")]
impl ExactSizeIterator for TrackSizes<'_> {}

#[cfg(feature = "grid")]
#[derive(Clone)]
pub struct TemplateTracks<'a> {
    values: core::slice::Iter<'a, TrackListValue<LengthPercentage, i32>>,
    scale: f32,
}

#[cfg(feature = "grid")]
impl<'a> Iterator for TemplateTracks<'a> {
    type Item = taffy::GenericGridTemplateComponent<Atom, RepetitionWrapper<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        self.values.next().map(|track| match track {
            stylo::TrackListValue::TrackSize(size) => {
                taffy::GenericGridTemplateComponent::Single(convert::track_size(size, self.scale))
            }
            stylo::TrackListValue::TrackRepeat(repeat) => {
                taffy::GenericGridTemplateComponent::Repeat(RepetitionWrapper(repeat, self.scale))
            }
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.values.size_hint()
    }
}

#[cfg(feature = "grid")]
impl ExactSizeIterator for TemplateTracks<'_> {}

#[cfg(feature = "grid")]
pub struct RepetitionWrapper<'a>(&'a TrackRepeat<LengthPercentage, i32>, f32);
#[cfg(feature = "grid")]
impl taffy::GenericRepetition for RepetitionWrapper<'_> {
    type CustomIdent = Atom;

    type RepetitionTrackList<'a>
        = TrackSizes<'a>
    where
        Self: 'a;

    type TemplateLineNames<'a>
        = StyloLineNameIter<'a>
    where
        Self: 'a;

    fn count(&self) -> taffy::RepetitionCount {
        convert::track_repeat(self.0.count)
    }

    fn tracks(&self) -> Self::RepetitionTrackList<'_> {
        TrackSizes {
            tracks: self.0.track_sizes.iter(),
            scale: self.1,
        }
    }

    fn lines_names(&self) -> Self::TemplateLineNames<'_> {
        StyloLineNameIter::new(&self.0.line_names)
    }
}

/// Physical grid style accessors. The `*_source` helpers pick the physical property that plays the
/// given Taffy role in the layout writing mode (rows and columns swap in a vertical one).
#[cfg(feature = "grid")]
impl<T: Deref<Target = ComputedValues>> TaffyStyloStyle<T> {
    #[inline]
    fn template_rows_source(&self) -> &stylo::GenericGridTemplateComponent<LengthPercentage, i32> {
        let position_styles = self.style.get_position();
        &position_styles.grid_template_rows
    }

    #[inline]
    fn template_columns_source(
        &self,
    ) -> &stylo::GenericGridTemplateComponent<LengthPercentage, i32> {
        let position_styles = self.style.get_position();
        &position_styles.grid_template_columns
    }

    #[inline]
    fn auto_rows_source(&self) -> &stylo::ImplicitGridTracks {
        let position_styles = self.style.get_position();
        &position_styles.grid_auto_rows
    }

    #[inline]
    fn auto_columns_source(&self) -> &stylo::ImplicitGridTracks {
        let position_styles = self.style.get_position();
        &position_styles.grid_auto_columns
    }

    #[inline]
    fn grid_row_placement(&self) -> taffy::Line<taffy::GridPlacement<Atom>> {
        let position_styles = self.style.get_position();
        taffy::Line {
            start: convert::grid_line(&position_styles.grid_row_start),
            end: convert::grid_line(&position_styles.grid_row_end),
        }
    }

    #[inline]
    fn grid_column_placement(&self) -> taffy::Line<taffy::GridPlacement<Atom>> {
        let position_styles = self.style.get_position();
        taffy::Line {
            start: convert::grid_line(&position_styles.grid_column_start),
            end: convert::grid_line(&position_styles.grid_column_end),
        }
    }
}

#[cfg(feature = "grid")]
impl<T: Deref<Target = ComputedValues>> taffy::GridContainerStyle for TaffyStyloStyle<T> {
    type Repetition<'a>
        = RepetitionWrapper<'a>
    where
        Self: 'a;

    type TemplateTrackList<'a>
        = TemplateTracks<'a>
    where
        Self: 'a;

    type AutoTrackList<'a>
        = TrackSizes<'a>
    where
        Self: 'a;

    type TemplateLineNames<'a>
        = StyloLineNameIter<'a>
    where
        Self: 'a;
    type GridTemplateAreas<'a>
        = SliceMapIter<'a, NamedArea, taffy::GridTemplateArea<Atom>>
    where
        Self: 'a;

    #[inline]
    fn grid_template_rows(&self) -> Option<Self::TemplateTrackList<'_>> {
        match self.template_rows_source() {
            // TODO: Implement subgrid
            stylo::GenericGridTemplateComponent::None
            | stylo::GenericGridTemplateComponent::Subgrid(_) => None,
            stylo::GenericGridTemplateComponent::TrackList(list) => Some(TemplateTracks {
                values: list.values.iter(),
                scale: self.device_scale,
            }),
        }
    }

    #[inline]
    fn grid_template_columns(&self) -> Option<Self::TemplateTrackList<'_>> {
        match self.template_columns_source() {
            // TODO: Implement subgrid
            stylo::GenericGridTemplateComponent::None
            | stylo::GenericGridTemplateComponent::Subgrid(_) => None,
            stylo::GenericGridTemplateComponent::TrackList(list) => Some(TemplateTracks {
                values: list.values.iter(),
                scale: self.device_scale,
            }),
        }
    }

    #[inline]
    fn grid_auto_rows(&self) -> Self::AutoTrackList<'_> {
        TrackSizes {
            tracks: self.auto_rows_source().0.iter(),
            scale: self.device_scale,
        }
    }

    #[inline]
    fn grid_auto_columns(&self) -> Self::AutoTrackList<'_> {
        TrackSizes {
            tracks: self.auto_columns_source().0.iter(),
            scale: self.device_scale,
        }
    }

    fn grid_template_areas(&self) -> Option<Self::GridTemplateAreas<'_>> {
        match &self.style.get_position().grid_template_areas {
            GridTemplateAreas::Areas(areas) => {
                Some(areas.0.areas.iter().map(convert::grid_template_area))
            }
            GridTemplateAreas::None => None,
        }
    }

    fn grid_template_area_row_count(&self) -> u16 {
        match &self.style.get_position().grid_template_areas {
            GridTemplateAreas::Areas(areas) => convert::saturating_u16(areas.0.strings.len()),
            GridTemplateAreas::None => 0,
        }
    }

    fn grid_template_area_column_count(&self) -> u16 {
        match &self.style.get_position().grid_template_areas {
            GridTemplateAreas::Areas(areas) => convert::saturating_u16(areas.0.width),
            GridTemplateAreas::None => 0,
        }
    }

    fn grid_template_column_names(&self) -> Option<Self::TemplateLineNames<'_>> {
        match self.template_columns_source() {
            // TODO: Implement subgrid
            stylo::GenericGridTemplateComponent::None
            | stylo::GenericGridTemplateComponent::Subgrid(_) => None,
            stylo::GenericGridTemplateComponent::TrackList(list) => {
                Some(StyloLineNameIter::new(&list.line_names))
            }
        }
    }

    fn grid_template_row_names(&self) -> Option<Self::TemplateLineNames<'_>> {
        match self.template_rows_source() {
            // TODO: Implement subgrid
            stylo::GenericGridTemplateComponent::None
            | stylo::GenericGridTemplateComponent::Subgrid(_) => None,
            stylo::GenericGridTemplateComponent::TrackList(list) => {
                Some(StyloLineNameIter::new(&list.line_names))
            }
        }
    }

    #[inline]
    fn grid_auto_flow(&self) -> taffy::GridAutoFlow {
        convert::grid_auto_flow(self.style.get_position().grid_auto_flow)
    }

    #[inline]
    fn gap(&self) -> taffy::Size<taffy::LengthPercentage> {
        let position_styles = self.style.get_position();
        taffy::Size {
            width: convert::gap(&position_styles.column_gap),
            height: convert::gap(&position_styles.row_gap),
        }
        .map(|value| value.in_layout_units(self.device_scale))
    }

    #[inline]
    fn align_content(&self) -> taffy::AlignContent {
        convert::content_alignment(
            self.style.get_position().align_content,
            self.style.clone_display(),
        )
    }

    #[inline]
    fn justify_content(&self) -> taffy::JustifyContent {
        let position_styles = self.style.get_position();
        {
            let main_is_inline = matches!(
                position_styles.flex_direction,
                stylo::FlexDirection::Row | stylo::FlexDirection::RowReverse
            );
            convert::justify_content_in(
                position_styles.justify_content,
                self.content_left_is_end(main_is_inline),
                self.style.clone_display(),
            )
        }
    }

    #[inline]
    fn align_items(&self) -> taffy::AlignItems {
        convert::default_item_alignment(self.style.get_position().align_items.0, false)
    }

    #[inline]
    fn justify_items(&self) -> taffy::AlignItems {
        self.inline_item_alignment((self.style.get_position().justify_items.computed.0).0)
            .unwrap_or(taffy::AlignItems::NORMAL)
    }
}

// GridItemStyle impl
#[cfg(feature = "grid")]
impl<T: Deref<Target = ComputedValues>> taffy::GridItemStyle for TaffyStyloStyle<T> {
    #[inline]
    fn grid_row(&self) -> taffy::Line<taffy::GridPlacement<Atom>> {
        self.grid_row_placement()
    }

    #[inline]
    fn grid_column(&self) -> taffy::Line<taffy::GridPlacement<Atom>> {
        self.grid_column_placement()
    }

    #[inline]
    fn align_self(&self) -> Option<taffy::AlignSelf> {
        self.self_alignment(
            self.style.get_position().align_self.0,
            !Self::align_axis_is_inline(self),
        )
    }

    #[inline]
    fn justify_self(&self) -> Option<taffy::AlignSelf> {
        self.self_alignment(
            self.style.get_position().justify_self.0,
            Self::align_axis_is_inline(self),
        )
    }
}

impl<T: Deref<Target = ComputedValues>> taffy::OofItemStyle for TaffyStyloStyle<T> {
    #[inline]
    fn align_self(&self) -> Option<taffy::AlignSelf> {
        self.oof_self_alignment(
            self.style.get_position().align_self.0,
            !Self::align_axis_is_inline(self),
        )
    }

    #[inline]
    fn justify_self(&self) -> Option<taffy::AlignSelf> {
        self.oof_self_alignment(
            self.style.get_position().justify_self.0,
            Self::align_axis_is_inline(self),
        )
    }

    #[inline]
    fn is_table(&self) -> bool {
        convert::is_table(self.effective_display())
    }

    #[inline]
    fn grid_row(&self) -> taffy::Line<taffy::GridPlacement<Atom>> {
        self.grid_row_placement()
    }

    #[inline]
    fn grid_column(&self) -> taffy::Line<taffy::GridPlacement<Atom>> {
        self.grid_column_placement()
    }
}
