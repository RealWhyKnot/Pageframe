use kurbo::{Point, Rect};
use style::values::computed::Overflow;
use stylo_taffy::CopyStyleGetters;
use taffy::AbsoluteAxis;

use super::{Node, ScrollbarWidth};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarPart {
    Thumb,
    StartButton,
    EndButton,
    TrackBeforeThumb,
    TrackAfterThumb,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarArrow {
    pub points: [Point; 3],
    pub rounding: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClassicScrollbar {
    pub axis: AbsoluteAxis,
    pub bar: Rect,
    pub thumb: Option<Rect>,
    pub button_length: f64,
    pub is_thin: bool,
    pub is_custom: bool,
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

    #[must_use]
    pub fn track_length(&self) -> f64 {
        let (start, end) = self.span();
        (end - start - self.button_length * 2.0).max(0.0)
    }

    #[must_use]
    pub fn button(&self, is_at_end: bool) -> Rect {
        let (start, end) = self.span();
        let (from, to) = if is_at_end {
            (end - self.button_length, end)
        } else {
            (start, start + self.button_length)
        };
        match self.axis {
            AbsoluteAxis::Horizontal => Rect::new(from, self.bar.y0, to, self.bar.y1),
            AbsoluteAxis::Vertical => Rect::new(self.bar.x0, from, self.bar.x1, to),
        }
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
        let squeeze = (self.button_length - BUTTON_LENGTH * self.ratio()) / 2.0;
        let button = self.button(is_at_end);
        let origin = match self.axis {
            AbsoluteAxis::Horizontal => button.x0,
            AbsoluteAxis::Vertical => button.y0,
        } + squeeze;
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
        if along < start + self.button_length {
            return Some(ScrollbarPart::StartButton);
        }
        if along >= end - self.button_length {
            return Some(ScrollbarPart::EndButton);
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

impl Node {
    fn classic_scrollbar_thickness(&self, axis: AbsoluteAxis) -> Option<f64> {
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
    pub fn has_classic_scrollbar(&self) -> bool {
        self.classic_scrollbar_thickness(AbsoluteAxis::Vertical)
            .is_some()
            || self
                .classic_scrollbar_thickness(AbsoluteAxis::Horizontal)
                .is_some()
    }

    #[must_use]
    pub fn classic_scrollbar(&self, axis: AbsoluteAxis) -> Option<ClassicScrollbar> {
        let thickness = self.classic_scrollbar_thickness(axis)?;
        let crossing = self
            .classic_scrollbar_thickness(match axis {
                AbsoluteAxis::Horizontal => AbsoluteAxis::Vertical,
                AbsoluteAxis::Vertical => AbsoluteAxis::Horizontal,
            })
            .unwrap_or(0.0);
        let port = self.scrollport();
        let is_on_left = self.resizer_on_left();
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
        let is_custom = self.has_custom_scrollbar();
        let mut scrollbar = ClassicScrollbar {
            axis,
            bar,
            thumb: None,
            button_length: 0.0,
            is_thin: thickness < THICKNESS,
            is_custom,
        };
        let (start, end) = scrollbar.span();
        if !is_custom {
            scrollbar.button_length = (BUTTON_LENGTH * scrollbar.ratio()).min((end - start) / 2.0);
        }
        scrollbar.thumb = self.classic_thumb(&scrollbar);
        Some(scrollbar)
    }

    fn classic_thumb(&self, scrollbar: &ClassicScrollbar) -> Option<Rect> {
        let track = scrollbar.track_length();
        let (min, max) = self.scroll_range();
        let offset = self.scroll_offset();
        let (extent, scrolled) = match scrollbar.axis {
            AbsoluteAxis::Horizontal => (max.x - min.x, offset.x - min.x),
            AbsoluteAxis::Vertical => (max.y - min.y, offset.y - min.y),
        };
        if extent <= 0.5 || track < 1.0 {
            return None;
        }
        let ratio = scrollbar.ratio();
        let (start, end) = scrollbar.span();
        let viewport = end - start;
        let shortest = self.custom_scrollbar().map_or_else(
            || (MIN_THUMB_LENGTH * ratio).floor(),
            |custom| custom.min_thumb_length(scrollbar.axis),
        );
        let length = (track * viewport / (viewport + extent))
            .round()
            .max(shortest)
            .min(track);
        let progress = (scrolled / extent).clamp(0.0, 1.0);
        let from = start + scrollbar.button_length + (progress * (track - length)).floor();
        let bar = scrollbar.bar;
        let thickness = match scrollbar.axis {
            _ if !scrollbar.is_custom => THUMB_THICKNESS * ratio,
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

    #[must_use]
    pub fn scrollbar_corner(&self) -> Option<Rect> {
        let width = self.classic_scrollbar_thickness(AbsoluteAxis::Vertical)?;
        let height = self.classic_scrollbar_thickness(AbsoluteAxis::Horizontal)?;
        let port = self.scrollport();
        let left = if self.resizer_on_left() {
            port.x0
        } else {
            port.x1 - width
        };
        Some(Rect::new(left, port.y1 - height, left + width, port.y1))
    }
}
