use taffy::{
    DetailedGridInfo, GridAutoFlow, GridPlacement, LayoutInput, Line, NodeId, RequestedAxis,
    RunMode, compute_grid_layout,
};

use super::GridRun;
use super::item::{Adopted, Item, stretch_over_its_tracks, with_adopted_tracks};
use super::tracks::{
    Area, clamped_to_explicit, definite_lines, is_definite, limit_span, line_index,
    lines_from_first,
};
use super::tree::{GridTree, Mode, Stage};
use crate::layout::LayoutPassState;

type Limits = (Option<usize>, Option<usize>);

impl LayoutPassState<'_> {
    pub(super) fn placed_grid(
        &mut self,
        node_id: NodeId,
        adopted: Option<&Adopted>,
        inputs: LayoutInput,
    ) -> GridRun {
        let mut container = self.grid_container_style(node_id);
        let mut limits = (None, None);
        if let Some(adopted) = adopted {
            with_adopted_tracks(&mut container, adopted);
            limits = (
                adopted.columns.as_ref().map(|axis| axis.count),
                adopted.rows.as_ref().map(|axis| axis.count),
            );
        }
        let mut items = self.grid_items(node_id);
        for item in &mut items {
            stretch_over_its_tracks(&mut item.style, item.subgrid);
            limit_span(&mut item.style.grid_column, limits.0);
            limit_span(&mut item.style.grid_row, limits.1);
        }
        if let Some(areas) = areas_in_reading_order(&container, &items, limits) {
            let in_flow = items.iter_mut().filter(|item| item.is_in_flow());
            for (item, area) in in_flow.zip(areas) {
                item.area = area;
            }
            return GridRun {
                node_id,
                container,
                items,
                placed: None,
            };
        }
        let mut placed = self.placed_tracks(node_id, &container, &items, inputs);
        if clamp_lines(&mut items, &placed, limits) {
            placed = self.placed_tracks(node_id, &container, &items, inputs);
        }
        let in_flow = items.iter_mut().filter(|item| item.is_in_flow());
        for (item, area) in in_flow.zip(areas_within(&placed, limits)) {
            item.style.grid_column = match limits.0 {
                Some(_) => lines_from_first(&area.columns),
                None => definite_lines(&placed.columns, &area.columns),
            };
            item.style.grid_row = match limits.1 {
                Some(_) => lines_from_first(&area.rows),
                None => definite_lines(&placed.rows, &area.rows),
            };
            item.area = area;
        }
        GridRun {
            node_id,
            container,
            items,
            placed: Some(placed),
        }
    }

    fn placed_tracks(
        &mut self,
        node_id: NodeId,
        container: &taffy::Style<style::Atom>,
        items: &[Item],
        inputs: LayoutInput,
    ) -> DetailedGridInfo<style::Atom> {
        let placing = LayoutInput {
            run_mode: RunMode::PerformLayout,
            axis: RequestedAxis::Both,
            ..inputs
        };
        let stage = Stage {
            container,
            items,
            stand_ins: &[],
            mode: Mode::Place,
        };
        let mut tree = GridTree::new(self, &stage, false);
        compute_grid_layout(&mut tree, node_id, placing);
        tree.info
            .take()
            .expect("a performed grid layout reports its tracks")
    }
}

fn takes_the_next_cell(placement: &Line<GridPlacement<style::Atom>>) -> bool {
    [&placement.start, &placement.end]
        .into_iter()
        .all(|side| matches!(side, GridPlacement::Auto | GridPlacement::Span(1)))
}

fn areas_in_reading_order(
    container: &taffy::Style<style::Atom>,
    items: &[Item],
    limits: Limits,
) -> Option<Vec<Area>> {
    let flows_in_rows = matches!(
        container.grid_auto_flow,
        GridAutoFlow::Row | GridAutoFlow::RowDense
    );
    let has_one_column =
        container.grid_template_columns.is_empty() && container.grid_template_areas.is_none();
    let columns = limits.0.or(has_one_column.then_some(1))?;
    let is_plain = |item: &Item| {
        !item.subgrid.any()
            && takes_the_next_cell(&item.style.grid_column)
            && takes_the_next_cell(&item.style.grid_row)
    };
    let in_flow = || items.iter().filter(|item| item.is_in_flow());
    let count = in_flow().count();
    let fits = limits
        .1
        .is_none_or(|rows| count.div_ceil(columns.max(1)) <= rows);
    if columns == 0 || !flows_in_rows || !fits || !in_flow().all(is_plain) {
        return None;
    }
    let area = |index: usize| {
        let (column, row) = (index % columns, index / columns);
        Area {
            columns: column..column + 1,
            rows: row..row + 1,
        }
    };
    Some((0..count).map(area).collect())
}

fn areas_within(placed: &DetailedGridInfo<style::Atom>, limits: Limits) -> Vec<Area> {
    let within = |tracks, start, end, limit: Option<usize>| {
        let range = line_index(start)..line_index(end);
        match limit {
            Some(count) => clamped_to_explicit(tracks, &range, count),
            None => range,
        }
    };
    let area = |lines: &taffy::DetailedGridItemsInfo| Area {
        columns: within(
            &placed.columns,
            lines.column_start,
            lines.column_end,
            limits.0,
        ),
        rows: within(&placed.rows, lines.row_start, lines.row_end, limits.1),
    };
    placed.items.iter().map(area).collect()
}

fn clamp_lines(items: &mut [Item], placed: &DetailedGridInfo<style::Atom>, limits: Limits) -> bool {
    let has_outside = (
        limits
            .0
            .is_some_and(|count| placed.columns.positions.len() > count),
        limits
            .1
            .is_some_and(|count| placed.rows.positions.len() > count),
    );
    let mut has_changed = false;
    let in_flow = items.iter_mut().filter(|item| item.is_in_flow());
    for (item, area) in in_flow.zip(areas_within(placed, limits)) {
        if has_outside.0 && is_definite(&item.style.grid_column) {
            item.style.grid_column = lines_from_first(&area.columns);
            has_changed = true;
        }
        if has_outside.1 && is_definite(&item.style.grid_row) {
            item.style.grid_row = lines_from_first(&area.rows);
            has_changed = true;
        }
    }
    has_changed
}
