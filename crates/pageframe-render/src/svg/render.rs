// Copyright 2024 the Vello Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use super::util;
use crate::PaintScene;
use kurbo::{Affine, BezPath};
use peniko::{BlendMode, Fill};
use usvg::{Node, Path};

pub(super) fn render_group<Scene: PaintScene, Handler: FnMut(&mut Scene, &usvg::Node)>(
    scene: &mut Scene,
    group: &usvg::Group,
    transform: Affine,
    global_transform: Affine,
    error_handler: &mut Handler,
) {
    for node in group.children() {
        let node_transform = transform * util::to_affine(&node.abs_transform());
        match node {
            usvg::Node::Group(child_group) => {
                render_usvg_group(
                    scene,
                    child_group,
                    node_transform,
                    global_transform,
                    error_handler,
                );
            }
            usvg::Node::Path(path) => {
                if !path.is_visible() {
                    continue;
                }
                let local_path = util::to_bez_path(path);
                let final_transform = global_transform * node_transform;
                match path.paint_order() {
                    usvg::PaintOrder::FillAndStroke => {
                        fill(
                            scene,
                            error_handler,
                            path,
                            final_transform,
                            &local_path,
                            node,
                        );
                        stroke(
                            scene,
                            error_handler,
                            path,
                            final_transform,
                            &local_path,
                            node,
                        );
                    }
                    usvg::PaintOrder::StrokeAndFill => {
                        stroke(
                            scene,
                            error_handler,
                            path,
                            final_transform,
                            &local_path,
                            node,
                        );
                        fill(
                            scene,
                            error_handler,
                            path,
                            final_transform,
                            &local_path,
                            node,
                        );
                    }
                }
            }
            usvg::Node::Image(img) => {
                if !img.is_visible() {
                    continue;
                }
                match img.kind() {
                    usvg::ImageKind::JPEG(_)
                    | usvg::ImageKind::PNG(_)
                    | usvg::ImageKind::GIF(_)
                    | usvg::ImageKind::WEBP(_) => {
                        let Ok(decoded_image) = util::decode_raw_raster_image(img.kind()) else {
                            error_handler(scene, node);
                            continue;
                        };
                        let image = util::into_image(decoded_image, img.rendering_mode());
                        let image_ts = global_transform * util::to_affine(&img.abs_transform());
                        scene.draw_image(image.as_ref(), image_ts);
                    }
                    usvg::ImageKind::SVG(svg) => {
                        render_group(
                            scene,
                            svg.root(),
                            node_transform,
                            global_transform,
                            error_handler,
                        );
                    }
                }
            }
            usvg::Node::Text(text) => {
                render_group(
                    scene,
                    text.flattened(),
                    Affine::IDENTITY,
                    global_transform,
                    error_handler,
                );
            }
        }
    }
}

fn render_usvg_group<Scene: PaintScene, Handler: FnMut(&mut Scene, &usvg::Node)>(
    scene: &mut Scene,
    group: &usvg::Group,
    transform: Affine,
    global_transform: Affine,
    error_handler: &mut Handler,
) {
    let alpha = group.opacity().get();
    let is_fully_opaque = alpha >= 1.0;
    let mix = util::to_mix(group.blend_mode());
    let clip_path = group
        .clip_path()
        .and_then(|path| path.root().children().first());

    let did_push_layer = match clip_path {
        Some(usvg::Node::Path(clip_path)) => {
            let local_path = util::to_bez_path(clip_path);
            scene.push_layer(
                match clip_path.fill().map(usvg::Fill::rule) {
                    Some(usvg::FillRule::EvenOdd) => Fill::EvenOdd,
                    _ => Fill::NonZero,
                },
                BlendMode {
                    mix,
                    compose: peniko::Compose::SrcOver,
                },
                alpha,
                global_transform * transform,
                &local_path,
                None,
                None,
            );
            true
        }
        _ if mix != peniko::Mix::Normal || !is_fully_opaque => {
            let bounding_box = group.layer_bounding_box();
            let rect = kurbo::Rect::from_origin_size(
                (f64::from(bounding_box.x()), f64::from(bounding_box.y())),
                (
                    f64::from(bounding_box.width()),
                    f64::from(bounding_box.height()),
                ),
            );
            let rect = (global_transform * transform)
                .transform_rect_bbox(rect)
                .inflate(2.0, 2.0);
            scene.push_layer(
                Fill::NonZero,
                BlendMode {
                    mix,
                    compose: peniko::Compose::SrcOver,
                },
                alpha,
                Affine::IDENTITY,
                &rect,
                None,
                None,
            );
            true
        }
        _ => false,
    };

    render_group(
        scene,
        group,
        Affine::IDENTITY,
        global_transform,
        error_handler,
    );

    if did_push_layer {
        scene.pop_layer();
    }
}

fn fill<Scene: PaintScene, Handler: FnMut(&mut Scene, &usvg::Node)>(
    scene: &mut Scene,
    error_handler: &mut Handler,
    path: &Path,
    transform: Affine,
    local_path: &BezPath,
    node: &Node,
) {
    if let Some(fill) = path.fill() {
        if let Some((paint, brush_transform)) = util::to_brush(fill.paint(), fill.opacity()) {
            scene.fill(
                match fill.rule() {
                    usvg::FillRule::NonZero => Fill::NonZero,
                    usvg::FillRule::EvenOdd => Fill::EvenOdd,
                },
                transform,
                paint.as_ref(),
                Some(brush_transform),
                local_path,
            );
        } else {
            error_handler(scene, node);
        }
    }
}

fn stroke<Scene: PaintScene, Handler: FnMut(&mut Scene, &usvg::Node)>(
    scene: &mut Scene,
    error_handler: &mut Handler,
    path: &Path,
    transform: Affine,
    local_path: &BezPath,
    node: &Node,
) {
    if let Some(stroke) = path.stroke() {
        if let Some((paint, brush_transform)) = util::to_brush(stroke.paint(), stroke.opacity()) {
            let conv_stroke = util::to_stroke(stroke);
            scene.stroke(
                &conv_stroke,
                transform,
                paint.as_ref(),
                Some(brush_transform),
                local_path,
            );
        } else {
            error_handler(scene, node);
        }
    }
}
