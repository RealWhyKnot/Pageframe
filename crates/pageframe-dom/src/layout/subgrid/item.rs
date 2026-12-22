use style::Atom;
use style::values::computed::length::NonNegativeLengthPercentageOrNormal;
use taffy::{
    AbsoluteAxis, AlignSelf, CoreStyle as _, DetailedGridTracksInfo, Direction,
    GridContainerStyle as _, GridItemStyle as _, LengthPercentage, NodeId, Overflow,
    ResolveOrZero as _, Size,
};

use super::tracks::{Area, Axes, Edges, ParentTracks};
use crate::layout::{LayoutPassState, resolve_calc_value};
use crate::node::ComputedStyleRef;
use crate::{dom_node_id, taffy_node_id};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct AdoptedAxis {
    pub(super) count: usize,
    pub(super) sizes: Option<Vec<f32>>,
    pub(super) gap: f32,
    pub(super) names: Vec<Vec<Atom>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Adopted {
    pub(super) width: f32,
    pub(super) columns: Option<AdoptedAxis>,
    pub(super) rows: Option<AdoptedAxis>,
}

impl Adopted {
    pub(super) fn has_the_columns_of(&self, other: &Self) -> bool {
        let has_same_rows = match (&self.rows, &other.rows) {
            (Some(own), Some(others)) => own.count == others.count && own.names == others.names,
            (own, others) => own.is_none() && others.is_none(),
        };
        has_same_rows
            && self.width.to_bits() == other.width.to_bits()
            && self.columns == other.columns
    }
}

#[derive(Clone, Debug)]
pub(super) struct Item {
    pub(super) id: NodeId,
    pub(super) style: taffy::Style<Atom>,
    pub(super) subgrid: Axes,
    pub(super) own_gap: Size<Option<LengthPercentage>>,
    pub(super) area: Area,
    pub(super) stands_in: Option<StandIn>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StandIn {
    Edge,
    Content(AbsoluteAxis),
}

impl Item {
    pub(super) fn is_in_flow(&self) -> bool {
        self.stands_in.is_none()
            && self.style.display != taffy::Display::None
            && !self.style.position.is_out_of_flow()
    }

    pub(super) fn is_subgrid(&self) -> bool {
        self.subgrid.any() && self.is_in_flow()
    }

    pub(super) fn columns_of<'a>(
        &self,
        tracks: &'a DetailedGridTracksInfo<Atom>,
        container: &taffy::Style<Atom>,
    ) -> ParentTracks<'a> {
        ParentTracks {
            tracks,
            range: self.area.columns.clone(),
            is_reversed: container.direction != self.style.direction,
        }
    }

    pub(super) fn rows_of<'a>(&self, tracks: &'a DetailedGridTracksInfo<Atom>) -> ParentTracks<'a> {
        ParentTracks {
            tracks,
            range: self.area.rows.clone(),
            is_reversed: false,
        }
    }

    pub(super) fn fills_its_columns(&self, container: &taffy::Style<Atom>) -> bool {
        let alignment = self.style.justify_self.unwrap_or(container.justify_items);
        self.style.size.width.is_auto()
            && (alignment == AlignSelf::STRETCH || alignment == AlignSelf::NORMAL)
            && !self.style.margin.left.is_auto()
            && !self.style.margin.right.is_auto()
    }
}

fn owned_style(style: stylo_taffy::TaffyStyloStyle<ComputedStyleRef<'_>>) -> taffy::Style<Atom> {
    let used = taffy::Style {
        direction: style.direction(),
        overflow: style.overflow(),
        scrollbar_width: style.scrollbar_width(),
        contain: style.contain(),
        box_sizing: style.box_sizing(),
        position: style.position(),
        inset: style.inset(),
        size: style.size(),
        min_size: style.min_size(),
        max_size: style.max_size(),
        aspect_ratio: style.aspect_ratio(),
        margin: style.margin(),
        padding: style.padding(),
        border: style.border(),
        align_self: taffy::GridItemStyle::align_self(&style),
        justify_self: taffy::GridItemStyle::justify_self(&style),
        align_items: taffy::GridContainerStyle::align_items(&style),
        justify_items: style.justify_items(),
        align_content: taffy::GridContainerStyle::align_content(&style),
        justify_content: taffy::GridContainerStyle::justify_content(&style),
        gap: taffy::GridContainerStyle::gap(&style),
        grid_row: style.grid_row(),
        grid_column: style.grid_column(),
        ..taffy::Style::default()
    };
    let is_containing_block = style.is_containing_block().absolute;
    let converted = taffy::Style::from(style);
    let position = if is_containing_block && !used.position.is_positioned() {
        taffy::Position::Relative
    } else {
        used.position
    };
    taffy::Style {
        position,
        display: converted.display,
        item_is_table: converted.item_is_table,
        item_is_replaced: converted.item_is_replaced,
        item_is_compressible_replaced: converted.item_is_compressible_replaced,
        grid_template_rows: converted.grid_template_rows,
        grid_template_columns: converted.grid_template_columns,
        grid_template_row_names: converted.grid_template_row_names,
        grid_template_column_names: converted.grid_template_column_names,
        grid_template_areas: converted.grid_template_areas,
        grid_auto_rows: converted.grid_auto_rows,
        grid_auto_columns: converted.grid_auto_columns,
        grid_auto_flow: converted.grid_auto_flow,
        ..used
    }
}

pub(super) struct SubgridFrame {
    pub(super) left: f32,
    pub(super) right: f32,
    pub(super) top: f32,
    pub(super) bottom: f32,
}

impl SubgridFrame {
    pub(super) fn of(style: &taffy::Style<Atom>, width: Option<f32>) -> Self {
        let padding = style.padding.resolve_or_zero(width, resolve_calc_value);
        let border = style.border.resolve_or_zero(width, resolve_calc_value);
        let margin = style.margin.resolve_or_zero(width, resolve_calc_value);
        let bar = |overflow: Overflow| {
            if overflow == Overflow::Scroll {
                style.scrollbar_width
            } else {
                0.0
            }
        };
        let is_rtl = style.direction == Direction::Rtl;
        let block_bar = bar(style.overflow.y);
        let sides = padding + border + margin;
        Self {
            left: sides.left + if is_rtl { block_bar } else { 0.0 },
            right: sides.right + if is_rtl { 0.0 } else { block_bar },
            top: sides.top,
            bottom: sides.bottom + bar(style.overflow.x),
        }
    }

    pub(super) fn columns(&self, direction: Direction) -> Edges {
        Edges {
            start: self.left,
            end: self.right,
        }
        .turned(direction == Direction::Rtl)
    }

    pub(super) fn inner_width(&self, width: f32) -> f32 {
        (width - self.left - self.right).max(0.0)
    }

    pub(super) fn rows(&self) -> Edges {
        Edges {
            start: self.top,
            end: self.bottom,
        }
    }
}

pub(super) fn stretch_over_its_tracks(style: &mut taffy::Style<Atom>, axes: Axes) {
    if axes.columns {
        style.size.width = taffy::style_helpers::auto();
        style.min_size.width = taffy::style_helpers::auto();
        style.max_size.width = taffy::style_helpers::auto();
        style.justify_self = Some(AlignSelf::STRETCH);
    }
    if axes.rows {
        style.size.height = taffy::style_helpers::auto();
        style.min_size.height = taffy::style_helpers::auto();
        style.max_size.height = taffy::style_helpers::auto();
        style.align_self = Some(AlignSelf::STRETCH);
    }
    if axes.any() {
        style.aspect_ratio = None;
    }
}

pub(super) fn with_adopted_tracks(style: &mut taffy::Style<Atom>, adopted: &Adopted) {
    let tracks = |axis: &AdoptedAxis| match &axis.sizes {
        Some(sizes) => sizes
            .iter()
            .map(|&size| taffy::GridTemplateComponent::Single(taffy::style_helpers::length(size)))
            .collect(),
        None => {
            vec![taffy::GridTemplateComponent::Single(taffy::style_helpers::auto()); axis.count]
        }
    };
    if let Some(axis) = &adopted.columns {
        style.grid_template_columns = tracks(axis);
        style.grid_template_column_names.clone_from(&axis.names);
        style.gap.width = taffy::style_helpers::length(axis.gap);
        style.justify_content = taffy::JustifyContent::START;
    }
    if let Some(axis) = &adopted.rows {
        style.grid_template_rows = tracks(axis);
        style.grid_template_row_names.clone_from(&axis.names);
        style.gap.height = taffy::style_helpers::length(axis.gap);
        style.align_content = taffy::AlignContent::START;
    }
}

fn is_normal(gap: &NonNegativeLengthPercentageOrNormal) -> bool {
    matches!(gap, NonNegativeLengthPercentageOrNormal::Normal)
}

impl LayoutPassState<'_> {
    pub(super) fn grid_container_style(&self, node_id: NodeId) -> taffy::Style<Atom> {
        owned_style(taffy::LayoutPartialTree::get_core_container_style(
            self, node_id,
        ))
    }

    pub(super) fn grid_items(&self, node_id: NodeId) -> Vec<Item> {
        let children = self.nodes[dom_node_id(node_id)].layout_children();
        children
            .unwrap_or_default()
            .iter()
            .map(|&child| {
                let node = &self.nodes[child];
                let subgrid = self.subgrid_axes(child);
                let style = owned_style(self.child_layout_style(node));
                let mut own_gap = Size {
                    width: None,
                    height: None,
                };
                if let Some(computed) = node.primary_styles().filter(|_| subgrid.any()) {
                    let position = computed.get_position();
                    own_gap = Size {
                        width: (!is_normal(&position.column_gap)).then_some(style.gap.width),
                        height: (!is_normal(&position.row_gap)).then_some(style.gap.height),
                    };
                }
                Item {
                    id: taffy_node_id(child),
                    style,
                    subgrid,
                    own_gap,
                    area: Area::default(),
                    stands_in: None,
                }
            })
            .collect()
    }
}
