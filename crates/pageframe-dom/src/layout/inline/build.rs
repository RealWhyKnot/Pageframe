use markup5ever::local_name;
use pageframe_traits::deep_stack::with_deep_stack;
use pageframe_traits::node_id::NodeId;
use parley::{
    FontContext, InlineBox, InlineBoxKind, LayoutContext, TreeBuilder, WhiteSpaceCollapse,
};
use style::{
    computed_values::position::T as PositionProperty,
    computed_values::white_space_collapse::T as StyloWhiteSpaceCollapse,
    properties::ComputedValues,
    servo_arc::Arc as ServoArc,
    values::{
        computed::{BoxDecorationBreak, Display, Float},
        specified::box_::{DisplayInside, DisplayOutside},
    },
};
use stylo_taffy::CopyStyleGetters;

use crate::{
    DISCLOSURE_MARKER_SPACER, NodeData,
    layout::list::DISCLOSURE_MARKER_ADVANCE_EM,
    layout::replaced::is_inline_box_element,
    layout::text_transform::{CaseTransform, TextTransformer},
    node::{ListItemLayout, ListItemLayoutPosition, Marker, TextBrush, TextLayout},
    stylo_to_parley,
};

const DISCLOSURE_MARKER_GAP_EM: f32 = 0.4;

struct InlineEdges {
    owner: u64,
    is_rtl: bool,
    has_edge_marks: bool,
    margin_start: f32,
    inset_start: f32,
    inset_end: f32,
    margin_end: f32,
    has_percent_margin: bool,
}

impl InlineEdges {
    fn has_margin_marks(&self) -> bool {
        self.has_percent_margin
            || self.margin_start.abs() >= f32::EPSILON
            || self.margin_end.abs() >= f32::EPSILON
    }

    fn has_end_mark(&self) -> bool {
        self.has_edge_marks || self.has_margin_marks()
    }
}

fn trailing_space(nodes: &crate::NodeTree, node_id: NodeId) -> Option<bool> {
    let node = &nodes[node_id];
    match &node.data {
        NodeData::Text(data) => {
            let last = data.content.chars().next_back()?;
            let wraps = node
                .parent
                .and_then(|parent| nodes[parent].primary_styles())
                .is_none_or(|style| {
                    style.clone_text_wrap_mode() == stylo_to_parley::stylo::TextWrapMode::Wrap
                });
            Some(wraps && matches!(last, ' ' | '\t' | '\n' | '\r' | '\u{c}'))
        }
        NodeData::Element(element_data) | NodeData::AnonymousBlock(element_data) => {
            let display = node.display_style()?;
            if display.is_none() {
                return None;
            }
            let is_flow = display.is_contents()
                || (display.outside() == DisplayOutside::Inline
                    && display.inside() == DisplayInside::Flow);
            let is_span = is_flow
                && !is_inline_box_element(&element_data.name.local)
                && !node.is_ruby_box()
                && element_data.name.local != local_name!("br");
            if !is_span {
                return Some(false);
            }
            node.after()
                .into_iter()
                .chain(node.children.iter().rev().copied())
                .find_map(|child| with_deep_stack(|| trailing_space(nodes, child)))
        }
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LineState {
    Closed,
    Open,
    BreakPending,
}

struct BuildState {
    width: f32,
    has_percent: bool,
    has_clone: bool,
    bidi_contexts: Vec<(&'static str, &'static str)>,
    line: LineState,
    font_origin: Option<ServoArc<ComputedValues>>,
    #[cfg(feature = "floats")]
    breaks: ForcedBreaks,
}

#[cfg(feature = "floats")]
#[derive(Default)]
struct ForcedBreaks {
    count: usize,
    clearing: Vec<crate::node::ClearBreak>,
}

fn shares_font(origin: &ComputedValues, computed: &ComputedValues) -> bool {
    let (origin, computed) = (origin.get_font(), computed.get_font());
    std::ptr::eq(origin, computed) || origin == computed
}

#[cfg(feature = "floats")]
fn break_clearance(
    nodes: &crate::NodeTree,
    id: NodeId,
    style: &ComputedValues,
) -> Option<taffy::Clear> {
    use style::values::computed::Clear;
    let is_rtl = || {
        nodes[id]
            .inline_root_ancestor()
            .and_then(crate::Node::primary_styles)
            .is_some_and(|style| {
                style.clone_direction() == style::computed_values::direction::T::Rtl
            })
    };
    match style.clone_clear() {
        Clear::None => None,
        Clear::InlineStart if is_rtl() => Some(taffy::Clear::Right),
        Clear::InlineEnd if is_rtl() => Some(taffy::Clear::Left),
        clear => Some(stylo_taffy::convert::clear(clear)),
    }
}

fn push_block_break(builder: &mut TreeBuilder<TextBrush>, state: &mut BuildState) {
    builder.push_style_modification_span(&[parley::StyleProperty::WhiteSpaceCollapse(
        WhiteSpaceCollapse::Preserve,
    )]);
    push_forced_break(builder, state, "\n");
    builder.pop_style_span();
    state.line = LineState::Closed;
}

fn open_line(builder: &mut TreeBuilder<TextBrush>, state: &mut BuildState) {
    if state.line == LineState::BreakPending {
        push_block_break(builder, state);
    }
    state.line = LineState::Open;
}

fn push_forced_break(builder: &mut TreeBuilder<TextBrush>, state: &mut BuildState, text: &str) {
    #[cfg(feature = "floats")]
    {
        state.breaks.count += 1;
    }
    for (_, close) in state.bidi_contexts.iter().rev() {
        builder.push_bidi_control(close);
    }
    builder.push_text(text);
    for (open, _) in &state.bidi_contexts {
        builder.push_bidi_control(open);
    }
}

fn push_text_with_breaks(
    builder: &mut TreeBuilder<TextBrush>,
    state: &mut BuildState,
    text: &str,
    preserves_breaks: bool,
) {
    if !preserves_breaks || state.bidi_contexts.is_empty() {
        #[cfg(feature = "floats")]
        if preserves_breaks {
            state.breaks.count += text.matches('\n').count();
        }
        builder.push_text(text);
        return;
    }
    let mut lines = text.split('\n');
    if let Some(first) = lines.next() {
        builder.push_text(first);
    }
    for line in lines {
        push_forced_break(builder, state, "\n");
        builder.push_text(line);
    }
}

fn inline_edges(
    style: &ComputedValues,
    owner: u64,
    basis: &mut BuildState,
    scale: f32,
) -> InlineEdges {
    basis.has_clone |= style.get_border().box_decoration_break == BoxDecorationBreak::Clone;
    let writing_mode = style.writing_mode;
    let start = crate::util::inline_side(
        style,
        writing_mode.inline_start_physical_side(),
        basis.width,
        scale,
    );
    let end = crate::util::inline_side(
        style,
        writing_mode.inline_end_physical_side(),
        basis.width,
        scale,
    );
    let has_percent_margin = start.has_percent_margin || end.has_percent_margin;
    basis.has_percent |= has_percent_margin || crate::util::has_percent_padding(style);
    InlineEdges {
        owner,
        is_rtl: !writing_mode.is_bidi_ltr(),
        has_edge_marks: crate::util::inline_box_paints(style),
        margin_start: start.margin,
        inset_start: start.inset,
        inset_end: end.inset,
        margin_end: end.margin,
        has_percent_margin,
    }
}

fn push_spacer(
    builder: &mut TreeBuilder<TextBrush>,
    edges: &InlineEdges,
    spacer: &str,
    width: f32,
) {
    let is_start =
        spacer == crate::util::INLINE_EDGE_START || spacer == crate::util::INLINE_MARGIN_START;
    let is_margin =
        spacer == crate::util::INLINE_MARGIN_START || spacer == crate::util::INLINE_MARGIN_END;
    let run_mark = match (is_start, is_margin) {
        (true, false) => 1.0,
        (false, false) => 2.0,
        (true, true) => 3.0,
        (false, true) => 4.0,
    };
    builder.push_style_modification_span(&[
        parley::StyleProperty::LetterSpacing(width),
        parley::StyleProperty::WordSpacing(run_mark),
        parley::StyleProperty::InlineEdge(Some(parley::InlineEdge {
            owner: edges.owner,
            is_start,
            is_rtl: edges.is_rtl,
        })),
    ]);
    if is_start {
        builder.push_text(spacer);
    } else {
        builder.push_inline_end_mark(spacer);
    }
    builder.pop_style_span();
}

fn push_margin_spacer(
    builder: &mut TreeBuilder<TextBrush>,
    edges: &InlineEdges,
    spacer: &str,
    width: f32,
) {
    if edges.has_margin_marks() {
        push_spacer(builder, edges, spacer, width);
    }
}

fn push_edge_spacer(
    builder: &mut TreeBuilder<TextBrush>,
    edges: &InlineEdges,
    spacer: &str,
    width: f32,
) {
    if edges.has_edge_marks {
        push_spacer(builder, edges, spacer, width);
    }
}

fn shows_dropdown_value(nodes: &crate::NodeTree, root: NodeId) -> bool {
    let host = match nodes[root].parent {
        Some(parent) if [nodes[parent].before(), nodes[parent].after()].contains(&Some(root)) => {
            parent
        }
        _ => root,
    };
    let select = if nodes[host]
        .data
        .is_element_with_tag_name(&local_name!("option"))
    {
        nodes[host].parent.and_then(|parent| {
            if nodes[parent]
                .data
                .is_element_with_tag_name(&local_name!("optgroup"))
            {
                nodes[parent].parent
            } else {
                Some(parent)
            }
        })
    } else {
        Some(host)
    };
    select
        .and_then(|select| nodes[select].element_data())
        .is_some_and(|element| {
            element.name.local == local_name!("select")
                && crate::select_list::select_list_rows(element).is_none()
        })
}

fn dropdown_line_height(
    font_ctx: &mut FontContext,
    computed: &ComputedValues,
    scale: f32,
) -> Option<f32> {
    let font_size = computed.slow_clone_font_size().used_size().px();
    let metrics =
        crate::font_metrics::form_control_metrics(font_ctx, computed.get_font(), font_size, scale)?;
    let text_height = (metrics.ascent.round() + metrics.descent.round()) / scale;
    Some(text_height + 2.0 * scale.floor() / scale)
}

fn push_inside_list_marker(
    builder: &mut TreeBuilder<TextBrush>,
    root_node: &crate::Node,
    parley_style: &parley::TextStyle<'static, 'static, TextBrush>,
    scale: f32,
) -> bool {
    let Some(ListItemLayout {
        marker,
        position: ListItemLayoutPosition::Inside,
        ..
    }) = root_node
        .element_data()
        .and_then(crate::ElementData::list_item_data)
    else {
        return false;
    };
    match marker {
        Marker::Symbol(symbol) => {
            let mut marker_style = parley_style.clone();
            let advance = symbol.size() + marker_style.font_size * scale;
            marker_style.letter_spacing = (advance - symbol.space_advance) / scale;
            builder.push_style_span(marker_style);
            builder.push_text(&marker.inside_text());
            builder.pop_style_span();
        }
        Marker::Char(_) => {
            let mut marker_style = parley_style.clone();
            marker_style.letter_spacing = (DISCLOSURE_MARKER_ADVANCE_EM
                + DISCLOSURE_MARKER_GAP_EM / scale)
                * marker_style.font_size;
            marker_style.upright_glyphs = parley::UprightGlyphs::None;
            builder.push_style_span(marker_style);
            builder.push_text(DISCLOSURE_MARKER_SPACER);
            builder.pop_style_span();
        }
        Marker::String(text) => builder.push_text(text),
    }
    true
}

fn resolve_root_parley_style(
    nodes: &crate::NodeTree,
    font_ctx: &mut FontContext,
    inline_context_root_node_id: NodeId,
    root_node_style: Option<&ComputedValues>,
    scale: f32,
) -> parley::TextStyle<'static, 'static, TextBrush> {
    root_node_style.map_or_else(
        || parley::TextStyle {
            white_space_collapse: WhiteSpaceCollapse::Collapse,
            ..Default::default()
        },
        |style| {
            let mut root_style = parley::TextStyle {
                vertical_align: parley::VerticalAlign::BASELINE,
                ..stylo_to_parley::style(inline_context_root_node_id, style)
            };
            if shows_dropdown_value(nodes, inline_context_root_node_id) {
                root_style.line_height = dropdown_line_height(font_ctx, style, scale).map_or(
                    parley::LineHeight::MetricsRelative(1.0),
                    parley::LineHeight::Absolute,
                );
            }
            root_style
        },
    )
}

pub(crate) fn build_inline_layout_into(
    nodes: &crate::NodeTree,
    layout_ctx: &mut LayoutContext<TextBrush>,
    font_ctx: &mut FontContext,
    text_layout: &mut TextLayout,
    scale: f32,
    inline_context_root_node_id: NodeId,
) {
    let root_node = &nodes[inline_context_root_node_id];
    let root_node_style = root_node.primary_styles().or_else(|| {
        root_node
            .parent
            .and_then(|parent_id| nodes[parent_id].primary_styles())
    });
    let font_origin = root_node_style.as_deref().cloned();
    let root_node_style = root_node_style.as_deref().map(std::ops::Deref::deref);
    let parley_style = resolve_root_parley_style(
        nodes,
        font_ctx,
        inline_context_root_node_id,
        root_node_style,
        scale,
    );

    let mut builder = layout_ctx.tree_builder(font_ctx, scale, true, &parley_style);
    builder.set_line_break_override(Some(crate::util::LINE_BREAK_OVERRIDE));
    let mut bidi_contexts = Vec::new();
    if let Some(style) = root_node_style {
        builder.set_base_direction(stylo_to_parley::base_direction(
            style.clone_direction(),
            style.clone_unicode_bidi(),
        ));
        if let Some(control) = stylo_to_parley::block_bidi_override(
            style.clone_direction(),
            style.clone_unicode_bidi(),
        ) {
            builder.push_bidi_control(control);
            bidi_contexts.push((control, "\u{202c}"));
        }
    }

    let text_transform = root_node_style.map_or(CaseTransform::NONE, CaseTransform::from_style);

    let has_inside_marker = push_inside_list_marker(&mut builder, root_node, &parley_style, scale);
    let mut text_transformer = TextTransformer::default();
    text_transformer.word_break(&builder);
    let mut state = BuildState {
        width: text_layout.percent_basis,
        has_percent: false,
        has_clone: false,
        bidi_contexts,
        line: if has_inside_marker {
            LineState::Open
        } else {
            LineState::Closed
        },
        font_origin,
        #[cfg(feature = "floats")]
        breaks: ForcedBreaks::default(),
    };

    build_inline_children_and_pseudos(
        &mut builder,
        &mut text_transformer,
        nodes,
        root_node,
        &text_transform,
        &mut state,
    );

    text_layout.text = builder.build_into(&mut text_layout.layout);
    text_layout.has_committed_lines = false;
    text_layout.content_widths = None;
    text_layout.forget_lines();
    text_layout.text.shrink_to_fit();
    text_layout.set_bidi_controls(layout_ctx.bidi_control_offsets());
    for inline_box in text_layout.layout.inline_boxes_mut() {
        if let parley::BaselineShift::Length(length) = inline_box.vertical_align.shift {
            inline_box.vertical_align.shift = parley::BaselineShift::Length(length * scale);
        }
    }
    text_layout.has_percent_edges = state.has_percent;
    text_layout.has_clone_spans = state.has_clone;
    #[cfg(feature = "floats")]
    text_layout.set_clear_breaks(state.breaks.clearing);
}

fn build_inline_children_and_pseudos(
    builder: &mut TreeBuilder<TextBrush>,
    text_transformer: &mut TextTransformer,
    nodes: &crate::NodeTree,
    node: &crate::Node,
    text_transform: &CaseTransform,
    state: &mut BuildState,
) {
    if let Some(before_id) = node.before() {
        with_deep_stack(|| {
            build_inline_layout_recursive(
                builder,
                text_transformer,
                nodes,
                before_id,
                text_transform,
                state,
            );
        });
    }
    for child_id in node.children.iter().copied() {
        with_deep_stack(|| {
            build_inline_layout_recursive(
                builder,
                text_transformer,
                nodes,
                child_id,
                text_transform,
                state,
            );
        });
    }
    if let Some(after_id) = node.after() {
        with_deep_stack(|| {
            build_inline_layout_recursive(
                builder,
                text_transformer,
                nodes,
                after_id,
                text_transform,
                state,
            );
        });
    }
}

fn build_inline_layout_recursive(
    builder: &mut TreeBuilder<TextBrush>,
    text_transformer: &mut TextTransformer,
    nodes: &crate::NodeTree,
    node_id: NodeId,
    parent_text_transform: &CaseTransform,
    state: &mut BuildState,
) {
    let node = &nodes[node_id];
    match &node.data {
        NodeData::Element(element_data) | NodeData::AnonymousBlock(element_data) => {
            build_inline_element(
                builder,
                text_transformer,
                nodes,
                node_id,
                element_data,
                state,
            );
        }
        NodeData::Text(data) => {
            build_inline_text(
                builder,
                text_transformer,
                nodes,
                node,
                &data.content,
                parent_text_transform,
                state,
            );
        }
        NodeData::Comment { .. } => {}
        NodeData::Document(_) => unreachable!(),
    }
}

fn build_inline_element(
    builder: &mut TreeBuilder<TextBrush>,
    text_transformer: &mut TextTransformer,
    nodes: &crate::NodeTree,
    node_id: NodeId,
    element_data: &crate::ElementData,
    state: &mut BuildState,
) {
    if *element_data.name.local == *"input"
        && element_data.input_type().as_deref() == Some("hidden")
    {
        return;
    }

    let node = &nodes[node_id];
    let style = node.primary_styles();
    let style = style.as_deref().map(std::ops::Deref::deref);
    let text_transform = style.map_or(CaseTransform::NONE, CaseTransform::from_style);

    let display = node.display_style().unwrap_or(Display::inline());
    let position = style.map_or(PositionProperty::Static, ComputedValues::clone_position);
    let float = style.map_or(Float::None, ComputedValues::clone_float);
    let box_kind = if position.is_absolutely_positioned() {
        InlineBoxKind::OutOfFlow
    } else if float.is_floating() {
        InlineBoxKind::CustomOutOfFlow
    } else {
        InlineBoxKind::InFlow
    };

    match (display.outside(), display.inside()) {
        (DisplayOutside::None, DisplayInside::None) => {}
        (DisplayOutside::None, DisplayInside::Contents) => {
            push_display_contents_style(builder, style);
            for child_id in node.children.iter().copied() {
                with_deep_stack(|| {
                    build_inline_layout_recursive(
                        builder,
                        text_transformer,
                        nodes,
                        child_id,
                        &text_transform,
                        state,
                    );
                });
            }
            builder.pop_style_span();
        }
        (DisplayOutside::Inline, DisplayInside::Flow) => {
            let tag_name = &element_data.name.local;
            if is_inline_box_element(tag_name) || node.is_ruby_box() {
                if box_kind == InlineBoxKind::InFlow {
                    open_line(builder, state);
                    text_transformer.word_break(builder);
                }
                builder.push_inline_box(InlineBox {
                    id: node_id.as_u64(),
                    kind: box_kind,
                    index: 0,
                    width: 0.0,
                    height: 0.0,
                    baseline: None,
                    vertical_align: node
                        .primary_styles()
                        .map_or_default(|computed| stylo_to_parley::vertical_align(&computed)),
                });
            } else if *tag_name == local_name!("br") {
                if state.line == LineState::BreakPending {
                    push_block_break(builder, state);
                }
                state.line = LineState::Closed;
                builder.push_style_modification_span(&[parley::StyleProperty::WhiteSpaceCollapse(
                    WhiteSpaceCollapse::Preserve,
                )]);
                #[cfg(feature = "floats")]
                if let Some(clear) = style.and_then(|style| break_clearance(nodes, node_id, style))
                {
                    let ordinal = state.breaks.count;
                    state
                        .breaks
                        .clearing
                        .push(crate::node::ClearBreak { ordinal, clear });
                }
                push_forced_break(builder, state, "\n");
                builder.pop_style_span();
                text_transformer.word_break(builder);
            } else {
                build_inline_flow_span(
                    builder,
                    text_transformer,
                    nodes,
                    node_id,
                    style,
                    &text_transform,
                    state,
                );
            }
        }
        (outside, _) => {
            push_atomic_inline_box(
                builder,
                text_transformer,
                node,
                node_id,
                outside,
                box_kind,
                state,
            );
        }
    }
}

fn push_display_contents_style(
    builder: &mut TreeBuilder<TextBrush>,
    style: Option<&ComputedValues>,
) {
    let whitespace = style.map(|computed| {
        [
            parley::StyleProperty::WhiteSpaceCollapse(stylo_to_parley::white_space_collapse(
                computed.clone_white_space_collapse(),
            )),
            parley::StyleProperty::TextWrapMode(stylo_to_parley::text_wrap_mode(
                computed.clone_text_wrap_mode(),
            )),
            parley::StyleProperty::TabSize(stylo_to_parley::tab_size(
                computed.get_inherited_text().tab_size,
            )),
        ]
    });
    builder.push_style_modification_span(
        whitespace
            .as_ref()
            .map_or(&[][..], |styles| styles.as_slice()),
    );
}

fn push_atomic_inline_box(
    builder: &mut TreeBuilder<TextBrush>,
    text_transformer: &mut TextTransformer,
    node: &crate::Node,
    node_id: NodeId,
    outside: DisplayOutside,
    box_kind: InlineBoxKind,
    state: &mut BuildState,
) {
    let is_block_level = outside == DisplayOutside::Block && box_kind == InlineBoxKind::InFlow;
    if is_block_level && state.line != LineState::Closed {
        push_block_break(builder, state);
    } else if box_kind == InlineBoxKind::InFlow {
        open_line(builder, state);
    }
    if box_kind == InlineBoxKind::InFlow {
        text_transformer.word_break(builder);
    }
    if is_block_level {
        state.line = LineState::BreakPending;
    }
    let vertical_align = if outside == DisplayOutside::Block {
        parley::VerticalAlign::TOP
    } else {
        node.primary_styles()
            .map_or_default(|computed| stylo_to_parley::vertical_align(&computed))
    };
    builder.push_inline_box(InlineBox {
        id: node_id.as_u64(),
        kind: box_kind,
        index: 0,
        width: 0.0,
        height: 0.0,
        baseline: None,
        vertical_align,
    });
}

fn build_inline_flow_span(
    builder: &mut TreeBuilder<TextBrush>,
    text_transformer: &mut TextTransformer,
    nodes: &crate::NodeTree,
    node_id: NodeId,
    style: Option<&ComputedValues>,
    text_transform: &CaseTransform,
    state: &mut BuildState,
) {
    let node = &nodes[node_id];
    let bidi = style.and_then(|computed| {
        stylo_to_parley::inline_bidi_controls(
            computed.clone_direction(),
            computed.clone_unicode_bidi(),
        )
    });
    if let Some((open, close)) = bidi {
        builder.push_bidi_control(open);
        state.bidi_contexts.push((open, close));
    }
    let edges = node.primary_styles().map(|computed| {
        inline_edges(
            &computed,
            node_id.as_u64(),
            state,
            node.tree().device_scale(),
        )
    });
    if let Some(edges) = &edges {
        if edges.margin_start.abs() >= f32::EPSILON || edges.inset_start.abs() >= f32::EPSILON {
            open_line(builder, state);
        }
        push_margin_spacer(
            builder,
            edges,
            crate::util::INLINE_MARGIN_START,
            edges.margin_start,
        );
    }
    let outer_font_origin = push_flow_span_style(builder, node, state);
    if let Some(edges) = &edges {
        push_edge_spacer(
            builder,
            edges,
            crate::util::INLINE_EDGE_START,
            edges.inset_start,
        );
    }

    build_inline_children_and_pseudos(
        builder,
        text_transformer,
        nodes,
        node,
        text_transform,
        state,
    );

    if let Some(edges) = &edges {
        push_edge_spacer(
            builder,
            edges,
            crate::util::INLINE_EDGE_END,
            edges.inset_end,
        );
    }
    builder.push_empty_span(node_id.as_u64());
    builder.pop_style_span();
    state.font_origin = outer_font_origin;
    if let Some(edges) = &edges {
        push_margin_spacer(
            builder,
            edges,
            crate::util::INLINE_MARGIN_END,
            edges.margin_end,
        );
    }
    if let Some((_, close)) = bidi {
        state.bidi_contexts.pop();
        builder.push_bidi_control(close);
    }
    if let Some(edges) = &edges
        && edges.has_end_mark()
        && trailing_space(nodes, node_id) == Some(true)
    {
        builder.push_style_modification_span(&[
            parley::StyleProperty::TextWrapMode(parley::TextWrapMode::Wrap),
            parley::StyleProperty::LetterSpacing(0.0),
        ]);
        builder.push_inline_end_mark(crate::util::INLINE_BREAK);
        builder.pop_style_span();
    }
}

fn push_flow_span_style(
    builder: &mut TreeBuilder<TextBrush>,
    node: &crate::Node,
    state: &mut BuildState,
) -> Option<ServoArc<ComputedValues>> {
    let Some(computed) = node.primary_styles() else {
        builder.push_style_span(parley::TextStyle {
            white_space_collapse: WhiteSpaceCollapse::Collapse,
            ..Default::default()
        });
        return state.font_origin.take();
    };
    if state
        .font_origin
        .as_deref()
        .is_some_and(|origin| shares_font(origin, &computed))
    {
        builder
            .push_style_modification_span(&stylo_to_parley::style_modification(node.id, &computed));
    } else {
        builder.push_style_span(stylo_to_parley::style(node.id, &computed));
    }
    state.font_origin.replace(ServoArc::clone(&computed))
}

fn build_inline_text(
    builder: &mut TreeBuilder<TextBrush>,
    text_transformer: &mut TextTransformer,
    nodes: &crate::NodeTree,
    node: &crate::Node,
    content: &str,
    parent_text_transform: &CaseTransform,
    state: &mut BuildState,
) {
    let in_closed_details = node.parent.is_some_and(|parent_id| {
        let parent = &nodes[parent_id];
        parent
            .data
            .is_element_with_tag_name(&local_name!("details"))
            && parent.attr(local_name!("open")).is_none()
    });
    if in_closed_details {
        return;
    }
    let collapses = node
        .parent
        .and_then(|parent_id| nodes[parent_id].primary_styles())
        .is_none_or(|style| {
            style.clone_white_space_collapse() == StyloWhiteSpaceCollapse::Collapse
        });
    if content
        .chars()
        .any(|ch| !collapses || !matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{c}'))
    {
        open_line(builder, state);
    }
    let text = text_transformer.transform(content, parent_text_transform, builder);
    let preserves_breaks = node
        .parent
        .and_then(|parent_id| nodes[parent_id].primary_styles())
        .is_some_and(|style| {
            !matches!(
                style.clone_white_space_collapse(),
                StyloWhiteSpaceCollapse::Collapse | StyloWhiteSpaceCollapse::PreserveSpaces
            )
        });
    push_text_with_breaks(builder, state, text, preserves_breaks);
}
