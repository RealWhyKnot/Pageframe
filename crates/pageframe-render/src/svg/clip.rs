use super::{render, util};
use crate::PaintScene;
use kurbo::{Affine, BezPath, Rect};
use peniko::{BlendMode, Compose, Fill, Mix};
use usvg::{ClipPath, Node};

pub(super) struct Outline {
    pub(super) path: BezPath,
    pub(super) fill: Fill,
    pub(super) transform: Affine,
}

pub(super) fn outlines(clip_path: &ClipPath) -> Option<Vec<Outline>> {
    let mut list = Vec::new();
    let mut next = Some(clip_path);
    while let Some(clip_path) = next {
        list.push(only_shape(clip_path)?);
        next = clip_path.clip_path();
    }
    Some(list)
}

fn only_shape(clip_path: &ClipPath) -> Option<Outline> {
    let mut group = clip_path.root();
    let mut transform = util::to_affine(&clip_path.transform());
    loop {
        let [child] = group.children() else {
            return None;
        };
        match child {
            Node::Group(child) if child.clip_path().is_none() && child.mask().is_none() => {
                transform *= util::to_affine(&child.transform());
                group = child;
            }
            Node::Path(path) if path.is_visible() => {
                return Some(Outline {
                    path: util::to_bez_path(path),
                    fill: path
                        .fill()
                        .map_or(Fill::NonZero, |fill| util::to_fill(fill.rule())),
                    transform,
                });
            }
            _ => return None,
        }
    }
}

pub(super) fn keep_inside<Scene: PaintScene, Handler: FnMut(&mut Scene, &Node)>(
    scene: &mut Scene,
    clip_path: &ClipPath,
    transform: Affine,
    bounds: Rect,
    error_handler: &mut Handler,
) {
    let mut next = Some(clip_path);
    while let Some(clip_path) = next {
        scene.push_layer(
            Fill::NonZero,
            BlendMode::new(Mix::Normal, Compose::DestIn),
            1.0,
            Affine::IDENTITY,
            &bounds,
            None,
            None,
        );
        render::render_nodes(
            scene,
            clip_path.root(),
            transform * util::to_affine(&clip_path.transform()),
            error_handler,
        );
        scene.pop_layer();
        next = clip_path.clip_path();
    }
}
