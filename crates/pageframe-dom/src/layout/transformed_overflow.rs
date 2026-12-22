use euclid::default::Transform3D;
use kurbo::{Affine, Rect};
use pageframe_traits::node_id::NodeId;
use style::values::computed::{CSSPixelLength, Contain};
use style::values::specified::box_::Overflow as StyloOverflow;
use stylo_taffy::CopyStyleGetters as _;
use taffy::{
    CoreStyle as _, Direction, Display, LayoutInput, LayoutOutput, ResolveOrZero as _,
    ScrollableOverflow, Size,
};

use super::{LayoutPassState, resolve_calc_value};
use crate::BaseDocument;
use crate::node::{Node, NodeKind};
use crate::stylo_to_kurbo::resolve_3d_transform;

const SMALLEST_DEPTH: f64 = 1e-6;

struct Container {
    origin: (f64, f64),
    client: Size<f64>,
    is_reversed: bool,
    clips: bool,
}

impl Container {
    fn contribution_of(&self, child: &Node) -> Rect {
        let layout = child.unrounded_layout();
        let reach = own_reach(child, layout);
        if reach.x1 <= 0.0 || reach.y1 <= 0.0 {
            return Rect::ZERO;
        }
        let location = (
            f64::from(layout.location.x) - self.origin.0,
            f64::from(layout.location.y) - self.origin.1,
        );
        let placed =
            Placement::of(child, layout.size).bounds_of(reach) + kurbo::Vec2::from(location);
        let is_unreachable = placed.y1 <= 0.0
            || if self.is_reversed {
                placed.x0 >= self.client.width
            } else {
                placed.x1 <= 0.0
            };
        if self.clips && is_unreachable {
            Rect::ZERO
        } else {
            placed
        }
    }

    fn overflow_of(&self, mut rect: Rect) -> ScrollableOverflow {
        if self.clips {
            rect.y0 = 0.0;
            if self.is_reversed {
                rect.x1 = rect.x1.min(self.client.width);
            } else {
                rect.x0 = 0.0;
            }
        }
        ScrollableOverflow::new(
            taffy::Rect {
                left: to_px(rect.x0.min(0.0)),
                right: to_px(rect.x1.max(0.0)),
                top: to_px(rect.y0.min(0.0)),
                bottom: to_px(rect.y1.max(0.0)),
            },
            taffy::Point {
                x: self.is_reversed && self.clips,
                y: false,
            },
        )
    }
}

fn to_px(value: f64) -> f32 {
    num_traits::ToPrimitive::to_f32(&value).unwrap_or(0.0)
}

fn rect_of(overflow: ScrollableOverflow) -> Rect {
    let rect = overflow.rect();
    Rect::new(
        f64::from(rect.left),
        f64::from(rect.top),
        f64::from(rect.right),
        f64::from(rect.bottom),
    )
}

pub(crate) struct Placement(Option<Transform3D<f64>>);

impl Placement {
    pub(crate) fn of(node: &Node, size: Size<f32>) -> Self {
        Self(used_transform(node, size))
    }

    pub(crate) fn bounds_of(&self, rect: Rect) -> Rect {
        let Some(matrix) = &self.0 else {
            return rect;
        };
        let corners = [
            (rect.x0, rect.y0),
            (rect.x1, rect.y0),
            (rect.x0, rect.y1),
            (rect.x1, rect.y1),
        ];
        let project = |(left, top): (f64, f64)| {
            let depth = left * matrix.m14 + top * matrix.m24 + matrix.m44;
            (depth.abs() > SMALLEST_DEPTH).then(|| {
                kurbo::Point::new(
                    (left * matrix.m11 + top * matrix.m21 + matrix.m41) / depth,
                    (left * matrix.m12 + top * matrix.m22 + matrix.m42) / depth,
                )
            })
        };
        corners
            .into_iter()
            .filter_map(project)
            .map(|point| Rect::from_points(point, point))
            .reduce(|bounds, corner| bounds.union(corner))
            .unwrap_or(Rect::ZERO)
    }
}

fn used_transform(node: &Node, size: Size<f32>) -> Option<Transform3D<f64>> {
    if node.is_placed_plainly() {
        return None;
    }
    let style = node.primary_styles()?;
    let boxes = style.get_box();
    if !crate::node::is_transformed(boxes) {
        return None;
    }
    let reference = euclid::default::Rect::new(
        euclid::default::Point2D::zero(),
        euclid::default::Size2D::new(
            CSSPixelLength::new(size.width),
            CSSPixelLength::new(size.height),
        ),
    );
    resolve_3d_transform(boxes, reference)
}

pub(crate) fn own_reach(node: &Node, layout: &taffy::Layout) -> Rect {
    let own = Rect::new(
        0.0,
        0.0,
        f64::from(layout.size.width),
        f64::from(layout.size.height),
    );
    let Some(style) = node.primary_styles() else {
        return own;
    };
    let (overflow_x, overflow_y) = (style.clone_overflow_x(), style.clone_overflow_y());
    let scrolls = |overflow| !matches!(overflow, StyloOverflow::Visible | StyloOverflow::Clip);
    let is_contained = style
        .clone_contain()
        .intersects(Contain::LAYOUT | Contain::PAINT);
    if is_contained || scrolls(overflow_x) || scrolls(overflow_y) {
        return own;
    }
    let inner = rect_of(layout.scrollable_overflow_rect)
        + kurbo::Vec2::new(f64::from(layout.border.left), f64::from(layout.border.top));
    let mut reach = own;
    if overflow_x == StyloOverflow::Visible {
        reach.x0 = inner.x0.min(0.0);
        reach.x1 = inner.x1.max(own.x1);
    }
    if overflow_y == StyloOverflow::Visible {
        reach.y0 = inner.y0.min(0.0);
        reach.y1 = inner.y1.max(own.y1);
    }
    reach
}

impl LayoutPassState<'_> {
    pub(super) fn count_transforms(
        &self,
        id: NodeId,
        inputs: &LayoutInput,
        in_flow: ScrollableOverflow,
        output: &mut LayoutOutput,
    ) {
        #[cfg(feature = "writing-mode")]
        if self.layout_wm.is_vertical() {
            return;
        }
        let node = &self.nodes[id];
        let has_known_children = matches!(
            node.taffy_display(),
            Display::Block | Display::FlowRoot | Display::Flex | Display::Grid
        ) && !node
            .primary_styles()
            .is_some_and(|style| style.is_multicol());
        if !has_known_children {
            return;
        }
        let children = node.layout_children().unwrap_or_default();
        let flowing = || {
            children
                .iter()
                .filter_map(|&child| self.nodes.get(child))
                .filter(|child| !child.is_out_of_flow() && child.taffy_display() != Display::None)
        };
        let hoisted = || {
            node.hoisted_children()
                .iter()
                .filter_map(|&child| self.nodes.get(child))
        };
        let is_moved =
            |child: &Node| used_transform(child, child.unrounded_layout().size).is_some();
        let has_moved_flow = flowing().any(is_moved);
        if !has_moved_flow && !hoisted().any(is_moved) {
            return;
        }
        let container = overflow_container(node, inputs, output);
        let keeps_boxes = container.clips || node.flags.is_inline_root();
        let mut reach = if !has_moved_flow || keeps_boxes {
            let moved = flowing().filter(|child| is_moved(child));
            moved.fold(rect_of(in_flow), |reach, child| {
                reach.union(container.contribution_of(child))
            })
        } else {
            let start = if container.is_reversed {
                Rect::new(0.0, 0.0, container.client.width, 0.0)
            } else {
                Rect::ZERO
            };
            flowing().fold(start, |reach, child| {
                reach.union(container.contribution_of(child))
            })
        };
        for child in hoisted() {
            reach = reach.union(container.contribution_of(child));
        }
        output.scrollable_overflow_rect = container.overflow_of(reach);
    }
}

fn overflow_container(node: &Node, inputs: &LayoutInput, output: &LayoutOutput) -> Container {
    let style = node.layout_style();
    let overflow = style.overflow();
    let border = style
        .border()
        .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
    let shown = node.shown_scrollbars();
    let (gutter, bar, has_both) = node.primary_styles().map_or((0.0, 0.0, false), |computed| {
        let px = |value| stylo_taffy::layout_unit_px(value, style.device_scale);
        (
            px(stylo_taffy::gutter::total(&computed, shown)),
            px(stylo_taffy::gutter::inline_bar(&computed, shown)),
            stylo_taffy::gutter::both_edges(&computed),
        )
    });
    let is_reversed = style.direction() == Direction::Rtl;
    let left_gutter = match (has_both, is_reversed) {
        (true, _) => gutter / 2.0,
        (false, true) => gutter,
        (false, false) => 0.0,
    };
    Container {
        origin: (f64::from(border.left + left_gutter), f64::from(border.top)),
        client: Size {
            width: output.size.width - border.left - border.right - gutter,
            height: output.size.height - border.top - border.bottom - bar,
        }
        .map(|side| f64::from(side.max(0.0))),
        is_reversed,
        clips: overflow.x.is_scroll_container() || overflow.y.is_scroll_container(),
    }
}

impl BaseDocument {
    pub(super) fn a_transform_moves_overflow(&self, id: NodeId) -> bool {
        let node = &self.nodes[id];
        if node.is_placed_plainly() || node.display_constructed_as().is_none() {
            return false;
        }
        let layout = node.final_layout();
        let scale = self.viewport.scale_f64();
        let reach = own_reach(node, layout);
        let before = in_css_px(node.transform(), scale).transform_rect_bbox(reach);
        let after = Placement::of(node, layout.size).bounds_of(reach);
        before != after
            && (self.reaches_a_scroll_edge(id, before) || self.reaches_a_scroll_edge(id, after))
    }

    fn reaches_a_scroll_edge(&self, id: NodeId, mut rect: Rect) -> bool {
        let mut current = id;
        loop {
            let node = &self.nodes[current];
            let location = node.final_layout().location;
            rect = rect + kurbo::Vec2::new(f64::from(location.x), f64::from(location.y));
            let placer = self.placer_of(current).and_then(|id| self.nodes.get(id));
            let Some(placer) = placer.filter(|placer| placer.data.kind() != NodeKind::Document)
            else {
                let view = self.nodes.viewport_size();
                return rect.x1 > f64::from(view.width) || rect.y1 > f64::from(view.height);
            };
            let layout = placer.final_layout();
            let bounds = Rect::new(
                0.0,
                0.0,
                f64::from(layout.size.width),
                f64::from(layout.size.height),
            );
            if bounds.contains_rect(rect) {
                return false;
            }
            let Some(style) = placer.primary_styles() else {
                return true;
            };
            let overflow = placer.layout_style().overflow();
            if overflow.x.is_scroll_container() || overflow.y.is_scroll_container() {
                let is_rtl = !style.writing_mode.is_bidi_ltr();
                return rect.x1 > bounds.x1 || rect.y1 > bounds.y1 || (is_rtl && rect.x0 < 0.0);
            }
            rect = Placement::of(placer, layout.size).bounds_of(rect);
            current = placer.id;
        }
    }
}

fn in_css_px(transform: Option<&Affine>, scale: f64) -> Affine {
    transform.map_or(Affine::IDENTITY, |transform| {
        transform.with_translation(transform.translation() / scale)
    })
}
