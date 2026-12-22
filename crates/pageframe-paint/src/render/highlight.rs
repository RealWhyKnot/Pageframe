use super::{ElementCx, TextInputData, TextPaintOptions, convert_rect};
use crate::color::{Color, ToColorColor as _};
use kurbo::{Affine, BezPath, Shape as _, Vec2};
use pageframe_dom::CopyStyleGetters;
use pageframe_render::PaintScene;
use peniko::{BlendMode, Fill};
use style::selector_parser::PseudoElement;
impl ElementCx<'_, '_> {
    fn highlight_colors(&self) -> Option<(Color, Color)> {
        let data = self.node.try_stylo_element_data()?.get()?;
        let style = data.styles.pseudos.get(&PseudoElement::Selection)?;
        let foreground = style.clone_color();
        let background = style
            .get_background()
            .background_color
            .resolve_to_absolute(&foreground);
        Some((foreground.as_srgb_color(), background.as_srgb_color()))
    }
    pub(super) fn draw_input_value(
        &self,
        scene: &mut impl PaintScene,
        input: &TextInputData,
        transform: Affine,
        origin: Vec2,
    ) {
        let Some(layout) = input.editor.try_layout() else {
            return;
        };
        let paint = |scene: &mut _, brush_override| {
            crate::text::stroke_text(
                scene,
                layout.lines(),
                self.context.dom,
                transform,
                TextPaintOptions {
                    scale: self.scale,
                    brush_override,
                    ellipsis: None,
                    text: None,
                    group: None,
                    flat_ancestors: false,
                    decorate: true,
                },
                self.node.id,
                &mut self.context.draw_text_context.borrow_mut(),
            );
        };
        let selected = if self.node.is_focussed() {
            input.editor.selection_geometry()
        } else {
            Vec::new()
        };
        if selected.is_empty() {
            paint(scene, None);
            return;
        }
        let colors = self.highlight_colors();
        let background = colors.map_or(crate::SELECTION_COLOR, |(_, color)| color);
        let mut path = BezPath::new();
        for (bounds, _) in &selected {
            let rect = convert_rect(bounds);
            scene.fill(Fill::NonZero, transform, background, None, &rect);
            if colors.is_some() {
                path.extend(rect.path_elements(0.1));
            }
        }
        let Some((foreground, _)) = colors else {
            paint(scene, None);
            return;
        };
        let mut outside = path.reverse_subpaths();
        outside.extend((self.frame.content_box + self.node_scroll() - origin).path_elements(0.1));
        for (clip, color) in [(&outside, None), (&path, Some(foreground))] {
            self.context.layer_manager.maybe_with_layer(
                scene,
                true,
                BlendMode::default(),
                1.,
                transform,
                clip,
                None,
                None,
                |scene| paint(scene, color),
            );
        }
    }
}
