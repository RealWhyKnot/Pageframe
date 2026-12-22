use style::Atom;
use style::properties::ComputedValues;
use style::values::computed::{GridTemplateAreas, GridTemplateComponent};
use style_traits::ToCss as _;
use taffy::{AbsoluteAxis, DetailedGridInfo, DetailedGridTracksInfo};

use crate::Node;
use crate::layout::subgrid_line_names;
use crate::resolved_style::format_px;

pub(crate) fn resolved_grid_value(
    node: &Node,
    styles: &ComputedValues,
    property_name: &str,
    zoom: f32,
) -> Option<String> {
    let taffy::DetailedLayoutInfo::Grid(info) = node.element_data()?.detailed_layout_info() else {
        return None;
    };
    let grid = ResolvedGrid {
        node,
        styles,
        info,
        zoom,
    };
    match property_name {
        "grid-template-columns" => Some(grid.used_tracks(AbsoluteAxis::Horizontal)),
        "grid-template-rows" => Some(grid.used_tracks(AbsoluteAxis::Vertical)),
        _ => grid.shorthand(),
    }
}

struct ResolvedGrid<'a> {
    node: &'a Node,
    styles: &'a ComputedValues,
    info: &'a DetailedGridInfo<Atom>,
    zoom: f32,
}

impl ResolvedGrid<'_> {
    fn template(&self, axis: AbsoluteAxis) -> &GridTemplateComponent {
        let position = self.styles.get_position();
        match axis {
            AbsoluteAxis::Horizontal => &position.grid_template_columns,
            AbsoluteAxis::Vertical => &position.grid_template_rows,
        }
    }

    fn tracks(&self, axis: AbsoluteAxis) -> &DetailedGridTracksInfo<Atom> {
        match axis {
            AbsoluteAxis::Horizontal => &self.info.columns,
            AbsoluteAxis::Vertical => &self.info.rows,
        }
    }

    fn is_ignored_subgrid(&self, axis: AbsoluteAxis) -> bool {
        matches!(self.template(axis), GridTemplateComponent::Subgrid(_))
            && !self.node.subgrid_axes().has(axis)
    }

    fn used_tracks(&self, axis: AbsoluteAxis) -> String {
        let tracks = self.tracks(axis);
        let template = self.template(axis);
        if self.is_ignored_subgrid(axis) {
            return "none".to_owned();
        }
        if matches!(template, GridTemplateComponent::Subgrid(_)) {
            let lines = subgrid_line_names(template, tracks.positions.len());
            let lines = lines.iter().map(|names| line_names(names));
            return std::iter::once("subgrid".to_owned())
                .chain(lines)
                .collect::<Vec<_>>()
                .join(" ");
        }
        self.track_list(tracks)
    }

    fn track_list(&self, tracks: &DetailedGridTracksInfo<Atom>) -> String {
        if tracks.positions.is_empty() {
            return "none".to_owned();
        }
        let mut parts = Vec::new();
        for line in 0..=tracks.positions.len() {
            let names = tracks.names_for_line(line);
            if !names.is_empty() {
                parts.push(line_names(names));
            }
            if let Some(track) = tracks.positions.get(line) {
                parts.push(format_px((track.end - track.start) / self.zoom));
            }
        }
        parts.join(" ")
    }

    fn shorthand(&self) -> Option<String> {
        let axes = [AbsoluteAxis::Vertical, AbsoluteAxis::Horizontal];
        let is_none =
            |axis: AbsoluteAxis| matches!(self.template(axis), GridTemplateComponent::None);
        let has_areas = !matches!(
            self.styles.get_position().grid_template_areas,
            GridTemplateAreas::None
        );
        let differs = |axis| is_none(axis) || self.is_ignored_subgrid(axis);
        if has_areas || !axes.into_iter().any(differs) {
            return None;
        }
        let [rows, columns] = axes.map(|axis| {
            if differs(axis) {
                self.used_tracks(axis)
            } else {
                self.template(axis).to_css_string()
            }
        });
        Some(format!("{rows} / {columns}"))
    }
}

fn line_names(names: &[Atom]) -> String {
    let names: Vec<String> = names
        .iter()
        .map(|name| {
            let mut text = String::new();
            let _ = cssparser::serialize_identifier(name, &mut text);
            text
        })
        .collect();
    format!("[{}]", names.join(" "))
}
