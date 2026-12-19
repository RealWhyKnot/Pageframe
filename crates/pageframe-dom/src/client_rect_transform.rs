use kurbo::{Affine, Rect, Vec2};
use pageframe_traits::node_id::NodeId;

use crate::BaseDocument;
use crate::document::{BoundingRect, ScrollOffsets};
use crate::node::NodeData;

impl BaseDocument {
    pub(crate) fn through_transforms(&self, node_id: NodeId, rect: BoundingRect) -> BoundingRect {
        let scale = self.viewport().scale_f64();
        let scroll = self.viewport_scroll();
        let mut area: Option<Rect> = None;
        let mut current = Some(node_id);
        while let Some(id) = current {
            let node = &self.nodes[id];
            current = node.containing_block();
            if matches!(node.data, NodeData::Document(_)) {
                continue;
            }
            let Some(transform) = node.transform() else {
                continue;
            };
            let (origin, _) = self.physical_unrounded_geometry(id, ScrollOffsets::Applied);
            let origin = Vec2::new(
                f64::from(origin.x) - scroll.x,
                f64::from(origin.y) - scroll.y,
            );
            let device = transform.as_coeffs();
            let local = Affine::new([
                device[0],
                device[1],
                device[2],
                device[3],
                device[4] / scale,
                device[5] / scale,
            ]);
            let about = Affine::translate(origin) * local * Affine::translate(-origin);
            let seen = area.unwrap_or_else(|| {
                Rect::new(rect.x, rect.y, rect.x + rect.width, rect.y + rect.height)
            });
            area = Some(about.transform_rect_bbox(seen));
        }
        area.map_or(rect, |area| BoundingRect {
            x: area.x0,
            y: area.y0,
            width: area.width(),
            height: area.height(),
        })
    }
}
