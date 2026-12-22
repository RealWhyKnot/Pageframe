use style::FxHashSet;
use taffy::{
    AbsoluteAxis, AvailableSpace, DetailedGridInfo, LayoutInput, LayoutPartialTree as _, Line,
    NodeId, RequestedAxis, ResolveOrZero as _, RunMode, Size, SizingMode,
};

use super::GridRun;
use super::item::{Adopted, AdoptedAxis, Item, SubgridFrame};
use super::tracks::{NamedArea, ParentTracks, add_own_names, named_areas};
use crate::dom_node_id;
use crate::layout::{LayoutPassState, resolve_calc_value};

impl LayoutPassState<'_> {
    pub(super) fn unsized_tracks(&self, run: &GridRun, item: &Item, width: Option<f32>) -> Adopted {
        let node = &self.nodes[dom_node_id(item.id)];
        let style = node.primary_styles();
        let position = style.as_ref().map(|style| style.get_position());
        let columns = item.columns_of(&run.placed().columns, &run.container);
        let rows = item.rows_of(&run.placed().rows);
        let axis = |tracks: &ParentTracks<'_>,
                    own_gap,
                    basis: Option<f32>,
                    parent_gap,
                    areas: &[NamedArea]| {
            let gap: Option<taffy::LengthPercentage> = own_gap;
            let gap = gap.unwrap_or(parent_gap);
            AdoptedAxis {
                count: tracks.range.len(),
                sizes: None,
                gap: gap.resolve_or_zero(basis, resolve_calc_value),
                names: tracks.names(areas),
            }
        };
        let mut adopted = Adopted::default();
        if item.subgrid.columns {
            let mut own = axis(
                &columns,
                item.own_gap.width,
                width,
                run.container.gap.width,
                &named_areas(&run.container, AbsoluteAxis::Horizontal),
            );
            if let Some(position) = position {
                add_own_names(&position.grid_template_columns, &mut own.names);
            }
            adopted.columns = Some(own);
        }
        if item.subgrid.rows {
            let mut own = axis(
                &rows,
                item.own_gap.height,
                None,
                run.container.gap.height,
                &named_areas(&run.container, AbsoluteAxis::Vertical),
            );
            if let Some(position) = position {
                add_own_names(&position.grid_template_rows, &mut own.names);
            }
            adopted.rows = Some(own);
        }
        adopted
    }

    pub(super) fn adopt_columns(
        &mut self,
        run: &GridRun,
        sized: &DetailedGridInfo<style::Atom>,
    ) -> FxHashSet<NodeId> {
        let mut changed = FxHashSet::default();
        for item in run.items.iter().filter(|item| item.is_subgrid()) {
            let columns = item.columns_of(&sized.columns, &run.container);
            let width = columns.length();
            let frame = SubgridFrame::of(&item.style, Some(width));
            let inner_width = frame.inner_width(width);
            let frame = frame.columns(item.style.direction);
            let mut adopted = self.unsized_tracks(run, item, Some(inner_width));
            if let Some(axis) = &mut adopted.columns {
                if item.own_gap.width.is_none() {
                    axis.gap = columns.first_gutter();
                }
                axis.sizes = Some(columns.adopted_sizes(axis.gap, frame));
            }
            adopted.width = width;
            let id = dom_node_id(item.id);
            let kept = self.nodes.shared_tracks.adopted_by(id);
            let has_kept = kept.is_some_and(|kept| {
                if item.subgrid.rows {
                    kept.has_the_columns_of(&adopted)
                } else {
                    *kept == adopted
                }
            });
            if !has_kept {
                self.adopt(id, adopted);
            }
            if !has_kept || self.nodes[id].cache().is_empty() {
                changed.insert(item.id);
            }
        }
        changed
    }

    fn adopt(&mut self, id: crate::NodeId, adopted: Adopted) {
        self.nodes.shared_tracks.adopt(id, adopted);
        self.nodes[id].clear_layout_cache();
    }

    pub(super) fn adopt_rows(&mut self, run: &GridRun, sized: &DetailedGridInfo<style::Atom>) {
        for item in run.items.iter().filter(|item| item.is_subgrid()) {
            let width = item.columns_of(&sized.columns, &run.container).length();
            let rows = item.rows_of(&sized.rows);
            let frame = SubgridFrame::of(&item.style, Some(width)).rows();
            let id = dom_node_id(item.id);
            let Some(kept) = self.nodes.shared_tracks.adopted_by(id) else {
                continue;
            };
            let mut adopted = kept.clone();
            if let Some(axis) = adopted.rows.as_mut() {
                if item.own_gap.height.is_none() {
                    axis.gap = rows.first_gutter();
                }
                axis.sizes = Some(rows.adopted_sizes(axis.gap, frame));
            }
            if *kept != adopted {
                self.adopt(id, adopted);
            }
        }
    }

    pub(super) fn lay_out_at_their_width(
        &mut self,
        run: &GridRun,
        changed: &FxHashSet<NodeId>,
        sized: &DetailedGridInfo<style::Atom>,
    ) {
        let own = run.items.iter().filter(|item| item.is_subgrid());
        for item in own.filter(|item| changed.contains(&item.id)) {
            let area = item.columns_of(&sized.columns, &run.container).length();
            let margin = item
                .style
                .margin
                .resolve_or_zero(Some(area), resolve_calc_value);
            let room = (area - margin.left - margin.right).max(0.0);
            let known = item.fills_its_columns(&run.container).then_some(room);
            self.compute_child_layout(
                item.id,
                LayoutInput {
                    known_dimensions: Size {
                        width: known,
                        height: None,
                    },
                    known_dimensions_are_definite: Size {
                        width: true,
                        height: true,
                    },
                    parent_size: Size {
                        width: Some(area),
                        height: None,
                    },
                    available_space: Size {
                        width: AvailableSpace::Definite(room),
                        height: AvailableSpace::MaxContent,
                    },
                    sizing_mode: SizingMode::InherentSize,
                    axis: RequestedAxis::Both,
                    run_mode: RunMode::PerformLayout,
                    vertical_margins_are_collapsible: Line::FALSE,
                },
            );
        }
    }
}
