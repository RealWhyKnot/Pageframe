use style::Atom;
use taffy::{
    AbsoluteAxis, DetailedGridInfo, DetailedGridTracksInfo, GridTemplateComponent, LayoutInput,
    LayoutOutput, Line, RepetitionCount, RequestedAxis, RunMode, compute_grid_layout,
};

use super::GridRun;
use super::item::Item;
use super::tracks::lines_from_first;
use super::tree::{GridTree, Mode, Stage};
use crate::dom_node_id;
use crate::layout::LayoutPassState;

const SAME_TRACK: f32 = 0.01;
const ROUNDS: usize = 2;

impl LayoutPassState<'_> {
    pub(super) fn lay_out_alone(&mut self, run: &GridRun, inputs: LayoutInput) -> LayoutOutput {
        let stage = Stage {
            container: &run.container,
            items: &run.items,
            stand_ins: &[],
            mode: Mode::LayOut,
        };
        self.run_stage(run, &stage, inputs).0
    }

    pub(super) fn size_columns(
        &mut self,
        run: &GridRun,
        stand_ins: &[Item],
        inputs: LayoutInput,
    ) -> (LayoutOutput, Option<DetailedGridInfo<Atom>>) {
        let mut container = run.container.clone();
        container.grid_template_rows = Vec::new();
        container.grid_template_row_names = Vec::new();
        container.grid_auto_rows = vec![taffy::style_helpers::length(0.0)];
        let own = run.items.iter().filter(|item| item.is_in_flow());
        let items: Vec<Item> = own
            .filter(|item| !item.subgrid.columns)
            .cloned()
            .map(|mut item| {
                item.style.grid_row = lines_from_first(&(0..1));
                item
            })
            .collect();
        let stage = Stage {
            container: &container,
            items: &items,
            stand_ins,
            mode: Mode::SizeColumns,
        };
        self.run_stage(run, &stage, inputs)
    }

    pub(super) fn size_and_lay_out(
        &mut self,
        run: &GridRun,
        column_stand_ins: &[Item],
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let sizing = LayoutInput {
            run_mode: RunMode::PerformLayout,
            axis: RequestedAxis::Both,
            ..inputs
        };
        let keeps_layouts = inputs.run_mode == RunMode::PerformLayout;
        let shares_rows = run.items.iter().any(|item| item.subgrid.rows);
        let reported = "a performed grid layout reports its tracks";
        let sized = self.size_columns(run, column_stand_ins, sizing).1;
        let mut sized = sized.expect(reported);
        let mut round = 0;
        loop {
            let changed = self.adopt_columns(run, &sized);
            let mut container = run.container.clone();
            let has_fixed_columns = fix_tracks(&mut container, &sized, AbsoluteAxis::Horizontal);
            let mut stand_ins = Vec::new();
            if !has_fixed_columns {
                stand_ins.extend_from_slice(column_stand_ins);
            }
            if shares_rows {
                self.lay_out_at_their_width(run, &changed, &sized);
                stand_ins.append(&mut self.row_stand_ins(run, &sized));
                let stage = Stage {
                    container: &container,
                    items: &run.items,
                    stand_ins: &stand_ins,
                    mode: Mode::SizeRows,
                };
                let (_, rows) = self.run_stage(run, &stage, sizing);
                sized.rows = rows.expect(reported).rows;
                self.adopt_rows(run, &sized);
                let has_fixed_rows = fix_tracks(&mut container, &sized, AbsoluteAxis::Vertical);
                if has_fixed_columns && has_fixed_rows {
                    stand_ins.clear();
                }
            }
            let stage = Stage {
                container: &container,
                items: &run.items,
                stand_ins: &stand_ins,
                mode: Mode::LayOut,
            };
            let (output, info) = self.run_stage(run, &stage, inputs);
            round += 1;
            if !keeps_layouts && shares_rows {
                self.release_final_layouts(dom_node_id(run.node_id));
            }
            match info {
                Some(info)
                    if keeps_layouts
                        && round < ROUNDS
                        && !adopted_the_same(&sized, &info, shares_rows) =>
                {
                    sized = info;
                }
                _ => return output,
            }
        }
    }

    fn run_stage(
        &mut self,
        run: &GridRun,
        stage: &Stage<'_>,
        inputs: LayoutInput,
    ) -> (LayoutOutput, Option<DetailedGridInfo<Atom>>) {
        let keeps_layouts = stage.mode == Mode::LayOut && inputs.run_mode == RunMode::PerformLayout;
        let notes_widths = self.subgrid_axes(dom_node_id(run.node_id)).rows;
        let mut tree = GridTree::new(self, stage, keeps_layouts);
        tree.notes_widths = notes_widths;
        let output = compute_grid_layout(&mut tree, run.node_id, inputs);
        (output, tree.info.take())
    }
}

fn fix_tracks(
    container: &mut taffy::Style<Atom>,
    sized: &DetailedGridInfo<Atom>,
    axis: AbsoluteAxis,
) -> bool {
    let (tracks, template, automatic, names) = match axis {
        AbsoluteAxis::Horizontal => (
            &sized.columns,
            &mut container.grid_template_columns,
            &mut container.grid_auto_columns,
            &mut container.grid_template_column_names,
        ),
        AbsoluteAxis::Vertical => (
            &sized.rows,
            &mut container.grid_template_rows,
            &mut container.grid_auto_rows,
            &mut container.grid_template_row_names,
        ),
    };
    let may_collapse = template.iter().any(|component| {
        matches!(component, GridTemplateComponent::Repeat(repeat)
            if repeat.count == RepetitionCount::AutoFit)
    });
    if may_collapse || tracks.negative_implicit_tracks > 0 {
        return false;
    }
    let explicit = usize::from(tracks.explicit_tracks);
    let lengths = || {
        let spans = tracks.positions.iter();
        spans.map(|span| (span.end - span.start).abs())
    };
    *template = lengths()
        .take(explicit)
        .map(|size| GridTemplateComponent::Single(taffy::style_helpers::length(size)))
        .collect();
    *names = line_names(tracks, explicit);
    if tracks.positions.len() > explicit {
        *automatic = lengths()
            .skip(explicit)
            .map(taffy::style_helpers::length)
            .collect();
    }
    true
}

fn line_names(tracks: &DetailedGridTracksInfo<Atom>, explicit: usize) -> Vec<Vec<Atom>> {
    (0..=explicit)
        .map(|line| tracks.names_for_line(line).to_vec())
        .collect()
}

fn adopted_the_same(
    sized: &DetailedGridInfo<Atom>,
    info: &DetailedGridInfo<Atom>,
    shares_rows: bool,
) -> bool {
    let has_same = |before: &[Line<f32>], after: &[Line<f32>]| {
        before.len() == after.len()
            && before.iter().zip(after).all(|(before, after)| {
                (before.start - after.start).abs() < SAME_TRACK
                    && (before.end - after.end).abs() < SAME_TRACK
            })
    };
    has_same(&sized.columns.positions, &info.columns.positions)
        && (!shares_rows || has_same(&sized.rows.positions, &info.rows.positions))
}
