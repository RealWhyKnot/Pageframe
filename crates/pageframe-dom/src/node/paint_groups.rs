use std::cell::{Cell, Ref, RefCell};

use kurbo::Rect;
use pageframe_traits::node_id::NodeId;

use super::Node;

const GROUP_LEN: usize = 32;
const MIN_CHILDREN: usize = 2 * GROUP_LEN;
const USES_BEFORE_BUILD: u8 = 3;
const DEVICE_PIXEL_SLACK: f64 = 1.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Stamp {
    placement_generation: u64,
    scale_bits: u64,
}

#[derive(Debug, Default)]
pub struct PaintGroups {
    stamp: Cell<Stamp>,
    uses: Cell<u8>,
    bounds: RefCell<Vec<Option<Rect>>>,
}

impl PaintGroups {
    pub(super) fn forget(&mut self) {
        self.uses.set(0);
        self.bounds.get_mut().clear();
    }

    fn bounds(
        &self,
        stamp: Stamp,
        build: impl FnOnce(&mut Vec<Option<Rect>>),
    ) -> Option<Ref<'_, Vec<Option<Rect>>>> {
        if self.stamp.get() != stamp {
            self.bounds.try_borrow_mut().ok()?.clear();
            self.stamp.set(stamp);
            self.uses.set(0);
        }
        if self.uses.get() < USES_BEFORE_BUILD {
            self.uses.set(self.uses.get() + 1);
            return None;
        }
        if self.bounds.borrow().is_empty() {
            build(&mut *self.bounds.try_borrow_mut().ok()?);
        }
        Some(self.bounds.borrow())
    }
}

fn group_bounds(painter: &Node, group: &[NodeId], scale: f64) -> Option<Rect> {
    let bounds = group
        .iter()
        .map(|&id| painter.tree().get(id)?.plain_bounds_in(painter.id, scale))
        .reduce(|bounds, child| Some(bounds?.union(child?)))??;
    bounds
        .is_finite()
        .then(|| bounds.inflate(DEVICE_PIXEL_SLACK, DEVICE_PIXEL_SLACK))
}

impl Node {
    #[inline]
    pub fn paint_groups_near(
        &self,
        scale: f64,
        is_far: impl Fn(Rect) -> bool,
    ) -> impl DoubleEndedIterator<Item = &[NodeId]> {
        let children = self.paint_children().unwrap_or_default();
        let bounds = self.paint_group_bounds(children, scale);
        let group_len = match bounds {
            Some(_) => GROUP_LEN,
            None => children.len().max(1),
        };
        children
            .chunks(group_len)
            .enumerate()
            .filter(move |&(index, _)| {
                !bounds
                    .as_ref()
                    .and_then(|bounds| *bounds.get(index)?)
                    .is_some_and(&is_far)
            })
            .map(|(_, group)| group)
    }

    fn paint_group_bounds(
        &self,
        children: &[NodeId],
        scale: f64,
    ) -> Option<Ref<'_, Vec<Option<Rect>>>> {
        if children.len() < MIN_CHILDREN {
            return None;
        }
        let stamp = Stamp {
            placement_generation: self.tree().placement_generation(),
            scale_bits: scale.to_bits(),
        };
        self.box_tree()?.paint_groups.bounds(stamp, |bounds| {
            bounds.extend(
                children
                    .chunks(GROUP_LEN)
                    .map(|group| group_bounds(self, group, scale)),
            );
        })
    }

    fn plain_bounds_in(&self, painter: NodeId, scale: f64) -> Option<Rect> {
        let hoists_boxes = self
            .stacking_context()
            .is_some_and(|context| !context.children.is_empty());
        if hoists_boxes || !self.is_plain_child_of(painter) {
            return None;
        }
        let data = self.layout_data();
        let layout = &data.final_layout;
        let border_box = Rect::new(
            0.0,
            0.0,
            f64::from(layout.size.width),
            f64::from(layout.size.height),
        );
        let unsnapped = Rect::from_origin_size(
            (
                f64::from(data.unsnapped.offset.x),
                f64::from(data.unsnapped.offset.y),
            ),
            (
                f64::from(data.unsnapped.size.width),
                f64::from(data.unsnapped.size.height),
            ),
        );
        let inner = layout.scrollable_overflow_rect;
        let (border, bars) = (layout.border, layout.scrollbar_size);
        let content = Rect::new(
            f64::from(inner.left() + border.left),
            f64::from(inner.top() + border.top),
            f64::from(inner.right() + border.left + bars.width),
            f64::from(inner.bottom() + border.top + bars.height),
        );
        let offset = kurbo::Vec2::new(f64::from(layout.location.x), f64::from(layout.location.y));
        let boxes = border_box.union(unsnapped).union(content);
        Some(
            boxes
                .scale_from_origin(scale)
                .union(data.scrollable_overflow)
                + offset * scale,
        )
    }
}
