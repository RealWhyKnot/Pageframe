// Copyright 2024 the Vello Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use super::{clip, mask, pattern, util};
use crate::PaintScene;
use kurbo::{Affine, BezPath, Rect};
use peniko::{BlendMode, Fill};
use usvg::{Node, Path};

const ISOLATED_OPAQUE: f32 = 1.0 - f32::EPSILON;

pub(super) fn render_nodes<Scene: PaintScene, Handler: FnMut(&mut Scene, &Node)>(
    scene: &mut Scene,
    group: &usvg::Group,
    transform: Affine,
    error_handler: &mut Handler,
) {
    for node in group.children() {
        match node {
            Node::Group(child_group) => {
                render_group(scene, child_group, transform, error_handler);
            }
            Node::Path(path) => {
                if path.is_visible() {
                    render_path(scene, path, transform, node, error_handler);
                }
            }
            Node::Image(image) => {
                if image.is_visible() {
                    render_image(scene, image, transform, node, error_handler);
                }
            }
            Node::Text(text) => {
                render_nodes(scene, text.flattened(), transform, error_handler);
            }
        }
    }
}

fn render_image<Scene: PaintScene, Handler: FnMut(&mut Scene, &Node)>(
    scene: &mut Scene,
    image: &usvg::Image,
    transform: Affine,
    node: &Node,
    error_handler: &mut Handler,
) {
    if let usvg::ImageKind::SVG(svg) = image.kind() {
        render_nodes(scene, svg.root(), transform, error_handler);
    } else if let Ok(decoded_image) = util::decode_raw_raster_image(image.kind()) {
        let brush = util::into_image(decoded_image, image.rendering_mode());
        scene.draw_image(brush.as_ref(), transform);
    } else {
        error_handler(scene, node);
    }
}

fn render_group<Scene: PaintScene, Handler: FnMut(&mut Scene, &Node)>(
    scene: &mut Scene,
    group: &usvg::Group,
    parent_transform: Affine,
    error_handler: &mut Handler,
) {
    let transform = parent_transform * util::to_affine(&group.transform());
    let alpha = group.opacity().get();
    let blend = util::to_blend(group.blend_mode());
    let outlines = group.clip_path().map(clip::outlines);
    let shape_clips = match &outlines {
        Some(Some(outlines)) => outlines.as_slice(),
        _ => &[],
    };
    let drawn_clip = group.clip_path().filter(|_| matches!(outlines, Some(None)));
    let composites = drawn_clip.is_some() || group.mask().is_some();
    let layered = composites || blend != BlendMode::default() || alpha < 1.0;

    if !layered {
        for outline in shape_clips {
            scene.push_clip_layer(outline.fill, transform * outline.transform, &outline.path);
        }
        render_nodes(scene, group, transform, error_handler);
        for _ in shape_clips {
            scene.pop_layer();
        }
        return;
    }

    let Some(bounds) = layer_bounds(group, transform) else {
        return;
    };
    for outline in shape_clips {
        scene.push_clip_layer(outline.fill, transform * outline.transform, &outline.path);
    }
    let alpha = if composites {
        alpha.min(ISOLATED_OPAQUE)
    } else {
        alpha
    };
    scene.push_layer(
        Fill::NonZero,
        blend,
        alpha,
        Affine::IDENTITY,
        &bounds,
        None,
        None,
    );
    render_nodes(scene, group, transform, error_handler);
    if let Some(clip_path) = drawn_clip {
        clip::keep_inside(scene, clip_path, transform, bounds, error_handler);
    }
    if let Some(mask) = group.mask() {
        mask::keep_masked(scene, mask, transform, bounds, error_handler);
    }
    scene.pop_layer();
    for _ in shape_clips {
        scene.pop_layer();
    }
}

fn layer_bounds(group: &usvg::Group, transform: Affine) -> Option<Rect> {
    let bounding_box = group.layer_bounding_box()?;
    let rect = Rect::new(
        f64::from(bounding_box.left()),
        f64::from(bounding_box.top()),
        f64::from(bounding_box.right()),
        f64::from(bounding_box.bottom()),
    );
    Some(transform.transform_rect_bbox(rect).inflate(2.0, 2.0))
}

fn render_path<Scene: PaintScene, Handler: FnMut(&mut Scene, &Node)>(
    scene: &mut Scene,
    path: &Path,
    transform: Affine,
    node: &Node,
    error_handler: &mut Handler,
) {
    let outline = util::to_bez_path(path);
    let strokes_first = path.paint_order() == usvg::PaintOrder::StrokeAndFill;
    if strokes_first {
        stroke(scene, path, transform, &outline, node, error_handler);
    }
    fill(scene, path, transform, &outline, node, error_handler);
    if !strokes_first {
        stroke(scene, path, transform, &outline, node, error_handler);
    }
}

fn fill<Scene: PaintScene, Handler: FnMut(&mut Scene, &Node)>(
    scene: &mut Scene,
    path: &Path,
    transform: Affine,
    outline: &BezPath,
    node: &Node,
    error_handler: &mut Handler,
) {
    let Some(fill) = path.fill() else {
        return;
    };
    let rule = util::to_fill(fill.rule());
    if let usvg::Paint::Pattern(tile) = fill.paint() {
        let area = pattern::Area {
            shape: outline,
            rule,
            transform,
            opacity: fill.opacity().get(),
        };
        if !pattern::paint(scene, tile, &area, error_handler) {
            error_handler(scene, node);
        }
    } else if let Some((paint, brush_transform)) = util::to_brush(fill.paint(), fill.opacity()) {
        scene.fill(
            rule,
            transform,
            paint.as_ref(),
            Some(brush_transform),
            outline,
        );
    }
}

fn stroke<Scene: PaintScene, Handler: FnMut(&mut Scene, &Node)>(
    scene: &mut Scene,
    path: &Path,
    transform: Affine,
    outline: &BezPath,
    node: &Node,
    error_handler: &mut Handler,
) {
    let Some(stroke) = path.stroke() else {
        return;
    };
    let style = util::to_stroke(stroke);
    if let usvg::Paint::Pattern(tile) = stroke.paint() {
        let area = pattern::Area {
            shape: &util::stroked_outline(outline, &style),
            rule: Fill::NonZero,
            transform,
            opacity: stroke.opacity().get(),
        };
        if !pattern::paint(scene, tile, &area, error_handler) {
            error_handler(scene, node);
        }
    } else if let Some((paint, brush_transform)) = util::to_brush(stroke.paint(), stroke.opacity())
    {
        scene.stroke(
            &style,
            transform,
            paint.as_ref(),
            Some(brush_transform),
            outline,
        );
    }
}
