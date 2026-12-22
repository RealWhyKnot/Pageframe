use super::{
    DeferredPaint, ElementCx, ElementLevel,
    box_geometry::{create_css_rect, has_corner_radius, pixel_phase},
    is_culled_or_unrepresentable, is_flex_or_grid, is_painted_above_text,
};
use crate::layers::LayerManager;
use kurbo::{Affine, Rect};
use pageframe_dom::{HoistedPaintChild, Node};
use pageframe_render::PaintScene;
use pageframe_traits::deep_stack::with_deep_stack;
use peniko::BlendMode;

impl ElementCx<'_, '_> {
    fn is_float_under_text(&self, child: &Node) -> bool {
        self.node.flags.is_inline_root() && child.is_float_under_text()
    }

    fn is_out_of_view(&self, child: &Node, parent_transform: Affine, clip_rect: Rect) -> bool {
        if !child.is_plain_child_of(self.node.id) || self.context.visits_unseen_boxes() {
            return false;
        }
        let transform = self.context.node_position(child, parent_transform);
        let (_, screen_bbox) = self.context.bounds_on_screen(child, transform);
        is_culled_or_unrepresentable(screen_bbox, clip_rect)
    }

    fn is_group_far(&self, group: Rect, parent_transform: Affine, clip_rect: Rect) -> bool {
        !self.context.visits_unseen_boxes()
            && !self
                .context
                .screen_transform(parent_transform)
                .transform_rect_bbox(group)
                .overlaps(clip_rect)
    }

    fn child_transform(&self, child: &Node, parent_style_transform: Affine) -> Affine {
        if child.taffy_position() == taffy::Position::Fixed
            && Some(self.node.id) == self.context.root_element_id
        {
            let scroll = self.context.dom.as_ref().viewport_scroll();
            parent_style_transform.pre_translate(kurbo::Vec2 {
                x: scroll.x * self.scale,
                y: scroll.y * self.scale,
            })
        } else if let Some(offset) = child.lifted_paint_offset(self.node.id) {
            parent_style_transform.pre_translate(kurbo::Vec2 {
                x: f64::from(offset.x) * self.scale,
                y: f64::from(offset.y) * self.scale,
            })
        } else {
            parent_style_transform
        }
    }

    pub(super) fn draw_float_children(
        &self,
        scene: &mut impl PaintScene,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) {
        if !self.node.flags.is_inline_root() {
            return;
        }
        if let Some(children) = self.node.paint_children() {
            for child_id in children {
                let child = &self.context.dom.as_ref().tree()[*child_id];
                if self.is_float_under_text(child) {
                    let transform = self.child_transform(child, parent_style_transform);
                    with_deep_stack(|| self.render_node(scene, *child_id, transform, clip_rect));
                }
            }
        }
    }

    pub(super) fn draw_children(
        &self,
        scene: &mut impl PaintScene,
        parent_style_transform: Affine,
        clip_rect: Rect,
        flush_from: Option<usize>,
    ) {
        if let Some(hoisted) = self.node.stacking_context() {
            for hoisted_child in hoisted.neg_z_hoisted_children() {
                self.render_hoisted_child(scene, hoisted_child, parent_style_transform, clip_rect);
            }
        }

        let clamped_boxes: Vec<u64> = self
            .element
            .inline_layout_data
            .as_ref()
            .filter(|_| self.node.flags.is_inline_root())
            .filter(|_| pageframe_dom::util::clamp_hides_lines(&self.style))
            .and_then(|text_layout| {
                let visible_lines =
                    pageframe_dom::util::clamped_line_count(&self.style, &text_layout.layout)?;
                Some(
                    text_layout
                        .layout
                        .lines()
                        .skip(visible_lines)
                        .flat_map(|line| {
                            line.items()
                                .filter_map(|item| match item {
                                    parley::PositionedLayoutItem::InlineBox(inline_box)
                                        if inline_box.kind == parley::InlineBoxKind::InFlow =>
                                    {
                                        Some(inline_box.id)
                                    }
                                    _ => None,
                                })
                                .collect::<Vec<_>>()
                        })
                        .collect(),
                )
            })
            .unwrap_or_default();

        let groups = self.node.paint_groups_near(self.scale, |group| {
            self.is_group_far(group, parent_style_transform, clip_rect)
        });
        for group in groups {
            for &child_id in group {
                if clamped_boxes.contains(&child_id.as_u64()) {
                    continue;
                }
                let child = &self.context.dom.as_ref().tree()[child_id];
                if self.is_out_of_view(child, parent_style_transform, clip_rect)
                    || self.is_float_under_text(child)
                {
                    continue;
                }
                if child.is_hoisted_inline_layer() {
                    if let Some(root) = child.inline_root_ancestor() {
                        self.context.deferred_paints.borrow_mut().push(
                            DeferredPaint::InlineLayer {
                                root: root.id,
                                layer: child_id,
                                transform: self.child_transform(root, parent_style_transform),
                            },
                        );
                    }
                    continue;
                }
                let child_transform = self.child_transform(child, parent_style_transform);
                let is_item = is_flex_or_grid(self.node);
                let level = if is_painted_above_text(child, is_item) {
                    Some(ElementLevel::Positioned)
                } else {
                    is_item.then_some(ElementLevel::Foreground)
                };
                if let Some(level) = level {
                    self.context
                        .deferred_paints
                        .borrow_mut()
                        .push(DeferredPaint::Element {
                            node_id: child_id,
                            transform: child_transform,
                            clip_rect,
                            level,
                        });
                } else {
                    with_deep_stack(|| {
                        self.render_node(scene, child_id, child_transform, clip_rect);
                    });
                }
            }
        }

        if let Some(base) = flush_from {
            self.context.flush_deferred_paints(scene, base);
        }

        if let Some(hoisted) = self.node.stacking_context() {
            for hoisted_child in hoisted.pos_z_hoisted_children() {
                self.render_hoisted_child(scene, hoisted_child, parent_style_transform, clip_rect);
            }
        }
    }

    fn render_hoisted_child(
        &self,
        scene: &mut impl PaintScene,
        hoisted_child: &HoistedPaintChild,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) {
        const FAR: f64 = 1.0e7;
        let tree = self.node.tree();
        let position = hoisted_child.position(tree, self.node.id);
        let pos = kurbo::Vec2 {
            x: f64::from(position.x) * self.scale,
            y: f64::from(position.y) * self.scale,
        };
        let transform = parent_style_transform.pre_translate(pos);
        let clip = hoisted_child.clip(tree, self.node.id).map(|clip| {
            let edge = |value: f32| (f64::from(value) * self.scale).clamp(-FAR, FAR);
            Rect::new(
                edge(clip.left),
                edge(clip.top),
                edge(clip.right),
                edge(clip.bottom),
            )
        });
        let pushed = self.context.layer_manager.maybe_push_layer(
            scene,
            clip.is_some(),
            BlendMode::default(),
            1.0,
            transform,
            &clip.unwrap_or(Rect::ZERO),
            None,
            None,
        );
        let rounded = hoisted_child.with_clippers(tree, self.node.id, |clippers| {
            let mut pushed = 0_usize;
            for &(clipper_id, origin) in clippers {
                let Some(clipper) = tree.get(clipper_id) else {
                    continue;
                };
                let Some(style) = clipper.primary_styles() else {
                    continue;
                };
                if !has_corner_radius(&style) {
                    continue;
                }
                let offset = kurbo::Vec2 {
                    x: f64::from(origin.x) * self.scale,
                    y: f64::from(origin.y) * self.scale,
                };
                let frame = create_css_rect(&style, clipper.final_layout(), self.scale)
                    .on_pixels(pixel_phase(transform.pre_translate(offset)));
                let is_pushed = self.context.layer_manager.maybe_push_layer(
                    scene,
                    frame.has_border_radius(),
                    BlendMode::default(),
                    1.0,
                    transform.pre_translate(offset),
                    &frame.padding_box_shape(),
                    None,
                    None,
                );
                pushed += usize::from(is_pushed);
            }
            pushed
        });
        with_deep_stack(|| self.render_node(scene, hoisted_child.node_id, transform, clip_rect));
        for _ in 0..rounded {
            scene.pop_layer();
        }
        LayerManager::maybe_pop_layer(scene, pushed);
    }
}
