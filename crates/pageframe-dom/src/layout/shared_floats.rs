use style::properties::ComputedValues;
use style::values::generics::length::GenericMargin;
use taffy::{BlockContext, LayoutInput, LayoutOutput, NodeId, compute_cached_layout};

use super::LayoutPassState;
use super::cache::FloatDependence;

impl LayoutPassState<'_> {
    pub(super) fn compute_child_sharing_floats(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let Some(block_ctx) = block_ctx else {
            return compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
                tree.compute_child_layout_internal(node_id, inputs, None)
            });
        };
        let known = self.float_dependence(node_id);
        let beside_floats = has_floats(block_ctx);
        let floats_decide_the_layout = known.contains(FloatDependence::PLACES_FLOATS)
            || (beside_floats
                && (known.contains(FloatDependence::REACHES_ABOVE_ITS_TOP)
                    || floats_reach_the_top(block_ctx)));
        let pulled_up_outside = std::mem::replace(&mut self.block_margins_pull_up, false);
        let (output, placed_floats) = placing_floats(block_ctx, |block_ctx| {
            if floats_decide_the_layout {
                self.compute_child_layout_internal(node_id, inputs, Some(block_ctx))
            } else {
                compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
                    tree.compute_child_layout_internal(node_id, inputs, Some(block_ctx))
                })
            }
        });
        let mut found = FloatDependence::empty();
        found.set(FloatDependence::PLACES_FLOATS, placed_floats);
        found.set(
            FloatDependence::REACHES_ABOVE_ITS_TOP,
            self.block_margins_pull_up,
        );
        let dependence = known.union(found);
        let cache_matches_this_layout =
            !floats_decide_the_layout && (!beside_floats || dependence == known);
        let node = self.node_from_id_mut(node_id);
        if let Some(layout_data) = node.try_layout_data_mut() {
            if !cache_matches_this_layout {
                layout_data.cache.clear();
            }
            layout_data.cache.mark_unverifiable();
            layout_data.cache.add_float_dependence(dependence);
        }
        let pulls_up = node
            .primary_styles()
            .is_some_and(|style| has_negative_block_margin(&style));
        self.block_margins_pull_up = pulled_up_outside
            || pulls_up
            || dependence.contains(FloatDependence::REACHES_ABOVE_ITS_TOP);
        output
    }

    fn float_dependence(&mut self, node_id: NodeId) -> FloatDependence {
        self.node_from_id_mut(node_id)
            .try_layout_data_mut()
            .map_or(FloatDependence::empty(), |layout_data| {
                layout_data.cache.float_dependence()
            })
    }
}

fn has_negative_block_margin(style: &ComputedValues) -> bool {
    let margins = style.get_margin();
    let block_margins = if style.writing_mode.is_vertical() {
        [&margins.margin_left, &margins.margin_right]
    } else {
        [&margins.margin_top, &margins.margin_bottom]
    };
    block_margins.into_iter().any(|margin| match margin {
        GenericMargin::LengthPercentage(value) => {
            match (value.to_length(), value.to_percentage()) {
                (Some(length), _) => length.px() < 0.0,
                (None, Some(percentage)) => percentage.0 < 0.0,
                (None, None) => true,
            }
        }
        GenericMargin::Auto => false,
        _ => true,
    })
}

#[cfg(feature = "floats")]
fn has_floats(block_ctx: &BlockContext<'_>) -> bool {
    block_ctx.has_floats()
}

#[cfg(not(feature = "floats"))]
fn has_floats(_block_ctx: &BlockContext<'_>) -> bool {
    false
}

#[cfg(feature = "floats")]
fn floats_reach_the_top(block_ctx: &BlockContext<'_>) -> bool {
    block_ctx.has_active_floats(0.0) || block_ctx.has_adjoining_float(taffy::Clear::Both)
}

#[cfg(not(feature = "floats"))]
fn floats_reach_the_top(_block_ctx: &BlockContext<'_>) -> bool {
    false
}

#[cfg(feature = "floats")]
fn placing_floats<'ctx, Output>(
    block_ctx: &mut BlockContext<'ctx>,
    layout: impl FnOnce(&mut BlockContext<'ctx>) -> Output,
) -> (Output, bool) {
    let floats_before = block_ctx.float_mark();
    let output = layout(block_ctx);
    (output, block_ctx.float_mark() != floats_before)
}

#[cfg(not(feature = "floats"))]
fn placing_floats<'ctx, Output>(
    block_ctx: &mut BlockContext<'ctx>,
    layout: impl FnOnce(&mut BlockContext<'ctx>) -> Output,
) -> (Output, bool) {
    (layout(block_ctx), false)
}
