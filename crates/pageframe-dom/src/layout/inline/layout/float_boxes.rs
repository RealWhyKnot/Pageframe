use pageframe_traits::node_id::NodeId;
#[cfg(feature = "floats")]
use taffy::{CoreStyle as _, MaybeResolve as _, Size};
use taffy::{Direction, Overflow, Point, Rect};

use super::container::ContainerStyle;
use crate::layout::LayoutPassState;
#[cfg(feature = "floats")]
use crate::layout::resolve_calc_value;

pub(super) fn union_of(one: Option<Rect<f32>>, other: Option<Rect<f32>>) -> Option<Rect<f32>> {
    let (Some(one), Some(other)) = (one, other) else {
        return one.or(other);
    };
    Some(Rect {
        left: one.left.min(other.left),
        right: one.right.max(other.right),
        top: one.top.min(other.top),
        bottom: one.bottom.max(other.bottom),
    })
}

pub(super) fn relative_shift(inset: Rect<Option<f32>>, direction: Direction) -> Point<f32> {
    let from_right = inset.right.map(|right| -right);
    let across = if direction == Direction::Rtl {
        from_right.or(inset.left)
    } else {
        inset.left.or(from_right)
    };
    Point {
        x: across.unwrap_or(0.0),
        y: inset
            .top
            .or(inset.bottom.map(|bottom| -bottom))
            .unwrap_or(0.0),
    }
}

impl LayoutPassState<'_> {
    #[cfg(feature = "floats")]
    pub(super) fn relative_float_shift(
        &self,
        node_id: NodeId,
        container_id: NodeId,
        container_size: Size<Option<f32>>,
    ) -> Point<f32> {
        let style = self.child_layout_style(&self.nodes[node_id]);
        if style.position() != taffy::Position::Relative {
            return Point::ZERO;
        }
        let inset = style.inset();
        let resolved = Rect {
            left: inset
                .left
                .maybe_resolve(container_size.width, resolve_calc_value),
            right: inset
                .right
                .maybe_resolve(container_size.width, resolve_calc_value),
            top: inset
                .top
                .maybe_resolve(container_size.height, resolve_calc_value),
            bottom: inset
                .bottom
                .maybe_resolve(container_size.height, resolve_calc_value),
        };
        let direction = self.nodes[container_id].layout_style().direction();
        relative_shift(resolved, direction)
    }

    pub(super) fn inline_floats_overflow(
        &self,
        node_id: NodeId,
        container: &ContainerStyle,
    ) -> Option<Rect<f32>> {
        let layout = self.nodes[node_id]
            .element_data()?
            .inline_layout_data
            .as_deref()?;
        layout
            .layout
            .inline_boxes()
            .filter(|item| item.kind == parley::InlineBoxKind::CustomOutOfFlow)
            .map(|item| self.float_reach(NodeId::from_u64(item.id), container.border))
            .fold(None, |known, reach| union_of(known, Some(reach)))
    }

    fn float_reach(&self, node_id: NodeId, container_border: Rect<f32>) -> Rect<f32> {
        let node = &self.nodes[node_id];
        let layout = node.unrounded_layout();
        let style = self.child_layout_style(node);
        let overflow = style.overflow();
        let escapes = !overflow.x.is_scroll_container()
            && !overflow.y.is_scroll_container()
            && !style.contain().contains_scrollable_overflow();
        let inner = layout.scrollable_overflow_rect.rect();
        let (left, top) = (layout.border.left, layout.border.top);
        let mut reach = Rect {
            left: 0.0,
            right: layout.size.width,
            top: 0.0,
            bottom: layout.size.height,
        };
        if escapes && overflow.x == Overflow::Visible {
            reach.left = reach.left.min(inner.left + left);
            reach.right = reach.right.max(inner.right + left);
        }
        if escapes && overflow.y == Overflow::Visible {
            reach.top = reach.top.min(inner.top + top);
            reach.bottom = reach.bottom.max(inner.bottom + top);
        }
        let across = layout.location.x - container_border.left;
        let down = layout.location.y - container_border.top;
        Rect {
            left: reach.left + across,
            right: reach.right + across,
            top: reach.top + down,
            bottom: reach.bottom + down,
        }
    }
}
