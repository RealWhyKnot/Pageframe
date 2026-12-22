use style::Atom;
use style::FxHashMap;
use taffy::{
    AbsoluteAxis, AvailableSpace, DetailedGridInfo, LayoutInput, LayoutOutput,
    LayoutPartialTree as _, NodeId, RequestedAxis, RunMode, Size,
};

use super::item::{Item, StandIn};
use crate::dom_node_id;
use crate::layout::{LayoutPassState, resolve_calc_value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Place,
    SizeColumns,
    SizeRows,
    LayOut,
}

pub(super) struct Stage<'a> {
    pub(super) container: &'a taffy::Style<Atom>,
    pub(super) items: &'a [Item],
    pub(super) stand_ins: &'a [Item],
    pub(super) mode: Mode,
}

impl<'a> Stage<'a> {
    fn item(&self, index: usize) -> &'a Item {
        match index.checked_sub(self.items.len()) {
            Some(stand_in) => &self.stand_ins[stand_in],
            None => &self.items[index],
        }
    }
}

pub(super) struct GridTree<'pass, 'doc> {
    pub(super) state: &'pass mut LayoutPassState<'doc>,
    pub(super) info: Option<DetailedGridInfo<Atom>>,
    stage: &'pass Stage<'pass>,
    ids: Vec<NodeId>,
    index_of: FxHashMap<NodeId, usize>,
    keeps_layouts: bool,
    pub(super) notes_widths: bool,
}

impl<'pass, 'doc> GridTree<'pass, 'doc> {
    pub(super) fn new(
        state: &'pass mut LayoutPassState<'doc>,
        grid: &'pass Stage<'pass>,
        keeps_layouts: bool,
    ) -> Self {
        let ids: Vec<NodeId> = (0_u64..)
            .zip(grid.items.iter().chain(grid.stand_ins))
            .map(|(index, item)| {
                if item.stands_in.is_some() {
                    NodeId::from(u64::MAX - index)
                } else {
                    item.id
                }
            })
            .collect();
        let index_of = ids.iter().copied().zip(0..).collect();
        Self {
            state,
            info: None,
            stage: grid,
            ids,
            index_of,
            keeps_layouts,
            notes_widths: false,
        }
    }

    fn item(&self, id: NodeId) -> &'pass Item {
        self.stage.item(self.index_of[&id])
    }

    fn content_size(&mut self, item: &Item, axis: AbsoluteAxis, inputs: LayoutInput) -> Size<f32> {
        let is_measured = axis == AbsoluteAxis::Horizontal;
        if is_measured && measures(&inputs, RequestedAxis::Horizontal) {
            let measured = LayoutInput {
                known_dimensions: Size::NONE,
                ..inputs
            };
            return self.state.compute_child_layout(item.id, measured).size;
        }
        if !is_measured
            && self.stage.mode != Mode::SizeColumns
            && measures(&inputs, RequestedAxis::Vertical)
        {
            let width = self
                .state
                .nodes
                .shared_tracks
                .item_width(dom_node_id(item.id));
            let measured = LayoutInput {
                known_dimensions: Size {
                    width,
                    height: None,
                },
                available_space: Size {
                    width: width.map_or(inputs.available_space.width, AvailableSpace::Definite),
                    height: inputs.available_space.height,
                },
                ..inputs
            };
            return self.state.compute_child_layout(item.id, measured).size;
        }
        Size::ZERO
    }

    fn sizing_output(&mut self, item: &Item, inputs: LayoutInput) -> Option<LayoutOutput> {
        if let Some(stand_in) = item.stands_in {
            let size = match stand_in {
                StandIn::Edge => Size::ZERO,
                StandIn::Content(axis) => self.content_size(item, axis, inputs),
            };
            return Some(LayoutOutput::from_outer_size(size));
        }
        let is_stood_in_for = item.subgrid.columns && measures(&inputs, RequestedAxis::Horizontal)
            || item.subgrid.rows && measures(&inputs, RequestedAxis::Vertical);
        if is_stood_in_for {
            return Some(LayoutOutput::from_outer_size(Size::ZERO));
        }
        let is_too_early = match self.stage.mode {
            Mode::Place => true,
            Mode::SizeColumns => !measures(&inputs, RequestedAxis::Horizontal),
            Mode::SizeRows => item.subgrid.any() && inputs.run_mode == RunMode::PerformLayout,
            Mode::LayOut => false,
        };
        is_too_early.then(|| {
            LayoutOutput::from_outer_size(inputs.known_dimensions.map(|side| side.unwrap_or(0.0)))
        })
    }
}

fn measures(inputs: &LayoutInput, axis: RequestedAxis) -> bool {
    inputs.run_mode == RunMode::ComputeSize && inputs.axis == axis
}

impl taffy::TraversePartialTree for GridTree<'_, '_> {
    type ChildIter<'a>
        = std::iter::Copied<std::slice::Iter<'a, NodeId>>
    where
        Self: 'a;

    fn child_ids(&self, _node_id: NodeId) -> Self::ChildIter<'_> {
        self.ids.iter().copied()
    }

    fn child_count(&self, _node_id: NodeId) -> usize {
        self.ids.len()
    }

    fn get_child_id(&self, _node_id: NodeId, index: usize) -> NodeId {
        self.ids[index]
    }
}

impl taffy::TraverseTree for GridTree<'_, '_> {}

impl taffy::LayoutPartialTree for GridTree<'_, '_> {
    type CoreContainerStyle<'a>
        = &'a taffy::Style<Atom>
    where
        Self: 'a;

    type CustomIdent = Atom;

    fn get_core_container_style(&self, _node_id: NodeId) -> &taffy::Style<Atom> {
        self.stage.container
    }

    fn resolve_calc_value(&self, calc_ptr: *const (), parent_size: f32) -> f32 {
        resolve_calc_value(calc_ptr, parent_size)
    }

    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &taffy::Layout) {
        if self.stage.mode != Mode::LayOut || self.item(node_id).stands_in.is_some() {
            return;
        }
        if !self.keeps_layouts {
            return;
        }
        if self.notes_widths {
            self.state
                .nodes
                .shared_tracks
                .note_item_width(dom_node_id(node_id), layout.size.width);
        }
        self.state.set_unrounded_layout(node_id, layout);
    }

    fn compute_child_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        let item = self.item(node_id);
        match self.sizing_output(item, inputs) {
            Some(output) => output,
            None => self.state.compute_child_layout(node_id, inputs),
        }
    }
}

impl taffy::LayoutGridContainer for GridTree<'_, '_> {
    type GridContainerStyle<'a>
        = &'a taffy::Style<Atom>
    where
        Self: 'a;

    type GridItemStyle<'a>
        = &'a taffy::Style<Atom>
    where
        Self: 'a;

    fn get_grid_container_style(&self, _node_id: NodeId) -> &taffy::Style<Atom> {
        self.stage.container
    }

    fn get_grid_child_style(&self, child_node_id: NodeId) -> &taffy::Style<Atom> {
        &self.item(child_node_id).style
    }

    fn set_detailed_grid_info(&mut self, node_id: NodeId, info: DetailedGridInfo<Atom>) {
        if self.stage.mode == Mode::LayOut && self.keeps_layouts {
            let mut own = info.clone();
            let own_items = self
                .stage
                .items
                .iter()
                .filter(|item| item.is_in_flow())
                .count();
            own.items.truncate(own_items);
            taffy::LayoutGridContainer::set_detailed_grid_info(self.state, node_id, own);
        }
        self.info = Some(info);
    }
}
