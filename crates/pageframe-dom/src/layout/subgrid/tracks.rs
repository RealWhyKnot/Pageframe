use std::ops::Range;

use style::Atom;
use style::values::computed::GridTemplateComponent;
use style::values::generics::grid::{LineNameListValue, RepeatCount};
use taffy::{AbsoluteAxis, DetailedGridTracksInfo, Direction, GridPlacement, Line};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Axes {
    pub(crate) columns: bool,
    pub(crate) rows: bool,
}

impl Axes {
    pub(super) fn any(self) -> bool {
        self.columns || self.rows
    }

    pub(super) fn and(self, other: Self) -> Self {
        Self {
            columns: self.columns && other.columns,
            rows: self.rows && other.rows,
        }
    }

    pub(crate) fn has(self, axis: AbsoluteAxis) -> bool {
        match axis {
            AbsoluteAxis::Horizontal => self.columns,
            AbsoluteAxis::Vertical => self.rows,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Edges {
    pub(super) start: f32,
    pub(super) end: f32,
}

impl Edges {
    pub(super) fn around(self, range: &Range<usize>, count: usize, inside: f32) -> Self {
        Self {
            start: if range.start == 0 { self.start } else { inside },
            end: if range.end >= count { self.end } else { inside },
        }
    }

    pub(super) fn plus(self, other: Self) -> Self {
        Self {
            start: self.start + other.start,
            end: self.end + other.end,
        }
    }

    pub(super) fn turned(self, is_turned: bool) -> Self {
        if is_turned {
            Self {
                start: self.end,
                end: self.start,
            }
        } else {
            self
        }
    }

    pub(super) fn left_and_right(self, direction: Direction) -> (f32, f32) {
        let sides = self.turned(direction == Direction::Rtl);
        (sides.start, sides.end)
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Area {
    pub(super) columns: Range<usize>,
    pub(super) rows: Range<usize>,
}

pub(super) fn line_index(number: u16) -> usize {
    usize::from(number.saturating_sub(1))
}

pub(super) fn shifted(
    local: &Range<usize>,
    within: &Range<usize>,
    is_reversed: bool,
) -> Range<usize> {
    if is_reversed {
        within.end.saturating_sub(local.end)..within.end.saturating_sub(local.start)
    } else {
        within.start + local.start..within.start + local.end
    }
}

pub(super) fn lines_from_first(range: &Range<usize>) -> Line<GridPlacement<Atom>> {
    let line =
        |index: usize| taffy::style_helpers::line(i16::try_from(index + 1).unwrap_or(i16::MAX));
    Line {
        start: line(range.start),
        end: line(range.end),
    }
}

pub(super) fn limit_span(placement: &mut Line<GridPlacement<Atom>>, count: Option<usize>) {
    let Some(count) = count.and_then(|count| u16::try_from(count).ok()) else {
        return;
    };
    for side in [&mut placement.start, &mut placement.end] {
        if let GridPlacement::Span(span) = side {
            *span = (*span).min(count);
        }
    }
}

pub(super) fn is_definite(placement: &Line<GridPlacement<Atom>>) -> bool {
    [&placement.start, &placement.end]
        .into_iter()
        .any(|side| matches!(side, GridPlacement::Line(_) | GridPlacement::NamedLine(..)))
}

pub(super) fn definite_lines(
    tracks: &DetailedGridTracksInfo<Atom>,
    range: &Range<usize>,
) -> Line<GridPlacement<Atom>> {
    let line = |index: usize| {
        let index = i32::try_from(index).unwrap_or(i32::MAX);
        let from_first = index - i32::from(tracks.negative_implicit_tracks);
        let number = if from_first >= 0 {
            from_first + 1
        } else {
            from_first - i32::from(tracks.explicit_tracks) - 1
        };
        taffy::style_helpers::line(i16::try_from(number).unwrap_or(i16::MAX))
    };
    Line {
        start: line(range.start),
        end: line(range.end),
    }
}

pub(super) fn clamped_to_explicit(
    tracks: &DetailedGridTracksInfo<Atom>,
    range: &Range<usize>,
    count: usize,
) -> Range<usize> {
    let leading = usize::from(tracks.negative_implicit_tracks);
    let last = count.saturating_sub(1);
    let start = range.start.saturating_sub(leading).min(last);
    let end = range.end.saturating_sub(leading).clamp(start + 1, last + 1);
    start..end
}

pub(super) struct NamedArea {
    lines: Range<usize>,
    start_name: Atom,
    end_name: Atom,
}

pub(super) fn named_areas(container: &taffy::Style<Atom>, axis: AbsoluteAxis) -> Vec<NamedArea> {
    let areas = container.grid_template_areas.as_ref();
    let areas = areas.map(|template| template.areas.iter());
    areas
        .into_iter()
        .flatten()
        .map(|area| {
            let (start, end) = match axis {
                AbsoluteAxis::Horizontal => (area.column_start, area.column_end),
                AbsoluteAxis::Vertical => (area.row_start, area.row_end),
            };
            NamedArea {
                lines: line_index(start)..line_index(end),
                start_name: Atom::from(format!("{}-start", area.name)),
                end_name: Atom::from(format!("{}-end", area.name)),
            }
        })
        .collect()
}

pub(super) struct ParentTracks<'a> {
    pub(super) tracks: &'a DetailedGridTracksInfo<Atom>,
    pub(super) range: Range<usize>,
    pub(super) is_reversed: bool,
}

impl ParentTracks<'_> {
    fn spans(&self) -> Vec<(f32, f32)> {
        let mut spans: Vec<(f32, f32)> = self
            .tracks
            .positions
            .get(self.range.clone())
            .unwrap_or_default()
            .iter()
            .map(|span| (span.start.min(span.end), span.start.max(span.end)))
            .collect();
        if self.is_reversed {
            spans.reverse();
        }
        spans
    }

    pub(super) fn length(&self) -> f32 {
        let spans = self.spans();
        let low = spans
            .iter()
            .map(|span| span.0)
            .fold(f32::INFINITY, f32::min);
        let high = spans.iter().map(|span| span.1).fold(0.0, f32::max);
        (high - low).max(0.0)
    }

    pub(super) fn first_gutter(&self) -> f32 {
        match self.spans().as_slice() {
            [first, second, ..] => gutter_between(*first, *second),
            _ => 0.0,
        }
    }

    pub(super) fn adopted_sizes(&self, gap: f32, edges: Edges) -> Vec<f32> {
        let spans = self.spans();
        let last = spans.len().saturating_sub(1);
        let half_change = |left: usize| (gap - gutter_between(spans[left], spans[left + 1])) / 2.0;
        spans
            .iter()
            .enumerate()
            .map(|(index, span)| {
                let before = if index == 0 {
                    edges.start
                } else {
                    half_change(index - 1)
                };
                let after = if index == last {
                    edges.end
                } else {
                    half_change(index)
                };
                (span.1 - span.0 - before - after).max(0.0)
            })
            .collect()
    }

    pub(super) fn names(&self, areas: &[NamedArea]) -> Vec<Vec<Atom>> {
        let mut names: Vec<Vec<Atom>> = (self.range.start..=self.range.end)
            .map(|line| self.tracks.names_for_line(line).to_vec())
            .collect();
        let leading = usize::from(self.tracks.negative_implicit_tracks);
        for area in areas {
            let start = (area.lines.start + leading).max(self.range.start);
            let end = (area.lines.end + leading).min(self.range.end);
            if start < end {
                names[start - self.range.start].push(area.start_name.clone());
                names[end - self.range.start].push(area.end_name.clone());
            }
        }
        if self.is_reversed {
            names.reverse();
        }
        names
    }
}

fn gutter_between(first: (f32, f32), second: (f32, f32)) -> f32 {
    (second.0 - first.1).max(first.0 - second.1).max(0.0)
}

pub(super) fn is_subgrid(template: &GridTemplateComponent) -> bool {
    matches!(template, GridTemplateComponent::Subgrid(_))
}

pub(super) fn add_own_names(template: &GridTemplateComponent, names: &mut [Vec<Atom>]) {
    let GridTemplateComponent::Subgrid(list) = template else {
        return;
    };
    let to_fill = names.len().saturating_sub(list.expanded_line_names_length);
    let mut lines = names.iter_mut();
    for value in &*list.line_names {
        let (sets, repeats) = match value {
            LineNameListValue::LineNames(set) => (std::slice::from_ref(set), 1),
            LineNameListValue::Repeat(repeat) => {
                let times = match repeat.count {
                    RepeatCount::Number(count) => usize::try_from(count).unwrap_or(1),
                    _ => to_fill / repeat.line_names.len().max(1),
                };
                (&*repeat.line_names, times)
            }
        };
        for _ in 0..repeats {
            for set in sets {
                let Some(line) = lines.next() else {
                    return;
                };
                line.extend(set.iter().map(|name| name.0.clone()));
            }
        }
    }
}
