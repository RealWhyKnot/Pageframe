use super::{
    COLUMN_CLIP_REACH, ClipMode, DeferredPaint, EffectBody, ElementCx, PageframeDomPainter,
    PaintLayerOptions, backdrop,
};
use crate::filters::{FilterOutput, filtered_image};
use crate::layers::LayerManager;
use kurbo::{Affine, Point, Rect, Vec2};
use pageframe_dom::{Node, NodeId, skips_contents_for_style};
use pageframe_render::{PaintScene, Scene};
use peniko::BlendMode;
use style::properties::generated::longhands::visibility::computed_value::T as StyloVisibility;

impl PageframeDomPainter<'_, '_> {
    pub(super) fn paint_filtered_or_direct(
        &self,
        scene: &mut impl PaintScene,
        cx: &mut ElementCx<'_, '_>,
        body: &EffectBody<'_>,
        options: &PaintLayerOptions<'_>,
        has_clip_path: bool,
        backdrop: Option<&backdrop::Backdrop>,
    ) {
        let mask_layer_pushed = !options.is_backdrop_root && cx.maybe_push_css_mask_layer(scene);
        let unscrolled_transform = cx.transform;
        let has_opacity = options.opacity < 1.0;

        if options.filters.is_empty() {
            self.layer_manager.maybe_with_layer(
                scene,
                has_opacity,
                BlendMode::default(),
                options.opacity,
                Affine::IDENTITY,
                &self.viewport_rect(),
                None,
                None,
                |scene| {
                    if has_clip_path && body.paints_own_box {
                        cx.draw_box_shadow_under_legend(scene);
                    }
                    self.draw_backdrop(scene, cx, backdrop);
                    self.paint_effect_body_or_retained(
                        cx,
                        scene,
                        body,
                        options,
                        backdrop.is_some(),
                    );
                    cx.transform = unscrolled_transform;
                    if !options.hidden {
                        cx.draw_outline(scene);
                    }
                },
            );
            cx.transform = unscrolled_transform;
            if !options.hidden {
                cx.draw_resizer(scene);
                cx.draw_focus_ring(scene);
            }
        } else {
            let mut recording = Scene::new();
            if body.paints_own_box {
                cx.draw_box_shadow_under_legend(&mut recording);
            }
            self.draw_backdrop(&mut recording, cx, backdrop);
            self.paint_effect_body(cx, &mut recording, body);
            cx.transform = unscrolled_transform;
            if !options.hidden {
                cx.draw_outline(&mut recording);
                cx.draw_resizer(&mut recording);
                cx.draw_focus_ring(&mut recording);
            }
            match filtered_image(recording, options.filters, self.viewport_rect()) {
                FilterOutput::Image(image, region) => {
                    self.layer_manager.maybe_with_layer(
                        scene,
                        has_opacity,
                        BlendMode::default(),
                        options.opacity,
                        Affine::IDENTITY,
                        &region,
                        None,
                        None,
                        |scene| {
                            scene.draw_image(
                                image.as_ref(),
                                Affine::translate((region.x0, region.y0)),
                            );
                        },
                    );
                }
                FilterOutput::Unfiltered(recording) => {
                    self.layer_manager.maybe_with_layer(
                        scene,
                        has_opacity,
                        BlendMode::default(),
                        options.opacity,
                        Affine::IDENTITY,
                        &self.viewport_rect(),
                        None,
                        None,
                        |scene| scene.append_scene(recording, Affine::IDENTITY),
                    );
                }
            }
        }

        cx.maybe_pop_css_mask_layer(scene, mask_layer_pushed);
    }

    pub(super) fn has_visible_descendant(&self, node: &Node) -> bool {
        let tree = self.dom.as_ref().tree();
        let mut pending: Vec<NodeId> = node
            .children
            .iter()
            .copied()
            .chain(node.before())
            .chain(node.after())
            .collect();
        while let Some(id) = pending.pop() {
            let Some(child) = tree.get(id) else {
                continue;
            };
            if child.is_element()
                && child.primary_styles().is_some_and(|style| {
                    style.get_inherited_box().visibility == StyloVisibility::Visible
                })
            {
                return true;
            }
            pending.extend(child.children.iter().copied());
            pending.extend(child.before());
            pending.extend(child.after());
        }
        false
    }

    fn paint_box_decorations(
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        paints_own_box: bool,
    ) {
        let native_frame = cx.has_native_frame();
        let mut other_box = cx.decoration_box();
        if let Some(other) = &mut other_box {
            cx.swap_box(other);
        }
        let outer_clipped = paints_own_box && cx.clips_dashed_background();
        if outer_clipped {
            cx.begin_dashed_background(scene);
        }
        if paints_own_box {
            if native_frame {
                cx.draw_native_frame(scene);
            } else {
                cx.draw_background(scene, outer_clipped);
            }
            cx.draw_inset_box_shadow(scene);
        }
        if let Some(other) = &mut other_box {
            cx.swap_box(other);
        }
        cx.draw_table_row_backgrounds(scene);
        if let Some(other) = &mut other_box {
            cx.swap_box(other);
        }
        if paints_own_box && !native_frame && !cx.has_collapsed_borders() {
            let legend_clipped = cx.clip_out_legend(scene);
            cx.draw_border(scene, outer_clipped);
            if legend_clipped {
                scene.pop_layer();
            }
        }
        if outer_clipped {
            scene.pop_layer();
        }
        if let Some(other) = &mut other_box {
            cx.swap_box(other);
        }
        cx.stroke_devtools(scene);
    }

    fn paint_column_fragments(
        &self,
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        columns: &pageframe_dom::ColumnLayout,
        body: &EffectBody<'_>,
        content_position: Point,
        flush_from: Option<usize>,
    ) {
        if !cx.is_hidden() {
            cx.draw_column_rules(scene, columns);
        }
        let base = cx.transform;
        let is_vertical = columns.is_vertical();
        let translation = base.translation();
        let origin = if is_vertical {
            translation.x
        } else {
            translation.y
        };
        for index in 0..columns.fragments.len() {
            let offset = columns.shift(index);
            let shift = Vec2::new(
                (f64::from(offset.x) * self.scale).round(),
                (f64::from(offset.y) * self.scale).round(),
            );
            let along = if is_vertical { shift.x } else { shift.y };
            let local = |edge: f32| {
                ((origin + f64::from(edge) * self.scale).round() - origin - along)
                    .clamp(-COLUMN_CLIP_REACH, COLUMN_CLIP_REACH)
            };
            let (start, end) = columns.flow_span(index);
            let (start, end) = (local(start), local(end));
            let clip = if is_vertical {
                Rect::new(start, -COLUMN_CLIP_REACH, end, COLUMN_CLIP_REACH)
            } else {
                Rect::new(-COLUMN_CLIP_REACH, start, COLUMN_CLIP_REACH, end)
            };
            cx.transform = base * Affine::translate(shift);
            self.layer_manager.maybe_with_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                cx.transform,
                &clip,
                None,
                None,
                |scene| {
                    cx.draw_float_children(scene, cx.transform, body.child_clip_rect);
                    cx.draw_inline_layout(scene, content_position);
                    if index == 0 {
                        cx.draw_marker(scene, content_position);
                    }
                    cx.draw_children(scene, cx.transform, body.child_clip_rect, flush_from);
                },
            );
        }
        cx.transform = base;
    }

    pub(super) fn paint_effect_body(
        &self,
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        body: &EffectBody<'_>,
    ) {
        let unscrolled_transform = cx.transform;
        let hidden = cx.is_hidden();
        Self::paint_box_decorations(cx, scene, body.paints_own_box);

        let should_clip = body.clip_mode != ClipMode::None;
        let pushed = match body.clip_mode {
            ClipMode::None => false,
            ClipMode::TextInput => self.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                cx.transform,
                &cx.frame.text_input_clip_rect(),
                None,
                None,
            ),
            ClipMode::PaddingBox if !cx.frame.has_border_radius() => {
                self.layer_manager.maybe_push_layer(
                    scene,
                    true,
                    BlendMode::default(),
                    1.0,
                    cx.transform,
                    &cx.frame.padding_box,
                    None,
                    None,
                )
            }
            ClipMode::PaddingBox => self.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                cx.transform,
                &cx.frame.padding_box_shape(),
                None,
                None,
            ),
        };
        self.paint_effect_body_contents(cx, scene, body, unscrolled_transform, hidden);
        LayerManager::maybe_pop_layer(scene, pushed);

        cx.transform = unscrolled_transform;
        if should_clip {
            cx.paint_table_borders(scene);
        }
        if !hidden {
            cx.draw_classic_scrollbars(scene);
            #[cfg(feature = "scrollbars")]
            cx.draw_scrollbars(scene);
        }
    }

    fn paint_effect_body_contents(
        &self,
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        body: &EffectBody<'_>,
        unscrolled_transform: Affine,
        hidden: bool,
    ) {
        let content_position = Point {
            x: body.content_position.x - body.node.scroll_offset().x,
            y: body.content_position.y - body.node.scroll_offset().y,
        };

        cx.transform = self.scrolled_transform(body.node, cx.transform);
        let skips_contents = skips_contents_for_style(&cx.style);
        if !hidden && !skips_contents {
            cx.draw_image(scene);
            #[cfg(feature = "svg")]
            cx.draw_svg(scene);
            #[cfg(feature = "custom-widget")]
            cx.draw_custom_widget(scene);
            cx.draw_sub_document(scene);
            cx.draw_input(scene);
            cx.draw_select_arrow(scene);
            cx.draw_text_input_text(scene, body.content_position);
        }
        if skips_contents {
            return;
        }
        if !body.is_paint_scope && body.node.flags.is_inline_root() {
            self.deferred_paints
                .borrow_mut()
                .push(DeferredPaint::Foreground {
                    node_id: body.node.id,
                    transform: cx.transform,
                    content_position,
                    clip_rect: body.child_clip_rect,
                });
            return;
        }
        let flush_from = body
            .is_paint_scope
            .then(|| self.deferred_paints.borrow().len());
        if flush_from.is_some() && body.clip_mode == ClipMode::None && cx.is_table_root() {
            self.deferred_paints
                .borrow_mut()
                .push(DeferredPaint::TableBorders {
                    node_id: body.node.id,
                    transform: unscrolled_transform,
                });
        }
        if let Some(columns) = body.node.columns() {
            self.paint_column_fragments(cx, scene, columns, body, content_position, flush_from);
            return;
        }
        cx.draw_float_children(scene, cx.transform, body.child_clip_rect);
        cx.draw_inline_layout(scene, content_position);
        cx.draw_marker(scene, content_position);
        cx.draw_children(scene, cx.transform, body.child_clip_rect, flush_from);
    }
}
