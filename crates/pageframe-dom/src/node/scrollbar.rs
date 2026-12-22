//! Overlay scrollbar geometry and css-scrollbars-1 style accessors for
//! [`Node`]. Geometry is shared between painting (pageframe-paint) and thumb
//! hit-testing so the two cannot drift.

use kurbo::Rect as KurboRect;
use pageframe_traits::node_id::NodeId;
use stylo_taffy::CopyStyleGetters;
use taffy::AbsoluteAxis;
use web_time::Duration;

use super::{Node, ScrollbarPart};

/// How long overlay scrollbars stay fully opaque after their last activity
/// (a scroll, or the pointer leaving the thumb), and how long the fade-out
/// takes. Chromium's overlay values.
pub(crate) const FADE_DELAY: Duration = Duration::from_millis(500);
pub(crate) const FADE_DURATION: Duration = Duration::from_millis(200);

/// Overlay scrollbar opacity as a function of time since the scroll
/// container's last scrollbar activity: fully opaque through the fade
/// delay, then fading linearly to hidden.
pub(crate) fn opacity_at(elapsed: Duration) -> f32 {
    match elapsed.checked_sub(FADE_DELAY) {
        None => 1.0,
        Some(fading) => 1.0 - (fading.as_secs_f32() / FADE_DURATION.as_secs_f32()).min(1.0),
    }
}

/// A specific scrollbar: one axis of one scroll container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollbarRef {
    pub node_id: NodeId,
    pub axis: AbsoluteAxis,
    pub part: ScrollbarPart,
}

/// The computed value of `scrollbar-width` (css-scrollbars-1).
pub use style::properties::generated::longhands::scrollbar_width::computed_value::T as ScrollbarWidth;

/// The computed value of `scrollbar-color` (css-scrollbars-1), with colors
/// fully resolved (no `currentColor`).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ScrollbarColor {
    #[default]
    Auto,
    Colors {
        thumb: style::color::AbsoluteColor,
        track: style::color::AbsoluteColor,
    },
}

impl Node {
    /// The node's computed `scrollbar-width`.
    pub fn scrollbar_width(&self) -> ScrollbarWidth {
        self.primary_styles()
            .map_or(ScrollbarWidth::Auto, |style| style.clone_scrollbar_width())
    }

    /// The node's computed `scrollbar-color`, with colors resolved against
    /// the element's computed `color`.
    pub fn scrollbar_color(&self) -> ScrollbarColor {
        let Some(style) = self.primary_styles() else {
            return ScrollbarColor::Auto;
        };
        let current_color = style.clone_color();
        match style.get_scrollbar_color() {
            style::values::computed::ScrollbarColor::Auto => ScrollbarColor::Auto,
            style::values::computed::ScrollbarColor::Colors { thumb, track } => {
                ScrollbarColor::Colors {
                    thumb: thumb.resolve_to_absolute(&current_color),
                    track: track.resolve_to_absolute(&current_color),
                }
            }
        }
    }

    /// Whether the node shows an overlay scrollbar in the given axis:
    /// always for `overflow: scroll`, only when the content overflows for
    /// `overflow: auto`, never otherwise — and never when
    /// `scrollbar-width: none`.
    pub fn wants_scrollbar(&self, axis: AbsoluteAxis) -> bool {
        use style::values::computed::Overflow;
        let Some((overflow_x, overflow_y)) = self.used_overflow() else {
            return false;
        };
        if self.scrollbar_width() == ScrollbarWidth::None
            || self
                .custom_scrollbar()
                .is_some_and(|custom| custom.thickness(axis) <= 0.0)
        {
            return false;
        }
        let (overflow, scroll_extent) = match axis {
            AbsoluteAxis::Horizontal => (
                overflow_x,
                f64::from(self.scroll_width() - self.client_width()),
            ),
            AbsoluteAxis::Vertical => (
                overflow_y,
                f64::from(self.scroll_height() - self.client_height()),
            ),
        };
        match overflow {
            Overflow::Scroll => true,
            Overflow::Auto => scroll_extent > 0.5,
            _ => false,
        }
    }

    /// The scrollport (padding box) in (unscaled) CSS px relative to the
    /// node's border-box origin. Taffy has content-box helpers but none for
    /// the padding box.
    pub(super) fn scrollport(&self) -> KurboRect {
        let layout = self.final_layout();
        KurboRect::new(
            f64::from(layout.border.left),
            f64::from(layout.border.top),
            f64::from(layout.size.width) - f64::from(layout.border.right),
            f64::from(layout.size.height) - f64::from(layout.border.bottom),
        )
    }

    /// Geometry of the overlay scrollbar thumb for the given axis, in
    /// (unscaled) CSS px relative to the node's border-box origin. `None`
    /// if there is no scrollable overflow in that axis.
    pub fn scrollbar_thumb(&self, axis: AbsoluteAxis) -> Option<KurboRect> {
        // Matches Chromium's overlay thumb in its interactive state.
        const THUMB_THICKNESS: f64 = 10.0;
        const THIN_THUMB_THICKNESS: f64 = 6.0;
        const THUMB_MARGIN: f64 = 2.0;
        const MIN_THUMB_LENGTH: f64 = 32.0;

        if let Some(classic) = self.classic_scrollbar(axis) {
            return classic.thumb;
        }
        let (min, max) = self.scroll_range();
        let (scroll_extent, scroll_min) = match axis {
            AbsoluteAxis::Horizontal => (max.x - min.x, min.x),
            AbsoluteAxis::Vertical => (max.y - min.y, min.y),
        };
        if scroll_extent <= 0.5 {
            return None;
        }

        let thickness = match self.scrollbar_width() {
            ScrollbarWidth::Thin => THIN_THUMB_THICKNESS,
            _ => THUMB_THICKNESS,
        };

        let port = self.scrollport();
        let (viewport_len, scroll_offset) = match axis {
            AbsoluteAxis::Horizontal => (port.width(), self.scroll_offset().x),
            AbsoluteAxis::Vertical => (port.height(), self.scroll_offset().y),
        };
        let thumb_len = (viewport_len * viewport_len / (viewport_len + scroll_extent))
            .max(MIN_THUMB_LENGTH)
            .min(viewport_len);
        let progress = ((scroll_offset - scroll_min) / scroll_extent).clamp(0.0, 1.0);
        // Round a sub-pixel displacement up to a whole pixel so any nonzero
        // scroll visibly moves the thumb off the origin.
        let thumb_start = match progress * (viewport_len - thumb_len) {
            start if start > 0.0 && start < 1.0 => 1.0,
            start => start,
        };

        Some(match axis {
            AbsoluteAxis::Horizontal => KurboRect::new(
                port.x0 + thumb_start,
                port.y1 - THUMB_MARGIN - thickness,
                port.x0 + thumb_start + thumb_len,
                port.y1 - THUMB_MARGIN,
            ),
            AbsoluteAxis::Vertical => KurboRect::new(
                port.x1 - THUMB_MARGIN - thickness,
                port.y0 + thumb_start,
                port.x1 - THUMB_MARGIN,
                port.y0 + thumb_start + thumb_len,
            ),
        })
    }

    /// Content px scrolled per thumb px dragged, for the given axis.
    pub fn scrollbar_drag_ratio(&self, axis: AbsoluteAxis) -> f64 {
        if let Some(classic) = self.classic_scrollbar(axis) {
            return self.classic_drag_ratio(&classic);
        }
        let Some(thumb) = self.scrollbar_thumb(axis) else {
            return 0.0;
        };
        let port = self.scrollport();
        let (scroll_extent, viewport_len, thumb_len) = match axis {
            AbsoluteAxis::Horizontal => (
                f64::from(self.scroll_width() - self.client_width()),
                port.width(),
                thumb.width(),
            ),
            AbsoluteAxis::Vertical => (
                f64::from(self.scroll_height() - self.client_height()),
                port.height(),
                thumb.height(),
            ),
        };
        let track_play = viewport_len - thumb_len;
        if track_play <= 0.0 {
            return 0.0;
        }
        scroll_extent / track_play
    }

    fn classic_drag_ratio(&self, classic: &super::ClassicScrollbar) -> f64 {
        let Some(thumb) = classic.thumb else {
            return 0.0;
        };
        let (min, max) = self.scroll_range();
        let (scroll_extent, thumb_len) = match classic.axis {
            AbsoluteAxis::Horizontal => (max.x - min.x, thumb.width()),
            AbsoluteAxis::Vertical => (max.y - min.y, thumb.height()),
        };
        let track_play = classic.track_length() - thumb_len;
        if track_play <= 0.0 {
            return 0.0;
        }
        scroll_extent / track_play
    }

    pub(crate) fn scrollbar_at_local(&self, x_pos: f64, y_pos: f64) -> Option<ScrollbarRef> {
        let point = kurbo::Point::new(x_pos, y_pos);
        let in_port = self.scrollport().contains(point);
        for axis in [AbsoluteAxis::Vertical, AbsoluteAxis::Horizontal] {
            if let Some(classic) = self.classic_scrollbar(axis) {
                if in_port && let Some(part) = classic.part_at(point) {
                    return Some(ScrollbarRef {
                        node_id: self.id,
                        axis,
                        part,
                    });
                }
                continue;
            }
            if !cfg!(feature = "scrollbars") || !self.wants_scrollbar(axis) {
                continue;
            }
            if let Some(thumb) = self.scrollbar_thumb(axis)
                && thumb.contains(point)
            {
                return Some(ScrollbarRef {
                    node_id: self.id,
                    axis,
                    part: ScrollbarPart::Thumb,
                });
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opacity_holds_through_the_fade_delay_then_fades_out() {
        assert!((opacity_at(Duration::ZERO) - 1.0).abs() < f32::EPSILON);
        assert!((opacity_at(FADE_DELAY) - 1.0).abs() < f32::EPSILON);
        let mid_fade = opacity_at(FADE_DELAY + FADE_DURATION / 2);
        assert!((mid_fade - 0.5).abs() < 0.01, "got {mid_fade}");
        assert!(opacity_at(FADE_DELAY + FADE_DURATION).abs() < f32::EPSILON);
        assert!(opacity_at(Duration::from_secs(3600)).abs() < f32::EPSILON);
    }
}
