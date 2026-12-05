// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use num_traits::ToPrimitive as _;
use vello_common::filter_effects::FilterPrimitive;

use crate::{
    Filter,
    filters::{EdgeMode, FilterEffect},
};

pub(super) fn convert_filter(filter: &Filter) -> Option<vello_common::filter_effects::Filter> {
    let nodes = filter.nodes();
    let first = nodes.first()?;
    let primitive = convert_filter_effect(&first.effect)?;
    Some(vello_common::filter_effects::Filter::from_primitive(
        primitive,
    ))
}

fn convert_filter_effect(effect: &FilterEffect) -> Option<FilterPrimitive> {
    Some(match effect {
        FilterEffect::Flood(color) => FilterPrimitive::Flood { color: *color },
        FilterEffect::GaussianBlur(blur) => FilterPrimitive::GaussianBlur {
            std_deviation: blur.std_deviation,
            edge_mode: convert_edge_mode(blur.edge_mode),
        },
        FilterEffect::DropShadow(shadow) => FilterPrimitive::DropShadow {
            dx: shadow.dx,
            dy: shadow.dy,
            std_deviation: shadow.std_deviation,
            color: shadow.color,
            edge_mode: convert_edge_mode(shadow.edge_mode),
        },
        FilterEffect::Offset(offset) => FilterPrimitive::Offset {
            dx: offset.x.to_f32().unwrap_or(0.0),
            dy: offset.y.to_f32().unwrap_or(0.0),
        },
        FilterEffect::ColorMatrix(matrix) => FilterPrimitive::ColorMatrix { matrix: matrix.0 },
        FilterEffect::Blend(mode) => FilterPrimitive::Blend { mode: *mode },
        FilterEffect::ComponentTransfer(_)
        | FilterEffect::Composite(_)
        | FilterEffect::Morphology(_)
        | FilterEffect::ConvolveMatrix(_)
        | FilterEffect::Turbulence(_)
        | FilterEffect::DisplacementMap(_)
        | FilterEffect::Image(_)
        | FilterEffect::Tile
        | FilterEffect::DiffuseLighting(_)
        | FilterEffect::SpecularLighting(_) => return None,
    })
}

const fn convert_edge_mode(edge_mode: EdgeMode) -> vello_common::filter_effects::EdgeMode {
    match edge_mode {
        EdgeMode::Duplicate => vello_common::filter_effects::EdgeMode::Duplicate,
        EdgeMode::Wrap => vello_common::filter_effects::EdgeMode::Wrap,
        EdgeMode::Mirror => vello_common::filter_effects::EdgeMode::Mirror,
        EdgeMode::None => vello_common::filter_effects::EdgeMode::None,
    }
}
