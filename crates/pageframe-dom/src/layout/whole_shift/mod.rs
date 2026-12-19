use super::LayoutPassState;
use super::round::{DeviceSnap, LAYOUT_UNITS};
use crate::BaseDocument;
use crate::node::{AxisKeep, LayoutData, Node, SnapKeep};
use taffy::{Layout, NodeId, Point, Rect};

const WHOLE_LIMIT: f32 = 8_388_608.0;
const NEAR_LIMIT: f32 = 1_048_576.0;
const TO_NEAREST: f32 = 12_582_912.0;
const HALF_WINDOW_START: f32 = 28.0;
const HALF_WINDOW: f32 = 0.0625;
const PIXELS_PER_UNIT: f32 = 1.0 / LAYOUT_UNITS;

fn same_bits(one: f32, other: f32) -> bool {
    one.to_bits() == other.to_bits()
}

fn is_whole(units: f32) -> bool {
    let size = units.abs();
    size < WHOLE_LIMIT && same_bits((size + WHOLE_LIMIT) - WHOLE_LIMIT, size)
}

fn rounds_just_below_a_half(units: f32) -> bool {
    let pixels = (units - HALF_WINDOW_START) * PIXELS_PER_UNIT;
    let past = pixels - ((pixels + TO_NEAREST) - TO_NEAREST);
    (0.0..HALF_WINDOW).contains(&past)
}

fn largest(pair: [f32; 2]) -> f32 {
    pair[0].abs().max(pair[1].abs())
}

fn stays(keep: AxisKeep, unit: Option<f32>, from: f32, to: f32) -> bool {
    if same_bits(from, to) {
        return !from.is_nan();
    }
    let Some(unit) = unit else {
        return false;
    };
    let (from, to) = (from * unit, to * unit);
    let bound = from.abs().max(to.abs()) + keep.reach;
    let stays_positive = from.min(to) >= keep.reach;
    is_whole(from)
        && is_whole(to)
        && is_whole((to - from) * PIXELS_PER_UNIT)
        && (bound < NEAR_LIMIT || (keep.clear && stays_positive && bound < WHOLE_LIMIT))
}

struct Edges {
    parent: f32,
    offset: f32,
    at: f32,
    extent: f32,
    border: [f32; 2],
    padding: [f32; 2],
    overflow: [f32; 2],
}

impl Edges {
    fn keep(&self, unit: f32) -> AxisKeep {
        let [parent, offset, at, extent] =
            [self.parent, self.offset, self.at, self.extent].map(|value| value * unit);
        let [border, padding, overflow] =
            [self.border, self.padding, self.overflow].map(|pair| pair.map(|value| value * unit));
        let given = [
            parent,
            offset,
            at,
            extent,
            border[0],
            border[1],
            padding[0],
            padding[1],
            overflow[0],
            overflow[1],
        ];
        if !given
            .iter()
            .fold(true, |whole, value| whole & is_whole(*value))
        {
            return AxisKeep::UNKNOWN;
        }
        let end = at + extent;
        let snapped = [
            parent,
            parent + offset,
            at,
            end,
            at + border[0],
            end - border[1],
            at + padding[0],
            end - padding[1],
            at + overflow[0],
            at + overflow[1],
        ];
        AxisKeep {
            reach: extent.abs()
                + largest(border)
                + largest(padding)
                + largest(overflow)
                + LAYOUT_UNITS,
            clear: !snapped.iter().fold(false, |below, value| {
                below | rounds_just_below_a_half(*value)
            }),
        }
    }
}

fn join(one: AxisKeep, other: AxisKeep) -> AxisKeep {
    AxisKeep {
        reach: one.reach.max(other.reach),
        clear: one.clear && other.clear,
    }
}

fn further(keep: AxisKeep, units: f32) -> AxisKeep {
    AxisKeep {
        reach: keep.reach + units.abs() + LAYOUT_UNITS,
        clear: keep.clear,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Reach {
    across: AxisKeep,
    down: AxisKeep,
}

impl Reach {
    pub(crate) const UNKNOWN: Self = Self {
        across: AxisKeep::UNKNOWN,
        down: AxisKeep::UNKNOWN,
    };

    pub(crate) fn of_box(
        snap: DeviceSnap,
        parent: Point<f32>,
        at: Point<f32>,
        layout: &Layout,
    ) -> Self {
        let Some(unit) = snap.whole_unit() else {
            return Self::UNKNOWN;
        };
        let overflow = layout.scrollable_overflow_rect.rect();
        let Rect {
            left: border_left,
            right: border_right,
            top: border_top,
            bottom: border_bottom,
        } = layout.border;
        let Rect {
            left: padding_left,
            right: padding_right,
            top: padding_top,
            bottom: padding_bottom,
        } = layout.padding;
        Self {
            across: Edges {
                parent: parent.x,
                offset: layout.location.x,
                at: at.x,
                extent: layout.size.width,
                border: [border_left, border_right],
                padding: [padding_left, padding_right],
                overflow: [overflow.left, overflow.right],
            }
            .keep(unit),
            down: Edges {
                parent: parent.y,
                offset: layout.location.y,
                at: at.y,
                extent: layout.size.height,
                border: [border_top, border_bottom],
                padding: [padding_top, padding_bottom],
                overflow: [overflow.top, overflow.bottom],
            }
            .keep(unit),
        }
    }

    fn kept(keep: SnapKeep) -> Self {
        Self {
            across: keep.across(),
            down: keep.down(),
        }
    }

    fn keep(self) -> SnapKeep {
        SnapKeep::new(self.across, self.down)
    }

    pub(crate) fn with(self, inside: Self) -> Self {
        Self {
            across: join(self.across, inside.across),
            down: join(self.down, inside.down),
        }
    }

    pub(crate) fn seen_from_parent(self, snap: DeviceSnap, location: Point<f32>) -> Self {
        let Some(unit) = snap.whole_unit() else {
            return Self::UNKNOWN;
        };
        Self {
            across: further(self.across, location.x * unit),
            down: further(self.down, location.y * unit),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Placed {
    parent: Point<f32>,
    moved: Point<bool>,
    at: Point<f32>,
    inside: Reach,
}

impl Placed {
    pub(crate) fn inside(self) -> Reach {
        self.inside
    }

    pub(crate) fn keeps_inside(self, snap: DeviceSnap, parent: Point<f32>, at: Point<f32>) -> bool {
        let unit = snap.whole_unit();
        let axis = |moved: bool, was_under: f32, under: f32, keep: AxisKeep, from: f32, to: f32| {
            (!moved && same_bits(was_under, under) && !under.is_nan())
                || (keep.is_exact() && stays(keep, unit, from, to))
        };
        axis(
            self.moved.x,
            self.parent.x,
            parent.x,
            self.inside.across,
            self.at.x,
            at.x,
        ) && axis(
            self.moved.y,
            self.parent.y,
            parent.y,
            self.inside.down,
            self.at.y,
            at.y,
        )
    }
}

fn is_settled(node: &Node) -> bool {
    !node.is_anonymous()
        && node.damage().is_none_or(|damage| damage.is_empty())
        && !node.has_damaged_descendants()
}

pub(crate) fn moved_between(old: &Layout, new: &Layout) -> Option<Point<bool>> {
    let resized =
        !same_bits(old.size.width, new.size.width) || !same_bits(old.size.height, new.size.height);
    let moved = Point {
        x: resized || !same_bits(old.location.x, new.location.x),
        y: resized || !same_bits(old.location.y, new.location.y),
    };
    let same_rect = |one: Rect<f32>, other: Rect<f32>| {
        same_bits(one.left, other.left)
            && same_bits(one.right, other.right)
            && same_bits(one.top, other.top)
            && same_bits(one.bottom, other.bottom)
    };
    let same_elsewhere = old.order == new.order
        && old.scrollable_overflow_rect == new.scrollable_overflow_rect
        && same_bits(old.scrollbar_size.width, new.scrollbar_size.width)
        && same_bits(old.scrollbar_size.height, new.scrollbar_size.height)
        && same_rect(old.border, new.border)
        && same_rect(old.padding, new.padding)
        && same_rect(old.margin, new.margin);
    (moved.x || moved.y || !same_elsewhere).then_some(moved)
}

impl BaseDocument {
    pub(crate) fn forget_rounding_up_to(
        &mut self,
        node_id: crate::NodeId,
        ancestor: crate::NodeId,
    ) {
        let mut current = Some(node_id);
        while let Some(node) = current.and_then(|id| self.nodes.get_mut(id)) {
            if let Some(layout_data) = node.try_layout_data_mut() {
                layout_data.rounded_at = LayoutData::NOT_ROUNDED;
            }
            if node.id == ancestor {
                break;
            }
            current = node.layout_parent.get();
        }
    }
}

impl LayoutPassState<'_> {
    pub(crate) fn is_settled_under(&self, node_id: NodeId, settled_above: bool) -> bool {
        let node = self.node_from_id(node_id);
        if node.is_anonymous() {
            settled_above
        } else {
            is_settled(node)
        }
    }

    pub(crate) fn kept_rounding(
        &mut self,
        node_id: NodeId,
        parent: Point<f32>,
        snap: DeviceSnap,
    ) -> Option<Reach> {
        let node = self.node_from_id(node_id);
        if !is_settled(node) {
            return None;
        }
        let layout_data = node.layout_data();
        if layout_data.snap_keep.is_placed() {
            return None;
        }
        let rounded_at = layout_data.rounded_at;
        let reach = Reach::kept(layout_data.snap_keep)
            .seen_from_parent(snap, layout_data.unrounded_layout.location);
        let unit = snap.whole_unit();
        let kept = stays(reach.across, unit, rounded_at.x, parent.x)
            && stays(reach.down, unit, rounded_at.y, parent.y);
        if !kept {
            return None;
        }
        if !same_bits(rounded_at.x, parent.x) || !same_bits(rounded_at.y, parent.y) {
            self.node_from_id_mut(node_id).layout_data_mut().rounded_at = parent;
        }
        Some(reach)
    }

    pub(crate) fn placed_from(&self, node_id: NodeId, snap: DeviceSnap) -> Option<Placed> {
        let node = self.node_from_id(node_id);
        if !is_settled(node) {
            return None;
        }
        let layout_data = node.layout_data();
        let parent = layout_data.rounded_at;
        if !layout_data.snap_keep.is_placed() || parent.x.is_nan() || parent.y.is_nan() {
            return None;
        }
        let snapped = layout_data.final_layout.location;
        let offset = layout_data.unsnapped.offset;
        Some(Placed {
            parent,
            moved: layout_data.snap_keep.moved(),
            at: Point {
                x: offset.x + (snap.round(parent.x) + snapped.x),
                y: offset.y + (snap.round(parent.y) + snapped.y),
            },
            inside: Reach::kept(layout_data.snap_keep),
        })
    }

    pub(crate) fn keep_rounding(&mut self, node_id: NodeId, parent: Point<f32>, reach: Reach) {
        if let Some(layout_data) = self.node_from_id_mut(node_id).try_layout_data_mut() {
            layout_data.rounded_at = parent;
            layout_data.snap_keep = reach.keep();
        }
    }

    #[cfg(feature = "writing-mode")]
    pub(crate) fn forget_rounding(&mut self, node_id: NodeId) {
        if let Some(layout_data) = self.node_from_id_mut(node_id).try_layout_data_mut() {
            layout_data.rounded_at = LayoutData::NOT_ROUNDED;
        }
    }
}

#[cfg(test)]
mod tests;
