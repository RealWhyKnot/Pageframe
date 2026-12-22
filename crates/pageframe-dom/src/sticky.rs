use num_traits::ToPrimitive as _;
use pageframe_traits::node_id::NodeId;
use style::computed_values::direction::T as Direction;
use style::properties::generated::longhands::position::computed_value::T as Position;
use stylo_taffy::CopyStyleGetters as _;
use taffy::MaybeResolve as _;

use crate::Node;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    start: f32,
    end: f32,
}

fn spans(rect: taffy::Rect<f32>) -> (Span, Span) {
    (
        Span {
            start: rect.left,
            end: rect.right,
        },
        Span {
            start: rect.top,
            end: rect.bottom,
        },
    )
}

#[derive(Clone, Copy, Debug)]
struct AxisFrame {
    sticky: Span,
    scrollport: Span,
    containing: Span,
}

#[derive(Clone, Copy, Debug)]
struct AxisInsets {
    start: Option<f32>,
    end: Option<f32>,
    start_wins: bool,
}

impl AxisFrame {
    fn push_from_start(self, offset: f32, inset: Option<f32>) -> f32 {
        let Some(inset) = inset else {
            return offset;
        };
        let wanted = self.scrollport.start + inset - (self.sticky.start + offset);
        let room = self.containing.end - (self.sticky.end + offset);
        offset + wanted.max(0.0).min(room.max(0.0))
    }

    fn push_from_end(self, offset: f32, inset: Option<f32>) -> f32 {
        let Some(inset) = inset else {
            return offset;
        };
        let wanted = self.scrollport.end - inset - (self.sticky.end + offset);
        let room = self.containing.start - (self.sticky.start + offset);
        offset + wanted.min(0.0).max(room.min(0.0))
    }

    fn offset(self, insets: AxisInsets) -> f32 {
        if insets.start_wins {
            let offset = self.push_from_end(0.0, insets.end);
            self.push_from_start(offset, insets.start)
        } else {
            let offset = self.push_from_start(0.0, insets.start);
            self.push_from_end(offset, insets.end)
        }
    }
}

#[derive(Clone, Copy)]
enum StickyScroller<'tree> {
    Viewport,
    Element(&'tree Node),
}

impl StickyScroller<'_> {
    fn id(self) -> Option<NodeId> {
        match self {
            Self::Viewport => None,
            Self::Element(node) => Some(node.id),
        }
    }

    fn scrollport(self, anchor: &Node) -> taffy::Rect<f32> {
        match self {
            Self::Viewport => {
                let tree = anchor.tree();
                let scroll = tree.viewport_scroll();
                let size = tree.layout_viewport_size();
                rect_at(
                    scroll.x.to_f32().unwrap_or(0.0),
                    scroll.y.to_f32().unwrap_or(0.0),
                    size,
                )
            }
            Self::Element(node) => {
                let layout = node.final_layout();
                let scroll = node.scroll_offset();
                let padding = layout.padding;
                let size = taffy::Size {
                    width: (node.client_width() - padding.left - padding.right).max(0.0),
                    height: (node.client_height() - padding.top - padding.bottom).max(0.0),
                };
                rect_at(
                    layout.border.left + padding.left + scroll.x.to_f32().unwrap_or(0.0),
                    layout.border.top + padding.top + scroll.y.to_f32().unwrap_or(0.0),
                    size,
                )
            }
        }
    }
}

fn rect_at(left: f32, top: f32, size: taffy::Size<f32>) -> taffy::Rect<f32> {
    taffy::Rect {
        left,
        right: left + size.width,
        top,
        bottom: top + size.height,
    }
}

fn content_rect(node: &Node, origin: taffy::Point<f32>) -> taffy::Rect<f32> {
    let layout = node.final_layout();
    let left = origin.x + layout.border.left + layout.padding.left;
    let top = origin.y + layout.border.top + layout.padding.top;
    let width = layout.size.width
        - layout.border.left
        - layout.border.right
        - layout.padding.left
        - layout.padding.right
        - layout.scrollbar_size.width;
    let height = layout.size.height
        - layout.border.top
        - layout.border.bottom
        - layout.padding.top
        - layout.padding.bottom
        - layout.scrollbar_size.height;
    rect_at(
        left,
        top,
        taffy::Size {
            width: width.max(0.0),
            height: height.max(0.0),
        },
    )
}

fn scrolled_content_rect(scroller: &Node) -> taffy::Rect<f32> {
    let rect = content_rect(scroller, taffy::Point::ZERO);
    let layout = scroller.final_layout();
    let padding = layout.padding;
    let width = scroller.client_width() + layout.scroll_width() - padding.left - padding.right;
    let height = scroller.client_height() + layout.scroll_height() - padding.top - padding.bottom;
    taffy::Rect {
        right: rect.right.max(rect.left + width),
        bottom: rect.bottom.max(rect.top + height),
        ..rect
    }
}

impl Node {
    #[must_use]
    #[inline]
    pub fn sticky_offset(&self) -> taffy::Point<f32> {
        if !self.is_sticky() {
            return taffy::Point::ZERO;
        }
        self.compute_sticky_offset().unwrap_or(taffy::Point::ZERO)
    }

    #[must_use]
    pub fn is_sticky(&self) -> bool {
        self.may_be_sticky()
            && self
                .primary_styles()
                .is_some_and(|style| style.clone_position() == Position::Sticky)
    }

    fn sticky_scroller(&self) -> StickyScroller<'_> {
        let tree = self.tree();
        let mut current = self.containing_block();
        while let Some(node) = current.and_then(|id| tree.get(id)) {
            let parent = node.containing_block();
            if parent.is_none() {
                return StickyScroller::Viewport;
            }
            if node.is_scroll_container() {
                return StickyScroller::Element(node);
            }
            current = parent;
        }
        StickyScroller::Viewport
    }

    fn origin_within(&self, stop: Option<NodeId>) -> taffy::Point<f32> {
        let tree = self.tree();
        let mut origin = self.final_layout().location;
        let mut current = self.containing_block().filter(|id| Some(*id) != stop);
        while let Some(node) = current.and_then(|id| tree.get(id)) {
            origin = origin + node.final_layout().location;
            current = node.containing_block().filter(|id| Some(*id) != stop);
        }
        origin
    }

    fn compute_sticky_offset(&self) -> Option<taffy::Point<f32>> {
        let containing_id = self.containing_block()?;
        let containing_node = self.tree().get(containing_id)?;
        let scroller = self.sticky_scroller();
        let stop = scroller.id();
        let scrollport = scroller.scrollport(self);
        let containing = match scroller {
            StickyScroller::Element(node) if node.id == containing_id => {
                scrolled_content_rect(node)
            }
            _ => content_rect(containing_node, containing_node.origin_within(stop)),
        };
        let origin = self.origin_within(stop);
        let border_box = rect_at(origin.x, origin.y, self.final_layout().size);
        let is_rtl = containing_node
            .primary_styles()
            .is_some_and(|style| style.clone_direction() == Direction::Rtl);
        let (horizontal, vertical) = self.sticky_insets(scrollport, is_rtl);
        let (sticky_x, sticky_y) = spans(border_box);
        let (scrollport_x, scrollport_y) = spans(scrollport);
        let (containing_x, containing_y) = spans(containing);
        let frame_x = AxisFrame {
            sticky: sticky_x,
            scrollport: scrollport_x,
            containing: containing_x,
        };
        let frame_y = AxisFrame {
            sticky: sticky_y,
            scrollport: scrollport_y,
            containing: containing_y,
        };
        Some(taffy::Point {
            x: frame_x.offset(horizontal),
            y: frame_y.offset(vertical),
        })
    }

    fn sticky_insets(
        &self,
        scrollport: taffy::Rect<f32>,
        is_rtl: bool,
    ) -> (AxisInsets, AxisInsets) {
        let style = self.layout_style();
        let inset = taffy::CoreStyle::inset(&style);
        let width = scrollport.right - scrollport.left;
        let height = scrollport.bottom - scrollport.top;
        let resolve = |value: taffy::LengthPercentageAuto, basis: f32| {
            value.maybe_resolve(Some(basis), crate::layout::resolve_calc_value)
        };
        (
            AxisInsets {
                start: resolve(inset.left, width),
                end: resolve(inset.right, width),
                start_wins: !is_rtl,
            },
            AxisInsets {
                start: resolve(inset.top, height),
                end: resolve(inset.bottom, height),
                start_wins: true,
            },
        )
    }
}
