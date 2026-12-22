mod adoption;
mod item;
mod placement;
mod shared;
mod stages;
mod stand_ins;
mod tracks;
mod tree;

use style::values::computed::{Contain, ContainerType, GridTemplateComponent};
use taffy::{
    DetailedGridInfo, LayoutInput, LayoutOutput, NodeId, RequestedAxis, RunMode,
    compute_grid_layout,
};

use self::item::Item;
pub(crate) use self::shared::SharedTracks;
use self::tracks::{Axes, add_own_names, is_subgrid};
use super::LayoutPassState;
use crate::{Node, dom_node_id};

pub(crate) fn has_subgrid_axis(style: &style::properties::ComputedValues) -> bool {
    let position = style.get_position();
    is_subgrid(&position.grid_template_columns) || is_subgrid(&position.grid_template_rows)
}

struct GridRun {
    node_id: NodeId,
    container: taffy::Style<style::Atom>,
    items: Vec<Item>,
    placed: Option<DetailedGridInfo<style::Atom>>,
}

impl GridRun {
    fn placed(&self) -> &DetailedGridInfo<style::Atom> {
        self.placed
            .as_ref()
            .expect("a grid that holds subgrids is placed by the layout engine")
    }
}

impl Node {
    pub(crate) fn subgrid_axes(&self) -> Axes {
        let Some(style) = self.primary_styles() else {
            return Axes::default();
        };
        let position = style.get_position();
        let axes = Axes {
            columns: is_subgrid(&position.grid_template_columns),
            rows: is_subgrid(&position.grid_template_rows),
        };
        let own_box = style.get_box();
        let can_adopt = axes.any()
            && self.taffy_display() == taffy::Display::Grid
            && !self.is_out_of_flow()
            && !own_box.contain.intersects(Contain::LAYOUT | Contain::PAINT)
            && !own_box
                .container_type
                .intersects(ContainerType::INLINE_SIZE | ContainerType::SIZE);
        let has_grid_parent = can_adopt
            && self
                .layout_parent
                .get()
                .and_then(|parent| self.tree().get(parent))
                .filter(|parent| parent.taffy_display() == taffy::Display::Grid)
                .and_then(Self::primary_styles)
                .is_some_and(|parent| {
                    parent.writing_mode.is_vertical() == style.writing_mode.is_vertical()
                });
        if has_grid_parent {
            axes
        } else {
            Axes::default()
        }
    }
}

pub(crate) fn subgrid_line_names(
    template: &GridTemplateComponent,
    track_count: usize,
) -> Vec<Vec<style::Atom>> {
    let mut names = vec![Vec::new(); track_count + 1];
    add_own_names(template, &mut names);
    names
}

impl LayoutPassState<'_> {
    pub(super) fn forget_dropped_tracks(&mut self, node_id: NodeId) {
        let id = dom_node_id(node_id);
        if self.nodes.shared_tracks.is_adopting(id) && !self.subgrid_axes(id).any() {
            self.nodes.shared_tracks.forget(id);
            self.nodes[id].clear_layout_cache();
        }
    }

    fn subgrid_axes(&self, node: crate::NodeId) -> Axes {
        self.nodes[node].subgrid_axes()
    }

    pub(super) fn lay_out_grid(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        if !self.nodes.has_seen_subgrids() {
            return compute_grid_layout(self, node_id, inputs);
        }
        let dom_id = dom_node_id(node_id);
        let adopted = if self.subgrid_axes(dom_id).any() {
            self.nodes.shared_tracks.adopted_by(dom_id).cloned()
        } else {
            None
        };
        let has_subgrids = self.nodes[dom_id]
            .layout_children()
            .unwrap_or_default()
            .iter()
            .any(|&child| self.subgrid_axes(child).any());
        if adopted.is_none() && !has_subgrids {
            return compute_grid_layout(self, node_id, inputs);
        }
        let run = self.placed_grid(node_id, adopted.as_ref(), inputs);
        if !has_subgrids {
            return self.lay_out_alone(&run, inputs);
        }
        let known = inputs.known_dimensions;
        let needs_no_rows = inputs.run_mode != RunMode::PerformLayout
            && (inputs.axis == RequestedAxis::Horizontal
                || known.width.is_some() && known.height.is_some());
        let column_stand_ins = self.column_stand_ins(&run);
        if needs_no_rows {
            return self.size_columns(&run, &column_stand_ins, inputs).0;
        }
        self.size_and_lay_out(&run, &column_stand_ins, inputs)
    }
}
