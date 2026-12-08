use num_traits::ToPrimitive;
use pageframe_traits::node_id::NodeId;
use parley::{Affinity, BoundingBox, Cursor, Selection};

use super::node::Node;
use crate::BaseDocument;
use crate::document::{BoundingRect, ScrollOffsets, snap_to_layout_unit};

fn narrow(value: f64) -> f32 {
    value.to_f32().unwrap_or_default()
}

impl Node {
    fn inline_text_range_boxes(&self, start: usize, end: usize) -> Vec<taffy::Rect<f32>> {
        let Some(inline_layout) = self
            .element_data()
            .and_then(|element| element.inline_layout_data.as_ref())
        else {
            return Vec::new();
        };
        let Some(geometry) = self.span_geometry() else {
            return Vec::new();
        };
        let layout = &inline_layout.layout;
        let to_rect = |bounds: BoundingBox| {
            self.inline_item_rect(
                &geometry,
                (narrow(bounds.x0), narrow(bounds.x1)),
                (narrow(bounds.y0), narrow(bounds.y1)),
                (0.0, 0.0),
            )
        };
        let anchor = Cursor::from_byte_index(layout, start, Affinity::Downstream);
        if start == end {
            return vec![to_rect(anchor.geometry(layout, 0.0))];
        }
        let focus = Cursor::from_byte_index(layout, end, Affinity::Downstream);
        Selection::new(anchor, focus)
            .geometry(layout)
            .into_iter()
            .map(|(bounds, _)| to_rect(bounds))
            .collect()
    }
}

impl BaseDocument {
    pub fn inline_text_range_client_rects(
        &self,
        root_id: NodeId,
        start: usize,
        end: usize,
    ) -> Vec<BoundingRect> {
        let Some(root) = self.get_node(root_id) else {
            return Vec::new();
        };
        let (root_pos, _) = self.physical_unrounded_geometry(root_id, ScrollOffsets::Applied);
        let root_pos = ScrollOffsets::Applied.apply(
            taffy::Point {
                x: root_pos.x,
                y: root_pos.y,
            },
            root,
        );
        let scroll = self.viewport_scroll();
        let scale = self.viewport().scale_f64();
        root.inline_text_range_boxes(start.min(end), start.max(end))
            .into_iter()
            .map(|rect| BoundingRect {
                x: snap_to_layout_unit(f64::from(root_pos.x + rect.left) - scroll.x, scale),
                y: snap_to_layout_unit(f64::from(root_pos.y + rect.top) - scroll.y, scale),
                width: snap_to_layout_unit(f64::from(rect.right - rect.left), scale),
                height: snap_to_layout_unit(f64::from(rect.bottom - rect.top), scale),
            })
            .collect()
    }
}
