use crate::layout::resolve_calc_value;
use crate::node::{Node, SpecialElementData};
use markup5ever::local_name;
use parley::AlignmentOptions;
use stylo_taffy::CopyStyleGetters;
use taffy::prelude::TaffyAuto;
use taffy::{
    CoreStyle, LayoutInput, LayoutOutput, MaybeResolve, ResolveOrZero, RunMode, Size,
    compute_leaf_layout,
};

pub(crate) fn layout(node: &mut Node, inputs: LayoutInput) -> LayoutOutput {
    let Some(element) = node.element_data_mut() else {
        return LayoutOutput::HIDDEN;
    };
    if !matches!(element.special_data, SpecialElementData::ImageFallback(_)) {
        return LayoutOutput::HIDDEN;
    }
    let SpecialElementData::ImageFallback(mut fallback) = element.special_data.take() else {
        return LayoutOutput::HIDDEN;
    };
    let committed = (inputs.run_mode == RunMode::ComputeSize
        && fallback.layout.has_committed_lines)
        .then(|| (fallback.inset, fallback.layout.clone()));
    let output = layout_fallback(node, &mut fallback, inputs);
    if let Some((inset, layout)) = committed {
        fallback.inset = inset;
        fallback.layout = layout;
    } else if inputs.run_mode == RunMode::PerformLayout {
        fallback.layout.has_committed_lines = true;
    }
    if let Some(element) = node.element_data_mut() {
        element.special_data = SpecialElementData::ImageFallback(fallback);
    }
    output
}

fn layout_fallback(
    node: &Node,
    fallback: &mut crate::node::ImageFallback,
    mut inputs: LayoutInput,
) -> LayoutOutput {
    let element = node
        .element_data()
        .expect("image fallback node must be an element");
    let scale = fallback.layout.layout.scale();
    let source = element.attr(local_name!("src"));
    let has_source = source.is_some();
    let has_alt = element
        .attr(local_name!("alt"))
        .is_some_and(|alt| !alt.is_empty());
    let missing_source = source.is_none();
    let mut style = fallback_taffy_style(node);
    let inline = node
        .display_style()
        .is_some_and(|display| display.is_inline_flow());
    let both = !style.size.width.is_auto() && !style.size.height.is_auto();
    if !fallback.quirks && !fallback.loading && inline && (has_alt || (has_source && !both)) {
        style.size = Size::AUTO;
        style.aspect_ratio = None;
        inputs.known_dimensions = Size::NONE;
    }
    let specified = style
        .size()
        .maybe_resolve(inputs.parent_size, resolve_calc_value);
    let sized = specified.width.is_some() || specified.height.is_some();
    let square = fallback.quirks && sized && (has_source || has_alt);
    let block = node.display_style().is_some_and(|display| {
        display.outside() == style::values::specified::box_::DisplayOutside::Block
    });
    let alignment = node
        .primary_styles()
        .map_or(parley::Alignment::Start, |styles| {
            crate::stylo_to_parley::text_align(styles.clone_text_align())
        });
    let framed = if fallback.quirks {
        sized
    } else {
        !has_alt && specified.width.is_some() && specified.height.is_some()
    };
    fallback.inset = if framed && !fallback.loading {
        2.0
    } else {
        0.0
    };
    let inset = fallback.inset * 2.0;
    let max_content = fallback.layout.content_widths().max;
    let natural = if fallback.loading {
        0.0
    } else {
        max_content / scale
    };
    let pb = style
        .padding()
        .resolve_or_zero(inputs.parent_size.width, resolve_calc_value)
        + style
            .border()
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
    let mut output = compute_leaf_layout(inputs, &style, resolve_calc_value, |known, available| {
        measure_fallback_size(
            fallback,
            known,
            available,
            specified,
            &FallbackSizing {
                scale,
                inset,
                max_content,
                natural,
                square,
                fill_available_width: block && (!missing_source || has_alt),
                has_alt,
            },
        )
    });
    let content_width = (output.size.width - pb.horizontal_axis_sum() - inset).max(0.0);
    finalize_fallback_lines(
        fallback,
        &mut output,
        &FallbackLineParams {
            content_width,
            scale,
            max_content,
            alignment,
            pb,
            has_source,
            has_alt,
            sized,
        },
    );
    output
}

struct FallbackLineParams {
    content_width: f32,
    scale: f32,
    max_content: f32,
    alignment: parley::Alignment,
    pb: taffy::Rect<f32>,
    has_source: bool,
    has_alt: bool,
    sized: bool,
}

fn finalize_fallback_lines(
    fallback: &mut crate::node::ImageFallback,
    output: &mut LayoutOutput,
    params: &FallbackLineParams,
) {
    fallback.layout.layout.break_all_lines(Some(line_width(
        params.content_width,
        params.scale,
        params.max_content,
    )));
    fallback
        .layout
        .layout
        .align(params.alignment, AlignmentOptions::default());
    if params.has_alt && !(params.sized && fallback.quirks) {
        output.baselines.first = fallback
            .layout
            .layout
            .lines()
            .last()
            .map(|line| params.pb.top + line.metrics().baseline / params.scale);
        output.baselines.last = output.baselines.first;
    } else if fallback.inset != 0.0 && (params.has_source || params.has_alt) {
        output.baselines.first = Some(output.size.height - params.pb.bottom);
        output.baselines.last = output.baselines.first;
    }
}

fn fallback_taffy_style(node: &Node) -> taffy::Style {
    let source_style = node.layout_style();
    taffy::Style {
        size: source_style.size(),
        min_size: source_style.min_size(),
        max_size: source_style.max_size(),
        padding: source_style.padding(),
        border: source_style.border(),
        margin: source_style.margin(),
        box_sizing: source_style.box_sizing(),
        aspect_ratio: source_style.aspect_ratio(),
        overflow: source_style.overflow(),
        ..Default::default()
    }
}

struct FallbackSizing {
    scale: f32,
    inset: f32,
    max_content: f32,
    natural: f32,
    square: bool,
    fill_available_width: bool,
    has_alt: bool,
}

fn measure_fallback_size(
    fallback: &mut crate::node::ImageFallback,
    known: Size<Option<f32>>,
    available: Size<taffy::AvailableSpace>,
    specified: Size<Option<f32>>,
    sizing: &FallbackSizing,
) -> Size<f32> {
    let known = Size {
        width: known.width.or(specified.width),
        height: known.height.or(specified.height),
    };
    let width = known.width.unwrap_or_else(|| {
        if sizing.square {
            known.height.unwrap_or(sizing.natural + sizing.inset)
        } else if sizing.fill_available_width {
            available.width.into_option().unwrap_or(sizing.natural)
        } else {
            sizing
                .natural
                .min(available.width.into_option().unwrap_or(sizing.natural))
        }
    });
    fallback.layout.layout.break_all_lines(Some(line_width(
        (width - sizing.inset).max(0.0),
        sizing.scale,
        sizing.max_content,
    )));
    let height = known.height.unwrap_or_else(|| {
        if sizing.square {
            width
        } else if fallback.loading || sizing.natural == 0.0 {
            0.0
        } else if !sizing.has_alt {
            16.0
        } else {
            fallback.layout.layout.height() / sizing.scale + sizing.inset
        }
    });
    Size { width, height }
}

fn line_width(css_width: f32, scale: f32, max_content: f32) -> f32 {
    let device = css_width * scale;
    let fit = device.max(max_content);
    let rounding_error = fit.abs() * 8.0 * f32::EPSILON;
    if (max_content - device).abs() <= rounding_error {
        fit + rounding_error
    } else {
        device
    }
}

pub(crate) fn prepare(doc: &mut crate::BaseDocument, node_id: crate::NodeId) {
    let node = &doc.nodes[node_id];
    let Some(element) = node.element_data() else {
        return;
    };
    let SpecialElementData::ImageFallback(fallback) = &element.special_data else {
        return;
    };
    let mut text_style = node
        .primary_styles()
        .map_or_default(|styles| crate::stylo_to_parley::style(node_id, &styles));
    text_style.vertical_align = parley::VerticalAlign::BASELINE;
    let alt = element.attr(local_name!("alt"));
    let size = node.layout_style().size();
    let framed = if doc.in_quirks_mode {
        !size.width.is_auto() || !size.height.is_auto()
    } else {
        !size.width.is_auto() && !size.height.is_auto()
    };
    let source = element.attr(local_name!("src"));
    let icon = !fallback.loading
        && match alt {
            Some(alt) if !alt.is_empty() => true,
            Some(_) => framed && source.is_some(),
            None => source.is_some_and(|src| framed || !src.is_empty()),
        };
    let text = if fallback.loading {
        ""
    } else {
        alt.unwrap_or("")
    }
    .to_owned();
    let scale = doc.viewport.scale();
    let mut layout = crate::node::TextLayout::new();
    let Ok(mut fonts) = doc.font_ctx.lock() else {
        return;
    };
    let mut root_style = text_style.clone();
    root_style.font_size = 0.0;
    root_style.line_height = parley::LineHeight::Absolute(0.0);
    let mut builder = doc
        .layout_ctx
        .tree_builder(&mut fonts, scale, true, &root_style);
    builder.set_line_break_override(Some(crate::util::LINE_BREAK_OVERRIDE));
    if icon {
        builder.push_inline_box(parley::InlineBox {
            id: node_id.as_u64(),
            kind: parley::InlineBoxKind::InFlow,
            index: 0,
            width: 16.0 * scale,
            height: 16.0 * scale,
            baseline: Some(16.0 * scale),
            vertical_align: parley::VerticalAlign::TOP,
        });
    }
    builder.push_style_span(text_style);
    builder.push_text(&text);
    builder.pop_style_span();
    layout.text = builder.build_into(&mut layout.layout);
    drop(fonts);
    if let Some(element) = doc.nodes[node_id].element_data_mut()
        && let SpecialElementData::ImageFallback(fallback) = &mut element.special_data
    {
        fallback.layout = layout;
        fallback.quirks = doc.in_quirks_mode;
    }
}
