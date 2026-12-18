// Copyright 2023 the Vello Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

mod error;
mod render;
mod util;

pub use error::Error;
pub use usvg;

use kurbo::Affine;

use crate::PaintScene;

pub fn render_svg_str<Scene: PaintScene>(
    scene: &mut Scene,
    svg: &str,
    transform: Affine,
) -> Result<(), Error> {
    let opt = usvg::Options::default();
    let tree = usvg::Tree::from_str(svg, &opt, &usvg::Resolvers::default())?;
    render_svg_tree(scene, &tree, transform);
    Ok(())
}

pub fn render_svg_str_with<Scene: PaintScene, Handler: FnMut(&mut Scene, &usvg::Node)>(
    scene: &mut Scene,
    svg: &str,
    transform: Affine,
    error_handler: &mut Handler,
) -> Result<(), Error> {
    let opt = usvg::Options::default();
    let tree = usvg::Tree::from_str(svg, &opt, &usvg::Resolvers::default())?;
    render_svg_tree_with(scene, &tree, transform, error_handler);
    Ok(())
}

pub fn render_svg_tree<Scene: PaintScene>(scene: &mut Scene, svg: &usvg::Tree, transform: Affine) {
    render_svg_tree_with(scene, svg, transform, &mut util::default_error_handler);
}

pub fn render_svg_tree_with<Scene: PaintScene, Handler: FnMut(&mut Scene, &usvg::Node)>(
    scene: &mut Scene,
    svg: &usvg::Tree,
    transform: Affine,
    error_handler: &mut Handler,
) {
    render::render_group(
        scene,
        svg.root(),
        Affine::IDENTITY,
        transform,
        error_handler,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::{RenderCommand, Scene};
    use peniko::{BlendMode, Compose, Fill, Mix};

    fn clip_rule(clip_attrs: &str, path_attrs: &str) -> Fill {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
                <defs><clipPath id="clip" {clip_attrs}>
                    <path {path_attrs} d="M0 0H100V100H0Z M25 25H75V75H25Z"/>
                </clipPath></defs>
                <rect width="100" height="100" clip-path="url(#clip)"/>
            </svg>"#
        );
        let mut scene = Scene::new();
        render_svg_str(&mut scene, &svg, Affine::IDENTITY).unwrap();
        scene
            .commands
            .iter()
            .find_map(|command| match command {
                RenderCommand::PushLayer(layer) => Some(layer.fill),
                _ => None,
            })
            .expect("SVG should produce a clipping layer")
    }

    fn layer_blends(group_attrs: &str, content: &str) -> Vec<BlendMode> {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
                <g {group_attrs}>{content}</g>
            </svg>"#
        );
        let mut scene = Scene::new();
        render_svg_str(&mut scene, &svg, Affine::IDENTITY).unwrap();
        scene
            .commands
            .iter()
            .filter_map(|command| match command {
                RenderCommand::PushLayer(layer) => Some(layer.blend),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn blend_modes_reach_the_layer() {
        let rect = r#"<rect width="50" height="50"/>"#;
        assert_eq!(
            layer_blends(r#"style="mix-blend-mode: plus-lighter""#, rect),
            [BlendMode::new(Mix::Normal, Compose::PlusLighter)]
        );
        assert_eq!(
            layer_blends(r#"style="mix-blend-mode: multiply""#, rect),
            [BlendMode::new(Mix::Multiply, Compose::SrcOver)]
        );
        assert_eq!(
            layer_blends(r#"opacity="0.5""#, rect),
            [BlendMode::default()]
        );
    }

    #[test]
    fn groups_without_a_visible_area_push_no_layer() {
        assert_eq!(
            layer_blends(r#"opacity="0.5""#, r#"<path d="M0 0H50" fill="red"/>"#),
            []
        );
    }

    #[test]
    fn clip_rule_attribute_is_preserved() {
        assert_eq!(clip_rule("", ""), Fill::NonZero);
        assert_eq!(clip_rule("", r#"clip-rule="nonzero""#), Fill::NonZero);
        assert_eq!(clip_rule("", r#"clip-rule="evenodd""#), Fill::EvenOdd);
    }

    #[test]
    fn clip_rule_style_overrides_attribute_and_inherits() {
        assert_eq!(
            clip_rule("", r#"clip-rule="nonzero" style="clip-rule: evenodd""#),
            Fill::EvenOdd
        );
        assert_eq!(
            clip_rule(r#"style="clip-rule: evenodd""#, ""),
            Fill::EvenOdd
        );
        assert_eq!(
            clip_rule(r#"clip-rule="evenodd""#, r#"style="clip-rule: nonzero""#),
            Fill::NonZero
        );
    }

    #[test]
    fn fill_rule_does_not_control_clipping() {
        assert_eq!(clip_rule("", r#"fill-rule="evenodd""#), Fill::NonZero);
        assert_eq!(
            clip_rule("", r#"fill-rule="nonzero" clip-rule="evenodd""#),
            Fill::EvenOdd
        );
    }
}
