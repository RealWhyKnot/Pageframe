use std::ops::Range;

use style::Atom;
use taffy::{
    AbsoluteAxis, AlignSelf, AvailableSpace, DetailedGridInfo, LayoutInput, Line, RequestedAxis,
    ResolveOrZero as _, RunMode, Size, SizingMode,
};

use super::GridRun;
use super::item::{Item, StandIn, SubgridFrame};
use super::tracks::{Area, Axes, Edges, ParentTracks, definite_lines, lines_from_first, shifted};
use crate::layout::{LayoutPassState, resolve_calc_value};

struct Scope {
    area: Area,
    axes: Axes,
    columns: Edges,
    rows: Edges,
    inner_width: Option<f32>,
    is_reversed: bool,
}

impl Scope {
    fn area_of(&self, local: &Area) -> Area {
        Area {
            columns: if self.axes.columns {
                shifted(&local.columns, &self.area.columns, self.is_reversed)
            } else {
                self.area.columns.clone()
            },
            rows: if self.axes.rows {
                shifted(&local.rows, &self.area.rows, false)
            } else {
                self.area.rows.clone()
            },
        }
    }

    fn edges(&self, axis: AbsoluteAxis) -> Edges {
        match axis {
            AbsoluteAxis::Horizontal => self.columns,
            AbsoluteAxis::Vertical => self.rows,
        }
    }
}

#[derive(Default)]
struct StandIns {
    contents: Vec<Item>,
    edges: Vec<(Range<usize>, f32, Item)>,
}

impl StandIns {
    fn widen_edge(&mut self, outer: &Outer<'_>, subgrid: &Item, area: &Area, edges: Edges) {
        let tracks = match outer.axis {
            AbsoluteAxis::Horizontal => &area.columns,
            AbsoluteAxis::Vertical => &area.rows,
        };
        let length = edges.start + edges.end;
        let known = self.edges.iter().rposition(|edge| edge.0 == *tracks);
        if known.is_some_and(|index| self.edges[index].1 >= length) {
            return;
        }
        let item = outer.stand_in(
            subgrid,
            taffy::Style::default(),
            area,
            edges,
            subgrid.style.direction,
            StandIn::Edge,
        );
        let edge = (tracks.clone(), length, item);
        match known {
            Some(index) => self.edges[index] = edge,
            None => self.edges.push(edge),
        }
    }
}

struct Outer<'a> {
    run: &'a GridRun,
    axis: AbsoluteAxis,
    sized: Option<&'a DetailedGridInfo<Atom>>,
}

impl Outer<'_> {
    fn width_of(&self, columns: &Range<usize>) -> Option<f32> {
        self.sized.map(|sized| {
            ParentTracks {
                tracks: &sized.columns,
                range: columns.clone(),
                is_reversed: false,
            }
            .length()
        })
    }

    fn stand_in(
        &self,
        item: &Item,
        mut style: taffy::Style<Atom>,
        area: &Area,
        edges: Edges,
        direction: taffy::Direction,
        stands_in: StandIn,
    ) -> Item {
        let placed = self.run.placed();
        style.grid_column = definite_lines(&placed.columns, &area.columns);
        style.grid_row = match self.axis {
            AbsoluteAxis::Horizontal => lines_from_first(&(0..1)),
            AbsoluteAxis::Vertical => definite_lines(&placed.rows, &area.rows),
        };
        keep_only(&mut style, self.axis);
        let added = match self.axis {
            AbsoluteAxis::Horizontal => {
                let (left, right) = edges.left_and_right(direction);
                taffy::Rect {
                    left,
                    right,
                    top: 0.0,
                    bottom: 0.0,
                }
            }
            AbsoluteAxis::Vertical => taffy::Rect {
                left: 0.0,
                right: 0.0,
                top: edges.start,
                bottom: edges.end,
            },
        };
        style.margin = added.map(taffy::style_helpers::length);
        Item {
            style,
            subgrid: Axes::default(),
            stands_in: Some(stands_in),
            ..item.clone()
        }
    }

    fn edge_stand_ins(&self, subgrid: &Item, scope: &Scope, stand_ins: &mut StandIns) {
        let local = Area {
            columns: 0..subgrid.area.columns.len(),
            rows: 0..subgrid.area.rows.len(),
        };
        let edges = scope.edges(self.axis);
        let count = match self.axis {
            AbsoluteAxis::Horizontal => local.columns.len(),
            AbsoluteAxis::Vertical => local.rows.len(),
        };
        let last = count.saturating_sub(1);
        let sides = if last == 0 {
            vec![(0..1, edges)]
        } else {
            let (start, end) = (edges.start, edges.end);
            vec![
                (0..1, Edges { start, end: 0.0 }),
                (last..count, Edges { start: 0.0, end }),
            ]
        };
        for (track, edges) in sides {
            if edges.start + edges.end <= 0.0 {
                continue;
            }
            let mut at_edge = local.clone();
            match self.axis {
                AbsoluteAxis::Horizontal => at_edge.columns = track,
                AbsoluteAxis::Vertical => at_edge.rows = track,
            }
            let area = scope.area_of(&at_edge);
            stand_ins.widen_edge(self, subgrid, &area, edges);
        }
    }
}

impl LayoutPassState<'_> {
    pub(super) fn column_stand_ins(&mut self, run: &GridRun) -> Vec<Item> {
        self.stand_ins(run, AbsoluteAxis::Horizontal, None)
    }

    pub(super) fn row_stand_ins(
        &mut self,
        run: &GridRun,
        sized: &DetailedGridInfo<Atom>,
    ) -> Vec<Item> {
        self.stand_ins(run, AbsoluteAxis::Vertical, Some(sized))
    }

    fn stand_ins(
        &mut self,
        run: &GridRun,
        axis: AbsoluteAxis,
        sized: Option<&DetailedGridInfo<Atom>>,
    ) -> Vec<Item> {
        let mut stand_ins = StandIns::default();
        let outer = Outer { run, axis, sized };
        let subgrids = run.items.iter().filter(|item| item.is_subgrid());
        for item in subgrids.filter(|item| item.subgrid.has(axis)) {
            let width = outer.width_of(&item.area.columns);
            let frame = SubgridFrame::of(&item.style, width);
            let scope = Scope {
                area: item.area.clone(),
                axes: item.subgrid,
                columns: frame.columns(item.style.direction),
                rows: frame.rows(),
                inner_width: width.map(|width| frame.inner_width(width)),
                is_reversed: run.container.direction != item.style.direction,
            };
            self.stand_in_for_items_of(&outer, run, item, &scope, &mut stand_ins);
        }
        let StandIns {
            mut contents,
            edges,
        } = stand_ins;
        contents.extend(edges.into_iter().map(|(_, _, item)| item));
        contents
    }

    fn stand_in_for_items_of(
        &mut self,
        outer: &Outer<'_>,
        parent: &GridRun,
        subgrid: &Item,
        scope: &Scope,
        stand_ins: &mut StandIns,
    ) {
        outer.edge_stand_ins(subgrid, scope, stand_ins);
        let adopted = self.unsized_tracks(parent, subgrid, scope.inner_width);
        let own = self.placed_grid(subgrid.id, Some(&adopted), placing_inputs());
        let inside = half_gap_change(&own.container, &outer.run.container, scope.inner_width);
        let direction = own.container.direction;
        let counts = (subgrid.area.columns.len(), subgrid.area.rows.len());
        for item in own.items.iter().filter(|item| item.is_in_flow()) {
            let area = scope.area_of(&item.area);
            let columns = scope
                .columns
                .around(&item.area.columns, counts.0, inside.width);
            let rows = scope.rows.around(&item.area.rows, counts.1, inside.height);
            let width = if scope.axes.columns {
                let tracks = outer.width_of(&area.columns);
                tracks.map(|tracks| (tracks - columns.start - columns.end).max(0.0))
            } else {
                scope.inner_width
            };
            let has_turned = direction != item.style.direction;
            let frame = SubgridFrame::of(&item.style, width);
            let inner = Scope {
                area,
                axes: scope.axes.and(item.subgrid),
                columns: columns
                    .turned(has_turned)
                    .plus(frame.columns(item.style.direction)),
                rows: rows.plus(frame.rows()),
                inner_width: width.map(|width| frame.inner_width(width)),
                is_reversed: scope.is_reversed != has_turned,
            };
            if inner.axes.has(outer.axis) {
                self.stand_in_for_items_of(outer, &own, item, &inner, stand_ins);
                continue;
            }
            let margin = item.style.margin.resolve_or_zero(width, resolve_calc_value);
            let edges = match outer.axis {
                AbsoluteAxis::Horizontal => {
                    let is_rtl = direction == taffy::Direction::Rtl;
                    let start = margin.left;
                    let end = margin.right;
                    columns.plus(Edges { start, end }.turned(is_rtl))
                }
                AbsoluteAxis::Vertical => rows.plus(Edges {
                    start: margin.top,
                    end: margin.bottom,
                }),
            };
            stand_ins.contents.push(outer.stand_in(
                item,
                item.style.clone(),
                &inner.area,
                edges,
                direction,
                StandIn::Content(outer.axis),
            ));
        }
    }
}

fn half_gap_change(
    own: &taffy::Style<Atom>,
    outer: &taffy::Style<Atom>,
    width: Option<f32>,
) -> Size<f32> {
    let gap = |style: &taffy::Style<Atom>| {
        let basis = Size {
            width,
            height: None,
        };
        style.gap.resolve_or_zero(basis, resolve_calc_value)
    };
    let (own, outer) = (gap(own), gap(outer));
    Size {
        width: (own.width - outer.width) / 2.0,
        height: (own.height - outer.height) / 2.0,
    }
}

fn placing_inputs() -> LayoutInput {
    LayoutInput {
        known_dimensions: Size::NONE,
        known_dimensions_are_definite: Size {
            width: true,
            height: true,
        },
        parent_size: Size::NONE,
        available_space: Size {
            width: AvailableSpace::MaxContent,
            height: AvailableSpace::MaxContent,
        },
        sizing_mode: SizingMode::InherentSize,
        axis: RequestedAxis::Both,
        run_mode: RunMode::PerformLayout,
        vertical_margins_are_collapsible: Line::FALSE,
    }
}

fn keep_only(style: &mut taffy::Style<Atom>, axis: AbsoluteAxis) {
    let none = taffy::style_helpers::length(0.0);
    style.display = taffy::Display::Block;
    style.position = taffy::Position::Static;
    style.aspect_ratio = None;
    style.size = Size {
        width: taffy::style_helpers::auto(),
        height: taffy::style_helpers::auto(),
    };
    style.max_size = Size {
        width: taffy::style_helpers::auto(),
        height: taffy::style_helpers::auto(),
    };
    style.align_self = Some(AlignSelf::START);
    style.justify_self = Some(AlignSelf::START);
    match axis {
        AbsoluteAxis::Horizontal => {
            style.min_size.height = taffy::style_helpers::length(0.0);
            (style.padding.top, style.padding.bottom) = (none, none);
            (style.border.top, style.border.bottom) = (none, none);
        }
        AbsoluteAxis::Vertical => {
            style.min_size.width = taffy::style_helpers::length(0.0);
            (style.padding.left, style.padding.right) = (none, none);
            (style.border.left, style.border.right) = (none, none);
        }
    }
}
