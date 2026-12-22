use super::{render, util};
use crate::PaintScene;
use kurbo::{Affine, BezPath, Rect, Shape as _};
use num_traits::ToPrimitive as _;
use peniko::{Fill, Mix};
use usvg::{Node, Pattern};

const MAX_TILES: u32 = 16384;

pub(super) struct Area<'shape> {
    pub(super) shape: &'shape BezPath,
    pub(super) rule: Fill,
    pub(super) transform: Affine,
    pub(super) opacity: f32,
}

pub(super) fn paint<Scene: PaintScene, Handler: FnMut(&mut Scene, &Node)>(
    scene: &mut Scene,
    pattern: &Pattern,
    area: &Area<'_>,
    error_handler: &mut Handler,
) -> bool {
    paint_with(scene, pattern, area, |scene, transform| {
        render::render_nodes(scene, pattern.root(), transform, error_handler);
    })
}

pub(super) fn paint_with<Scene: PaintScene>(
    scene: &mut Scene,
    pattern: &Pattern,
    area: &Area<'_>,
    mut draw_tile: impl FnMut(&mut Scene, Affine),
) -> bool {
    let to_shape = util::to_affine(&pattern.transform());
    if to_shape.determinant().abs() < f64::EPSILON {
        return true;
    }
    let tile = pattern.rect();
    let origin = (f64::from(tile.x()), f64::from(tile.y()));
    let size = (f64::from(tile.width()), f64::from(tile.height()));
    let reach = to_shape
        .inverse()
        .transform_rect_bbox(area.shape.bounding_box());
    let first = (
        ((reach.x0 - origin.0) / size.0).floor(),
        ((reach.y0 - origin.1) / size.1).floor(),
    );
    let columns = (((reach.x1 - origin.0) / size.0).ceil() - first.0).to_u32();
    let rows = (((reach.y1 - origin.1) / size.1).ceil() - first.1).to_u32();
    let (Some(columns), Some(rows)) = (columns, rows) else {
        return false;
    };
    if columns
        .checked_mul(rows)
        .is_none_or(|tiles| tiles > MAX_TILES)
    {
        return false;
    }

    if area.opacity < 1.0 {
        scene.push_layer(
            area.rule,
            Mix::Normal,
            area.opacity,
            area.transform,
            area.shape,
            None,
            None,
        );
    } else {
        scene.push_clip_layer(area.rule, area.transform, area.shape);
    }
    let cell = Rect::new(0.0, 0.0, size.0, size.1);
    let spills = spills_out(pattern, cell);
    for row in 0..rows {
        for column in 0..columns {
            let corner = (
                (first.0 + f64::from(column)).mul_add(size.0, origin.0),
                (first.1 + f64::from(row)).mul_add(size.1, origin.1),
            );
            let transform = area.transform * to_shape * Affine::translate(corner);
            if spills {
                scene.push_clip_layer(Fill::NonZero, transform, &cell);
            }
            draw_tile(scene, transform);
            if spills {
                scene.pop_layer();
            }
        }
    }
    scene.pop_layer();
    true
}

fn spills_out(pattern: &Pattern, cell: Rect) -> bool {
    let Some(ink) = pattern.root().stroke_bounding_box() else {
        return false;
    };
    let slack = 1e-3;
    f64::from(ink.left()) < cell.x0 - slack
        || f64::from(ink.top()) < cell.y0 - slack
        || f64::from(ink.right()) > cell.x1 + slack
        || f64::from(ink.bottom()) > cell.y1 + slack
}
