//! Resolve style and layout

use pageframe_traits::deep_stack::with_deep_stack;
use pageframe_traits::node_id::NodeId;
use std::cell::RefCell;

use debug_timer::debug_timer;
use kurbo::{Affine, Rect};
use parley::LayoutContext;
use selectors::Element as _;
use smallvec::SmallVec;
use style::dom::TDocument;
use style::invalidation::element::restyle_hints::RestyleHint;

const CONTAINER_QUERY_PASSES: usize = 4;

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "non-negative scaled sub-document viewport dimensions fit in u32"
)]
fn f32_to_u32_clamped(value: f32) -> u32 {
    value.max(0.0) as u32
}

fn resolve_layout_children_recursive(doc: &mut BaseDocument, node_id: NodeId) {
    // Anonymous blocks and pseudo-elements can be removed from the slab
    // between render passes. Bail out rather than panicking on a stale key.
    if doc.nodes.get(node_id).is_none() {
        return;
    }

    let mut damage = doc.nodes[node_id].damage().unwrap_or(ALL_DAMAGE);

    if damage.intersects(CONSTRUCT_FC | CONSTRUCT_BOX) {
        // Deallocate the anonymous blocks created for this node in the
        // previous construction round. They live only in the slab, so
        // reconstructing without freeing them would leak a slab entry per
        // anonymous block per reconstruction.
        let old_anonymous_blocks = doc.nodes[node_id].take_anonymous_blocks();
        for anon_id in old_anonymous_blocks {
            doc.deallocate_anonymous_block(anon_id);
        }

        let mut collected = LayoutChildren::default();
        collect_layout_children(doc, node_id, &mut collected);
        let layout_children = collected.children;
        doc.nodes[node_id].set_anonymous_blocks(collected.anonymous_blocks);

        // Recurse into newly collected layout children
        for child_id in layout_children.iter().copied() {
            with_deep_stack(|| resolve_layout_children_recursive(doc, child_id));
            doc.nodes[child_id].layout_parent.set(Some(node_id));
            if let Some(mut data) = doc.nodes[child_id]
                .try_stylo_element_data_mut()
                .and_then(crate::node::StyloData::get_mut)
            {
                data.damage
                    .remove(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            }
        }

        if doc.nodes[node_id].display_constructed_as().is_none() {
            doc.nodes[node_id].set_layout_children(None);
        } else {
            doc.nodes[node_id].set_layout_children(Some(layout_children));
        }
        damage.remove(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
    } else if damage.contains(CONSTRUCT_DESCENDENT) || doc.nodes[node_id].is_anonymous() {
        let layout_children = doc.nodes[node_id].take_layout_children();
        if let Some(layout_children) = layout_children {
            for child_id in layout_children.iter().copied() {
                // Anonymous blocks and pseudo-elements can be removed from the
                // slab between render passes; skip stale IDs.
                if !doc.nodes.contains_key(child_id) {
                    continue;
                }
                with_deep_stack(|| resolve_layout_children_recursive(doc, child_id));
                doc.nodes[child_id].layout_parent.set(Some(node_id));
            }

            doc.nodes[node_id].set_layout_children(Some(layout_children));
        }
        damage.remove(CONSTRUCT_DESCENDENT);
    } else {
        return;
    }

    doc.nodes[node_id].set_damage(damage);
}

#[cfg(feature = "parallel-construct")]
use rayon::prelude::*;

// FIXME: static thread_local FontCtx isn't necessarily correct in multi-document context.
// Should use thread_local crate with ThreadLocal value store in the Document.
thread_local! {
    pub(crate) static LAYOUT_CTX: RefCell<Option<Box<LayoutContext<TextBrush>>>> = const { RefCell::new(None) };
}

use taffy::AvailableSpace;

use crate::{
    BaseDocument,
    layout::{
        LayoutPassState,
        construct::{
            ConstructionTask, ConstructionTaskData, ConstructionTaskResult,
            ConstructionTaskResultData, LayoutChildren, collect_layout_children,
            refresh_placeholder_styles,
        },
        damage::{ALL_DAMAGE, CONSTRUCT_BOX, CONSTRUCT_DESCENDENT, CONSTRUCT_FC, ONLY_RELAYOUT},
        inline::build_inline_layout_into,
    },
    node::TextBrush,
};

impl BaseDocument {
    fn is_clean_for_resolve(&self, root_node_id: NodeId) -> bool {
        if !self.has_resolved_once
            || !self.incremental_layout
            || self.resolve_dirty
            || self.generated_content_dirty
            || !self.pending_device_changes.is_empty()
            || self.has_active_animations
            || !self.animations.sets.read().is_empty()
            || self.web_animations_need_restyle()
            || self.stylist.stylesheets_have_changed()
            || !self.snapshots.is_empty()
            || !self.inserted_subtrees.is_empty()
            || !self.deferred_construction_nodes.is_empty()
            || !self.pending_style_image_nodes.is_empty()
            || !self.pending_placeholder_hosts.is_empty()
        {
            return false;
        }
        let doc_node = &self.nodes[self.root_node_id];
        if doc_node.has_dirty_descendants()
            || doc_node.has_damaged_descendants()
            || doc_node.damage().is_some_and(|damage| !damage.is_empty())
        {
            return false;
        }
        let root_el = &self.nodes[root_node_id];
        if root_el.has_dirty_descendants()
            || root_el.has_damaged_descendants()
            || root_el.damage().is_some_and(|damage| !damage.is_empty())
        {
            return false;
        }
        root_el
            .try_stylo_element_data()
            .and_then(crate::node::StyloData::get)
            .is_some_and(|data| data.hint.is_empty() && data.styles.get_primary().is_some())
    }

    fn resolve_subdocuments(&mut self, current_time_for_animations: f64) {
        if self.sub_document_nodes.is_empty() {
            self.subdoc_is_animating = false;
            return;
        }
        let mut subdoc_is_animating = false;
        for &node_id in &self.sub_document_nodes {
            let node = &mut self.nodes[node_id];
            let size = node.final_layout().size;
            if let Some(mut sub_doc) = node.subdoc_mut().map(|doc| doc.inner_mut()) {
                let mut sub_viewport = sub_doc.viewport_mut();
                sub_viewport.hidpi_scale = self.viewport.hidpi_scale;
                sub_viewport.zoom = self.viewport.zoom;
                sub_viewport.color_scheme = self.viewport.color_scheme;

                let viewport_scale = self.viewport.scale();
                sub_viewport.window_size = (
                    f32_to_u32_clamped(size.width * viewport_scale),
                    f32_to_u32_clamped(size.height * viewport_scale),
                );
                drop(sub_viewport);

                sub_doc.resolve(current_time_for_animations);

                subdoc_is_animating |= sub_doc.is_animating();
            }
        }
        self.subdoc_is_animating = subdoc_is_animating;
    }

    fn propagate_root_damage(
        &mut self,
        root_node_id: NodeId,
    ) -> style::selector_parser::RestyleDamage {
        #[cfg(feature = "svg")]
        self.rebuild_svgs_with_changed_lenders();
        let root_damage = self.propagate_damage_flags(root_node_id);
        let doc_node_id = self.root_node().id;
        let doc_own_damage = self.nodes[doc_node_id].damage().unwrap_or(ALL_DAMAGE);
        let mut merged = doc_own_damage | root_damage;
        if !merged.is_empty() {
            let doc_node = &mut self.nodes[doc_node_id];
            if merged.intersects(ONLY_RELAYOUT | CONSTRUCT_BOX | CONSTRUCT_FC) {
                doc_node.invalidate_layout_cache();
                merged.remove(ONLY_RELAYOUT);
            }
            doc_node.set_damage(merged);
            doc_node.mark_damaged();
        }
        root_damage | doc_own_damage
    }

    fn resolve_container_queries(
        &mut self,
        root_node_id: NodeId,
        current_time_for_animations: f64,
    ) {
        for _ in 0..CONTAINER_QUERY_PASSES {
            if !self.update_container_sizes() {
                break;
            }
            self.resolve_stylist(current_time_for_animations);
            refresh_placeholder_styles(self);
            if self.generated_content_dirty {
                self.resolve_generated_content();
                self.generated_content_dirty = false;
            }
            let _ = self.propagate_root_damage(root_node_id);
            self.resolve_layout_children();
            if !self.deferred_construction_nodes.is_empty() {
                self.resolve_deferred_tasks();
            }
            self.flush_pending_style_images();
            let _ = self.handle_style_image_messages();
            self.resolve_layout();
        }
    }

    fn expire_scrollbar_activity(&mut self) {
        use crate::node::scrollbar::{FADE_DELAY, FADE_DURATION};

        if self.scrollbar_activity.is_empty() {
            return;
        }
        let mut expired: SmallVec<[NodeId; 4]> = SmallVec::new();
        self.scrollbar_activity.retain(|&node_id, last| {
            let active = last.elapsed() < FADE_DELAY + FADE_DURATION;
            if !active {
                expired.push(node_id);
            }
            active
        });
        for node_id in expired {
            self.invalidate_paint_epochs_for_node(node_id);
        }
    }

    /// Restyle the tree and then relayout it
    pub fn resolve(&mut self, current_time_for_animations: f64) {
        if TDocument::as_node(&self.root_node())
            .first_element_child()
            .is_none()
        {
            #[cfg(feature = "tracing")]
            tracing::warn!("No DOM - not resolving");
            return;
        }

        // Process messages that have been sent to our message channel (e.g. loaded resource)
        self.handle_messages();

        if self.has_pending_critical_resources() {
            return;
        }

        self.resolve_scroll_animation();
        self.expire_scrollbar_activity();

        self.canvas_dirty = false;

        let root_node_id = self.root_element().id;
        if self.is_clean_for_resolve(root_node_id) {
            self.resolve_subdocuments(current_time_for_animations);
            return;
        }

        debug_timer!(timer, feature = "log-phase-times");

        let device_changed = !self.pending_device_changes.is_empty();
        if device_changed {
            self.bump_global_paint_epoch();
        }
        self.flush_pending_device_changes();

        self.resolve_stylist(current_time_for_animations);
        if self
            .focus_node_id
            .is_some_and(|id| !self.can_retain_focus(id))
        {
            self.clear_focus();
            self.resolve_stylist(current_time_for_animations);
        }
        refresh_placeholder_styles(self);
        if self.generated_content_dirty || !self.incremental_layout {
            self.resolve_generated_content();
            self.generated_content_dirty = false;
        }
        timer.record_time("style");

        if !self.incremental_layout {
            self.mark_all_damaged();
            timer.record_time("mark_all");
        }

        let mut total_damage = self.propagate_root_damage(root_node_id);
        timer.record_time("damage");

        if !self.has_resolved_once
            || !self.incremental_layout
            || total_damage.intersects(CONSTRUCT_DESCENDENT | CONSTRUCT_BOX | CONSTRUCT_FC)
        {
            self.mark_accessibility_dirty();
            self.resolve_layout_children();
            #[cfg(debug_assertions)]
            self.assert_layout_parents_consistent();
        }
        timer.record_time("construct");

        let had_deferred = !self.deferred_construction_nodes.is_empty();
        if had_deferred {
            self.resolve_deferred_tasks();
        }
        self.flush_pending_style_images();
        if self.handle_style_image_messages() {
            total_damage |= self.propagate_root_damage(root_node_id);
        }
        timer.record_time("pconstruct");

        let needs_layout = !self.has_resolved_once
            || !self.incremental_layout
            || had_deferred
            || device_changed
            || !self.scratch.relayout_boundaries.is_empty()
            || total_damage
                .intersects(ONLY_RELAYOUT | CONSTRUCT_BOX | CONSTRUCT_FC | CONSTRUCT_DESCENDENT);
        self.nodes
            .note_box_changes(needs_layout || !total_damage.is_empty());
        if needs_layout {
            self.resolve_layout();
            timer.record_time("layout");
            self.resolve_container_queries(root_node_id, current_time_for_animations);
            self.clamp_layout_scroll();
            timer.record_time("container");
            self.nodes.bump_geometry_generation();
        } else {
            timer.record_time("layout");
            timer.record_time("container");
        }
        self.refresh_top_layer();

        self.resolve_transforms(root_node_id);
        timer.record_time("transform");

        self.build_paint_tree(root_node_id);
        timer.record_time("paint_tree");

        let doc_node_id = self.root_node().id;
        self.stamp_damaged_stacking_contexts(doc_node_id);
        self.clear_damage_and_dirty_flags(doc_node_id);
        self.has_resolved_once = true;
        self.resolve_dirty = false;
        timer.record_time("c_damage");

        self.refresh_hover();

        self.resolve_subdocuments(current_time_for_animations);
        timer.record_time("subdocs");

        timer.print_times(&format!("Resolve({}): ", self.id()));
    }

    fn resolve_transforms(&mut self, node_id: NodeId) -> Rect {
        if !self.nodes.contains_key(node_id) {
            return Rect::ZERO;
        }
        if self.nodes[node_id].display_constructed_as().is_none() {
            self.nodes[node_id].clear_transform();
            return Rect::ZERO;
        }

        let scale = self.viewport.scale_f64();

        if !self.nodes[node_id].damage().is_some_and(|damage| {
            damage.contains(style::selector_parser::RestyleDamage::RECALCULATE_OVERFLOW)
        }) {
            let node = &self.nodes[node_id];
            let location = node
                .final_layout()
                .location
                .map(|val| f64::from(val) * scale);

            let mut transform = Affine::translate((location.x, location.y));
            if let Some(node_transform) = node.transform() {
                transform *= *node_transform;
            }

            let overflow = *node.scrollable_overflow();
            return transform.transform_rect_bbox(overflow);
        }

        let transform = self.nodes[node_id].set_transform(self.viewport.scale());

        let width = f64::from(self.nodes[node_id].final_layout().size.width) * scale;
        let height = f64::from(self.nodes[node_id].final_layout().size.height) * scale;
        let mut overflow = Rect::new(0.0, 0.0, width, height);

        let layout_children = self.nodes[node_id].take_layout_children();

        if let Some(ref children) = layout_children {
            for &child_id in children {
                // Out-of-flow children are laid out relative to their containing
                // block, not their DOM parent: they are visited (and their overflow
                // accounted for) via the containing block's hoisted list below.
                if self.nodes[child_id].is_out_of_flow() {
                    continue;
                }
                let child_rect_in_self = with_deep_stack(|| self.resolve_transforms(child_id));
                overflow = overflow.union(child_rect_in_self);
            }
        }
        let hoisted_children = self.nodes[node_id].take_hoisted_children();
        for &child_id in &hoisted_children {
            if !self.nodes.contains_key(child_id) {
                continue;
            }
            let child_rect_in_self = with_deep_stack(|| self.resolve_transforms(child_id));
            overflow = overflow.union(child_rect_in_self);
        }
        self.nodes[node_id].set_hoisted_children(hoisted_children);
        for pseudo in [self.nodes[node_id].before(), self.nodes[node_id].after()] {
            let Some(pseudo) = pseudo else { continue };
            if self.nodes[pseudo].is_out_of_flow() {
                continue;
            }
            let child_rect_in_self = with_deep_stack(|| self.resolve_transforms(pseudo));
            overflow = overflow.union(child_rect_in_self);
        }

        if let Some(bounds) = self.nodes[node_id].inline_overflow_bounds() {
            overflow = overflow.union(Rect::new(
                f64::from(bounds.left) * scale,
                f64::from(bounds.top) * scale,
                f64::from(bounds.right) * scale,
                f64::from(bounds.bottom) * scale,
            ));
        }
        *self.nodes[node_id].scrollable_overflow_mut() = overflow;
        if self.nodes[node_id].flags.is_inline_root() {
            let reach = self.nodes[node_id].inline_hit_reach();
            self.nodes[node_id]
                .layout_data_mut()
                .set_inline_hit_reach(reach);
        }
        self.nodes[node_id].set_layout_children(layout_children);

        let scaled_x = f64::from(self.nodes[node_id].final_layout().location.x) * scale;
        let scaled_y = f64::from(self.nodes[node_id].final_layout().location.y) * scale;

        let full = if let Some(node_transform) = transform {
            Affine::translate((scaled_x, scaled_y)) * node_transform
        } else {
            Affine::translate((scaled_x, scaled_y))
        };

        full.transform_rect_bbox(overflow)
    }

    /// Ensure that the `layout_children` field is populated for all nodes
    pub fn resolve_layout_children(&mut self) {
        resolve_layout_children_recursive(self, self.root_node().id);
    }

    fn update_container_sizes(&mut self) -> bool {
        if self.container_nodes.is_empty() {
            return false;
        }
        let mut changed = Vec::new();
        let mut stale = Vec::new();
        for &id in &self.container_nodes {
            let Some(node) = self.nodes.get(id) else {
                stale.push(id);
                continue;
            };
            let Some(element) = node.element_data() else {
                stale.push(id);
                continue;
            };
            let is_container = node.primary_styles().is_some_and(|style| {
                let box_style = style.get_box();
                !box_style.display.is_none() && !box_style.container_type.is_normal()
            });
            let size = is_container.then(|| {
                let layout = node.final_layout();
                taffy::Size {
                    width: (layout.content_box_width() - layout.scrollbar_size.width).max(0.0),
                    height: (layout.content_box_height() - layout.scrollbar_size.height).max(0.0),
                }
            });
            if element.container_size() != size {
                changed.push((id, size));
            }
            if !is_container && size.is_none() {
                stale.push(id);
            }
        }
        for id in stale {
            self.container_nodes.remove(&id);
        }
        for (id, size) in &changed {
            let node = &mut self.nodes[*id];
            if let Some(element) = node.element_data_mut() {
                element.set_container_size(*size);
            }
            node.set_restyle_hint(RestyleHint::RESTYLE_DESCENDANTS);
        }
        !changed.is_empty()
    }

    /// Every layout child must point back at its container via
    /// `layout_parent`, which `propagate_damage_flags` relies on to reach
    /// anonymous boxes.
    #[cfg(debug_assertions)]
    fn assert_layout_parents_consistent(&self) {
        use crate::node::NodeFlags;

        for (parent_id, node) in self.nodes.iter() {
            if !node.flags.contains(NodeFlags::IS_IN_DOCUMENT) {
                continue;
            }
            let Some(children) = node.layout_children() else {
                continue;
            };
            for &child_id in children {
                let Some(child) = self.nodes.get(child_id) else {
                    panic!("layout child {child_id:?} of {parent_id:?} is not in the slab");
                };
                debug_assert_eq!(
                    child.layout_parent.get(),
                    Some(parent_id),
                    "layout_parent of {child_id:?} does not point at its layout container {parent_id:?}"
                );
            }
        }
    }

    pub fn resolve_deferred_tasks(&mut self) {
        let mut deferred_construction_nodes = std::mem::take(&mut self.deferred_construction_nodes);

        // Deduplicate deferred tasks by node_id to avoid redundant work
        deferred_construction_nodes.sort_unstable_by_key(|task| task.node_id);
        deferred_construction_nodes.dedup_by_key(|task| task.node_id);

        #[cfg(feature = "parallel-construct")]
        let iter = deferred_construction_nodes.into_par_iter();
        #[cfg(not(feature = "parallel-construct"))]
        let iter = deferred_construction_nodes.into_iter();

        let results: Vec<ConstructionTaskResult> = iter
            .map(|task: ConstructionTask| match task.data {
                ConstructionTaskData::InlineLayout(mut layout) => {
                    layout.content_widths = None;

                    #[cfg(feature = "parallel-construct")]
                    {
                        let mut layout_ctx = LAYOUT_CTX
                            .take()
                            .unwrap_or_else(|| Box::new(LayoutContext::new()));
                        let mut font_ctx = self
                            .thread_font_contexts
                            .get_or(|| {
                                RefCell::new(Box::new(
                                    self.font_ctx
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .clone(),
                                ))
                            })
                            .borrow_mut();
                        build_inline_layout_into(
                            &self.nodes,
                            &mut layout_ctx,
                            &mut font_ctx,
                            &mut layout,
                            self.viewport.scale(),
                            task.node_id,
                        );
                        drop(font_ctx);
                        LAYOUT_CTX.set(Some(layout_ctx));
                    }

                    #[cfg(not(feature = "parallel-construct"))]
                    {
                        let mut font_ctx_guard = self
                            .font_ctx
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        build_inline_layout_into(
                            &self.nodes,
                            &mut self.layout_ctx,
                            &mut font_ctx_guard,
                            &mut layout,
                            self.viewport.scale(),
                            task.node_id,
                        );
                    }

                    // If layout doesn't contain any inline boxes, then it is safe to populate the content_widths
                    // cache during this parallelized stage.
                    // if layout.layout.inline_boxes().is_empty() {
                    //     layout.content_widths();
                    // }

                    ConstructionTaskResult {
                        node_id: task.node_id,
                        data: ConstructionTaskResultData::InlineLayout(layout),
                    }
                }
            })
            .collect();

        for result in results {
            match result.data {
                ConstructionTaskResultData::InlineLayout(layout) => {
                    self.nodes[result.node_id].clear_layout_cache();
                    if let Some(el) = self.nodes[result.node_id].element_data_mut() {
                        el.inline_layout_data = Some(layout);
                    }
                }
            }
        }

        self.deferred_construction_nodes.clear();
    }

    /// Walk the nodes now that they're properly styled and transfer their styles to the taffy style system
    ///
    /// TODO: update taffy to use an associated type instead of slab key
    /// TODO: update taffy to support traited styles so we don't even need to rely on taffy for storage
    pub fn resolve_layout(&mut self) {
        let size = self.stylist.device().au_viewport_size();
        let scale = self.viewport.scale();
        let gutter = self
            .root_element()
            .primary_styles()
            .map_or(taffy::Rect::zero(), |style| {
                stylo_taffy::gutter::viewport(&style)
                    .map(|px| stylo_taffy::layout_unit_px(px, scale))
            });
        let viewport = taffy::Size {
            width: (size.width.to_f32_px() - gutter.left - gutter.right).max(0.0),
            height: (size.height.to_f32_px() - gutter.top - gutter.bottom).max(0.0),
        };
        let origin = taffy::Point {
            x: gutter.left,
            y: gutter.top,
        };

        let available_space = viewport.map(AvailableSpace::Definite);

        let root_element_id = crate::taffy_node_id(self.root_element().id);

        // println!("\n\nRESOLVE LAYOUT\n===========\n");

        let snap = crate::layout::round::DeviceSnap::new(self.viewport.scale());
        self.forget_rounding_at_another_scale();
        {
            let mut state = LayoutPassState::new(self);
            state.settle_relayout_boundaries();
            #[cfg(feature = "writing-mode")]
            let available_space = {
                state.layout_wm = state.layout_wm_of(crate::dom_node_id(root_element_id));
                if state.layout_wm.is_vertical() {
                    available_space.transpose()
                } else {
                    available_space
                }
            };
            taffy::compute_root_layout(&mut state, root_element_id, available_space);
            crate::top_layer::place_top_layer_in_viewport(
                &mut state,
                root_element_id,
                available_space,
            );
            #[cfg(feature = "writing-mode")]
            let origin = if state.layout_wm.is_vertical() {
                taffy::Point {
                    x: origin.y,
                    y: origin.x,
                }
            } else {
                origin
            };
            let mut root_layout = taffy::RoundTree::get_unrounded_layout(&state, root_element_id);
            root_layout.location.x += origin.x;
            root_layout.location.y += origin.y;
            taffy::LayoutPartialTree::set_unrounded_layout(
                &mut state,
                root_element_id,
                &root_layout,
            );
            #[cfg(feature = "writing-mode")]
            state.physicalise_and_round_layout(root_element_id, snap);
            #[cfg(not(feature = "writing-mode"))]
            crate::layout::round::round_layout(&mut state, root_element_id, snap);
        }

        // println!("\n\n");
        // taffy::print_tree(self, root_node_id)
    }
}
