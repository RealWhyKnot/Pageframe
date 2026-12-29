use kurbo::{Point, Rect};
use style::values::computed::{Overflow, Resize};
use stylo_taffy::CopyStyleGetters;
use taffy::AbsoluteAxis;

use super::{Node, ScrollbarWidth};
use crate::custom_scrollbar::{BarMoment, CustomScrollbar};

const THICKNESS: f64 = 15.0;
const THIN_THICKNESS: f64 = 10.0;
const BUTTON_LENGTH: f64 = 18.0;
const THUMB_THICKNESS: f64 = 9.0;
const MIN_THUMB_LENGTH: f64 = 17.0;
const ARROW_ROUNDING: f64 = 1.0;
const ARROW_HALF_WIDTH: f64 = 3.55;
const THIN_ARROW_ROUNDING: f64 = 0.6;
const THIN_ARROW_HALF_WIDTH: f64 = 2.4;

pub const SCROLLBAR_ARROW_STEP: f64 = 40.0;
pub const SCROLLBAR_PAGE_RATIO: f64 = 0.875;

pub(crate) fn page_step(view: f64) -> f64 {
    (view * SCROLLBAR_PAGE_RATIO).trunc().max(1.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarPart {
    Bar,
    Thumb,
    StartButton,
    EndButton,
    StartForwardButton,
    EndBackButton,
    TrackBeforeThumb,
    TrackAfterThumb,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarArrow {
    pub points: [Point; 3],
    pub rounding: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct BarSpacing {
    start_button: f64,
    start_forward_button: f64,
    end_back_button: f64,
    end_button: f64,
    before_track: f64,
    after_track: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClassicScrollbar {
    pub axis: AbsoluteAxis,
    pub bar: Rect,
    pub thumb: Option<Rect>,
    spacing: BarSpacing,
    pub is_thin: bool,
    pub is_enabled: bool,
}

impl ClassicScrollbar {
    fn ratio(&self) -> f64 {
        if self.is_thin {
            THIN_THICKNESS / THICKNESS
        } else {
            1.0
        }
    }

    fn span(&self) -> (f64, f64) {
        match self.axis {
            AbsoluteAxis::Horizontal => (self.bar.x0, self.bar.x1),
            AbsoluteAxis::Vertical => (self.bar.y0, self.bar.y1),
        }
    }

    fn stretch(&self, from: f64, to: f64) -> Rect {
        match self.axis {
            AbsoluteAxis::Horizontal => Rect::new(from, self.bar.y0, to, self.bar.y1),
            AbsoluteAxis::Vertical => Rect::new(self.bar.x0, from, self.bar.x1, to),
        }
    }

    fn button_edges(&self) -> (f64, f64) {
        let (start, end) = self.span();
        let spacing = &self.spacing;
        (
            start + spacing.start_button + spacing.start_forward_button,
            end - spacing.end_button - spacing.end_back_button,
        )
    }

    fn track_span(&self) -> (f64, f64) {
        let (start, end) = self.button_edges();
        let from = start + self.spacing.before_track;
        (from, (end - self.spacing.after_track).max(from))
    }

    #[must_use]
    pub fn track_length(&self) -> f64 {
        let (from, to) = self.track_span();
        to - from
    }

    #[must_use]
    pub fn button_length(&self) -> f64 {
        self.spacing.start_button
    }

    #[must_use]
    pub fn track(&self) -> Rect {
        let (from, to) = self.track_span();
        self.stretch(from, to)
    }

    #[must_use]
    pub fn part_rect(&self, part: ScrollbarPart) -> Option<Rect> {
        let (start, end) = self.span();
        let (track_start, track_end) = self.track_span();
        let (after_start, before_end) = self.button_edges();
        let thumb_span = self.thumb.map(|thumb| match self.axis {
            AbsoluteAxis::Horizontal => (thumb.x0, thumb.x1),
            AbsoluteAxis::Vertical => (thumb.y0, thumb.y1),
        });
        let (from, to) = match part {
            ScrollbarPart::Bar => (start, end),
            ScrollbarPart::Thumb => return self.thumb,
            ScrollbarPart::StartButton => (start, start + self.spacing.start_button),
            ScrollbarPart::StartForwardButton => (start + self.spacing.start_button, after_start),
            ScrollbarPart::EndBackButton => (before_end, end - self.spacing.end_button),
            ScrollbarPart::EndButton => (end - self.spacing.end_button, end),
            ScrollbarPart::TrackBeforeThumb => (track_start, thumb_span?.0),
            ScrollbarPart::TrackAfterThumb => (thumb_span?.1, track_end),
        };
        (to > from).then(|| self.stretch(from, to))
    }

    #[must_use]
    pub fn arrow(&self, is_at_end: bool, device_scale: f64) -> ScrollbarArrow {
        let is_on_whole_pixels = device_scale <= 1.0;
        let (tip, base) = match (self.is_thin, is_on_whole_pixels, self.axis, is_at_end) {
            (false, true, AbsoluteAxis::Vertical, false) => (4.5, 12.0),
            (false, true, AbsoluteAxis::Vertical, true) => (14.5, 7.0),
            (false, true, AbsoluteAxis::Horizontal, false) => (4.08, 11.58),
            (false, true, AbsoluteAxis::Horizontal, true) => (13.92, 6.42),
            (false, false, _, false) => (4.65, 11.4),
            (false, false, _, true) => (13.35, 6.6),
            (true, _, _, false) => (2.8, 7.3),
            (true, _, _, true) => (9.2, 4.7),
        };
        let (rounding, half_width) = if self.is_thin {
            (THIN_ARROW_ROUNDING, THIN_ARROW_HALF_WIDTH)
        } else {
            (ARROW_ROUNDING, ARROW_HALF_WIDTH)
        };
        let length = self.button_length();
        let squeeze = (length - BUTTON_LENGTH * self.ratio()) / 2.0;
        let (start, end) = self.span();
        let origin = if is_at_end { end - length } else { start } + squeeze;
        let inward = if base > tip { rounding } else { -rounding };
        let apex = origin + tip + inward;
        let foot = origin + base - inward;
        let points = match self.axis {
            AbsoluteAxis::Horizontal => {
                let centre = f64::midpoint(self.bar.y0, self.bar.y1);
                [
                    Point::new(apex, centre),
                    Point::new(foot, centre - half_width),
                    Point::new(foot, centre + half_width),
                ]
            }
            AbsoluteAxis::Vertical => {
                let centre = f64::midpoint(self.bar.x0, self.bar.x1);
                [
                    Point::new(centre, apex),
                    Point::new(centre + half_width, foot),
                    Point::new(centre - half_width, foot),
                ]
            }
        };
        ScrollbarArrow { points, rounding }
    }

    #[must_use]
    pub fn part_at(&self, point: Point) -> Option<ScrollbarPart> {
        if !self.bar.contains(point) {
            return None;
        }
        let (start, end) = self.span();
        let along = match self.axis {
            AbsoluteAxis::Horizontal => point.x,
            AbsoluteAxis::Vertical => point.y,
        };
        if along < start + self.spacing.start_button {
            return Some(ScrollbarPart::StartButton);
        }
        if along >= end - self.spacing.end_button {
            return Some(ScrollbarPart::EndButton);
        }
        let (after_start, before_end) = self.button_edges();
        if along < after_start {
            return Some(ScrollbarPart::StartForwardButton);
        }
        if along >= before_end {
            return Some(ScrollbarPart::EndBackButton);
        }
        let (track_start, track_end) = self.track_span();
        if along < track_start || along >= track_end {
            return Some(ScrollbarPart::Bar);
        }
        let Some(thumb) = self.thumb else {
            return Some(ScrollbarPart::TrackBeforeThumb);
        };
        let (thumb_start, thumb_end) = match self.axis {
            AbsoluteAxis::Horizontal => (thumb.x0, thumb.x1),
            AbsoluteAxis::Vertical => (thumb.y0, thumb.y1),
        };
        Some(if along < thumb_start {
            ScrollbarPart::TrackBeforeThumb
        } else if along >= thumb_end {
            ScrollbarPart::TrackAfterThumb
        } else {
            ScrollbarPart::Thumb
        })
    }
}

fn custom_spacing(custom: &CustomScrollbar, moment: BarMoment, length: f64) -> BarSpacing {
    let button = |part| custom.button_length(part, moment, length);
    let (before_track, after_track) = custom.track_margins(moment, length);
    let spacing = BarSpacing {
        start_button: button(ScrollbarPart::StartButton),
        start_forward_button: button(ScrollbarPart::StartForwardButton),
        end_back_button: button(ScrollbarPart::EndBackButton),
        end_button: button(ScrollbarPart::EndButton),
        before_track,
        after_track,
    };
    let buttons = spacing.start_button
        + spacing.start_forward_button
        + spacing.end_back_button
        + spacing.end_button;
    if buttons <= length {
        return spacing;
    }
    BarSpacing {
        before_track,
        after_track,
        ..BarSpacing::default()
    }
}

struct BarHost<'tree> {
    port: Rect,
    is_on_left: bool,
    min: crate::Point<f64>,
    max: crate::Point<f64>,
    offset: crate::Point<f64>,
    custom: Option<&'tree CustomScrollbar>,
}

impl Node {
    fn bar_host(&self) -> BarHost<'_> {
        if self.scrolls_viewport() {
            return self.viewport_bar_host();
        }
        let (min, max) = self.scroll_range();
        BarHost {
            port: self.scrollport(),
            is_on_left: self.resizer_on_left(),
            min,
            max,
            offset: *self.scroll_offset(),
            custom: self.custom_scrollbar(),
        }
    }

    fn viewport_bar_host(&self) -> BarHost<'_> {
        let tree = self.tree();
        let bars = tree.viewport_bars();
        let full = tree.viewport_size();
        let visible = tree.visible_viewport_size();
        let room = |content: f32, visible: f32| f64::from(content - visible).max(0.0);
        let room_x = room(bars.content.width, visible.width);
        let (min_x, max_x) = if bars.is_right_to_left {
            (-room_x, 0.0)
        } else {
            (0.0, room_x)
        };
        BarHost {
            port: Rect::new(0.0, 0.0, f64::from(full.width), f64::from(full.height)),
            is_on_left: bars.is_on_left,
            min: crate::Point { x: min_x, y: 0.0 },
            max: crate::Point {
                x: max_x,
                y: room(bars.content.height, visible.height),
            },
            offset: tree.viewport_scroll(),
            custom: bars.custom_source.and_then(|id| tree.custom_scrollbar(id)),
        }
    }

    fn viewport_bar_thickness(&self, axis: AbsoluteAxis) -> Option<f64> {
        let bars = self.tree().viewport_bars();
        let is_vertical_text = || {
            self.primary_styles()
                .is_some_and(|style| style.writing_mode.is_vertical())
        };
        let shown = bars.thickness();
        let thickness = match axis {
            AbsoluteAxis::Horizontal => shown.height,
            AbsoluteAxis::Vertical => shown.width,
        };
        (thickness > 0.0 && !is_vertical_text()).then(|| f64::from(thickness))
    }

    #[must_use]
    pub fn scrolled_view_length(&self, axis: AbsoluteAxis) -> f64 {
        let (width, height) = if self.scrolls_viewport() {
            let size = self.tree().visible_viewport_size();
            (size.width, size.height)
        } else {
            (self.client_width(), self.client_height())
        };
        f64::from(match axis {
            AbsoluteAxis::Horizontal => width,
            AbsoluteAxis::Vertical => height,
        })
    }

    pub(super) fn classic_scroll_extent(&self, axis: AbsoluteAxis) -> f64 {
        let host = self.bar_host();
        match axis {
            AbsoluteAxis::Horizontal => host.max.x - host.min.x,
            AbsoluteAxis::Vertical => host.max.y - host.min.y,
        }
    }

    fn classic_scrollbar_thickness(&self, axis: AbsoluteAxis) -> Option<f64> {
        if self.scrolls_viewport() {
            return self.viewport_bar_thickness(axis);
        }
        let reserved = self.final_layout().scrollbar_size;
        let (gutter, is_shown) = match axis {
            AbsoluteAxis::Horizontal => (reserved.height, self.shows_inline_scrollbar()),
            AbsoluteAxis::Vertical => (reserved.width, self.shows_block_scrollbar()),
        };
        if gutter <= 0.0 {
            return None;
        }
        let style = self.primary_styles()?;
        if style.writing_mode.is_vertical() {
            return None;
        }
        let (overflow_x, overflow_y) = self.used_overflow()?;
        let overflow = match axis {
            AbsoluteAxis::Horizontal => overflow_x,
            AbsoluteAxis::Vertical => overflow_y,
        };
        if overflow != Overflow::Scroll && !(overflow == Overflow::Auto && is_shown) {
            return None;
        }
        if let Some(custom) = self.custom_scrollbar() {
            return Some(custom.thickness(axis)).filter(|thickness| *thickness > 0.0);
        }
        match style.clone_scrollbar_width() {
            ScrollbarWidth::Auto => Some(THICKNESS),
            ScrollbarWidth::Thin => Some(THIN_THICKNESS),
            ScrollbarWidth::None => None,
        }
    }

    #[must_use]
    pub fn classic_scrollbar(&self, axis: AbsoluteAxis) -> Option<ClassicScrollbar> {
        let thickness = self.classic_scrollbar_thickness(axis)?;
        let crossing = self
            .classic_scrollbar_thickness(axis.other_axis())
            .or_else(|| self.has_resize_corner().then_some(thickness))
            .unwrap_or(0.0);
        let host = self.bar_host();
        let port = host.port;
        let is_on_left = host.is_on_left;
        let bar = match axis {
            AbsoluteAxis::Vertical => {
                let left = if is_on_left {
                    port.x0
                } else {
                    port.x1 - thickness
                };
                let bottom = (port.y1 - crossing).max(port.y0);
                Rect::new(left, port.y0, left + thickness, bottom)
            }
            AbsoluteAxis::Horizontal => {
                let (left, right) = if is_on_left {
                    ((port.x0 + crossing).min(port.x1), port.x1)
                } else {
                    (port.x0, (port.x1 - crossing).max(port.x0))
                };
                Rect::new(left, port.y1 - thickness, right, port.y1)
            }
        };
        let extent = match axis {
            AbsoluteAxis::Horizontal => host.max.x - host.min.x,
            AbsoluteAxis::Vertical => host.max.y - host.min.y,
        };
        let mut scrollbar = ClassicScrollbar {
            axis,
            bar,
            thumb: None,
            spacing: BarSpacing::default(),
            is_thin: thickness < THICKNESS,
            is_enabled: extent > 0.5,
        };
        let (start, end) = scrollbar.span();
        let length = end - start;
        let custom = host.custom.map(|custom| {
            let moment = BarMoment {
                axis,
                hovered: None,
                pressed: None,
                is_enabled: scrollbar.is_enabled,
                has_corner: crossing > 0.0,
            };
            (custom, moment)
        });
        scrollbar.spacing = if let Some((custom, moment)) = &custom {
            custom_spacing(custom, *moment, length)
        } else {
            let button = (BUTTON_LENGTH * scrollbar.ratio()).min(length / 2.0);
            BarSpacing {
                start_button: button,
                end_button: button,
                ..BarSpacing::default()
            }
        };
        let view = self.scrolled_view_length(axis);
        scrollbar.thumb = host.thumb(&scrollbar, view, custom.as_ref());
        Some(scrollbar)
    }

    fn has_resize_corner(&self) -> bool {
        !self.scrolls_viewport() && self.resize() != Resize::None
    }

    #[must_use]
    pub fn scrollbar_corner(&self) -> Option<Rect> {
        let vertical = self.classic_scrollbar_thickness(AbsoluteAxis::Vertical);
        let horizontal = self.classic_scrollbar_thickness(AbsoluteAxis::Horizontal);
        let (width, height) = match (vertical, horizontal) {
            (Some(width), Some(height)) => (width, height),
            (Some(only), None) | (None, Some(only)) if self.has_resize_corner() => (only, only),
            _ => return None,
        };
        let BarHost {
            port, is_on_left, ..
        } = self.bar_host();
        let left = if is_on_left { port.x0 } else { port.x1 - width };
        Some(Rect::new(left, port.y1 - height, left + width, port.y1))
    }
}

impl BarHost<'_> {
    fn thumb(
        &self,
        scrollbar: &ClassicScrollbar,
        view: f64,
        custom: Option<&(&CustomScrollbar, BarMoment)>,
    ) -> Option<Rect> {
        let track = scrollbar.track_length();
        let Self {
            min, max, offset, ..
        } = self;
        let (extent, scrolled) = match scrollbar.axis {
            AbsoluteAxis::Horizontal => (max.x - min.x, offset.x - min.x),
            AbsoluteAxis::Vertical => (max.y - min.y, offset.y - min.y),
        };
        if !scrollbar.is_enabled || track < 1.0 {
            return None;
        }
        let ratio = scrollbar.ratio();
        let (start, end) = scrollbar.span();
        let shortest = custom.map_or_else(
            || (MIN_THUMB_LENGTH * ratio).floor(),
            |(custom, moment)| custom.min_thumb_length(*moment, end - start),
        );
        let length = (track * view / (view + extent))
            .round()
            .max(shortest)
            .min(track);
        let progress = (scrolled / extent).clamp(0.0, 1.0);
        let from = scrollbar.track_span().0 + (progress * (track - length)).floor();
        let bar = scrollbar.bar;
        let thickness = match scrollbar.axis {
            _ if custom.is_none() => THUMB_THICKNESS * ratio,
            AbsoluteAxis::Horizontal => bar.height(),
            AbsoluteAxis::Vertical => bar.width(),
        };
        Some(match scrollbar.axis {
            AbsoluteAxis::Horizontal => {
                let top = bar.y0 + (bar.height() - thickness) / 2.0;
                Rect::new(from, top, from + length, top + thickness)
            }
            AbsoluteAxis::Vertical => {
                let left = bar.x0 + (bar.width() - thickness) / 2.0;
                Rect::new(left, from, left + thickness, from + length)
            }
        })
    }
}
