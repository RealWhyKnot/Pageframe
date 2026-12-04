use kurbo::Rect as KurboRect;
use pageframe_traits::node_id::NodeId;
use style::values::computed::{Overflow, Resize};
use stylo_taffy::CopyStyleGetters;

use super::{Node, ScrollbarRef};

pub const RESIZER_SIZE: f64 = 15.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowControl {
    Scrollbar(ScrollbarRef),
    Resizer(NodeId),
}

impl OverflowControl {
    #[must_use]
    pub fn scrollbar(self) -> Option<ScrollbarRef> {
        match self {
            Self::Scrollbar(scrollbar) => Some(scrollbar),
            Self::Resizer(_) => None,
        }
    }

    #[must_use]
    pub fn resizer(self) -> Option<NodeId> {
        match self {
            Self::Resizer(node_id) => Some(node_id),
            Self::Scrollbar(_) => None,
        }
    }
}

#[must_use]
pub fn resizer_size(scale: f64) -> f64 {
    (RESIZER_SIZE * scale).round()
}

impl Node {
    pub fn resize(&self) -> Resize {
        let Some(style) = self.primary_styles() else {
            return Resize::None;
        };
        let resize = style.clone_resize();
        if resize != Resize::None && self.is_scroll_container() {
            resize
        } else {
            Resize::None
        }
    }

    pub(crate) fn is_scroll_container(&self) -> bool {
        let scrolls = |overflow| {
            matches!(
                overflow,
                Overflow::Hidden | Overflow::Scroll | Overflow::Auto
            )
        };
        self.used_overflow()
            .is_some_and(|(overflow_x, overflow_y)| scrolls(overflow_x) || scrolls(overflow_y))
    }

    pub fn resizer_on_left(&self) -> bool {
        self.primary_styles().is_some_and(|style| {
            style.clone_direction() == style::computed_values::direction::T::Rtl
        })
    }

    pub fn resizer_corner(&self, scale: f64) -> Option<KurboRect> {
        if self.resize() == Resize::None {
            return None;
        }
        let layout = self.final_layout();
        let size = resizer_size(scale);
        let device = |val: f32| (f64::from(val) * scale).round();
        let x0 = if self.resizer_on_left() {
            device(layout.border.left)
        } else {
            device(layout.size.width) - size - device(layout.border.right)
        };
        let y0 = device(layout.size.height) - size - device(layout.border.bottom);
        Some(KurboRect::new(x0, y0, x0 + size, y0 + size))
    }

    pub(crate) fn resizer_at_local(&self, x_pos: f64, y_pos: f64, scale: f64) -> Option<NodeId> {
        let corner = self.resizer_corner(scale)?;
        corner
            .contains(kurbo::Point::new(
                (x_pos * scale).floor(),
                (y_pos * scale).floor(),
            ))
            .then_some(self.id)
    }
}
