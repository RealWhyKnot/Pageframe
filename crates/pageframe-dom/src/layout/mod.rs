//! Enable the dom to lay itself out using taffy
//!
//! In servo, style and layout happen together during traversal
//! However, in Pageframe, we do a style pass then a layout pass.
//! This is slower, yes, but happens fast enough that it's not a huge issue.

use crate::node::{
    ComputedStyleRef, ImageData, ListItemLayoutPosition, NodeData, SpecialElementData,
};
use crate::{document::BaseDocument, dom_node_id, node::Node, taffy_node_id};
use markup5ever::{LocalName, local_name};
use pageframe_traits::deep_stack::with_deep_stack;
use std::collections::HashSet;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use style::Atom;
use style::values::computed::CSSPixelLength;
use style::values::computed::length_percentage::CalcLengthPercentage;
use style::values::computed::{Appearance, Contain, ContainerType};
use style::values::generics::length::GenericMaxSize;
use stylo_taffy::CopyStyleGetters;
use stylo_taffy::TaffyStyloStyle;
use taffy::{
    AxisStaticEdge, AxisStaticPosition, BlockContext, CoreStyle as _, DetailedLayoutInfo,
    FlexDirection, LayoutContainingBlock, LayoutPartialTree, MaybeMath as _, NodeId, OofCandidate,
    ResolveOrZero, RoundTree, RunMode, TraversePartialTree, TraverseTree, compute_block_layout,
    compute_cached_layout, compute_grid_layout, compute_leaf_layout, compute_oof_layout,
    prelude::*,
};

mod aspect_ratio;
mod auto_scrollbar;
pub(crate) mod boundary;
pub(crate) mod cache;
pub(crate) mod construct;
mod control_fit;
pub(crate) mod counter_style;
pub(crate) mod damage;
pub(crate) mod date_field;
pub(crate) mod fieldset;
mod flex_fit;
mod flex_row_items;
pub(crate) mod generated_content;
pub(crate) mod image_fallback;
pub(crate) mod inline;
mod intrinsic_bounds;
pub(crate) use auto_scrollbar::auto_scrollbars;
pub(crate) use control_fit::may_shape_block_box;
pub(crate) use intrinsic_bounds::has_limit_keywords;
pub(crate) use subgrid::{SharedTracks, has_subgrid_axis, subgrid_line_names};
mod keyword_limits;
pub(crate) mod line_clamp;
pub(crate) mod list;
pub(crate) mod multicol;
pub(crate) mod paint_tree;
mod positioned_height;
pub(crate) mod replaced;
pub(crate) mod round;
pub(crate) mod ruby;
mod shared_floats;
pub(crate) mod skipped_contents;
mod speculative;
mod subgrid;
pub(crate) mod table;
mod table_parts;
mod table_strays;
pub(crate) mod text_transform;
pub(crate) mod transformed_overflow;
pub(crate) mod viewport_bars;
pub(crate) mod whole_shift;
#[cfg(feature = "writing-mode")]
pub(crate) mod writing_mode;

use self::replaced::{
    IntrinsicSizes, ReplacedContext, compute_replaced_layout, is_replaced_element,
};
use self::table::TableTreeWrapper;

/// The default object size for replaced elements
/// (<https://drafts.csswg.org/css-images/#default-object-size>).
const DEFAULT_OBJECT_SIZE: taffy::Size<f32> = taffy::Size {
    width: 300.0,
    height: 150.0,
};

/// The intrinsic dimensions and default object size for a replaced element
/// whose intrinsic dimensions are determined by its tag: an image with no
/// loaded resource has no intrinsic dimensions and a zero default object size;
/// a canvas has an intrinsic size and aspect ratio given by its width/height
/// attributes (defaulting to 300x150); other replaced elements (video, iframe,
/// embed) have no intrinsic dimensions and the 300x150 default object size.
fn tag_intrinsic_sizes(
    tag_name: &LocalName,
    attr_size: taffy::Size<Option<f32>>,
) -> (IntrinsicSizes, taffy::Size<f32>) {
    if *tag_name == local_name!("img") || *tag_name == local_name!("svg") {
        return (IntrinsicSizes::default(), taffy::Size::ZERO);
    }
    if *tag_name == local_name!("canvas") {
        let width = attr_size.width.unwrap_or(300.0);
        let height = attr_size.height.unwrap_or(150.0);
        return (
            IntrinsicSizes {
                width: Some(width),
                height: Some(height),
                ratio: Some(width / height),
            },
            DEFAULT_OBJECT_SIZE,
        );
    }
    (IntrinsicSizes::default(), DEFAULT_OBJECT_SIZE)
}

pub(crate) fn resolve_calc_value(calc_ptr: *const (), parent_size: f32) -> f32 {
    // SAFETY: `calc_ptr` is produced by `stylo_taffy` from a valid `&CalcLengthPercentage`
    // that remains alive for the duration of the layout pass.
    let calc = unsafe { &*calc_ptr.cast::<CalcLengthPercentage>() };
    let result = calc.resolve(CSSPixelLength::new(parent_size));
    result.px()
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "HTML dimension attributes and raster image pixel dimensions are u32 while layout uses f32"
)]
fn u32_to_f32(value: u32) -> f32 {
    value as f32
}

/// Per-pass layout state: wraps the document for the duration of a layout pass and carries
/// the Taffy tree trait implementations. Derefs to [`BaseDocument`].
pub(crate) struct LayoutPassState<'doc> {
    doc: &'doc mut BaseDocument,
    /// The writing mode of the box whose layout algorithm is currently running (see
    /// `layout::writing_mode`). Child styles read during that algorithm are expressed in its axes.
    #[cfg(feature = "writing-mode")]
    pub(crate) layout_wm: stylo_taffy::WritingMode,
    /// The root element and the writing mode its algorithm runs in (see `BaseDocument::root_layout_wm`).
    #[cfg(feature = "writing-mode")]
    root_id: Option<crate::NodeId>,
    #[cfg(feature = "writing-mode")]
    root_wm: stylo_taffy::WritingMode,
    /// Whether the node whose layout algorithm is running aligns its children's `align-self` in its
    /// inline axis (a column flex container).
    #[cfg(feature = "writing-mode")]
    pub(crate) current_align_axis_is_inline: bool,
    /// The box currently being laid out in an orthogonal flow and its containing block's inline
    /// size, against which its percentage padding resolves (see `layout::writing_mode`).
    #[cfg(feature = "writing-mode")]
    pub(crate) orthogonal_percent_basis: Option<(crate::NodeId, f32)>,
    pub(crate) ratio_free: Option<crate::NodeId>,
    size_probe_depth: u32,
    probe_released: HashSet<crate::NodeId>,
    settling: Option<crate::NodeId>,
    block_margins_pull_up: bool,
    keyword_limits: keyword_limits::KeywordLimits,
    size_limits_free: Option<crate::NodeId>,
    measured_row: Option<flex_fit::MeasuredRow>,
    running_flex: Option<flex_row_items::RunningFlex>,
    unkept_row_items: Vec<crate::NodeId>,
}

const SCROLLBAR_WIDTH: f32 = 15.0;
const NATIVE_TOGGLE_SIDE: f32 = 13.0;
const COLOR_SWATCH_INSET: f32 = 4.0;
const SLIDER_SIZE: taffy::Size<f32> = taffy::Size {
    width: 129.0,
    height: 16.0,
};

struct FormControlSizing {
    avg_char_width: f32,
    max_char_width: f32,
    scale: f32,
    line_height: f32,
    baseline: f32,
}

impl FormControlSizing {
    fn text_width(&self, chars: f32, extra: f32) -> f32 {
        (self.avg_char_width * chars + extra).ceil() / self.scale
    }
}

fn positive_integer_attr(element: &crate::node::ElementData, name: LocalName, default: u32) -> f32 {
    u32_to_f32(
        element
            .attr(name)
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(default),
    )
}

impl<'doc> LayoutPassState<'doc> {
    fn form_control_metrics(&self, dom_id: crate::NodeId) -> Option<FormControlSizing> {
        use style::values::computed::font::LineHeight;

        let node = &self.doc.nodes[dom_id];
        let element = node.element_data()?;
        if !matches!(element.name.local.as_ref(), "input" | "textarea") {
            return None;
        }
        let style = node.primary_styles()?;
        let font_size = style.slow_clone_font_size().used_size().px();
        let scale = self.doc.viewport.scale();
        let metrics = self
            .doc
            .cached_form_control_metrics(style.get_font(), font_size, scale)?;
        let line_height = match style.clone_line_height() {
            LineHeight::Normal => metrics.normal_line_height / scale,
            LineHeight::Number(num) => font_size * num.0,
            LineHeight::Length(value) => value.0.px(),
        };
        let baseline = if style.clone_line_height() == LineHeight::Normal {
            metrics.normal_baseline() / scale
        } else {
            let ascent = metrics.ascent.round();
            let half_leading = (line_height * scale - ascent - metrics.descent.round()) / 2.0;
            (ascent + half_leading.floor()) / scale
        };
        Some(FormControlSizing {
            avg_char_width: metrics.avg_char_width,
            max_char_width: metrics.max_char_width,
            scale,
            line_height,
            baseline,
        })
    }

    /// The containing block's inline size when `dom_id` is the box currently laid out in an orthogonal
    /// flow: its percentage padding resolves against it (see `layout::writing_mode`).
    #[cfg(feature = "writing-mode")]
    #[inline]
    fn orthogonal_percent_basis_of(&self, dom_id: crate::NodeId) -> Option<f32> {
        self.orthogonal_percent_basis
            .filter(|(node, _)| *node == dom_id)
            .map(|(_, basis)| basis)
    }

    pub(crate) fn new(doc: &'doc mut BaseDocument) -> Self {
        #[cfg(feature = "writing-mode")]
        let root_id = doc.try_root_element().map(|root| root.id);
        Self {
            #[cfg(feature = "writing-mode")]
            root_wm: root_id.map_or(stylo_taffy::WritingMode::empty(), |id| {
                doc.root_layout_wm(id)
            }),
            doc,
            #[cfg(feature = "writing-mode")]
            root_id,
            #[cfg(feature = "writing-mode")]
            layout_wm: stylo_taffy::WritingMode::empty(),
            #[cfg(feature = "writing-mode")]
            current_align_axis_is_inline: false,
            #[cfg(feature = "writing-mode")]
            orthogonal_percent_basis: None,
            ratio_free: None,
            size_probe_depth: 0,
            probe_released: HashSet::new(),
            settling: None,
            block_margins_pull_up: false,
            keyword_limits: keyword_limits::KeywordLimits::default(),
            size_limits_free: None,
            measured_row: None,
            running_flex: None,
            unkept_row_items: Vec::new(),
        }
    }
}

impl Deref for LayoutPassState<'_> {
    type Target = BaseDocument;
    fn deref(&self) -> &BaseDocument {
        self.doc
    }
}

impl DerefMut for LayoutPassState<'_> {
    fn deref_mut(&mut self) -> &mut BaseDocument {
        self.doc
    }
}

impl LayoutPassState<'_> {
    fn node_from_id(&self, node_id: taffy::prelude::NodeId) -> &Node {
        &self.nodes[dom_node_id(node_id)]
    }
    fn node_from_id_mut(&mut self, node_id: taffy::prelude::NodeId) -> &mut Node {
        &mut self.nodes[dom_node_id(node_id)]
    }
    fn set_content_box_subpixel_offset(
        &mut self,
        node_id: taffy::prelude::NodeId,
        offset: taffy::Point<f32>,
    ) {
        let Some(element) = self.node_from_id_mut(node_id).element_data_mut() else {
            return;
        };
        if let Some(inline_layout) = element.inline_layout_data.as_mut() {
            inline_layout.content_box_subpixel_offset = offset;
        }
        if let Some(list_item) = element.list_item_data_mut() {
            list_item.content_box_subpixel_offset = offset;
        }
        if let Some(text_input) = element.text_input_data_mut() {
            text_input.content_box_subpixel_offset = offset;
        }
    }
}

impl LayoutPassState<'_> {
    /// Run the node's layout algorithm, then lay out the out-of-flow (absolute/fixed)
    /// boxes for which it is the containing block. Must be called inside the layout
    /// cache wrapper so that cache hits do not re-run the out-of-flow pass.
    fn compute_child_layout_internal(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::tree::LayoutOutput {
        let inputs = self.with_natural_height_of_row_item(node_id, inputs);
        if block_ctx.is_some() {
            return self.lay_out_child(node_id, inputs, block_ctx);
        }
        let output = self.lay_out_child(node_id, inputs, None);
        self.with_settled_scrollbars(node_id, inputs, output)
    }

    fn lay_out_child(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::tree::LayoutOutput {
        with_deep_stack(|| {
            #[cfg(feature = "writing-mode")]
            {
                self.compute_child_layout_in_own_wm(node_id, inputs, block_ctx)
            }
            #[cfg(not(feature = "writing-mode"))]
            {
                self.compute_child_layout_in_current_wm(node_id, inputs, block_ctx)
            }
        })
    }

    /// Lay out `node_id` in the writing mode of the currently running algorithm (its parent's)
    pub(crate) fn compute_child_layout_in_current_wm(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::tree::LayoutOutput {
        self.guard_size_probe(node_id, inputs.run_mode, |state| {
            state.run_child_layout_in_current_wm(node_id, inputs, block_ctx)
        })
    }

    fn run_child_layout_in_current_wm(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::tree::LayoutOutput {
        let inputs = self.apply_size_containment(node_id, inputs);
        let inputs = self.apply_aspect_ratio(node_id, inputs, block_ctx.is_some());
        let mut output = match self.intrinsic_keywords(node_id, &inputs) {
            Some(keywords) => {
                self.dispatch_with_intrinsic_bounds(node_id, inputs, block_ctx, keywords)
            }
            None => self.dispatch_child_layout(node_id, inputs, block_ctx),
        };
        if self.is_rendered_legend(dom_node_id(node_id)) {
            output.baselines = taffy::Baselines::NONE;
        }
        if inputs.known_dimensions.width.is_none() && self.is_menulist_item(dom_node_id(node_id)) {
            let scale = self.doc.viewport.scale();
            output.size.width = (output.size.width * scale).ceil() / scale;
        }
        if let Some(line_height) = self.empty_list_item_line_height(node_id, &inputs) {
            output.size.height += line_height;
            output.margins_can_collapse_through = false;
        }
        if let Some(layout_data) = self.node_from_id_mut(node_id).try_layout_data_mut() {
            layout_data.rounded_at = crate::node::LayoutData::NOT_ROUNDED;
        }
        if inputs.run_mode == RunMode::PerformLayout {
            self.limit_positioned_boxes(node_id, &output);
            let in_flow = output.scrollable_overflow_rect;
            compute_oof_layout(self, node_id, &mut output);
            if self.nodes.has_seen_transforms() {
                self.count_transforms(dom_node_id(node_id), &inputs, in_flow, &mut output);
            }
            let span_hoisted = self.nodes[dom_node_id(node_id)]
                .element_data()
                .and_then(|element| element.inline_layout_data.as_deref())
                .map_or_default(|layout| layout.span_hoisted().to_vec());
            if !span_hoisted.is_empty() {
                self.add_hoisted_children(node_id, &span_hoisted);
            }
        }
        output
    }

    fn empty_list_item_line_height(
        &self,
        node_id: NodeId,
        inputs: &taffy::tree::LayoutInput,
    ) -> Option<f32> {
        if inputs.known_dimensions.height.is_some() {
            return None;
        }
        let node = &self.nodes[dom_node_id(node_id)];
        let has_children = node
            .layout_children()
            .is_some_and(|children| !children.is_empty());
        if has_children || node.flags.is_inline_root() {
            return None;
        }
        let styles = node.primary_styles()?;
        let position = styles.get_position();
        let is_unconstrained = position.height.is_auto()
            && position.min_height.is_auto()
            && matches!(position.max_height, GenericMaxSize::None);
        if !is_unconstrained {
            return None;
        }
        let list_item = node.element_data()?.list_item_data()?;
        let ListItemLayoutPosition::Outside(layout) = &list_item.position else {
            return None;
        };
        let line = layout.lines().next()?;
        Some(line.metrics().line_height / layout.scale())
    }

    fn apply_size_containment(
        &self,
        node_id: NodeId,
        mut inputs: taffy::tree::LayoutInput,
    ) -> taffy::tree::LayoutInput {
        let node = &self.nodes[dom_node_id(node_id)];
        let Some(style) = node.primary_styles() else {
            return inputs;
        };
        let display = style.get_box().display;
        if display.is_none() || display.is_contents() || display.is_inline_flow() {
            return inputs;
        }
        let contain = style.get_box().contain;
        let container_type = style.get_box().container_type;
        let inline = contain.contains(Contain::INLINE_SIZE)
            || container_type.intersects(ContainerType::INLINE_SIZE | ContainerType::SIZE);
        let block =
            contain.contains(Contain::BLOCK_SIZE) || container_type.contains(ContainerType::SIZE);
        if !inline && !block {
            return inputs;
        }
        #[cfg(feature = "writing-mode")]
        let inline_is_width = style.writing_mode.is_vertical() == self.layout_wm.is_vertical();
        #[cfg(not(feature = "writing-mode"))]
        let inline_is_width = !style.writing_mode.is_vertical();
        let (contain_width, contain_height) = if inline_is_width {
            (inline, block)
        } else {
            (block, inline)
        };
        let width_open = contain_width && inputs.known_dimensions.width.is_none();
        let height_open = contain_height && inputs.known_dimensions.height.is_none();
        if !width_open && !height_open {
            return inputs;
        }
        let empty = compute_leaf_layout(
            inputs,
            &self.child_layout_style(node),
            resolve_calc_value,
            |_known_size, _available_space| taffy::Size::ZERO,
        );
        if width_open {
            inputs.known_dimensions.width = Some(empty.size.width);
        }
        if height_open {
            inputs.known_dimensions.height = Some(empty.size.height);
        }
        inputs
    }

    /// The style of a node being laid out *by* the node whose algorithm is currently running,
    /// expressed in that node's writing mode (see `layout::writing_mode`).
    #[inline]
    pub(crate) fn child_layout_style<'a>(
        &self,
        node: &'a Node,
    ) -> stylo_taffy::TaffyStyloStyle<ComputedStyleRef<'a>> {
        #[cfg(feature = "writing-mode")]
        let mut style = {
            let mut style = node.layout_style_in(self.layout_wm);
            style.align_axis_is_inline = self.current_align_axis_is_inline;
            style
        };
        #[cfg(not(feature = "writing-mode"))]
        let mut style = node.layout_style();
        self.limit_child_style(node.id, &mut style);
        self.mark_measured_row_item(node, &mut style);
        style
    }

    fn dispatch_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::tree::LayoutOutput {
        let dom_id = dom_node_id(node_id);
        let tag = match &self.nodes[dom_id].data {
            NodeData::Text(data) => {
                // With the new "inline context" architecture all text nodes should be wrapped in an "inline layout context"
                // and should therefore never be measured individually.
                #[cfg(feature = "tracing")]
                tracing::error!(
                    node_id = ?dom_id,
                    data = ?data,
                    "Tried to lay out text node individually",
                );

                #[cfg(not(feature = "tracing"))]
                let _ = data;

                return taffy::LayoutOutput::HIDDEN;
            }
            NodeData::Element(element_data) | NodeData::AnonymousBlock(element_data) => {
                element_data.name.local.clone()
            }
            NodeData::Document(_) => return compute_block_layout(self, node_id, inputs, None),
            NodeData::Comment { .. } => return taffy::LayoutOutput::HIDDEN,
        };
        if *tag == *"textarea" {
            let form_control = self.form_control_metrics(dom_id);
            let (font_size, line_height) = resolved_font_metrics(&self.nodes[dom_id]);
            return keeps_overflow_inside(self.layout_textarea(
                node_id,
                inputs,
                form_control.as_ref(),
                font_size,
                line_height,
            ));
        }
        if matches!(tag.as_ref(), "progress" | "meter") {
            let mut output = compute_leaf_layout(
                inputs,
                &self.nodes[dom_id].layout_style(),
                resolve_calc_value,
                |_known_size, _available_space| taffy::Size::ZERO,
            );
            output.baselines.first = Some(output.size.height);
            output.baselines.last = Some(output.size.height);
            return output;
        }
        if *tag == *"input" {
            if let Some(output) = self.layout_toggle_with_pseudos(node_id, inputs) {
                return output;
            }
            let form_control = self.form_control_metrics(dom_id);
            let (font_size, line_height) = resolved_font_metrics(&self.nodes[dom_id]);
            if let Some(output) = layout_input_element(
                &mut self.nodes[dom_id],
                inputs,
                form_control.as_ref(),
                font_size,
                line_height,
            ) {
                if self.nodes[dom_id]
                    .element_data()
                    .and_then(|el| el.text_input_data())
                    .is_some()
                {
                    return keeps_overflow_inside(self.layout_editor(node_id, inputs, output));
                }
                return keeps_overflow_inside(output);
            }
        }
        if is_replaced_element(&tag) {
            #[cfg(feature = "writing-mode")]
            let orthogonal_percent_basis = self.orthogonal_percent_basis_of(dom_id);
            #[cfg(not(feature = "writing-mode"))]
            let orthogonal_percent_basis = None;
            let row_item_minimum = self.row_item_minimum(dom_id, &inputs);
            return layout_replaced_element(
                &mut self.nodes[dom_id],
                inputs,
                orthogonal_percent_basis,
                row_item_minimum.is_some_and(|minimum| minimum.row_has_width),
            );
        }
        if self.nodes[dom_id].flags.is_table_root() {
            return self.layout_table_root(node_id, inputs);
        }
        if self.nodes[dom_id].is_ruby_box() {
            return self.compute_ruby_layout(dom_id, inputs);
        }
        let legend_pass = self.needs_legend_pass(dom_id, &inputs);
        self.layout_container_element(node_id, inputs, block_ctx, legend_pass)
    }

    fn layout_textarea(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        form_control: Option<&FormControlSizing>,
        font_size: Option<f32>,
        resolved_line_height: Option<f32>,
    ) -> taffy::tree::LayoutOutput {
        let node = &self.nodes[dom_node_id(node_id)];
        let Some(element_data) = node.element_data() else {
            return taffy::LayoutOutput::HIDDEN;
        };
        let rows = positive_integer_attr(element_data, local_name!("rows"), 2);
        let cols = positive_integer_attr(element_data, local_name!("cols"), 20);
        let (text_width, line_height) = match form_control {
            Some(control) => (control.text_width(cols, 0.0), control.line_height),
            None => (
                font_size.unwrap_or(16.0) * 0.6 * cols,
                resolved_line_height.unwrap_or(16.0),
            ),
        };

        let style = node.layout_style();
        let mut output = compute_leaf_layout(
            inputs,
            &style,
            resolve_calc_value,
            |_known_size, _available_space| taffy::Size {
                width: text_width + SCROLLBAR_WIDTH,
                height: line_height * rows,
            },
        );
        if let Some(control) = form_control {
            let basis = inputs.parent_size.width;
            let first_line = style
                .border()
                .top
                .resolve_or_zero(basis, resolve_calc_value)
                + style
                    .padding()
                    .top
                    .resolve_or_zero(basis, resolve_calc_value)
                + control.baseline;
            output.baselines.first = Some(first_line);
            output.baselines.last = Some(first_line);
        }
        drop(style);
        self.layout_editor(node_id, inputs, output)
    }

    fn layout_toggle_with_pseudos(
        &mut self,
        node_id: NodeId,
        mut inputs: taffy::tree::LayoutInput,
    ) -> Option<taffy::tree::LayoutOutput> {
        let node = &mut self.nodes[dom_node_id(node_id)];
        let input_type = node.element_data()?.input_type();
        if !matches!(input_type.as_deref(), Some("checkbox" | "radio"))
            || !construct::has_only_pseudo_children(node)
        {
            return None;
        }
        let is_native = is_native_toggle(node);
        if is_native {
            let native = layout_input_element(node, inputs, None, None, None)?;
            if inputs.run_mode == RunMode::ComputeSize {
                return Some(native);
            }
            inputs.known_dimensions = native.size.map(Some);
        }
        let mut output = self.layout_container_element(node_id, inputs, None, false);
        if is_native {
            let border_edge = Some(output.size.height);
            output.baselines.first = output.baselines.first.or(border_edge);
            output.baselines.last = output.baselines.last.or(border_edge);
        }
        Some(output)
    }

    fn layout_editor(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        output: taffy::tree::LayoutOutput,
    ) -> taffy::tree::LayoutOutput {
        if inputs.run_mode == RunMode::PerformLayout {
            let node = &self.nodes[dom_node_id(node_id)];
            let pb = {
                let style = node.layout_style();
                style
                    .padding()
                    .resolve_or_zero(inputs.parent_size.width, resolve_calc_value)
                    + style
                        .border()
                        .resolve_or_zero(inputs.parent_size.width, resolve_calc_value)
            };
            let content_width = (output.size.width - pb.horizontal_axis_sum()).max(0.0);
            let doc = &mut *self.doc;
            let scale = doc.viewport.scale();
            let node = &mut doc.nodes[dom_node_id(node_id)];
            if let Some(input) = node
                .data
                .downcast_element_mut()
                .and_then(|el| el.text_input_data_mut())
            {
                input.set_width(Some(content_width * scale));
                input.refresh_layout(
                    &mut doc
                        .font_ctx
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                    &mut doc.layout_ctx,
                );
                if !input.is_multiline {
                    input.clamp_scroll_offset(content_width, 0.);
                }
            }
        }
        output
    }

    fn layout_table_root(
        &mut self,
        node_id: NodeId,
        mut inputs: taffy::tree::LayoutInput,
    ) -> taffy::tree::LayoutOutput {
        let dom_id = dom_node_id(node_id);
        if let Some(layout_data) = self.nodes[dom_id].try_layout_data_mut() {
            layout_data.set_columns(None);
        }
        if self.nodes[dom_id].is_out_of_flow() {
            // The space available to an absolutely positioned table never exceeds
            // the size of its containing block (less the table's margins), even
            // when negative insets would otherwise add to it
            // (https://drafts.csswg.org/css-tables-3/#abspos).
            let margin = self.nodes[dom_id]
                .layout_style()
                .margin()
                .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
            let max_available_space = inputs
                .parent_size
                .maybe_sub(margin.sum_axes())
                .maybe_max(taffy::Size::ZERO);
            inputs.available_space = inputs.available_space.maybe_min(max_available_space);
        }

        let SpecialElementData::TableRoot(context) = &self.nodes[dom_id]
            .data
            .downcast_element()
            .expect("table root node must be an element")
            .special_data
        else {
            panic!("Node marked as table root but doesn't have TableContext");
        };
        let context = Arc::clone(context);
        let forces_layout =
            context.rows.iter().any(|row| row.is_collapsed) || context.has_collapsed_columns();
        if forces_layout && inputs.run_mode == RunMode::ComputeSize {
            self.release_final_layouts(dom_id);
        }

        let mut table_wrapper = TableTreeWrapper {
            doc: self,
            ctx: context,
            style: None,
            cell_baselines: Vec::new(),
        };
        table_wrapper.size_auto_columns(&inputs);
        let inputs = table_wrapper.widen_for_captions(inputs);
        let mut grid_inputs = inputs;
        if forces_layout {
            grid_inputs.run_mode = RunMode::PerformLayout;
        }
        let mut output = compute_grid_layout(&mut table_wrapper, node_id, grid_inputs);
        if table_wrapper.size_spanning_rows(&grid_inputs) {
            output = compute_grid_layout(&mut table_wrapper, node_id, grid_inputs);
        }
        if table_wrapper.spread_spare_height(&grid_inputs, &output) {
            output = compute_grid_layout(&mut table_wrapper, node_id, grid_inputs);
        }
        table_wrapper.seat_on_first_row(&grid_inputs, &mut output);
        let width = output.size.width;
        table_wrapper.collapse_columns(&grid_inputs, &mut output);
        if inputs.run_mode != RunMode::PerformLayout {
            output.size.width = width;
        }
        table_wrapper.collapse_rows(&grid_inputs, &mut output);
        table_wrapper.place_captions(&inputs, &mut output);
        table_wrapper.offset_cells(dom_id, &grid_inputs);
        table_wrapper.place_rows(dom_id, &grid_inputs);

        let context = table_wrapper.ctx;
        if inputs.run_mode == RunMode::PerformLayout && !context.oof_children.is_empty() {
            // Absolutely positioned children take no part in the table grid. Their
            // static position is the top-left of the table's content box.
            let style = &context.style;
            let parent_width = inputs.parent_size.width;
            let padding = style
                .padding
                .resolve_or_zero(parent_width, resolve_calc_value);
            let border = style
                .border
                .resolve_or_zero(parent_width, resolve_calc_value);
            let static_position = taffy::Point {
                x: padding.left + border.left,
                y: padding.top + border.top,
            }
            .map(|pos| AxisStaticPosition::from_edge(pos, AxisStaticEdge::Start));
            let in_flow_count = context.cells.len();
            for (idx, (child_id, position)) in context.oof_children.iter().enumerate() {
                output.oof_candidates.push(OofCandidate {
                    node: taffy_node_id(*child_id),
                    order: u32::try_from(in_flow_count + idx).unwrap_or(u32::MAX),
                    position: *position,
                    static_position,
                });
            }
        }

        // HACK: Cap scrollable overflow at node size to prevent scrolling
        let overflow = output.scrollable_overflow_rect;
        output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
            taffy::Rect {
                left: 0.0,
                top: 0.0,
                right: overflow.right().min(output.size.width),
                bottom: overflow.bottom().min(output.size.height),
            },
            output.scrollable_overflow_rect.is_reversed(),
        );

        output
    }

    fn layout_container_element(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
        legend_pass: bool,
    ) -> taffy::tree::LayoutOutput {
        let dom_id = dom_node_id(node_id);
        if self.counts_lines_for_its_height(dom_id, &inputs) {
            let laid_out = line_clamp::laid_out_to_count_lines(inputs);
            let output = self.layout_container_element(node_id, laid_out, block_ctx, legend_pass);
            self.release_final_layouts(dom_id);
            return output;
        }
        let node = &mut self.nodes[dom_id];
        let is_multicol = node
            .primary_styles()
            .is_some_and(|style| style.is_multicol())
            && (node.flags.is_inline_root()
                || matches!(node.taffy_display(), Display::Block | Display::FlowRoot));
        if !is_multicol && let Some(layout_data) = node.try_layout_data_mut() {
            layout_data.set_columns(None);
        }
        if node.flags.is_inline_root() {
            if is_multicol {
                return self.compute_multicol_layout(dom_id, inputs, |doc, inputs| {
                    doc.compute_inline_layout(dom_id, inputs, None)
                });
            }
            return self.compute_inline_layout(dom_id, inputs, block_ctx);
        }
        if is_multicol {
            let mut output = self.compute_multicol_layout(dom_id, inputs, |doc, inputs| {
                compute_block_layout(doc, node_id, inputs, None)
            });
            self.clamp_child_lines(dom_id, &inputs, &mut output);
            return output;
        }

        let is_fieldset = node.data.is_element_with_tag_name(&local_name!("fieldset"));
        match node.taffy_display() {
            Display::Block | Display::FlowRoot if legend_pass => {
                let mut output = compute_block_layout(self, node_id, inputs, None);
                self.place_rendered_legend(dom_id, &inputs, &mut output);
                self.clamp_child_lines(dom_id, &inputs, &mut output);
                output
            }
            Display::Block if !is_fieldset => {
                let mut output = compute_block_layout(self, node_id, inputs, block_ctx);
                self.clamp_child_lines(dom_id, &inputs, &mut output);
                output
            }
            Display::Block | Display::FlowRoot => {
                let mut output = compute_block_layout(self, node_id, inputs, None);
                self.clamp_child_lines(dom_id, &inputs, &mut output);
                output
            }
            Display::Flex => {
                #[cfg(feature = "writing-mode")]
                {
                    self.current_align_axis_is_inline = node.is_column_flex_container();
                }
                self.lay_out_flex_container(node_id, inputs)
            }
            Display::Grid => {
                self.limit_grid_items(node_id, &inputs);
                self.lay_out_grid(node_id, inputs)
            }
            Display::None => {
                self.clear_hoisted_children(node_id);
                taffy::LayoutOutput::HIDDEN
            }
        }
    }
}

fn keeps_overflow_inside(output: taffy::LayoutOutput) -> taffy::LayoutOutput {
    taffy::LayoutOutput {
        scrollable_overflow_rect: taffy::ScrollableOverflow::ZERO,
        ..output
    }
}

fn resolved_font_metrics(node: &Node) -> (Option<f32>, Option<f32>) {
    use style::values::computed::font::LineHeight;

    node.primary_styles().map_or((None, None), |style| {
        let font_size = style.slow_clone_font_size().used_size().px();
        let line_height = match style.clone_line_height() {
            LineHeight::Normal => font_size * 1.2,
            LineHeight::Number(num) => font_size * num.0,
            LineHeight::Length(value) => value.0.px(),
        };
        (Some(font_size), Some(line_height))
    })
}

pub(crate) fn is_native_toggle(node: &Node) -> bool {
    node.element_data().is_some_and(|element| {
        element.name.local == local_name!("input")
            && matches!(element.input_type().as_deref(), Some("checkbox" | "radio"))
    }) && node
        .primary_styles()
        .is_some_and(|style| style.get_box().appearance != Appearance::None)
}

fn layout_input_element(
    node: &mut Node,
    inputs: taffy::tree::LayoutInput,
    form_control: Option<&FormControlSizing>,
    font_size: Option<f32>,
    resolved_line_height: Option<f32>,
) -> Option<taffy::tree::LayoutOutput> {
    let input_type = node.element_data()?.input_type();
    match input_type.as_deref() {
        Some("hidden") => Some(taffy::LayoutOutput::HIDDEN),
        Some("checkbox" | "radio") => {
            let is_native = is_native_toggle(node);
            let mut output = compute_leaf_layout(
                inputs,
                &node.layout_style(),
                resolve_calc_value,
                |_known_size, _available_space| {
                    let side = node
                        .primary_styles()
                        .filter(|_| is_native)
                        .map_or(0.0, |style| {
                            NATIVE_TOGGLE_SIDE * style.effective_zoom.value()
                        });
                    taffy::Size {
                        width: side,
                        height: side,
                    }
                },
            );
            if is_native {
                output.baselines.first = Some(output.size.height);
                output.baselines.last = Some(output.size.height);
            }
            Some(output)
        }
        Some("date" | "time" | "datetime-local" | "month" | "week") => {
            Some(date_field::layout(node, inputs))
        }
        Some("range") => {
            let mut output = compute_leaf_layout(
                inputs,
                &node.layout_style(),
                resolve_calc_value,
                |_known_size, _available_space| SLIDER_SIZE,
            );
            output.baselines.first = Some(output.size.height);
            output.baselines.last = Some(output.size.height);
            Some(output)
        }
        Some("color") => {
            let style = node.layout_style();
            let mut output = compute_leaf_layout(
                inputs,
                &style,
                resolve_calc_value,
                |_known_size, _available_space| taffy::Size::ZERO,
            );
            let bottom_inset = style
                .border()
                .bottom
                .resolve_or_zero(inputs.parent_size.width, resolve_calc_value)
                + style
                    .padding()
                    .bottom
                    .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
            let baseline = (output.size.height - bottom_inset - COLOR_SWATCH_INSET).max(0.0);
            output.baselines.first = Some(baseline);
            output.baselines.last = Some(baseline);
            Some(output)
        }
        None | Some("text" | "password" | "email" | "tel" | "url" | "search" | "number") => {
            layout_text_input(node, inputs, form_control, font_size, resolved_line_height)
        }
        _ => None,
    }
}

fn layout_text_input(
    node: &Node,
    inputs: taffy::tree::LayoutInput,
    form_control: Option<&FormControlSizing>,
    font_size: Option<f32>,
    resolved_line_height: Option<f32>,
) -> Option<taffy::tree::LayoutOutput> {
    let element_data = node.element_data()?;
    let size = positive_integer_attr(element_data, local_name!("size"), 20);
    let (width, height) = match form_control {
        Some(control) => (
            control.text_width(size - 1.0, control.max_char_width),
            control.line_height,
        ),
        None => (
            font_size.unwrap_or(16.0) * 0.5 * size,
            resolved_line_height.unwrap_or(16.0),
        ),
    };
    let style = node.layout_style();
    let mut output = compute_leaf_layout(
        inputs,
        &style,
        resolve_calc_value,
        |_known_size, _available_space| taffy::Size { width, height },
    );
    if let Some(control) = form_control {
        let content_top = style
            .border()
            .top
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value)
            + style
                .padding()
                .top
                .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let content_height = output.size.height
            - content_top
            - style
                .border()
                .bottom
                .resolve_or_zero(inputs.parent_size.width, resolve_calc_value)
            - style
                .padding()
                .bottom
                .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let baseline =
            content_top + (content_height - control.line_height) / 2.0 + control.baseline;
        output.baselines.first = Some(baseline);
        output.baselines.last = Some(baseline);
    }
    Some(output)
}

fn replaced_intrinsic_sizes(
    element_data: &crate::node::ElementData,
    attr_size: taffy::Size<Option<f32>>,
) -> (IntrinsicSizes, taffy::Size<f32>) {
    match &element_data.special_data {
        SpecialElementData::Image(image_data) => match &**image_data {
            ImageData::Raster(image) => {
                let (width, height) = (u32_to_f32(image.width), u32_to_f32(image.height));
                (
                    IntrinsicSizes {
                        width: Some(width),
                        height: Some(height),
                        ratio: Some(width / height),
                    },
                    DEFAULT_OBJECT_SIZE,
                )
            }
            #[cfg(feature = "svg")]
            ImageData::Svg(svg) => {
                let mut width = svg.intrinsic_width();
                let mut height = svg.intrinsic_height();
                if width.is_none() && height.is_none() && svg.viewbox_aspect_ratio().is_none() {
                    // An SVG with no declared dimensions and no viewBox has no
                    // intrinsic dimensions per CSS, but usvg still resolves a
                    // concrete size; use it in place of the default object size.
                    let size = svg.tree.size();
                    width = Some(size.width());
                    height = Some(size.height());
                }
                (
                    IntrinsicSizes {
                        width,
                        height,
                        ratio: Some(svg.aspect_ratio()),
                    },
                    DEFAULT_OBJECT_SIZE,
                )
            }
            ImageData::None => (IntrinsicSizes::default(), taffy::Size::ZERO),
        },
        SpecialElementData::Canvas(_)
        | SpecialElementData::SubDocument(_)
        | SpecialElementData::None => tag_intrinsic_sizes(&element_data.name.local, attr_size),
        #[cfg(feature = "custom-widget")]
        SpecialElementData::CustomWidget(widget_data) => {
            let (fallback, default_object_size) =
                tag_intrinsic_sizes(&element_data.name.local, attr_size);
            // A canvas's content attributes determine its intrinsic size,
            // overriding the widget-reported one; the widget-reported size
            // in turn overrides the tag's fallback.
            let attr_intrinsic = if *element_data.name.local == local_name!("canvas") {
                attr_size
            } else {
                taffy::Size::NONE
            };
            let attr_ratio = match (attr_intrinsic.width, attr_intrinsic.height) {
                (Some(width), Some(height)) => Some(width / height),
                _ => None,
            };
            let widget_sizes = widget_data.widget.intrinsic_sizes();
            (
                IntrinsicSizes {
                    width: attr_intrinsic
                        .width
                        .or(widget_sizes.width)
                        .or(fallback.width),
                    height: attr_intrinsic
                        .height
                        .or(widget_sizes.height)
                        .or(fallback.height),
                    ratio: attr_ratio.or(widget_sizes.ratio).or(fallback.ratio),
                },
                default_object_size,
            )
        }
        _ => unreachable!(),
    }
}

fn layout_replaced_element(
    node: &mut Node,
    inputs: taffy::tree::LayoutInput,
    orthogonal_percent_basis: Option<f32>,
    is_row_item_minimum: bool,
) -> taffy::tree::LayoutOutput {
    if node
        .element_data()
        .is_some_and(|element| matches!(element.special_data, SpecialElementData::ImageFallback(_)))
    {
        return image_fallback::layout(node, inputs);
    }
    let Some(element_data) = node.element_data() else {
        return taffy::LayoutOutput::HIDDEN;
    };
    // Width/height attributes are presentational hints mapped to the CSS
    // width/height properties by
    // `synthesize_presentational_hints_for_legacy_attributes`, so they
    // are already part of the style. They are only read here for the
    // elements whose attributes determine their *intrinsic* size
    // (canvas, and custom widgets on canvas tags).
    let attr_size = taffy::Size {
        width: element_data
            .attr(local_name!("width"))
            .and_then(|val| val.parse::<f32>().ok()),
        height: element_data
            .attr(local_name!("height"))
            .and_then(|val| val.parse::<f32>().ok()),
    };

    // Get the element's intrinsic dimensions and default object size
    let (intrinsic_sizes, default_object_size) = replaced_intrinsic_sizes(element_data, attr_size);

    // Intrinsic sizes are physical; the element's algorithm runs in its own writing mode
    #[cfg(feature = "writing-mode")]
    let (intrinsic_sizes, default_object_size) = if node.writing_mode().is_vertical() {
        (
            crate::layout::replaced::IntrinsicSizes {
                width: intrinsic_sizes.height,
                height: intrinsic_sizes.width,
                ratio: intrinsic_sizes.ratio.map(|ratio| 1.0 / ratio),
            },
            default_object_size.transpose(),
        )
    } else {
        (intrinsic_sizes, default_object_size)
    };

    let replaced_context = ReplacedContext {
        intrinsic_sizes,
        default_object_size,
        is_row_item_minimum,
    };

    let mut style = node.layout_style();
    style.set_percent_basis(orthogonal_percent_basis);
    compute_replaced_layout(inputs, &style, resolve_calc_value, &replaced_context)
}

impl TraversePartialTree for LayoutPassState<'_> {
    type ChildIter<'a>
        = SliceChildIter<'a>
    where
        Self: 'a;

    fn child_ids(&self, node_id: NodeId) -> Self::ChildIter<'_> {
        SliceChildIter::new(self.node_from_id(node_id).layout_children().unwrap_or(&[]))
    }

    fn child_count(&self, node_id: NodeId) -> usize {
        self.node_from_id(node_id)
            .layout_children()
            .map_or(0, <[crate::NodeId]>::len)
    }

    fn get_child_id(&self, node_id: NodeId, index: usize) -> NodeId {
        taffy_node_id(
            self.node_from_id(node_id)
                .layout_children()
                .expect("get_child_id called on node without layout_children")[index],
        )
    }
}
impl TraverseTree for LayoutPassState<'_> {}

impl LayoutPartialTree for LayoutPassState<'_> {
    type CoreContainerStyle<'a>
        = TaffyStyloStyle<ComputedStyleRef<'a>>
    where
        Self: 'a;

    type CustomIdent = Atom;

    fn get_core_container_style(&self, node_id: NodeId) -> Self::CoreContainerStyle<'_> {
        #[cfg(feature = "writing-mode")]
        {
            // Container styles are read by the node's own algorithm (or, for the containing block
            // of an out-of-flow box, by that box's algorithm) and are expressed in the node's writing mode.
            let dom_id = dom_node_id(node_id);
            let mut style = self.nodes[dom_id].layout_style_in(self.layout_wm_of(dom_id));
            style.set_percent_basis(self.orthogonal_percent_basis_of(dom_id));
            style.flags.set(
                stylo_taffy::StyleFlags::IGNORE_ASPECT_RATIO,
                self.ratio_free == Some(dom_id),
            );
            self.limit_own_style(dom_id, &mut style);
            style
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let mut style = self.node_from_id(node_id).layout_style();
            style.flags.set(
                stylo_taffy::StyleFlags::IGNORE_ASPECT_RATIO,
                self.ratio_free == Some(dom_node_id(node_id)),
            );
            self.limit_own_style(dom_node_id(node_id), &mut style);
            style
        }
    }

    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &Layout) {
        let node = self.node_from_id_mut(node_id);
        if node.display_constructed_as().is_none() && node.try_layout_data_mut().is_none() {
            return;
        }
        node.place(layout);
    }

    fn resolve_calc_value(&self, calc_ptr: *const (), parent_size: f32) -> f32 {
        resolve_calc_value(calc_ptr, parent_size)
    }

    #[inline]
    fn compute_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: taffy::LayoutInput,
    ) -> taffy::LayoutOutput {
        let inputs = self.with_content_height_left_indefinite(node_id, inputs);
        self.forget_dropped_tracks(node_id);
        compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
            match tree.measure_by_laying_out(node_id, inputs) {
                Some(measured) => measured,
                None => tree.compute_child_layout_internal(node_id, inputs, None),
            }
        })
    }
}

impl LayoutContainingBlock for LayoutPassState<'_> {
    type OofItemStyle<'a>
        = TaffyStyloStyle<ComputedStyleRef<'a>>
    where
        Self: 'a;

    fn get_oof_item_style(&self, node_id: NodeId) -> Self::OofItemStyle<'_> {
        self.child_layout_style(self.node_from_id(node_id))
    }

    fn clear_hoisted_children(&mut self, node_id: NodeId) {
        let containing_block = dom_node_id(node_id);
        let hoisted = self.node_from_id_mut(node_id).take_hoisted_children();
        for hoisted_id in hoisted {
            // A box which has since been claimed by another containing block
            // must keep pointing at that one.
            if let Some(node) = self.nodes.get_mut(hoisted_id)
                && node.oof_containing_block() == Some(containing_block)
            {
                node.set_oof_containing_block(None);
            }
        }
    }

    fn add_hoisted_children(&mut self, node_id: NodeId, hoisted: &[NodeId]) {
        if hoisted.is_empty() {
            return;
        }
        let containing_block = dom_node_id(node_id);
        self.node_from_id_mut(node_id)
            .hoisted_children_mut()
            .extend(hoisted.iter().copied().map(dom_node_id));
        for &hoisted_id in hoisted {
            self.node_from_id_mut(hoisted_id)
                .set_oof_containing_block(Some(containing_block));
        }
    }

    fn get_detailed_layout_info(&self, node_id: NodeId) -> &DetailedLayoutInfo<Atom> {
        self.node_from_id(node_id).element_data().map_or(
            &DetailedLayoutInfo::None,
            crate::ElementData::detailed_layout_info,
        )
    }
}

impl taffy::CacheTree for LayoutPassState<'_> {
    #[inline]
    fn cache_get(
        &mut self,
        node_id: NodeId,
        inputs: &taffy::LayoutInput,
    ) -> Option<taffy::LayoutOutput> {
        let exact = self
            .node_from_id_mut(node_id)
            .try_layout_data_mut()?
            .cache
            .get(inputs);
        exact
            .or_else(|| self.final_layout_at_another_parent_height(node_id, inputs))
            .or_else(|| self.final_layout_at_its_content_height(node_id, inputs))
    }

    #[inline]
    fn cache_store(
        &mut self,
        node_id: NodeId,
        inputs: &taffy::LayoutInput,
        layout_output: taffy::LayoutOutput,
    ) {
        if inputs.run_mode == RunMode::PerformLayout
            && self.size_probe_depth > 0
            && self.probe_released.contains(&dom_node_id(node_id))
        {
            self.probe_released.clear();
        }
        self.node_from_id_mut(node_id)
            .cache_mut()
            .store(inputs, layout_output);
    }

    #[inline]
    fn cache_clear(&mut self, node_id: NodeId) {
        self.node_from_id_mut(node_id).clear_layout_cache();
    }
}

impl taffy::LayoutBlockContainer for LayoutPassState<'_> {
    type BlockContainerStyle<'a>
        = TaffyStyloStyle<ComputedStyleRef<'a>>
    where
        Self: 'a;

    type BlockItemStyle<'a>
        = TaffyStyloStyle<ComputedStyleRef<'a>>
    where
        Self: 'a;

    fn get_block_container_style(&self, node_id: NodeId) -> Self::BlockContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    fn get_block_child_style(&self, child_node_id: NodeId) -> Self::BlockItemStyle<'_> {
        let node = self.node_from_id(child_node_id);
        let mut style = self.child_layout_style(node);
        if node.may_shape_its_block_box() {
            style.flags.set(
                stylo_taffy::StyleFlags::FITS_ITS_CONTENT,
                control_fit::fits_its_content(node),
            );
            if aspect_ratio::grows_with_its_content(node, &style) {
                style
                    .flags
                    .insert(stylo_taffy::StyleFlags::IGNORE_ASPECT_RATIO);
            }
        }
        style
    }

    #[inline]
    fn compute_block_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: taffy::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::LayoutOutput {
        self.compute_child_sharing_floats(node_id, inputs, block_ctx)
    }
}

impl taffy::LayoutFlexboxContainer for LayoutPassState<'_> {
    type FlexboxContainerStyle<'a>
        = TaffyStyloStyle<ComputedStyleRef<'a>>
    where
        Self: 'a;

    type FlexboxItemStyle<'a>
        = TaffyStyloStyle<ComputedStyleRef<'a>>
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node_id: NodeId) -> Self::FlexboxContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    fn get_flexbox_child_style(&self, child_node_id: NodeId) -> Self::FlexboxItemStyle<'_> {
        self.child_layout_style(self.node_from_id(child_node_id))
    }
}

impl taffy::LayoutGridContainer for LayoutPassState<'_> {
    type GridContainerStyle<'a>
        = TaffyStyloStyle<ComputedStyleRef<'a>>
    where
        Self: 'a;

    type GridItemStyle<'a>
        = TaffyStyloStyle<ComputedStyleRef<'a>>
    where
        Self: 'a;

    fn get_grid_container_style(&self, node_id: NodeId) -> Self::GridContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    fn get_grid_child_style(&self, child_node_id: NodeId) -> Self::GridItemStyle<'_> {
        self.child_layout_style(self.node_from_id(child_node_id))
    }

    fn set_detailed_grid_info(
        &mut self,
        node_id: NodeId,
        detailed_grid_info: taffy::DetailedGridInfo<Atom>,
    ) {
        let node = self.node_from_id_mut(node_id);
        if let Some(element) = node.element_data_mut() {
            element
                .set_detailed_layout_info(DetailedLayoutInfo::Grid(Box::new(detailed_grid_info)));
        }
    }
}

impl RoundTree for LayoutPassState<'_> {
    fn get_unrounded_layout(&self, node_id: NodeId) -> Layout {
        *self.node_from_id(node_id).unrounded_layout()
    }

    fn set_final_layout(&mut self, node_id: NodeId, layout: &Layout) {
        let dom_id = dom_node_id(node_id);
        let node = self.node_from_id_mut(node_id);
        if node.display_constructed_as().is_none() && node.try_layout_data_mut().is_none() {
            return;
        }
        let previous = *node.final_layout();
        *node.final_layout_mut() = *layout;
        if previous != *layout {
            let interior_changed = previous.size != layout.size
                || previous.scrollable_overflow_rect != layout.scrollable_overflow_rect
                || previous.border != layout.border
                || previous.padding != layout.padding
                || previous.scrollbar_size != layout.scrollbar_size
                || previous.order != layout.order;
            self.doc
                .scratch
                .layout_changed_nodes
                .push((dom_id, interior_changed));
        }
    }

    fn is_out_of_flow(&self, node_id: NodeId) -> bool {
        self.node_from_id(node_id)
            .out_of_flow
            .load(core::sync::atomic::Ordering::Relaxed)
    }

    fn hoisted_child_count(&self, node_id: NodeId) -> usize {
        self.node_from_id(node_id).hoisted_children().len()
    }

    fn get_hoisted_child_id(&self, node_id: NodeId, index: usize) -> NodeId {
        taffy_node_id(self.node_from_id(node_id).hoisted_children()[index])
    }
}

pub(crate) struct TaffyDebugTree<'doc>(pub(crate) &'doc BaseDocument);

impl TaffyDebugTree<'_> {
    fn node_from_id(&self, node_id: NodeId) -> &Node {
        &self.0.nodes[dom_node_id(node_id)]
    }
}

impl TraversePartialTree for TaffyDebugTree<'_> {
    type ChildIter<'a>
        = SliceChildIter<'a>
    where
        Self: 'a;

    fn child_ids(&self, node_id: NodeId) -> Self::ChildIter<'_> {
        SliceChildIter::new(self.node_from_id(node_id).layout_children().unwrap_or(&[]))
    }

    fn child_count(&self, node_id: NodeId) -> usize {
        self.node_from_id(node_id)
            .layout_children()
            .map_or(0, <[crate::NodeId]>::len)
    }

    fn get_child_id(&self, node_id: NodeId, index: usize) -> NodeId {
        taffy_node_id(
            self.node_from_id(node_id)
                .layout_children()
                .expect("get_child_id called on node without layout_children")[index],
        )
    }
}

impl TraverseTree for TaffyDebugTree<'_> {}

impl PrintTree for TaffyDebugTree<'_> {
    fn get_debug_label(&self, node_id: NodeId) -> &'static str {
        let node = &self.node_from_id(node_id);

        match node.data {
            NodeData::Document(_) => "DOCUMENT",
            // NodeData::Doctype { .. } => return "DOCTYPE",
            NodeData::Text { .. } => node.node_debug_str().leak(),
            NodeData::Comment { .. } => "COMMENT",
            NodeData::AnonymousBlock(_) => "ANONYMOUS BLOCK",
            NodeData::Element(_) => {
                let style = node.layout_style();
                let display = match node.taffy_display() {
                    Display::Flex => match taffy::FlexboxContainerStyle::flex_direction(&style) {
                        FlexDirection::Row | FlexDirection::RowReverse => "FLEX ROW",
                        FlexDirection::Column | FlexDirection::ColumnReverse => "FLEX COL",
                    },
                    Display::Grid => "GRID",
                    Display::Block => "BLOCK",
                    Display::FlowRoot => "FLOW ROOT",
                    Display::None => "NONE",
                };
                format!("{} ({})", node.node_debug_str(), display).leak()
            } // NodeData::ProcessingInstruction { .. } => return "PROCESSING INSTRUCTION",
        }
    }

    fn get_final_layout(&self, node_id: NodeId) -> Layout {
        *self.node_from_id(node_id).final_layout()
    }
}

// pub struct ChildIter<'a>(std::slice::Iter<'a, usize>);
// impl<'a> Iterator for ChildIter<'a> {
//     type Item = NodeId;
//     fn next(&mut self) -> Option<Self::Item> {
//         self.0.next().copied().map(NodeId::from)
//     }
// }

pub(crate) struct SliceChildIter<'a> {
    items: &'a [crate::NodeId],
    idx: usize,
}
impl<'a> SliceChildIter<'a> {
    fn new(items: &'a [crate::NodeId]) -> Self {
        Self { items, idx: 0 }
    }
}

impl Iterator for SliceChildIter<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<Self::Item> {
        self.items.get(self.idx).map(|id| {
            self.idx += 1;
            taffy_node_id(*id)
        })
    }
}

fn with_known_width(inputs: taffy::tree::LayoutInput, width: f32) -> taffy::tree::LayoutInput {
    taffy::tree::LayoutInput {
        known_dimensions: taffy::Size {
            width: Some(width),
            ..inputs.known_dimensions
        },
        ..inputs
    }
}

#[cfg(feature = "floats")]
fn float_contribution(block_ctx: &BlockContext<'_>) -> f32 {
    block_ctx.floated_content_height_contribution()
}

#[cfg(not(feature = "floats"))]
fn float_contribution(_block_ctx: &BlockContext<'_>) -> f32 {
    f32::NEG_INFINITY
}

#[cfg(feature = "floats")]
fn add_float_contribution(block_ctx: &mut BlockContext<'_>, contribution: f32) {
    block_ctx.add_child_floated_content_height_contribution(contribution);
}

#[cfg(not(feature = "floats"))]
fn add_float_contribution(_block_ctx: &mut BlockContext<'_>, _contribution: f32) {}
