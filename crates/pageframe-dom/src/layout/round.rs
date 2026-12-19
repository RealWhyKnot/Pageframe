use super::LayoutPassState;
#[cfg(not(feature = "writing-mode"))]
use super::whole_shift::Reach;
#[cfg(not(feature = "writing-mode"))]
use pageframe_traits::deep_stack::with_deep_stack;
use style::values::computed::CSSPixelLength;
use style::values::specified::box_::WillChangeBits;
#[cfg(not(feature = "writing-mode"))]
use taffy::TraversePartialTree;
use taffy::{CoreStyle, Layout, NodeId, Point, Rect, RoundTree, ScrollableOverflow};

pub(crate) const LAYOUT_UNITS: f32 = 64.0;
const UNIT_SLACK: f32 = 1.0 / 32.0;
const NOISE_ULPS: f32 = 4.0;
const MANTISSA: u32 = (1 << 23) - 1;
const SMALLEST_WHOLE_SCALE: f32 = 0.125;
const LARGEST_WHOLE_SCALE: f32 = 8.0;

#[derive(Clone, Copy)]
pub(crate) struct DeviceSnap {
    scale: f32,
    whole_unit: Option<f32>,
}

impl DeviceSnap {
    pub(crate) fn new(scale: f32) -> Self {
        let scale = if scale > 0.0 { scale } else { 1.0 };
        let is_a_power_of_two = scale.to_bits() & MANTISSA == 0
            && (SMALLEST_WHOLE_SCALE..=LARGEST_WHOLE_SCALE).contains(&scale);
        Self {
            scale,
            whole_unit: is_a_power_of_two.then_some(scale * LAYOUT_UNITS),
        }
    }

    pub(crate) fn whole_unit(self) -> Option<f32> {
        self.whole_unit
    }

    pub(crate) fn round(self, value: f32) -> f32 {
        self.device(value) / self.scale
    }

    pub(crate) fn shift(self, start: f32, offset: f32) -> f32 {
        self.between(start, start + offset)
    }

    fn between(self, from: f32, to: f32) -> f32 {
        (self.device(to) - self.device(from)) / self.scale
    }

    fn device(self, value: f32) -> f32 {
        let units = value * self.scale * LAYOUT_UNITS;
        let slack = (units.abs() * NOISE_ULPS * f32::EPSILON).max(UNIT_SLACK);
        let truncated = (units.abs() + slack).floor().copysign(units);
        ((truncated + LAYOUT_UNITS / 2.0) / LAYOUT_UNITS).floor()
    }
}

#[derive(Clone, Copy)]
struct Anchor {
    at: f32,
    device: f32,
}

#[derive(Clone, Copy)]
struct Span {
    start: Anchor,
    end: Anchor,
    extent: f32,
}

impl DeviceSnap {
    fn anchor(self, at: f32) -> Anchor {
        Anchor {
            at,
            device: self.device(at),
        }
    }

    fn moved(self, from: Anchor, offset: f32) -> Anchor {
        let at = from.at + offset;
        if offset == 0.0 && from.device.is_finite() {
            Anchor {
                at,
                device: from.device,
            }
        } else {
            self.anchor(at)
        }
    }

    fn span(self, start: Anchor, extent: f32) -> Span {
        Span {
            start,
            end: self.moved(start, extent),
            extent,
        }
    }

    fn gap(self, from: Anchor, to: Anchor) -> f32 {
        (to.device - from.device) / self.scale
    }

    fn start_inset(self, span: Span, offset: f32) -> f32 {
        let to = if offset.to_bits() == span.extent.to_bits() {
            span.end
        } else {
            self.moved(span.start, offset)
        };
        self.gap(span.start, to)
    }

    fn end_inset(self, span: Span, inset: f32) -> f32 {
        self.gap(self.moved(span.end, -inset), span.end)
    }

    fn edges(self, across: Span, down: Span, rect: Rect<f32>) -> Rect<f32> {
        Rect {
            left: self.start_inset(across, rect.left),
            right: self.end_inset(across, rect.right),
            top: self.start_inset(down, rect.top),
            bottom: self.end_inset(down, rect.bottom),
        }
    }
}

#[cfg(not(feature = "writing-mode"))]
pub(crate) fn round_layout(tree: &mut LayoutPassState<'_>, root: NodeId, snap: DeviceSnap) {
    round_inner(tree, root, snap, Point::ZERO, false);
}

#[cfg(not(feature = "writing-mode"))]
fn round_inner(
    tree: &mut LayoutPassState<'_>,
    node_id: NodeId,
    snap: DeviceSnap,
    parent: Point<f32>,
    settled_above: bool,
) -> Reach {
    if let Some(reach) = tree.kept_rounding(node_id, parent, snap) {
        return reach;
    }
    let placed = tree.placed_from(node_id, snap);
    let unrounded = tree.get_unrounded_layout(node_id);
    let position = snap_layout(tree, node_id, unrounded, parent, snap);
    let settled = tree.is_settled_under(node_id, settled_above);
    let mut reach = if settled {
        Reach::of_box(snap, parent, position, &unrounded)
    } else {
        Reach::UNKNOWN
    };
    if let Some(placed) = placed.filter(|placed| placed.keeps_inside(snap, parent, position)) {
        reach = reach.with(placed.inside());
    } else {
        for index in 0..tree.child_count(node_id) {
            let child = tree.get_child_id(node_id, index);
            if !tree.is_out_of_flow(child) {
                reach = reach.with(with_deep_stack(|| {
                    round_inner(tree, child, snap, position, settled)
                }));
            }
        }
        for index in 0..tree.hoisted_child_count(node_id) {
            let child = tree.get_hoisted_child_id(node_id, index);
            reach = reach.with(with_deep_stack(|| {
                round_inner(tree, child, snap, position, settled)
            }));
        }
        if tree.snap_table_parts(node_id, |layout| layout, position, snap) {
            reach = Reach::UNKNOWN;
        }
    }
    tree.keep_rounding(node_id, parent, reach);
    reach.seen_from_parent(snap, unrounded.location)
}

impl crate::BaseDocument {
    pub(crate) fn forget_rounding_at_another_scale(&mut self) {
        let scale = self.viewport.scale();
        if self.scratch.rounded_scale.to_bits() == scale.to_bits() {
            return;
        }
        self.scratch.rounded_scale = scale;
        for (_, node) in self.nodes.iter_mut() {
            if let Some(layout_data) = node.try_layout_data_mut() {
                layout_data.rounded_at = crate::node::LayoutData::NOT_ROUNDED;
            }
        }
    }
}

pub(crate) fn snap_layout(
    tree: &mut LayoutPassState<'_>,
    node_id: NodeId,
    unrounded: Layout,
    parent: Point<f32>,
    snap: DeviceSnap,
) -> Point<f32> {
    let unrounded = with_scrollbar_gutter(tree.node_from_id(node_id), unrounded);
    let size = unrounded.size;
    let pos_x = parent.x + unrounded.location.x;
    let pos_y = parent.y + unrounded.location.y;
    let (pos_x, pos_y) = if starts_a_snap_root(tree.node_from_id(node_id), size) {
        (snap.round(pos_x), snap.round(pos_y))
    } else {
        (pos_x, pos_y)
    };

    let across = snap.span(snap.anchor(pos_x), size.width);
    let down = snap.span(snap.anchor(pos_y), size.height);
    let snapped_x = across.start.device / snap.scale;
    let snapped_y = down.start.device / snap.scale;

    let mut layout = unrounded;
    layout.location.x = snap.gap(snap.anchor(parent.x), across.start);
    layout.location.y = snap.gap(snap.anchor(parent.y), down.start);
    layout.size.width = snap.gap(across.start, across.end);
    layout.size.height = snap.gap(down.start, down.end);
    layout.border = snap.edges(across, down, unrounded.border);
    layout.padding = snap.edges(across, down, unrounded.padding);
    let inner_width = (layout.size.width - layout.border.left - layout.border.right).max(0.0);
    let inner_height = (layout.size.height - layout.border.top - layout.border.bottom).max(0.0);
    layout.scrollbar_size = taffy::Size {
        width: snap.round(unrounded.scrollbar_size.width).min(inner_width),
        height: snap
            .round(unrounded.scrollbar_size.height)
            .min(inner_height),
    };

    let overflow = unrounded.scrollable_overflow_rect.rect();
    let overflow_edge = |span: Span, edge: f32| {
        let rounded = snap.start_inset(span, edge);
        if rounded == 0.0 {
            rounded.copysign(edge)
        } else {
            rounded
        }
    };
    layout.scrollable_overflow_rect = ScrollableOverflow::new(
        Rect {
            left: overflow_edge(across, overflow.left),
            right: overflow_edge(across, overflow.right),
            top: overflow_edge(down, overflow.top),
            bottom: overflow_edge(down, overflow.bottom),
        },
        unrounded.scrollable_overflow_rect.is_reversed(),
    );

    tree.set_final_layout(node_id, &layout);
    tree.node_from_id_mut(node_id).layout_data_mut().unsnapped = crate::node::UnsnappedBox {
        offset: taffy::Point {
            x: pos_x - snapped_x,
            y: pos_y - snapped_y,
        },
        size,
        border: unrounded.border,
        padding: unrounded.padding,
    };
    tree.set_content_box_subpixel_offset(
        node_id,
        taffy::Point {
            x: pos_x + unrounded.border.left + unrounded.padding.left
                - (snapped_x + layout.border.left + layout.padding.left),
            y: pos_y + unrounded.border.top + unrounded.padding.top
                - (snapped_y + layout.border.top + layout.padding.top),
        },
    );
    Point { x: pos_x, y: pos_y }
}

fn with_scrollbar_gutter(node: &crate::Node, mut layout: Layout) -> Layout {
    let Some(style) = node.primary_styles() else {
        return layout;
    };
    let shown = node.shown_scrollbars();
    let gutter = stylo_taffy::gutter::total(&style, shown);
    let bar = stylo_taffy::gutter::inline_bar(&style, shown);
    if gutter <= 0.0 && bar <= 0.0 {
        layout.scrollbar_size = taffy::Size::ZERO;
        return layout;
    }
    let layout_style = node.layout_style();
    let overflow = layout_style.overflow();
    if !overflow.x.is_scroll_container() && !overflow.y.is_scroll_container() {
        layout.scrollbar_size = taffy::Size::ZERO;
        return layout;
    }
    let gutter = stylo_taffy::layout_unit_px(gutter, layout_style.device_scale);
    let bar = stylo_taffy::layout_unit_px(bar, layout_style.device_scale);
    layout.scrollbar_size = if style.writing_mode.is_vertical() {
        taffy::Size {
            width: 0.0,
            height: gutter,
        }
    } else {
        taffy::Size {
            width: gutter,
            height: bar,
        }
    };
    layout
}

fn starts_a_snap_root(node: &crate::Node, size: taffy::Size<f32>) -> bool {
    let Some(styles) = node.primary_styles() else {
        return false;
    };
    let reference_box = euclid::default::Rect::new(
        euclid::default::Point2D::new(CSSPixelLength::new(0.0), CSSPixelLength::new(0.0)),
        euclid::default::Size2D::new(
            CSSPixelLength::new(size.width),
            CSSPixelLength::new(size.height),
        ),
    );
    let box_styles = styles.get_box();
    box_styles
        .will_change
        .bits
        .contains(WillChangeBits::TRANSFORM)
        || crate::transform_goes_beyond_a_shift(box_styles, reference_box)
}

#[cfg(test)]
mod tests {
    use super::DeviceSnap;

    #[test]
    fn negative_offsets_truncate_toward_zero_then_round_half_up() {
        let snap = DeviceSnap::new(1.0);
        assert_eq!(snap.round(-7.49), -7.0);
        assert_eq!(snap.round(-7.5), -7.0);
        assert_eq!(snap.round(-7.52), -8.0);
        assert_eq!(snap.round(7.5), 8.0);
        assert_eq!(snap.round(7.49), 7.0);
    }

    #[test]
    fn float_noise_below_a_half_pixel_rounds_up_far_down_the_page() {
        let snap = DeviceSnap::new(1.75);
        for whole in [4.0_f32, 2_340.0, 8_000.0, 16_384.0] {
            let css = (whole + 0.5) / 1.75;
            for noisy in [css, css.next_down(), css.next_down().next_down()] {
                let device = snap.round(noisy) * 1.75;
                assert!((device - whole - 1.0).abs() < 1e-2, "{whole}: {device}");
            }
        }
    }
}
