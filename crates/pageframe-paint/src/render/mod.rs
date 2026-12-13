mod backdrop;
mod background;
mod border;
mod box_shadow;
mod broken_image;
mod clip_path;
mod column_rule;
mod cx_style;
mod date_field;
mod form_controls;
mod inline_groups;
mod mask;
mod miter;
mod outline;
mod pixels;
pub(crate) use pixels::device_round;
mod projection;
mod resizer;
mod ring;
mod select_popup;
mod table_borders;
mod text_field;

use pageframe_dom::CopyStyleGetters;
use pageframe_dom::WritingModeExt as _;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use self::cx_style::CxStyle;
use super::kurbo_css::CssBox;
use crate::blend::convert_blend_mode;
use crate::color::{Color, ToColorColor};
use crate::debug_overlay::render_debug_overlay;
use crate::filters::{FilterOutput, filter_reach, filtered_image, pixel_filters};
use crate::kurbo_css::{NonUniformRoundedRectRadii, flatten_quarter_arcs};
use crate::layers::LayerManager;
use crate::retained::{
    CacheLookup, CaptureState, LOCAL_CLIP_MARGIN, MAX_FULL_RECORD_EXTENT, MIN_CACHED_COMMANDS,
    RetainedCacheKey, RetainedFragmentCache, RetainedRecorder, SCROLL_BAND_MARGIN,
    canonical_f64_bits, decompose_retained_transform, rect_contains_rect,
    scene_supports_directwrite,
};
use crate::sizing::compute_object_fit;
use crate::text::{DrawTextContext, LineEllipsis, TextPaintOptions};
use crate::{CustomWidgetSceneMap, SELECTION_COLOR};
use pageframe_dom::DISCLOSURE_MARKER_SIZE_EM;
use pageframe_dom::node::{
    ListItemLayout, ListItemLayoutPosition, Marker, MarkerShape, MarkerSymbol, NodeData,
    PixelFormat, RasterImageData, SpecialElementData, TextBrush, TextInputData, TextNodeData,
};
use pageframe_dom::{
    BaseDocument, ElementData, HoistedPaintChild, Node, NodeId, skips_contents_for_style,
};
use pageframe_render::{PaintScene, RetainedFragment, Scene, replay_scene_ref};
use pageframe_traits::devtools::DevtoolSettings;

use num_traits::ToPrimitive as _;
use style::values::computed::{BorderCornerRadius, BorderStyle, ColorOrAuto};
use style::{
    dom::TElement,
    properties::{
        ComputedValues, generated::longhands::visibility::computed_value::T as StyloVisibility,
        style_structs::Font,
    },
    values::{
        computed::{CSSPixelLength, Contain, Overflow},
        specified::box_::{DisplayInside, DisplayOutside},
        specified::image::ImageRendering,
    },
};

use kurbo::{self, Affine, Insets, Point, Rect, Shape, Size, Stroke, Vec2};
use peniko::{self, BlendMode, Fill, ImageData, ImageSampler};
use style::computed_values::direction::T as Direction;
use style::computed_values::float::T as StyloFloat;
use style::computed_values::isolation::T as Isolation;
use style::computed_values::position::T as StyloPosition;
use style::logical_geometry::PhysicalSide;
use taffy::Layout;

const SPAN_GROUP_REACH: f64 = 256.0;

/// An opacity just below 1.0, used to force the renderer to allocate an isolated
/// buffer for mask and text-clip isolation layers. Renderers (e.g. `vello_cpu`) may optimize
/// layers with `Mix::Normal`/`Compose::SrcOver` and an opacity of exactly 1.0 into
/// plain non-isolated clip layers, in which case the `Compose::DestIn` mask
/// compositing would erase the backdrop behind the element as well as the element's own
/// content.
pub(super) const ALMOST_OPAQUE: f32 = 1.0 - f32::EPSILON;

/// A short-lived struct which holds a bunch of parameters for rendering a scene so
/// that we don't have to pass them down as parameters
pub(crate) struct PageframeDomPainter<'dom, 'a> {
    /// Input parameters (read only) for generating the Scene
    pub(crate) dom: &'dom BaseDocument,
    pub(crate) scale: f64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) initial_x: f64,
    pub(crate) initial_y: f64,
    /// The id of the document's root element (cached to avoid re-resolving it for every element)
    pub(crate) root_element_id: Option<NodeId>,
    canvas_source: Option<NodeId>,
    /// Scrollbar hover/drag state, resolved once per scene like the root element
    #[cfg(feature = "scrollbars")]
    pub(crate) hovered_scrollbar: Option<pageframe_dom::node::ScrollbarRef>,
    #[cfg(feature = "scrollbars")]
    pub(crate) scrollbar_drag_target: Option<pageframe_dom::node::ScrollbarRef>,
    pub(crate) layer_manager: LayerManager,
    /// Reusable scratch allocations shared by all text layouts painted for this document.
    pub(crate) draw_text_context: RefCell<DrawTextContext>,
    pub(crate) deferred_paints: RefCell<Vec<DeferredPaint>>,
    deferred_batches: RefCell<Vec<Vec<DeferredPaint>>>,
    pub(crate) table_edges: RefCell<HashMap<NodeId, Option<Rc<table_borders::Edges>>>>,
    inline_paints: RefCell<HashMap<NodeId, Rc<inline_groups::InlinePaint>>>,
    /// Cached selection ranges for O(1) lookup: `node_id` -> (`start_offset`, `end_offset`)
    pub(crate) selection_ranges: HashMap<NodeId, (usize, usize)>,

    // Pre-computed `Scene`s for each CustomWidget
    pub(crate) custom_widget_scenes: &'a CustomWidgetSceneMap,
    pub(crate) backdrop_stop: Option<NodeId>,
    pub(crate) backdrop_reached: Cell<bool>,
    backdrop_root: Option<NodeId>,
    backdrop_started: Cell<bool>,
    backdrop_depth: usize,
    backdrops: Rc<RefCell<HashMap<NodeId, Option<backdrop::Backdrop>>>>,
    top_layer_node: Cell<Option<NodeId>>,
    pub(super) capture_state: Cell<Option<CaptureState>>,
    pub(super) in_projection: Cell<bool>,
}

impl<'dom, 'a> PageframeDomPainter<'dom, 'a> {
    /// Create a new `PageframeDomPainter` for the given document
    pub(crate) fn new(
        dom: &'dom BaseDocument,
        scale: f64,
        width: u32,
        height: u32,
        initial_x: f64,
        initial_y: f64,
        custom_widget_scenes: &'a CustomWidgetSceneMap,
    ) -> Self {
        let selection_ranges: HashMap<NodeId, (usize, usize)> = dom
            .get_text_selection_ranges()
            .into_iter()
            .map(|(node_id, start, end)| (node_id, (start, end)))
            .collect();

        let layer_manager = LayerManager::default();
        let root_element_id = dom.try_root_element().map(|el| el.id);
        let canvas_source = background::canvas_background_source(dom);

        Self {
            dom,
            scale,
            width,
            height,
            initial_x,
            initial_y,
            root_element_id,
            canvas_source,
            #[cfg(feature = "scrollbars")]
            hovered_scrollbar: dom.hovered_scrollbar(),
            #[cfg(feature = "scrollbars")]
            scrollbar_drag_target: dom.scrollbar_drag_target(),
            layer_manager,
            draw_text_context: RefCell::new(DrawTextContext::take()),
            deferred_paints: RefCell::new(Vec::new()),
            deferred_batches: RefCell::new(Vec::new()),
            table_edges: RefCell::new(HashMap::new()),
            inline_paints: RefCell::new(HashMap::new()),
            selection_ranges,
            custom_widget_scenes,
            backdrop_stop: None,
            backdrop_reached: Cell::new(false),
            backdrop_root: None,
            backdrop_started: Cell::new(true),
            backdrop_depth: 0,
            backdrops: Rc::default(),
            top_layer_node: Cell::new(None),
            capture_state: Cell::new(None),
            in_projection: Cell::new(false),
        }
    }

    /// Draw the current tree to current render surface
    /// Eventually we'll want the surface itself to be passed into the render function, along with things like the viewport
    ///
    /// This assumes styles are resolved and layout is complete.
    /// Make sure you do those before trying to render
    pub(crate) fn paint_scene(&self, scene: &mut impl PaintScene) {
        if self.dom.has_pending_critical_resources() {
            return;
        }

        // Simply render the document (the root element (note that this is not the same as the root node)))
        // scene.reset();
        let viewport_scroll = self.dom.as_ref().viewport_scroll();

        // A document without a root element (e.g. an empty iframe sub-document) has
        // nothing to paint.
        let Some(root_element) = self.dom.as_ref().try_root_element() else {
            return;
        };
        let root_id = root_element.id;
        let bg_width = f64::from(self.width).max(f64::from(root_element.final_layout().size.width));
        let bg_height =
            f64::from(self.height).max(f64::from(root_element.final_layout().size.height));

        let background_color = self
            .canvas_source
            .and_then(|id| self.dom.as_ref().get_node(id))
            .and_then(|source| source.primary_styles())
            .map(|style| {
                let current_color = style.clone_color();
                style
                    .get_background_color()
                    .resolve_to_absolute(&current_color)
            });

        if let Some(bg_color) = background_color {
            let bg_color = bg_color.as_srgb_color();
            let rect =
                Rect::from_origin_size((self.initial_x, self.initial_y), (bg_width, bg_height));
            scene.fill(Fill::NonZero, Affine::IDENTITY, bg_color, None, &rect);
        }

        // The root clip rectangle is the viewport (in screen coordinates, with the
        // initial offset already subtracted). Elements outside of this are culled, and
        // scrollports narrow this rectangle further for their descendants.
        let viewport_clip_rect = Rect::new(0.0, 0.0, f64::from(self.width), f64::from(self.height));

        self.render_element(
            scene,
            root_id,
            Affine::translate(Vec2 {
                x: self.initial_x - (viewport_scroll.x * self.scale),
                y: self.initial_y - (viewport_scroll.y * self.scale),
            }),
            viewport_clip_rect,
        );
        self.draw_top_layer(scene, viewport_clip_rect);
        self.draw_select_popup(scene);
        self.draw_date_popup(scene);

        // Render debug overlay
        if self.dom.devtools().highlight_hover
            && let Some(node_id) = self.dom.as_ref().get_hover_node_id()
        {
            render_debug_overlay(
                scene,
                self.dom,
                node_id,
                self.scale,
                self.initial_x,
                self.initial_y,
            );
        }
        if let Some(node_id) = self.dom.devtools().highlight_node
            // Only nodes with element data have a layout to visualise
            && self
                .dom
                .as_ref()
                .get_node(node_id)
                .is_some_and(|node| node.element_data().is_some())
        {
            render_debug_overlay(
                scene,
                self.dom,
                node_id,
                self.scale,
                self.initial_x,
                self.initial_y,
            );
        }
    }

    fn draw_top_layer(&self, scene: &mut impl PaintScene, clip_rect: Rect) {
        let dom = self.dom;
        let viewport = Rect::from_origin_size(
            (self.initial_x, self.initial_y),
            (f64::from(self.width), f64::from(self.height)),
        );
        for &node_id in dom.top_layer() {
            if self.backdrop_reached.get() {
                return;
            }
            let Some(node) = dom.get_node(node_id) else {
                continue;
            };
            if matches!(node.taffy_display(), taffy::Display::None) {
                continue;
            }
            if let Some(style) = dom.backdrop_style(node_id) {
                let current_color = style.clone_color();
                let color = style
                    .get_background_color()
                    .resolve_to_absolute(&current_color)
                    .as_srgb_color()
                    .multiply_alpha(style.get_effects().opacity);
                if color.components[3] > 0.0 {
                    scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &viewport);
                }
            }
            let origin = dom.top_layer_origin(node_id);
            let transform = Affine::translate(Vec2 {
                x: self.initial_x + f64::from(origin.x) * self.scale,
                y: self.initial_y + f64::from(origin.y) * self.scale,
            });
            self.top_layer_node.set(Some(node_id));
            self.render_element(scene, node_id, transform, clip_rect);
            self.top_layer_node.set(None);
        }
    }

    fn node_transform(&self, node: &Node, parent: Affine) -> Affine {
        self.node_position(node, parent) * node.transform().copied().unwrap_or_default()
    }

    fn node_position(&self, node: &Node, parent: Affine) -> Affine {
        let location = node.final_layout().location + node.sticky_offset();
        parent
            * Affine::translate(
                Vec2::new(f64::from(location.x), f64::from(location.y)) * self.scale,
            )
    }

    fn scrolled_transform(&self, node: &Node, transform: Affine) -> Affine {
        transform.then_translate(Vec2 {
            x: -node.scroll_offset().x * self.scale,
            y: -node.scroll_offset().y * self.scale,
        })
    }

    fn should_clip_node(&self, node: &Node, styles: &ComputedValues) -> bool {
        let box_style = styles.get_box();
        let contain_paint = box_style.slow_clone_contain().contains(Contain::PAINT) && {
            let display = styles.clone_display();
            let is_internal_table_box_other_than_cell = display.outside()
                == DisplayOutside::InternalTable
                && display.inside() != DisplayInside::TableCell;
            !display.is_inline_flow() && !is_internal_table_box_other_than_cell
        };
        let element = node.element_data();
        self.root_element_id != Some(node.id)
            && (element.and_then(ElementData::raster_image_data).is_some()
                || element.and_then(ElementData::sub_doc_data).is_some()
                || element.and_then(ElementData::text_input_data).is_some()
                || contain_paint
                || node
                    .used_overflow()
                    .is_some_and(|overflow| overflow != (Overflow::Visible, Overflow::Visible)))
    }

    fn draw_text_mask(
        &self,
        scene: &mut impl PaintScene,
        node_id: NodeId,
        transform: Affine,
        root: bool,
    ) {
        let node = &self.dom.as_ref().tree()[node_id];
        if matches!(node.taffy_display(), taffy::Display::None) || (!root && node.is_out_of_flow())
        {
            return;
        }
        let Some(styles) = node.primary_styles() else {
            return;
        };
        if styles.get_inherited_box().visibility != StyloVisibility::Visible
            || node.element_data().is_none()
        {
            return;
        }
        let cx = self.element_cx(node, *node.final_layout(), transform, None);
        let should_clip = self.should_clip_node(node, &styles);
        let pushed = if !should_clip {
            false
        } else if cx.text_input.is_some() {
            self.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                transform,
                &cx.frame.text_input_clip_rect(),
                None,
                None,
            )
        } else if !cx.frame.has_border_radius() {
            self.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                transform,
                &cx.frame.padding_box,
                None,
                None,
            )
        } else {
            self.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                transform,
                &cx.frame.padding_box_shape(),
                None,
                None,
            )
        };
        let transform = self.scrolled_transform(node, transform);
        self.stroke_inline_text_mask(scene, node, &styles, &cx, transform);
        if let Some(children) = node.layout_children() {
            for &child_id in children {
                let child = &self.dom.as_ref().tree()[child_id];
                if let SpecialElementData::TableRoot(table) = &cx.element.special_data
                    && table.cell_is_collapsed(child_id)
                    && !is_painted_above_text(child, false)
                {
                    continue;
                }
                self.draw_text_mask(
                    scene,
                    child_id,
                    self.node_transform(child, transform),
                    false,
                );
            }
        }
        self.layer_manager.maybe_pop_layer(scene, pushed);
    }

    fn stroke_inline_text_mask(
        &self,
        scene: &mut impl PaintScene,
        node: &Node,
        styles: &ComputedValues,
        cx: &ElementCx<'_, '_>,
        transform: Affine,
    ) {
        let Some(layout) = node
            .flags
            .is_inline_root()
            .then_some(&cx.element.inline_layout_data)
            .and_then(Option::as_ref)
        else {
            return;
        };
        let layout_box = node.final_layout();
        let subpixel_offset = layout.content_box_subpixel_offset;
        let origin_x =
            f64::from(layout_box.padding.left + layout_box.border.left + subpixel_offset.x)
                - node.scroll_offset().x;
        let origin_y =
            f64::from(layout_box.padding.top + layout_box.border.top + subpixel_offset.y)
                - node.scroll_offset().y;
        let is_vertical = styles.writing_mode.is_vertical();
        let text_transform = transform
            * Affine::translate((origin_x * self.scale, origin_y * self.scale))
            * cx.inline_axes(is_vertical)
            * Affine::translate((0.0, f64::from(layout.block_offset) * self.scale));
        let text_transform = if is_vertical {
            snap_vertical_baseline(text_transform, transform)
        } else {
            text_transform
        };
        let (visible_lines, ellipsis) = line_ellipsis(
            styles,
            &layout.layout,
            cx.inline_content_extent(is_vertical),
            pageframe_dom::util::inherited_clamp_line(node),
        );
        crate::text::stroke_text(
            scene,
            layout.layout.lines().take(visible_lines),
            self.dom,
            text_transform,
            TextPaintOptions {
                scale: self.scale,
                brush_override: Some(Color::BLACK),
                ellipsis,
                text: Some(&layout.text),
                group: None,
                flat_ancestors: false,
                decorate: true,
            },
            node.id,
            &mut self.draw_text_context.borrow_mut(),
        );
    }

    /// Renders a node, but is guaranteed that the node is an element
    /// This is because the `font_size` is calculated from layout resolution and all text is rendered directly here, instead
    /// of a separate text stroking phase.
    ///
    /// In Pageframe, text styling gets its attributes from its container element/resolved styles
    /// In other libraries, text gets its attributes from a `text` element - this is not how HTML works.
    ///
    /// Text is drawn from its container element, so its styles are already at hand and we
    /// never walk back up to the parent or pass styles down.
    pub(super) fn poison_retained_capture(&self) {
        if let Some(mut state) = self.capture_state.get() {
            state.poisoned = true;
            self.capture_state.set(Some(state));
        }
    }

    pub(super) fn poison_if_escapes_retained_capture(&self, bounds: impl FnOnce() -> Rect) -> bool {
        if let Some(capture) = self.capture_state.get()
            && !rect_contains_rect(capture.viewport, bounds())
        {
            self.poison_retained_capture();
            return true;
        }
        false
    }

    fn capture_is_poisoned(&self) -> bool {
        self.capture_state.get().is_some_and(|state| state.poisoned)
    }

    fn render_element(
        &self,
        scene: &mut impl PaintScene,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) {
        let node = &self.dom.as_ref().tree()[node_id];
        match self.projection(node) {
            Some(projection) => {
                if self.capture_state.get().is_some() {
                    self.poison_retained_capture();
                    return;
                }
                self.render_projected_element(
                    scene,
                    node_id,
                    parent_style_transform,
                    clip_rect,
                    &projection,
                );
            }
            None => {
                self.render_element_with(scene, node_id, parent_style_transform, clip_rect, None);
            }
        }
    }

    fn render_element_with(
        &self,
        scene: &mut impl PaintScene,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
        own_transform: Option<Affine>,
    ) {
        if self.backdrop_stop == Some(node_id) {
            self.backdrop_reached.set(true);
        }
        if self.backdrop_reached.get() || self.capture_is_poisoned() {
            return;
        }
        if self.top_layer_node.get() != Some(node_id) && self.dom.as_ref().is_in_top_layer(node_id)
        {
            return;
        }
        let is_backdrop_root = self.backdrop_root == Some(node_id);
        if is_backdrop_root {
            self.backdrop_started.set(true);
        }
        let node = &self.dom.as_ref().tree()[node_id];
        if matches!(node.taffy_display(), taffy::Display::None) {
            return;
        }
        let Some(styles) = node.primary_styles() else {
            return;
        };
        if self.node_poisons_retained_capture(node, &styles, is_backdrop_root) {
            self.poison_retained_capture();
            return;
        }
        if node.local_name() == "input"
            && node
                .element_data()
                .and_then(ElementData::input_type)
                .as_deref()
                == Some("hidden")
        {
            return;
        }
        let hidden = styles.get_inherited_box().visibility != StyloVisibility::Visible;
        if hidden
            && self.handle_hidden_visibility(
                scene,
                node,
                &styles,
                parent_style_transform,
                clip_rect,
            )
        {
            return;
        }

        let Some(effects) = self.resolve_element_effects(node, &styles, is_backdrop_root) else {
            return;
        };
        let Some(geometry) = self.compute_element_geometry(
            node,
            &styles,
            parent_style_transform,
            own_transform,
            &effects.filters,
            clip_rect,
        ) else {
            return;
        };

        #[cfg(feature = "custom-widget")]
        let custom_widget_scene = self.custom_widget_scenes.get(&(self.dom.id(), node_id));
        #[cfg(not(feature = "custom-widget"))]
        let custom_widget_scene = None;

        let mut cx = self.element_cx(
            node,
            *node.final_layout(),
            geometry.transform,
            custom_widget_scene,
        );
        let (clip_mode, child_clip_rect) = Self::resolve_clip_mode(
            &cx,
            geometry.should_clip,
            geometry.screen_transform,
            clip_rect,
        );
        let options = PaintLayerOptions {
            opacity: effects.opacity,
            row_opacity: effects.row_opacity,
            filters: &effects.filters,
            content_position: geometry.content_position,
            child_clip_rect,
            clip_mode,
            is_backdrop_root,
            hidden,
            has_own_transform: own_transform.is_some(),
        };
        self.paint_element_layers(scene, &mut cx, &styles, &options);
    }

    fn resolve_element_effects(
        &self,
        node: &Node,
        styles: &ComputedValues,
        is_backdrop_root: bool,
    ) -> Option<ElementEffects> {
        let effects = styles.get_effects();
        if effects.opacity == 0.0 {
            return None;
        }
        let opacity = if is_backdrop_root {
            1.0
        } else {
            effects.opacity
        };
        let row_opacity = node.row_opacity()
            * node.removed_cell_opacity()
            * node.skipped_ancestor_opacity()
            * node.inline_ancestor_opacity();
        if row_opacity == 0.0 {
            return None;
        }
        let filters = if is_backdrop_root || effects.filter.0.is_empty() {
            Vec::new()
        } else {
            pixel_filters(&effects.filter.0, &styles.clone_color(), self.scale)
        };
        Some(ElementEffects {
            opacity,
            row_opacity,
            filters,
        })
    }

    fn compute_element_geometry(
        &self,
        node: &Node,
        styles: &ComputedValues,
        parent_style_transform: Affine,
        own_transform: Option<Affine>,
        filters: &[crate::filters::PixelFilter],
        clip_rect: Rect,
    ) -> Option<ElementGeometry> {
        let should_clip = self.should_clip_node(node, styles);
        let taffy::Layout {
            size,
            border,
            padding,
            ..
        } = *node.final_layout();
        let box_size = Size::new(
            f64::from(size.width) * self.scale,
            f64::from(size.height) * self.scale,
        );
        let border_box = Rect::from_origin_size(Point::ORIGIN, box_size);
        let scaled_pb = (padding + border).map(f64::from);
        let content_position = Point {
            x: scaled_pb.left,
            y: scaled_pb.top,
        };
        let content_box_size = Size {
            width: (f64::from(size.width) - scaled_pb.left - scaled_pb.right) * self.scale,
            height: (f64::from(size.height) - scaled_pb.top - scaled_pb.bottom) * self.scale,
        };

        let overflow = *node.scrollable_overflow();
        let transform = match own_transform {
            Some(own) => self.node_position(node, parent_style_transform) * own,
            None => self.node_transform(node, parent_style_transform),
        };
        let screen_transform = if self.capture_state.get().is_some() {
            transform
        } else {
            Affine::translate(Vec2 {
                x: -self.initial_x,
                y: -self.initial_y,
            }) * transform
        };
        let screen_bbox = screen_transform.transform_rect_bbox(overflow.union(border_box));
        let reach = filter_reach(filters);
        let screen_bbox = Rect::new(
            screen_bbox.x0 + reach.x0,
            screen_bbox.y0 + reach.y0,
            screen_bbox.x1 + reach.x1,
            screen_bbox.y1 + reach.y1,
        );
        if is_culled_or_unrepresentable(screen_bbox, clip_rect) {
            return None;
        }
        if !filters.is_empty() && self.poison_if_escapes_retained_capture(|| screen_bbox) {
            return None;
        }
        let clip_area = content_box_size.width * content_box_size.height;
        let overflow_area =
            node.scrollable_overflow().width() * node.scrollable_overflow().height();
        if should_clip && clip_area < 0.01 && overflow_area < 0.01 {
            return None;
        }
        Some(ElementGeometry {
            should_clip,
            content_position,
            transform,
            screen_transform,
        })
    }

    fn resolve_clip_mode(
        cx: &ElementCx<'_, '_>,
        should_clip: bool,
        screen_transform: Affine,
        clip_rect: Rect,
    ) -> (ClipMode, Rect) {
        let clip_mode = if !should_clip {
            ClipMode::None
        } else if cx.text_input.is_some() {
            ClipMode::TextInput
        } else {
            ClipMode::PaddingBox
        };
        let child_clip_rect = match clip_mode {
            ClipMode::None => clip_rect,
            ClipMode::TextInput => clip_rect
                .intersect(screen_transform.transform_rect_bbox(cx.frame.text_input_clip_rect())),
            ClipMode::PaddingBox => {
                clip_rect.intersect(screen_transform.transform_rect_bbox(cx.frame.padding_box))
            }
        };
        (clip_mode, child_clip_rect)
    }

    fn handle_hidden_visibility(
        &self,
        scene: &mut impl PaintScene,
        node: &Node,
        styles: &ComputedValues,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) -> bool {
        if self.root_element_id == Some(node.id) {
            let transform = self.node_transform(node, parent_style_transform);
            self.element_cx(node, *node.final_layout(), transform, None)
                .draw_canvas_background(scene);
        }
        if styles.clone_display().inside() == DisplayInside::TableCell
            && styles.get_inherited_box().visibility == StyloVisibility::Collapse
        {
            let transform = self.node_transform(node, parent_style_transform);
            let cx = self.element_cx(node, *node.final_layout(), transform, None);
            let base = self.deferred_paints.borrow().len();
            cx.draw_children(scene, transform, clip_rect, Some(base));
            return true;
        }
        !self.has_visible_descendant(node)
    }

    fn paint_element_layers(
        &self,
        scene: &mut impl PaintScene,
        cx: &mut ElementCx<'_, '_>,
        styles: &ComputedValues,
        options: &PaintLayerOptions<'_>,
    ) {
        let node = cx.node;
        let clip_path_shape = if options.is_backdrop_root {
            None
        } else {
            self.dom.clip_path_of(node)
        };
        let has_clip_path = clip_path_shape.is_some();
        let clip_fill = if clip_path_shape.as_ref().is_some_and(|clip| clip.evenodd) {
            Fill::EvenOdd
        } else {
            Fill::NonZero
        };
        let mut clip_path_for_layer = clip_path_shape.map_or_default(|clip| clip.path);
        if has_clip_path {
            clip_path_for_layer.apply_affine(Affine::scale(self.scale));
            if let Some(phase) = pixel_phase(cx.transform) {
                clip_path_for_layer = flatten_quarter_arcs(&clip_path_for_layer, phase);
            }
        }

        let css_clip_rect = cx.css_clip_rect();
        if css_clip_rect.is_some_and(|rect| rect.is_zero_area()) {
            return;
        }
        let outer_layers =
            self.push_outer_effect_layers(scene, cx.transform, css_clip_rect, styles, options);
        let body = self.build_effect_body(
            cx,
            styles,
            options,
            has_clip_path || css_clip_rect.is_some(),
        );

        if options.filters.is_empty() && !has_clip_path && body.paints_own_box {
            cx.draw_box_shadow_under_legend(scene);
        }
        let backdrop = if options.is_backdrop_root || options.hidden {
            None
        } else {
            self.backdrop(node, styles, cx, options.has_own_transform)
        };

        self.layer_manager.maybe_with_clip_layer(
            scene,
            has_clip_path,
            clip_fill,
            cx.transform,
            &clip_path_for_layer,
            |scene| {
                self.paint_filtered_or_direct(
                    scene,
                    cx,
                    &body,
                    options,
                    has_clip_path,
                    backdrop.as_ref(),
                );
            },
        );

        self.layer_manager
            .maybe_pop_layer(scene, outer_layers.blend);
        self.layer_manager.maybe_pop_layer(scene, outer_layers.row);
        self.layer_manager
            .maybe_pop_layer(scene, outer_layers.css_clip);
    }

    fn push_outer_effect_layers(
        &self,
        scene: &mut impl PaintScene,
        transform: Affine,
        css_clip_rect: Option<Rect>,
        styles: &ComputedValues,
        options: &PaintLayerOptions<'_>,
    ) -> OuterEffectLayers {
        let css_clip = self.layer_manager.maybe_push_layer(
            scene,
            css_clip_rect.is_some(),
            BlendMode::default(),
            1.0,
            transform,
            &css_clip_rect.unwrap_or(Rect::ZERO),
            None,
            None,
        );
        let row = self.layer_manager.maybe_push_layer(
            scene,
            options.row_opacity < 1.0,
            BlendMode::default(),
            options.row_opacity,
            Affine::IDENTITY,
            &self.viewport_rect(),
            None,
            None,
        );

        let effects = styles.get_effects();
        let blend_mode = if options.is_backdrop_root {
            BlendMode::default()
        } else {
            convert_blend_mode(effects.mix_blend_mode)
        };
        let isolate = styles.get_box().isolation == Isolation::Isolate;
        let blend = self.layer_manager.maybe_push_layer(
            scene,
            isolate || blend_mode != BlendMode::default(),
            blend_mode,
            if isolate { 1.0 - f32::EPSILON } else { 1.0 },
            Affine::IDENTITY,
            &self.viewport_rect(),
            None,
            None,
        );
        OuterEffectLayers {
            css_clip,
            row,
            blend,
        }
    }

    fn build_effect_body<'node>(
        &self,
        cx: &ElementCx<'node, '_>,
        styles: &ComputedValues,
        options: &PaintLayerOptions<'_>,
        has_clip: bool,
    ) -> EffectBody<'node> {
        let node = cx.node;
        let parent = node
            .layout_parent
            .get()
            .and_then(|parent_id| self.dom.as_ref().tree().get(parent_id));
        let is_removed_cell = parent.and_then(Node::element_data).is_some_and(|element| {
            match &element.special_data {
                SpecialElementData::TableRoot(table) => table.cell_is_collapsed(node.id),
                _ => false,
            }
        });
        let paints_own_box =
            !options.hidden && !node.is_inline_with_only_block_children() && !is_removed_cell;
        let parent_is_flex_or_grid = parent.is_some_and(is_flex_or_grid);
        let is_table_part = parent.is_some_and(|parent| parent.flags.is_table_root());
        let is_paint_scope = parent.is_none_or(|parent| parent.flags.is_inline_root())
            || (parent_is_flex_or_grid && !is_table_part)
            || node.stacking_context().is_some()
            || is_painted_above_text(node, parent_is_flex_or_grid)
            || styles.clone_float() != StyloFloat::None
            || node.flags.is_table_root()
            || node.columns().is_some()
            || options.clip_mode != ClipMode::None
            || !options.filters.is_empty()
            || has_clip
            || options.has_own_transform
            || cx.custom_widget_scene.is_some();
        EffectBody {
            node,
            is_paint_scope,
            paints_own_box,
            clip_mode: options.clip_mode,
            content_position: options.content_position,
            child_clip_rect: options.child_clip_rect,
        }
    }

    fn paint_filtered_or_direct(
        &self,
        scene: &mut impl PaintScene,
        cx: &mut ElementCx<'_, '_>,
        body: &EffectBody<'_>,
        options: &PaintLayerOptions<'_>,
        has_clip_path: bool,
        backdrop: Option<&backdrop::Backdrop>,
    ) {
        let mask_layer_pushed = !options.is_backdrop_root && cx.maybe_push_css_mask_layer(scene);
        let unscrolled_transform = cx.transform;
        let has_opacity = options.opacity < 1.0;

        if options.filters.is_empty() {
            self.layer_manager.maybe_with_layer(
                scene,
                has_opacity,
                BlendMode::default(),
                options.opacity,
                Affine::IDENTITY,
                &self.viewport_rect(),
                None,
                None,
                |scene| {
                    if has_clip_path && body.paints_own_box {
                        cx.draw_box_shadow_under_legend(scene);
                    }
                    self.draw_backdrop(scene, cx, backdrop);
                    self.paint_effect_body_or_retained(
                        cx,
                        scene,
                        body,
                        options,
                        backdrop.is_some(),
                    );
                    cx.transform = unscrolled_transform;
                    if !options.hidden {
                        cx.draw_outline(scene);
                    }
                },
            );
            cx.transform = unscrolled_transform;
            if !options.hidden {
                cx.draw_resizer(scene);
                cx.draw_focus_ring(scene);
            }
        } else {
            let mut recording = Scene::new();
            if body.paints_own_box {
                cx.draw_box_shadow_under_legend(&mut recording);
            }
            self.draw_backdrop(&mut recording, cx, backdrop);
            self.paint_effect_body(cx, &mut recording, body);
            cx.transform = unscrolled_transform;
            if !options.hidden {
                cx.draw_outline(&mut recording);
                cx.draw_resizer(&mut recording);
                cx.draw_focus_ring(&mut recording);
            }
            match filtered_image(recording, options.filters, self.viewport_rect()) {
                FilterOutput::Image(image, region) => {
                    self.layer_manager.maybe_with_layer(
                        scene,
                        has_opacity,
                        BlendMode::default(),
                        options.opacity,
                        Affine::IDENTITY,
                        &region,
                        None,
                        None,
                        |scene| {
                            scene.draw_image(
                                image.as_ref(),
                                Affine::translate((region.x0, region.y0)),
                            );
                        },
                    );
                }
                FilterOutput::Unfiltered(recording) => {
                    self.layer_manager.maybe_with_layer(
                        scene,
                        has_opacity,
                        BlendMode::default(),
                        options.opacity,
                        Affine::IDENTITY,
                        &self.viewport_rect(),
                        None,
                        None,
                        |scene| scene.append_scene(recording, Affine::IDENTITY),
                    );
                }
            }
        }

        cx.maybe_pop_css_mask_layer(scene, mask_layer_pushed);
    }

    fn has_visible_descendant(&self, node: &Node) -> bool {
        let tree = self.dom.as_ref().tree();
        let mut pending: Vec<NodeId> = node
            .children
            .iter()
            .copied()
            .chain(node.before())
            .chain(node.after())
            .collect();
        while let Some(id) = pending.pop() {
            let Some(child) = tree.get(id) else {
                continue;
            };
            if child.is_element()
                && child.primary_styles().is_some_and(|style| {
                    style.get_inherited_box().visibility == StyloVisibility::Visible
                })
            {
                return true;
            }
            pending.extend(child.children.iter().copied());
            pending.extend(child.before());
            pending.extend(child.after());
        }
        false
    }

    fn viewport_rect(&self) -> Rect {
        if let Some(capture) = self.capture_state.get() {
            return capture.viewport;
        }
        Rect::new(
            self.initial_x,
            self.initial_y,
            self.initial_x + f64::from(self.width),
            self.initial_y + f64::from(self.height),
        )
    }

    fn node_poisons_retained_capture(
        &self,
        node: &Node,
        styles: &ComputedValues,
        is_backdrop_root: bool,
    ) -> bool {
        if self.capture_state.get().is_none() {
            return false;
        }
        let local_name = node.local_name();
        let element = node.element_data();
        let effects = styles.get_effects();
        let has_blend = convert_blend_mode(effects.mix_blend_mode) != BlendMode::default();
        let is_dynamic_media = local_name == "video"
            || local_name == "canvas"
            || element.is_some_and(|el| {
                el.sub_doc_data().is_some()
                    || (node.is_focussed() && el.text_input_data().is_some())
            });
        #[cfg(feature = "custom-widget")]
        let is_custom_widget = self
            .custom_widget_scenes
            .contains_key(&(self.dom.id(), node.id))
            || element.is_some_and(|el| el.custom_widget_data().is_some());
        #[cfg(not(feature = "custom-widget"))]
        let is_custom_widget = false;

        is_backdrop_root
            || !effects.backdrop_filter.0.is_empty()
            || has_blend
            || is_dynamic_media
            || is_custom_widget
            || styles.get_box().position == StyloPosition::Sticky
    }

    fn sc_root_is_ineligible(cx: &ElementCx<'_, '_>, has_visible_scrollbar: bool) -> bool {
        use style::properties::generated::longhands::background_attachment::single_value::computed_value::T as BackgroundAttachment;

        let local_name = cx.node.local_name();
        let has_fixed_bg = cx
            .style
            .get_background()
            .background_attachment
            .0
            .contains(&BackgroundAttachment::Fixed);
        #[cfg(feature = "custom-widget")]
        let is_custom_widget =
            cx.custom_widget_scene.is_some() || cx.element.custom_widget_data().is_some();
        #[cfg(not(feature = "custom-widget"))]
        let is_custom_widget = false;

        local_name == "video"
            || local_name == "canvas"
            || is_custom_widget
            || cx.element.sub_doc_data().is_some()
            || (cx.text_input.is_some() && cx.node.is_focussed())
            || has_fixed_bg
            || !cx.style.get_effects().backdrop_filter.0.is_empty()
            || has_visible_scrollbar
            || cx.style.get_box().position == StyloPosition::Sticky
    }

    fn compute_retained_sc_clips(
        &self,
        cx: &ElementCx<'_, '_>,
        body: &EffectBody<'_>,
        decomposed: crate::retained::DecomposedTransform,
    ) -> Option<(Rect, Rect, Rect)> {
        let layout = cx.node.final_layout();
        let border_box = Rect::from_origin_size(
            Point::ORIGIN,
            Size::new(
                f64::from(layout.size.width) * self.scale,
                f64::from(layout.size.height) * self.scale,
            ),
        );
        let mut sc_local_bbox = decomposed
            .local_transform
            .transform_rect_bbox(cx.node.scrollable_overflow().union(border_box));
        if let Some(stacking_context) = cx.node.stacking_context()
            && !stacking_context.children.is_empty()
        {
            let hoisted = stacking_context.hoisted_content_bbox(
                self.dom.as_ref().tree(),
                cx.node.id,
                self.scale,
            );
            let hoisted_scaled = Rect::new(
                f64::from(hoisted.left) * self.scale,
                f64::from(hoisted.top) * self.scale,
                f64::from(hoisted.right) * self.scale,
                f64::from(hoisted.bottom) * self.scale,
            );
            let hoisted_local = self
                .scrolled_transform(cx.node, decomposed.local_transform)
                .transform_rect_bbox(hoisted_scaled);
            sc_local_bbox = sc_local_bbox.union(hoisted_local);
        }
        if !sc_local_bbox.is_finite() {
            return None;
        }
        let screen_to_local = Vec2::new(
            self.initial_x - decomposed.replay_offset.x,
            self.initial_y - decomposed.replay_offset.y,
        );
        let current_local_clip = body.child_clip_rect + screen_to_local;
        let sc_expanded_bbox = sc_local_bbox.inflate(LOCAL_CLIP_MARGIN, LOCAL_CLIP_MARGIN);
        let required_local_clip = current_local_clip.intersect(sc_expanded_bbox);
        Some((current_local_clip, sc_expanded_bbox, required_local_clip))
    }

    fn record_bypass_and_paint(
        &self,
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        body: &EffectBody<'_>,
    ) {
        self.dom
            .with_retained_scene_cache::<RetainedFragmentCache, _>(
                RetainedFragmentCache::record_bypass,
            );
        self.paint_effect_body(cx, scene, body);
    }

    fn paint_effect_body_or_retained(
        &self,
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        body: &EffectBody<'_>,
        options: &PaintLayerOptions<'_>,
        has_backdrop: bool,
    ) {
        let Some(sc) = cx.node.stacking_context() else {
            self.paint_effect_body(cx, scene, body);
            return;
        };
        if self.root_element_id == Some(cx.node.id)
            || cx.node.id == self.dom.root_node().id
            || self.capture_state.get().is_some()
            || self.backdrop_stop.is_some()
            || !scene.supports_retained_fragments()
        {
            self.paint_effect_body(cx, scene, body);
            return;
        }
        if self.dom.devtools().show_layout
            || !self.selection_ranges.is_empty()
            || self.in_projection.get()
            || options.is_backdrop_root
            || options.hidden
            || has_backdrop
        {
            self.record_bypass_and_paint(cx, scene, body);
            return;
        }
        let Some(decomposed) = decompose_retained_transform(cx.transform) else {
            self.record_bypass_and_paint(cx, scene, body);
            return;
        };
        let Some((current_local_clip, sc_expanded_bbox, required_local_clip)) =
            self.compute_retained_sc_clips(cx, body, decomposed)
        else {
            self.record_bypass_and_paint(cx, scene, body);
            return;
        };

        let directwrite = scene_supports_directwrite(scene);
        let key = RetainedCacheKey {
            sc_node_id: cx.node.id,
            paint_epoch: sc.paint_epoch,
            global_paint_epoch: self.dom.global_paint_epoch(),
            scale_bits: canonical_f64_bits(self.scale),
            linear_2x2_bits: decomposed.linear_2x2_bits,
            fract_phase_bits: decomposed.fract_phase_bits,
            directwrite,
        };
        let lookup = self
            .dom
            .with_retained_scene_cache::<RetainedFragmentCache, _>(|cache| {
                cache.lookup(&key, required_local_clip)
            });
        match lookup {
            CacheLookup::Hit {
                fragment,
                layers_used_delta,
            } if self.layer_manager.can_fit_layers(layers_used_delta) => {
                self.dom
                    .with_retained_scene_cache::<RetainedFragmentCache, _>(
                        RetainedFragmentCache::record_hit,
                    );
                self.layer_manager.take(layers_used_delta);
                scene
                    .draw_retained_fragment(&fragment, Affine::translate(decomposed.replay_offset));
            }
            CacheLookup::Hit { .. } => {
                self.record_bypass_and_paint(cx, scene, body);
            }
            CacheLookup::Ineligible => {
                self.paint_effect_body(cx, scene, body);
            }
            CacheLookup::Miss => {
                self.record_and_cache_sc_fragment(
                    cx,
                    scene,
                    body,
                    key,
                    decomposed,
                    (current_local_clip, sc_expanded_bbox, required_local_clip),
                );
            }
        }
    }

    fn record_and_cache_sc_fragment(
        &self,
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        body: &EffectBody<'_>,
        key: RetainedCacheKey,
        decomposed: crate::retained::DecomposedTransform,
        (current_local_clip, sc_expanded_bbox, required_local_clip): (Rect, Rect, Rect),
    ) {
        #[cfg(feature = "scrollbars")]
        let has_visible_scrollbar = self.dom.scrollbar_opacity(cx.node.id) > 0.0;
        #[cfg(not(feature = "scrollbars"))]
        let has_visible_scrollbar = false;
        if Self::sc_root_is_ineligible(cx, has_visible_scrollbar) {
            self.dom
                .with_retained_scene_cache::<RetainedFragmentCache, _>(|cache| {
                    cache.insert_ineligible(key);
                    cache.record_bypass();
                });
            self.paint_effect_body(cx, scene, body);
            return;
        }
        let recorded_local_clip = if sc_expanded_bbox.width() <= MAX_FULL_RECORD_EXTENT
            && sc_expanded_bbox.height() <= MAX_FULL_RECORD_EXTENT
        {
            sc_expanded_bbox.union(required_local_clip)
        } else {
            current_local_clip
                .inflate(SCROLL_BAND_MARGIN, SCROLL_BAND_MARGIN)
                .intersect(sc_expanded_bbox)
                .union(required_local_clip)
        };
        let local_body = EffectBody {
            child_clip_rect: recorded_local_clip,
            ..*body
        };
        let saved_transform = cx.transform;
        let layer_snapshot = self.layer_manager.snapshot();
        let deferred_base = self.deferred_paints.borrow().len();

        cx.transform = decomposed.local_transform;
        self.capture_state.set(Some(CaptureState {
            viewport: recorded_local_clip,
            poisoned: false,
        }));
        let recorded = if key.directwrite {
            let mut recorder = RetainedRecorder::<true>::new();
            self.paint_effect_body(cx, &mut recorder, &local_body);
            recorder.into_scene()
        } else {
            let mut recorder = RetainedRecorder::<false>::new();
            self.paint_effect_body(cx, &mut recorder, &local_body);
            recorder.into_scene()
        };
        cx.transform = saved_transform;
        let capture = self.capture_state.take();

        let poisoned = capture.is_none_or(|state| state.poisoned);
        let deferred_escaped = self.deferred_paints.borrow().len() != deferred_base;
        let layers_used_delta = self
            .layer_manager
            .layers_used()
            .saturating_sub(layer_snapshot.0);
        let layers_wanted_delta = self
            .layer_manager
            .layers_wanted()
            .saturating_sub(layer_snapshot.1);

        if poisoned || deferred_escaped {
            self.layer_manager.restore(layer_snapshot);
            self.deferred_paints.borrow_mut().truncate(deferred_base);
            self.dom
                .with_retained_scene_cache::<RetainedFragmentCache, _>(|cache| {
                    cache.insert_ineligible(key);
                    cache.record_bypass();
                });
            self.paint_effect_body(cx, scene, body);
            return;
        }
        let replay_transform = Affine::translate(decomposed.replay_offset);
        if layers_used_delta != layers_wanted_delta {
            replay_scene_ref(&recorded, scene, replay_transform);
            return;
        }
        if recorded.commands.len() < MIN_CACHED_COMMANDS {
            self.dom
                .with_retained_scene_cache::<RetainedFragmentCache, _>(|cache| {
                    cache.insert_ineligible(key);
                });
            replay_scene_ref(&recorded, scene, replay_transform);
            return;
        }
        let fragment = Arc::new(RetainedFragment::new(Arc::new(recorded)));
        self.dom
            .with_retained_scene_cache::<RetainedFragmentCache, _>(|cache| {
                cache.insert_ready(
                    key,
                    Arc::clone(&fragment),
                    recorded_local_clip,
                    layers_used_delta,
                );
            });
        scene.draw_retained_fragment(&fragment, replay_transform);
    }

    fn paint_box_decorations(
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        paints_own_box: bool,
    ) {
        let native_frame = cx.has_native_frame();
        let mut other_box = cx.decoration_box();
        if let Some(other) = &mut other_box {
            cx.swap_box(other);
        }
        let outer_clipped = paints_own_box && cx.clips_dashed_background();
        if outer_clipped {
            cx.begin_dashed_background(scene);
        }
        if paints_own_box {
            if native_frame {
                cx.draw_native_frame(scene);
            } else {
                cx.draw_background(scene, outer_clipped);
            }
            cx.draw_inset_box_shadow(scene);
        }
        if let Some(other) = &mut other_box {
            cx.swap_box(other);
        }
        cx.draw_table_row_backgrounds(scene);
        if let Some(other) = &mut other_box {
            cx.swap_box(other);
        }
        if paints_own_box && !native_frame && !cx.has_collapsed_borders() {
            let legend_clipped = cx.clip_out_legend(scene);
            cx.draw_border(scene, outer_clipped);
            if legend_clipped {
                scene.pop_layer();
            }
        }
        if outer_clipped {
            scene.pop_layer();
        }
        if let Some(other) = &mut other_box {
            cx.swap_box(other);
        }
        cx.stroke_devtools(scene);
    }

    fn paint_column_fragments(
        &self,
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        columns: &pageframe_dom::ColumnLayout,
        body: &EffectBody<'_>,
        content_position: Point,
        flush_from: Option<usize>,
    ) {
        if !cx.is_hidden() {
            cx.draw_column_rules(scene, columns);
        }
        let base = cx.transform;
        let is_vertical = columns.is_vertical();
        let translation = base.translation();
        let origin = if is_vertical {
            translation.x
        } else {
            translation.y
        };
        for index in 0..columns.fragments.len() {
            let offset = columns.shift(index);
            let shift = Vec2::new(
                (f64::from(offset.x) * self.scale).round(),
                (f64::from(offset.y) * self.scale).round(),
            );
            let along = if is_vertical { shift.x } else { shift.y };
            let local = |edge: f32| {
                ((origin + f64::from(edge) * self.scale).round() - origin - along)
                    .clamp(-COLUMN_CLIP_REACH, COLUMN_CLIP_REACH)
            };
            let (start, end) = columns.flow_span(index);
            let (start, end) = (local(start), local(end));
            let clip = if is_vertical {
                Rect::new(start, -COLUMN_CLIP_REACH, end, COLUMN_CLIP_REACH)
            } else {
                Rect::new(-COLUMN_CLIP_REACH, start, COLUMN_CLIP_REACH, end)
            };
            cx.transform = base * Affine::translate(shift);
            self.layer_manager.maybe_with_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                cx.transform,
                &clip,
                None,
                None,
                |scene| {
                    cx.draw_float_children(scene, cx.transform, body.child_clip_rect);
                    cx.draw_inline_layout(scene, content_position);
                    if index == 0 {
                        cx.draw_marker(scene, content_position);
                    }
                    cx.draw_children(scene, cx.transform, body.child_clip_rect, flush_from);
                },
            );
        }
        cx.transform = base;
    }

    fn paint_effect_body(
        &self,
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        body: &EffectBody<'_>,
    ) {
        let unscrolled_transform = cx.transform;
        let hidden = cx.is_hidden();
        Self::paint_box_decorations(cx, scene, body.paints_own_box);

        let should_clip = body.clip_mode != ClipMode::None;
        let pushed = match body.clip_mode {
            ClipMode::None => false,
            ClipMode::TextInput => self.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                cx.transform,
                &cx.frame.text_input_clip_rect(),
                None,
                None,
            ),
            ClipMode::PaddingBox if !cx.frame.has_border_radius() => {
                self.layer_manager.maybe_push_layer(
                    scene,
                    true,
                    BlendMode::default(),
                    1.0,
                    cx.transform,
                    &cx.frame.padding_box,
                    None,
                    None,
                )
            }
            ClipMode::PaddingBox => self.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                cx.transform,
                &cx.frame.padding_box_shape(),
                None,
                None,
            ),
        };
        self.paint_effect_body_contents(cx, scene, body, unscrolled_transform, hidden);
        self.layer_manager.maybe_pop_layer(scene, pushed);

        cx.transform = unscrolled_transform;
        if should_clip {
            cx.paint_table_borders(scene);
        }
        #[cfg(feature = "scrollbars")]
        if !hidden {
            cx.draw_scrollbars(scene);
        }
    }

    fn paint_effect_body_contents(
        &self,
        cx: &mut ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        body: &EffectBody<'_>,
        unscrolled_transform: Affine,
        hidden: bool,
    ) {
        let content_position = Point {
            x: body.content_position.x - body.node.scroll_offset().x,
            y: body.content_position.y - body.node.scroll_offset().y,
        };

        cx.transform = self.scrolled_transform(body.node, cx.transform);
        let skips_contents = skips_contents_for_style(&cx.style);
        if !hidden && !skips_contents {
            cx.draw_image(scene);
            #[cfg(feature = "svg")]
            cx.draw_svg(scene);
            #[cfg(feature = "custom-widget")]
            cx.draw_custom_widget(scene);
            cx.draw_sub_document(scene);
            cx.draw_input(scene);
            cx.draw_select_arrow(scene);
            cx.draw_text_input_text(scene, content_position);
        }
        if skips_contents {
            return;
        }
        if !body.is_paint_scope && body.node.flags.is_inline_root() {
            self.deferred_paints
                .borrow_mut()
                .push(DeferredPaint::Foreground {
                    node_id: body.node.id,
                    transform: cx.transform,
                    content_position,
                    clip_rect: body.child_clip_rect,
                });
            return;
        }
        let flush_from = body
            .is_paint_scope
            .then(|| self.deferred_paints.borrow().len());
        if flush_from.is_some() && body.clip_mode == ClipMode::None && cx.is_table_root() {
            self.deferred_paints
                .borrow_mut()
                .push(DeferredPaint::TableBorders {
                    node_id: body.node.id,
                    transform: unscrolled_transform,
                });
        }
        if let Some(columns) = body.node.columns() {
            self.paint_column_fragments(cx, scene, columns, body, content_position, flush_from);
            return;
        }
        cx.draw_float_children(scene, cx.transform, body.child_clip_rect);
        cx.draw_inline_layout(scene, content_position);
        cx.draw_marker(scene, content_position);
        cx.draw_children(scene, cx.transform, body.child_clip_rect, flush_from);
    }

    fn render_node(
        &self,
        scene: &mut impl PaintScene,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) {
        let node = &self.dom.as_ref().tree()[node_id];

        match &node.data {
            NodeData::Element(_) | NodeData::AnonymousBlock(_) => {
                self.render_element(scene, node_id, parent_style_transform, clip_rect);
            }
            NodeData::Text(TextNodeData { .. })
            | NodeData::Document(_)
            | NodeData::Comment { .. } => {}
        }
    }

    fn next_deferred_batch(&self, base: usize, batch: &mut Vec<DeferredPaint>) -> bool {
        let mut pending = self.deferred_paints.borrow_mut();
        let Some(tail) = pending.get(base..).filter(|tail| !tail.is_empty()) else {
            return false;
        };
        if tail.iter().any(DeferredPaint::is_foreground) {
            batch.extend(pending.extract_if(base.., |paint| {
                paint.is_foreground() && !paint.is_table_borders()
            }));
            batch.extend(pending.extract_if(base.., |paint| paint.is_table_borders()));
        } else {
            batch.extend(pending.drain(base..));
        }
        true
    }

    fn flush_deferred_paints(&'dom self, scene: &mut impl PaintScene, base: usize) {
        let mut batch = self.deferred_batches.borrow_mut().pop().unwrap_or_default();
        while self.next_deferred_batch(base, &mut batch) {
            for paint in batch.drain(..) {
                match paint {
                    DeferredPaint::TableBorders { node_id, transform } => {
                        let node = &self.dom.as_ref().tree()[node_id];
                        let cx = self.element_cx(node, *node.final_layout(), transform, None);
                        cx.paint_table_borders(scene);
                    }
                    DeferredPaint::Foreground {
                        node_id,
                        transform,
                        content_position,
                        clip_rect,
                    } => {
                        let node = &self.dom.as_ref().tree()[node_id];
                        let cx = self.element_cx(node, *node.final_layout(), transform, None);
                        cx.draw_float_children(scene, cx.transform, clip_rect);
                        cx.draw_inline_layout(scene, content_position);
                        cx.draw_marker(scene, content_position);
                        cx.draw_children(scene, cx.transform, clip_rect, None);
                    }
                    DeferredPaint::Element {
                        node_id,
                        transform,
                        clip_rect,
                        ..
                    } => self.render_node(scene, node_id, transform, clip_rect),
                    DeferredPaint::InlineLayer {
                        root,
                        layer,
                        transform,
                    } => {
                        let node = &self.dom.as_ref().tree()[root];
                        let transform = self.node_transform(node, transform);
                        let layout = *node.final_layout();
                        let cx = self.element_cx(node, layout, transform, None);
                        let edges = (layout.padding + layout.border).map(f64::from);
                        cx.draw_inline_layout_in(
                            scene,
                            Point::new(edges.left, edges.top),
                            Some(layer),
                        );
                    }
                }
            }
        }
        self.deferred_batches.borrow_mut().push(batch);
    }

    fn element_cx(
        &'dom self,
        node: &'dom Node,
        layout: Layout,
        transform: Affine,
        custom_widget_scene: Option<&'a Scene>,
    ) -> ElementCx<'dom, 'a> {
        let style = node.stylo_element_data().primary_styles().map_or_else(
            || {
                CxStyle::Owned(
                    ComputedValues::initial_values_with_font_override(Font::initial_values())
                        .to_arc(),
                )
            },
            CxStyle::Node,
        );

        let scale = self.scale;

        // todo: maybe cache this so we don't need to constantly be figuring it out
        // It is quite a bit of math to calculate during render/traverse
        // Also! we can cache the bezpaths themselves, saving us a bunch of work
        let frame = create_css_rect(&style, &layout, scale).on_pixels(pixel_phase(transform));

        let element = node
            .element_data()
            .expect("element_cx called on non-element node");

        ElementCx {
            context: self,
            frame,
            scale,
            style,
            node,
            element,
            transform,
            #[cfg(feature = "svg")]
            svg: match element.image_data() {
                Some(pageframe_dom::node::ImageData::Svg(svg)) => Some(svg.as_ref()),
                _ => None,
            },
            text_input: element.text_input_data(),
            list_item: element.list_item_data(),
            devtools: self.dom.devtools(),
            custom_widget_scene,
        }
    }
}

impl Drop for PageframeDomPainter<'_, '_> {
    fn drop(&mut self) {
        self.draw_text_context.take().recycle();
    }
}

struct ElementEffects {
    opacity: f32,
    row_opacity: f32,
    filters: Vec<crate::filters::PixelFilter>,
}

struct ElementGeometry {
    should_clip: bool,
    content_position: Point,
    transform: Affine,
    screen_transform: Affine,
}

struct OuterEffectLayers {
    css_clip: bool,
    row: bool,
    blend: bool,
}

struct OwnBox {
    frame: CssBox,
    transform: Affine,
}

impl ElementCx<'_, '_> {
    pub(crate) fn is_hidden(&self) -> bool {
        self.style.get_inherited_box().visibility != StyloVisibility::Visible
    }

    fn decoration_box(&self) -> Option<OwnBox> {
        if let Some(gap) = self.context.dom.legend_gap(self.node.id) {
            self.inset_box(gap.border_inset, 0.0)
        } else {
            let (above, below) = self.caption_space();
            self.inset_box(above, below)
        }
    }

    fn draw_box_shadow_under_legend(&mut self, scene: &mut impl PaintScene) {
        let mut legend_box = self
            .context
            .dom
            .legend_gap(self.node.id)
            .and_then(|gap| self.inset_box(gap.border_inset, 0.0));
        if let Some(other) = &mut legend_box {
            self.swap_box(other);
        }
        self.draw_outset_box_shadow(scene);
        if let Some(other) = &mut legend_box {
            self.swap_box(other);
        }
    }

    fn inset_box(&self, above: f32, below: f32) -> Option<OwnBox> {
        if above == 0.0 && below == 0.0 {
            return None;
        }
        let mut layout = *self.node.final_layout();
        layout.size.height -= above + below;
        let shift = whole_device_px(f64::from(above) * self.scale);
        let transform = self.transform * Affine::translate((0.0, shift));
        Some(OwnBox {
            frame: create_css_rect(&self.style, &layout, self.scale)
                .on_pixels(pixel_phase(transform)),
            transform,
        })
    }

    fn swap_box(&mut self, other: &mut OwnBox) {
        std::mem::swap(&mut self.frame, &mut other.frame);
        std::mem::swap(&mut self.transform, &mut other.transform);
    }
}

fn to_image_quality(image_rendering: ImageRendering) -> peniko::ImageQuality {
    match image_rendering {
        ImageRendering::Auto => peniko::ImageQuality::Medium,
        ImageRendering::CrispEdges | ImageRendering::Pixelated => peniko::ImageQuality::Low,
    }
}

/// The transform from an SVG's rendered tree to a viewport of the given size.
#[cfg(feature = "svg")]
fn svg_viewport_affine(svg: &pageframe_dom::node::SvgImageData, width: f32, height: f32) -> Affine {
    let transform = svg.viewport_transform(width, height);
    Affine::new(
        [
            transform.sx,
            transform.ky,
            transform.kx,
            transform.sy,
            transform.tx,
            transform.ty,
        ]
        .map(f64::from),
    )
}

/// Ensure that the `resized_image` field has a correctly sized image
fn to_peniko_image(image: &RasterImageData, quality: peniko::ImageQuality) -> peniko::ImageBrush {
    let format = match image.format {
        PixelFormat::Rgba8 => peniko::ImageFormat::Rgba8,
        PixelFormat::Bgra8 => peniko::ImageFormat::Bgra8,
    };
    peniko::ImageBrush {
        image: ImageData {
            data: image.data.clone(),
            format,
            width: image.width,
            height: image.height,
            alpha_type: peniko::ImageAlphaType::Alpha,
        },
        sampler: ImageSampler {
            x_extend: peniko::Extend::Repeat,
            y_extend: peniko::Extend::Repeat,
            quality,
            alpha: 1.0,
        },
    }
}

pub(crate) enum DeferredPaint {
    TableBorders {
        node_id: NodeId,
        transform: Affine,
    },
    Foreground {
        node_id: NodeId,
        transform: Affine,
        content_position: Point,
        clip_rect: Rect,
    },
    Element {
        node_id: NodeId,
        transform: Affine,
        clip_rect: Rect,
        level: ElementLevel,
    },
    InlineLayer {
        root: NodeId,
        layer: NodeId,
        transform: Affine,
    },
}

impl DeferredPaint {
    fn is_foreground(&self) -> bool {
        !matches!(
            self,
            Self::Element {
                level: ElementLevel::Positioned,
                ..
            } | Self::InlineLayer { .. }
        )
    }

    fn is_table_borders(&self) -> bool {
        matches!(self, Self::TableBorders { .. })
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ElementLevel {
    Foreground,
    Positioned,
}

fn is_flex_or_grid(node: &Node) -> bool {
    matches!(
        node.taffy_display(),
        taffy::Display::Flex | taffy::Display::Grid
    )
}

fn is_painted_above_text(node: &Node, is_flex_or_grid_item: bool) -> bool {
    node.is_stacking_context_root(is_flex_or_grid_item)
        || node.is_in_lifted_row()
        || node
            .primary_styles()
            .is_some_and(|style| style.clone_position() != StyloPosition::Static)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipMode {
    None,
    PaddingBox,
    TextInput,
}

struct PaintLayerOptions<'a> {
    opacity: f32,
    row_opacity: f32,
    filters: &'a [crate::filters::PixelFilter],
    content_position: Point,
    child_clip_rect: Rect,
    clip_mode: ClipMode,
    is_backdrop_root: bool,
    hidden: bool,
    has_own_transform: bool,
}

#[derive(Clone, Copy)]
struct EffectBody<'n> {
    node: &'n Node,
    is_paint_scope: bool,
    paints_own_box: bool,
    clip_mode: ClipMode,
    content_position: Point,
    child_clip_rect: Rect,
}

fn is_culled_or_unrepresentable(screen_bbox: Rect, clip_rect: Rect) -> bool {
    if screen_bbox.x1 < clip_rect.x0
        || screen_bbox.x0 > clip_rect.x1
        || screen_bbox.y1 < clip_rect.y0
        || screen_bbox.y0 > clip_rect.y1
    {
        return true;
    }
    let f32_max = f64::from(f32::MAX);
    !screen_bbox.is_finite()
        || [
            screen_bbox.x0,
            screen_bbox.y0,
            screen_bbox.x1,
            screen_bbox.y1,
        ]
        .iter()
        .any(|coord| coord.abs() > f32_max)
}

const DISCLOSURE_OUTSIDE_GAP: f64 = 8.0;
const COLUMN_CLIP_REACH: f64 = 1.0e7;
const MARKER_LINE_SEARCH_DEPTH: usize = 8;
const SIDEWAYS_LR_SYMBOL_SHIFT: f64 = 2.0;

/// A context of loaded and hot data to draw the element from
struct ElementCx<'dom, 'a> {
    context: &'dom PageframeDomPainter<'dom, 'a>,
    frame: CssBox,
    style: CxStyle<'dom>,
    scale: f64,
    node: &'dom Node,
    element: &'dom ElementData,
    transform: Affine,
    #[cfg(feature = "svg")]
    svg: Option<&'dom pageframe_dom::node::SvgImageData>,
    text_input: Option<&'dom TextInputData>,
    list_item: Option<&'dom ListItemLayout>,
    devtools: &'dom DevtoolSettings,
    custom_widget_scene: Option<&'a Scene>,
}

/// Converts parley `BoundingBox` into peniko Rect
fn convert_rect(rect: &parley::BoundingBox) -> kurbo::Rect {
    peniko::kurbo::Rect::new(rect.x0, rect.y0, rect.x1, rect.y1)
}

impl ElementCx<'_, '_> {
    /// Paint overlay scrollbar thumbs for scroll containers: `overflow:
    /// scroll`, or `auto` when the content overflows (never `hidden`/`clip`,
    /// which scroll only programmatically). Thumbs appear on scroll and fade
    /// out after a delay ([`BaseDocument::scrollbar_opacity`]); never-scrolled
    /// containers paint nothing, keeping thumbs out of static reftest
    /// screenshots.
    ///
    /// Geometry comes from [`Node::scrollbar_thumb`], shared with the
    /// thumb-drag hit testing in pageframe-dom.
    #[cfg(feature = "scrollbars")]
    fn draw_scrollbars(&self, scene: &mut impl PaintScene) {
        // css-scrollbars-1 scrollbar-color: author thumb/track colors
        use pageframe_dom::node::{ScrollbarColor, ScrollbarRef};
        use taffy::AbsoluteAxis;

        // Chromium's hovered/pressed scrollbar contrast ratios.
        const HOVER_CONTRAST: f32 = 1.8;
        const ACTIVE_CONTRAST: f32 = 1.3;

        let (custom_thumb, custom_track) = match self.node.scrollbar_color() {
            ScrollbarColor::Auto => (None, None),
            ScrollbarColor::Colors { thumb, track } => {
                (Some(thumb.as_srgb_color()), Some(track.as_srgb_color()))
            }
        };

        let drag_target = self.context.scrollbar_drag_target;
        let hovered_thumb = self.context.hovered_scrollbar;

        // scrollbar-color doesn't affect overlay visibility: persistence is
        // UA policy, not author styling.
        let node_id = self.node.id;
        let opacity = self.context.dom.scrollbar_opacity(node_id);
        if opacity == 0.0 {
            return;
        }
        self.context.poison_retained_capture();

        // Default thumb palette for the used color scheme; thumbs paint as
        // fill plus a thin contrast stroke so they read over same-colored
        // content.
        let dark_scheme =
            self.context.dom.viewport().color_scheme == pageframe_traits::shell::ColorScheme::Dark;
        let (thumb_rest, thumb_hover, thumb_active, stroke_color) = if dark_scheme {
            (
                Color::from_rgba8(214, 214, 214, 178),
                Color::from_rgba8(190, 190, 190, 222),
                Color::from_rgba8(172, 172, 172, 255),
                Color::from_rgba8(0, 0, 0, 102),
            )
        } else {
            (
                Color::from_rgba8(128, 128, 128, 178),
                Color::from_rgba8(152, 152, 152, 222),
                Color::from_rgba8(170, 170, 170, 255),
                Color::from_rgba8(255, 255, 255, 102),
            )
        };

        for axis in [AbsoluteAxis::Vertical, AbsoluteAxis::Horizontal] {
            if !self.node.wants_scrollbar(axis) {
                continue;
            }
            let Some(thumb) = self.node.scrollbar_thumb(axis) else {
                continue;
            };

            let rect = thumb.scale_from_origin(self.scale);

            // Track (only when the author specified a track color)
            if let Some(track_color) = custom_track {
                let padding_box = self.frame.padding_box;
                let track_rect = match axis {
                    AbsoluteAxis::Horizontal => {
                        Rect::new(padding_box.x0, rect.y0, padding_box.x1, rect.y1)
                    }
                    AbsoluteAxis::Vertical => {
                        Rect::new(rect.x0, padding_box.y0, rect.x1, padding_box.y1)
                    }
                };
                scene.fill(
                    Fill::NonZero,
                    self.transform,
                    track_color.multiply_alpha(opacity),
                    None,
                    &track_rect,
                );
            }

            let this = ScrollbarRef { node_id, axis };
            let is_active = drag_target == Some(this);
            let is_hovered = hovered_thumb == Some(this);
            let color = match custom_thumb {
                Some(base) if is_active => crate::color::blend_for_contrast(base, ACTIVE_CONTRAST),
                Some(base) if is_hovered => crate::color::blend_for_contrast(base, HOVER_CONTRAST),
                Some(base) => base,
                None if is_active => thumb_active,
                None if is_hovered => thumb_hover,
                None => thumb_rest,
            };
            let radius = match axis {
                AbsoluteAxis::Horizontal => rect.height() / 2.0,
                AbsoluteAxis::Vertical => rect.width() / 2.0,
            };
            scene.fill(
                Fill::NonZero,
                self.transform,
                color.multiply_alpha(opacity),
                None,
                &rect.to_rounded_rect(radius),
            );
            // Contrast stroke, default thumbs only: an author-specified
            // scrollbar-color is rendered exactly as given.
            if custom_thumb.is_none() {
                let stroke_width = self.scale;
                let stroke_rect = rect.inset(-stroke_width / 2.0);
                scene.stroke(
                    &Stroke::new(stroke_width),
                    self.transform,
                    stroke_color.multiply_alpha(opacity),
                    None,
                    &stroke_rect.to_rounded_rect(radius - stroke_width / 2.0),
                );
            }
        }
    }

    fn inline_fragment_edges(
        &self,
        style: &ComputedValues,
        fragment: &crate::text::InlineFragment,
    ) -> (Insets, Insets, [bool; 4]) {
        let basis = self
            .element
            .inline_layout_data
            .as_ref()
            .map_or(0.0, |layout| layout.percent_basis);
        let basis = CSSPixelLength::new(basis);
        let s_border = style.get_border();
        let s_padding = style.get_padding();
        let width = |width: &style::values::computed::BorderSideWidth, line: BorderStyle| {
            if line.none_or_hidden() {
                0.0
            } else {
                table_borders::device_width(width.0.to_f64_px() * self.scale)
            }
        };
        let inset = |value: &style::values::computed::NonNegativeLengthPercentage| {
            f64::from(value.0.resolve(basis).px()) * self.scale
        };
        let writing_mode = style.writing_mode;
        let present = |side: PhysicalSide| {
            if side == writing_mode.inline_start_physical_side() {
                fragment.is_start
            } else if side == writing_mode.inline_end_physical_side() {
                fragment.is_end
            } else {
                true
            }
        };
        let has_left = present(PhysicalSide::Left);
        let has_top = present(PhysicalSide::Top);
        let has_right = present(PhysicalSide::Right);
        let has_bottom = present(PhysicalSide::Bottom);
        let side = |is_present: bool, value: f64| if is_present { value } else { 0.0 };
        let border = Insets::new(
            side(
                has_left,
                width(&s_border.border_left_width, s_border.border_left_style),
            ),
            side(
                has_top,
                width(&s_border.border_top_width, s_border.border_top_style),
            ),
            side(
                has_right,
                width(&s_border.border_right_width, s_border.border_right_style),
            ),
            side(
                has_bottom,
                width(&s_border.border_bottom_width, s_border.border_bottom_style),
            ),
        );
        let padding = Insets::new(
            side(has_left, inset(&s_padding.padding_left)),
            side(has_top, inset(&s_padding.padding_top)),
            side(has_right, inset(&s_padding.padding_right)),
            side(has_bottom, inset(&s_padding.padding_bottom)),
        );
        (border, padding, [has_left, has_top, has_right, has_bottom])
    }

    fn draw_inline_fragment(
        &self,
        scene: &mut impl PaintScene,
        transform: Affine,
        fragment: &crate::text::InlineFragment,
    ) {
        let is_vertical = self.style.writing_mode.is_vertical();
        let axes = if self.style.writing_mode.line_left_is_bottom() {
            Affine::new([0.0, -1.0, 1.0, 0.0, 0.0, 0.0])
        } else if is_vertical {
            Affine::new([0.0, 1.0, -1.0, 0.0, 0.0, 0.0])
        } else {
            Affine::IDENTITY
        };
        let transform = transform * axes.inverse();
        let origin = transform.translation();
        let snap_x = |value: f64| pixels::device_round(value + origin.x) - origin.x;
        let snap_y = |value: f64| pixels::device_round(value + origin.y) - origin.y;
        let rect = axes.transform_rect_bbox(fragment.rect);
        let node = self.context.dom.get_node(fragment.node_id);
        let Some((node, style)) = node
            .filter(|_| fragment.is_boxed)
            .and_then(|node| Some((node, node.primary_styles()?)))
        else {
            let rect = Rect::new(
                snap_x(rect.x0),
                snap_y(rect.y0),
                snap_x(rect.x1),
                snap_y(rect.y1),
            );
            scene.fill(Fill::NonZero, transform, fragment.color, None, &rect);
            return;
        };

        let (border, padding, [has_left, has_top, has_right, has_bottom]) =
            self.inline_fragment_edges(&style, fragment);
        let outer = if is_vertical {
            Rect::new(
                rect.x0 - border.x0 - padding.x0,
                rect.y0,
                rect.x1 + border.x1 + padding.x1,
                rect.y1,
            )
        } else {
            Rect::new(
                rect.x0,
                rect.y0 - border.y0 - padding.y0,
                rect.x1,
                rect.y1 + border.y1 + padding.y1,
            )
        };
        let left = snap_x(outer.x0);
        let top = snap_y(outer.y0);
        let box_size = Size::new(snap_x(outer.x1) - left, snap_y(outer.y1) - top);
        let mut radii = corner_radii(&style, box_size, self.scale);
        if !has_left {
            radii.top_left = Vec2::ZERO;
            radii.bottom_left = Vec2::ZERO;
        }
        if !has_right {
            radii.top_right = Vec2::ZERO;
            radii.bottom_right = Vec2::ZERO;
        }
        if !has_top {
            radii.top_left = Vec2::ZERO;
            radii.top_right = Vec2::ZERO;
        }
        if !has_bottom {
            radii.bottom_left = Vec2::ZERO;
            radii.bottom_right = Vec2::ZERO;
        }
        let mut cx = self.context.element_cx(
            node,
            Layout::new(),
            transform * Affine::translate((left, top)),
            None,
        );
        let outline_width = table_borders::device_width(
            style.get_outline().outline_width.0.to_f64_px() * self.scale,
        );
        cx.frame = CssBox::new(box_size.to_rect(), border, padding, outline_width, radii)
            .on_pixels(pixel_phase(cx.transform));
        cx.draw_outset_box_shadow(scene);
        let outer_clipped = cx.clips_dashed_background();
        if outer_clipped {
            cx.begin_dashed_background(scene);
        }
        cx.draw_background(scene, outer_clipped);
        cx.draw_inset_box_shadow(scene);
        cx.draw_border(scene, outer_clipped);
        if outer_clipped {
            scene.pop_layer();
        }
        cx.draw_outline(scene);
    }

    fn draw_inline_layout(&self, scene: &mut impl PaintScene, pos: Point) {
        self.draw_inline_layout_in(scene, pos, None);
    }

    fn draw_inline_layout_in(&self, scene: &mut impl PaintScene, pos: Point, only: Option<NodeId>) {
        if self.node.flags.is_inline_root() {
            let text_layout = self.element
                .inline_layout_data
                .as_ref()
                .unwrap_or_else(|| {
                    panic!("Tried to render node marked as inline root that does not have an inline layout: {:?}", self.node);
                });

            // Text keeps its unrounded position; only box edges are snapped to whole pixels.
            let subpixel_offset = text_layout.content_box_subpixel_offset;
            let origin = Point {
                x: pos.x + f64::from(subpixel_offset.x),
                y: pos.y + f64::from(subpixel_offset.y),
            };
            let is_vertical = self.style.writing_mode.is_vertical();
            let transform = self.transform
                * Affine::translate((origin.x * self.scale, origin.y * self.scale))
                * self.inline_axes(is_vertical)
                * Affine::translate((0.0, f64::from(text_layout.block_offset) * self.scale));
            let transform = if is_vertical {
                snap_vertical_baseline(transform, self.transform)
            } else {
                transform
            };

            let (visible_lines, ellipsis) = line_ellipsis(
                &self.style,
                &text_layout.layout,
                self.inline_content_extent(is_vertical),
                pageframe_dom::util::inherited_clamp_line(self.node),
            );

            self.draw_inline_pass(scene, transform, visible_lines, ellipsis, only);
        }
    }

    fn inline_content_extent(&self, is_vertical: bool) -> f32 {
        let content = self.node.layout_data().unsnapped.content_box_size();
        let extent = if is_vertical {
            content.height
        } else {
            content.width
        };
        (f64::from(extent) * self.scale).to_f32().unwrap_or(0.0)
    }

    fn inline_axes(&self, is_vertical: bool) -> Affine {
        if !is_vertical {
            return Affine::IDENTITY;
        }
        let content = self.node.layout_data().unsnapped.content_box_size();
        if self.style.writing_mode.line_left_is_bottom() {
            return Affine::new([
                0.0,
                -1.0,
                1.0,
                0.0,
                0.0,
                f64::from(content.height) * self.scale,
            ]);
        }
        Affine::new([
            0.0,
            1.0,
            -1.0,
            0.0,
            f64::from(content.width) * self.scale,
            0.0,
        ])
    }

    fn draw_text_input_text(&self, scene: &mut impl PaintScene, pos: Point) {
        let Some(input_data) = self.text_input else {
            return;
        };
        let y_offset = self.node.text_input_v_centering_offset(self.scale);
        let subpixel_offset = input_data.content_box_subpixel_offset;
        let pos = Point {
            x: pos.x + f64::from(subpixel_offset.x),
            y: pos.y + f64::from(subpixel_offset.y) + y_offset,
        };

        let scroll_offset = f64::from(input_data.scroll_offset) * self.scale;
        let (scroll_x, scroll_y) = if input_data.is_multiline {
            (0.0, scroll_offset)
        } else {
            (scroll_offset, 0.0)
        };

        let origin = Vec2::new(pos.x * self.scale - scroll_x, pos.y * self.scale - scroll_y);
        let transform = self.transform * Affine::translate(origin);

        self.draw_text_input_placeholder(scene, input_data, transform);
        if self.node.is_focussed() {
            self.draw_text_input_selection_and_caret(scene, input_data, transform, origin);
        }

        if let Some(layout) = input_data.editor.try_layout() {
            let mut draw_text_context = self.context.draw_text_context.borrow_mut();
            crate::text::stroke_text(
                scene,
                layout.lines(),
                self.context.dom,
                transform,
                TextPaintOptions {
                    scale: self.scale,
                    brush_override: None,
                    ellipsis: None,
                    text: None,
                    group: None,
                    flat_ancestors: false,
                    decorate: true,
                },
                self.node.id,
                &mut draw_text_context,
            );
        }
    }

    fn draw_text_input_placeholder(
        &self,
        scene: &mut impl PaintScene,
        input_data: &TextInputData,
        transform: Affine,
    ) {
        let Some(placeholder) = input_data.shown_placeholder() else {
            return;
        };
        let Some(layout) = placeholder.editor.try_layout() else {
            return;
        };
        let value_baseline = input_data
            .editor
            .try_layout()
            .filter(|_| !input_data.is_multiline)
            .and_then(|value| value.lines().next())
            .map(|line| line.metrics().baseline);
        let own_baseline = layout.lines().next().map(|line| line.metrics().baseline);
        let baseline_shift = value_baseline
            .zip(own_baseline)
            .map_or(0.0, |(value, own)| f64::from(value - own));
        let mut draw_text_context = self.context.draw_text_context.borrow_mut();
        crate::text::stroke_text(
            scene,
            layout.lines(),
            self.context.dom,
            transform * Affine::translate((0.0, baseline_shift)),
            TextPaintOptions {
                scale: self.scale,
                brush_override: Some(placeholder.style.clone_color().as_srgb_color()),
                ellipsis: None,
                text: None,
                group: None,
                flat_ancestors: false,
                decorate: true,
            },
            self.node.id,
            &mut draw_text_context,
        );
    }

    fn draw_text_input_selection_and_caret(
        &self,
        scene: &mut impl PaintScene,
        input_data: &TextInputData,
        transform: Affine,
        origin: Vec2,
    ) {
        for (rect, _line_idx) in &input_data.editor.selection_geometry() {
            scene.fill(
                Fill::NonZero,
                transform,
                SELECTION_COLOR,
                None,
                &convert_rect(rect),
            );
        }
        if let Some(cursor) = input_data.editor.cursor_geometry(0.0)
            && let Some(layout) = input_data.editor.try_layout()
        {
            let centred = !input_data.is_multiline && input_data.editor.raw_text().is_empty();
            let caret = text_field::caret_rect(layout, &cursor, self.scale, origin, centred);
            let color = self.style.get_inherited_text().color;
            let caret_color = match &self.style.get_inherited_ui().caret_color.0 {
                ColorOrAuto::Auto => color,
                ColorOrAuto::Color(caret_color) => caret_color.resolve_to_absolute(&color),
            };

            scene.fill(
                Fill::NonZero,
                transform,
                caret_color.as_srgb_color(),
                None,
                &caret,
            );
        }
    }

    fn draw_marker(&self, scene: &mut impl PaintScene, pos: Point) {
        let Some(list_item) = self.list_item.filter(|_| !self.is_hidden()) else {
            return;
        };
        let subpixel_offset = list_item.content_box_subpixel_offset;
        let origin = Point {
            x: pos.x + f64::from(subpixel_offset.x),
            y: pos.y + f64::from(subpixel_offset.y),
        };
        if self.style.writing_mode.is_vertical() {
            let transform = self.transform
                * Affine::translate((pos.x * self.scale, pos.y * self.scale))
                * self.inline_axes(true);
            let logical = ElementCx {
                frame: self.frame.clone(),
                style: self.style.shared(),
                transform: snap_vertical_baseline(transform, self.transform),
                ..*self
            };
            let origin = if self.style.writing_mode.line_left_is_bottom() {
                Point {
                    x: -f64::from(subpixel_offset.y),
                    y: f64::from(subpixel_offset.x),
                }
            } else {
                Point {
                    x: f64::from(subpixel_offset.y),
                    y: -f64::from(subpixel_offset.x),
                }
            };
            logical.draw_list_marker(scene, list_item, origin, origin);
            return;
        }
        self.draw_list_marker(scene, list_item, pos, origin);
    }

    fn draw_list_marker(
        &self,
        scene: &mut impl PaintScene,
        list_item: &ListItemLayout,
        pos: Point,
        origin: Point,
    ) {
        match (&list_item.marker, &list_item.position) {
            (Marker::Symbol(symbol), ListItemLayoutPosition::Outside(layout)) => {
                self.draw_outside_symbol(scene, pos, origin, symbol, layout);
            }
            (Marker::Symbol(symbol), ListItemLayoutPosition::Inside) => {
                self.draw_inside_symbol(scene, origin, symbol);
            }
            (Marker::Char(marker), ListItemLayoutPosition::Inside) => {
                self.draw_inside_disclosure_without_run(scene, origin, *marker);
            }
            (Marker::Char(_) | Marker::String(_), ListItemLayoutPosition::Outside(layout)) => {
                self.draw_outside_marker_text(scene, pos, origin, list_item, layout);
            }
            (Marker::String(_), ListItemLayoutPosition::Inside) => {}
        }
    }

    fn marker_color(&self) -> Option<Color> {
        let color = self.list_item?.marker_color.as_ref()?;
        Some(color.as_srgb_color())
    }

    fn is_rtl(&self) -> bool {
        self.style.clone_direction() == Direction::Rtl
    }

    fn border_box_inline_edges(&self, pos: Point) -> (f64, f64) {
        let item_layout = self.node.final_layout();
        let (start, size) = if self.style.writing_mode.line_left_is_bottom() {
            (
                item_layout.padding.bottom + item_layout.border.bottom,
                item_layout.size.height,
            )
        } else if self.style.writing_mode.is_vertical() {
            (
                item_layout.padding.top + item_layout.border.top,
                item_layout.size.height,
            )
        } else {
            (
                item_layout.padding.left + item_layout.border.left,
                item_layout.size.width,
            )
        };
        let left = pos.x - f64::from(start);
        (left, left + f64::from(size))
    }

    fn first_line_baseline(&self) -> Option<f64> {
        let is_vertical = self.style.writing_mode.is_vertical();
        let is_counter_clockwise = self.style.writing_mode.line_left_is_bottom();
        let block_start = |layout: &taffy::Layout| {
            if is_counter_clockwise {
                layout.border.left + layout.padding.left
            } else if is_vertical {
                layout.border.right + layout.padding.right
            } else {
                layout.border.top + layout.padding.top
            }
        };
        let mut node = self.node;
        let mut top = -f64::from(block_start(self.node.final_layout()));
        for _ in 0..MARKER_LINE_SEARCH_DEPTH {
            let layout = node.final_layout();
            let content_top = top + f64::from(block_start(layout));
            if node.flags.is_inline_root() {
                let text_layout = node.element_data()?.inline_layout_data.as_ref()?;
                let line = text_layout.layout.lines().next()?;
                let line_top = content_top + f64::from(text_layout.block_offset);
                return Some(f64::from(line.metrics().baseline) + line_top * self.scale);
            }
            let first_child = *node.layout_children()?.first()?;
            node = &self.context.dom.as_ref().tree()[first_child];
            let child = node.final_layout();
            top += f64::from(if is_counter_clockwise {
                child.location.x
            } else if is_vertical {
                layout.size.width - child.location.x - child.size.width
            } else {
                child.location.y
            });
        }
        None
    }

    fn draw_outside_symbol(
        &self,
        scene: &mut impl PaintScene,
        pos: Point,
        origin: Point,
        symbol: &MarkerSymbol,
        layout: &parley::Layout<TextBrush>,
    ) {
        let writing_mode = self.style.writing_mode;
        let is_central = writing_mode.is_vertical() && !writing_mode.is_sideways();
        let own_baseline = layout.lines().next().map(|line| {
            let metrics = line.metrics();
            if is_central {
                f64::from(metrics.block_min_coord + metrics.block_max_coord) / 2.0
            } else {
                f64::from(metrics.baseline)
            }
        });
        let Some(baseline) = self.first_line_baseline().or(own_baseline) else {
            return;
        };
        let size = f64::from(symbol.size());
        let reach = f64::from(symbol.offset() + MarkerSymbol::OUTSIDE_GAP);
        let (left, right) = self.border_box_inline_edges(pos);
        let marker_x = if self.is_rtl() {
            right * self.scale + reach - size
        } else {
            left * self.scale - reach
        };
        let line_top = origin.y * self.scale + baseline;
        let marker_y = if is_central {
            (line_top + f64::from(symbol.top_from_central_baseline()) - 0.5).ceil()
        } else {
            line_top + f64::from(symbol.top_from_baseline())
        };
        self.draw_symbol(scene, symbol, marker_x, marker_y);
    }

    fn draw_inside_symbol(
        &self,
        scene: &mut impl PaintScene,
        origin: Point,
        symbol: &MarkerSymbol,
    ) {
        let Some(text_layout) = self.element.inline_layout_data.as_ref() else {
            return;
        };
        let Some(line) = text_layout.layout.lines().next() else {
            return;
        };
        let size = f64::from(symbol.size());
        let marker_run = line.items().find_map(|item| match item {
            parley::PositionedLayoutItem::GlyphRun(glyph_run)
                if glyph_run.run().text_range().start == 0 =>
            {
                let start = f64::from(glyph_run.offset());
                let marker_x = if glyph_run.run().is_rtl() {
                    start + f64::from(glyph_run.advance()) - size
                } else {
                    start
                };
                Some((marker_x, f64::from(glyph_run.baseline())))
            }
            _ => None,
        });
        let Some((marker_x, baseline)) = marker_run else {
            return;
        };
        let top = (origin.y + f64::from(text_layout.block_offset)) * self.scale;
        self.draw_symbol(
            scene,
            symbol,
            origin.x * self.scale + marker_x,
            top + baseline + f64::from(symbol.top_from_baseline()),
        );
    }

    fn draw_symbol(
        &self,
        scene: &mut impl PaintScene,
        symbol: &MarkerSymbol,
        pos_x: f64,
        pos_y: f64,
    ) {
        let size = f64::from(symbol.size());
        let pos_x = if self.style.writing_mode.line_left_is_bottom() {
            pos_x + SIDEWAYS_LR_SYMBOL_SHIFT
        } else {
            pos_x
        };
        let rect = Rect::new(
            pos_x.round(),
            pos_y.round(),
            pos_x.round() + size,
            pos_y.round() + size,
        );
        let color = self
            .marker_color()
            .unwrap_or_else(|| self.style.clone_color().as_srgb_color());
        match symbol.shape {
            MarkerShape::Disc => scene.fill(
                Fill::NonZero,
                self.transform,
                color,
                None,
                &kurbo::Ellipse::from_rect(rect),
            ),
            MarkerShape::Circle => {
                let mut ring: kurbo::BezPath =
                    kurbo::Ellipse::from_rect(rect).path_elements(0.1).collect();
                ring.close_path();
                scene.stroke(&Stroke::new(1.0), self.transform, color, None, &ring);
            }
            MarkerShape::Square => {
                scene.fill(Fill::NonZero, self.transform, color, None, &rect);
            }
        }
    }

    fn draw_inside_disclosure_without_run(
        &self,
        scene: &mut impl PaintScene,
        origin: Point,
        marker: char,
    ) {
        let Some(text_layout) = self.element.inline_layout_data.as_ref() else {
            return;
        };
        let Some(line) = text_layout.layout.lines().next() else {
            return;
        };
        if line
            .items()
            .any(|item| matches!(item, parley::PositionedLayoutItem::GlyphRun(_)))
        {
            return;
        }

        let metrics = line.metrics();
        let font_size = f64::from(self.style.get_font().font_size.used_size().px());
        let size = font_size * self.scale * DISCLOSURE_MARKER_SIZE_EM;
        let inline_start = f64::from(metrics.inline_min_coord + metrics.offset);
        let left = if self.is_rtl() {
            inline_start - size
        } else {
            inline_start
        };
        let writing_mode = self.style.writing_mode;
        let baseline = if !writing_mode.is_vertical_lr()
            && !writing_mode.is_sideways()
            && (writing_mode.is_vertical() || line.is_empty())
        {
            let center = metrics.block_min_coord.midpoint(metrics.block_max_coord);
            f64::from(center) + (size / 2.0).ceil()
        } else {
            f64::from(metrics.baseline)
        };
        let start = Point::new(
            origin.x * self.scale + left,
            (origin.y + f64::from(text_layout.block_offset)) * self.scale + baseline,
        );
        self.draw_disclosure(scene, marker, start, size, self.transform);
    }

    fn draw_disclosure(
        &self,
        scene: &mut impl PaintScene,
        marker: char,
        start: Point,
        size: f64,
        transform: Affine,
    ) {
        let Some(points) =
            crate::text::disclosure_symbol(marker, self.style.writing_mode, start, size, size)
        else {
            return;
        };
        let color = self
            .marker_color()
            .unwrap_or_else(|| self.style.clone_color().as_srgb_color());
        crate::text::fill_disclosure_symbol(scene, points, transform, color);
    }

    fn draw_outside_marker_text(
        &self,
        scene: &mut impl PaintScene,
        pos: Point,
        origin: Point,
        list_item: &ListItemLayout,
        layout: &parley::Layout<TextBrush>,
    ) {
        let Some(marker_line) = layout.lines().next() else {
            return;
        };
        let layout_scale = f64::from(layout.scale());
        let mut width = f64::from(layout.full_width());
        let mut gap = 0.0;
        let mut block_shift = 0.0;
        let mut disclosure_without_run = None;
        let metrics = marker_line.metrics();
        let marker_baseline = f64::from(metrics.baseline);
        if let Marker::Char(marker) = list_item.marker {
            gap = DISCLOSURE_OUTSIDE_GAP / self.scale;
            if marker_line.items().next().is_none() {
                width = f64::from(list_item.marker_font_size)
                    * layout_scale
                    * DISCLOSURE_MARKER_SIZE_EM;
                disclosure_without_run = Some(marker);
            }
            let writing_mode = self.style.writing_mode;
            if writing_mode.is_vertical() && !writing_mode.is_sideways() {
                let line_center =
                    f64::from(metrics.block_min_coord + metrics.block_max_coord) / 2.0;
                block_shift = (marker_baseline - line_center) / layout_scale;
            }
        }
        let (left, right) = self.border_box_inline_edges(pos);
        let marker_x = if self.is_rtl() {
            right + gap
        } else {
            left - gap - width / layout_scale
        };
        let marker_y = match self.first_line_baseline() {
            Some(baseline) => origin.y + (baseline - marker_baseline) / layout_scale + block_shift,
            None => origin.y,
        };

        let transform =
            self.transform * Affine::translate((marker_x * self.scale, marker_y * self.scale));
        if let Some(marker) = disclosure_without_run {
            self.draw_disclosure(
                scene,
                marker,
                Point::new(0.0, marker_baseline),
                width,
                transform,
            );
            return;
        }

        let mut draw_text_context = self.context.draw_text_context.borrow_mut();
        crate::text::stroke_text(
            scene,
            layout.lines(),
            self.context.dom,
            transform,
            TextPaintOptions {
                scale: self.scale,
                brush_override: self.marker_color(),
                ellipsis: None,
                text: None,
                group: None,
                flat_ancestors: false,
                decorate: false,
            },
            self.node.id,
            &mut draw_text_context,
        );
    }

    fn is_float_under_text(&self, child: &Node) -> bool {
        self.node.flags.is_inline_root() && child.is_float_under_text()
    }

    fn child_transform(&self, child: &Node, parent_style_transform: Affine) -> Affine {
        if child.taffy_position() == taffy::Position::Fixed
            && Some(self.node.id) == self.context.root_element_id
        {
            let scroll = self.context.dom.as_ref().viewport_scroll();
            parent_style_transform.pre_translate(kurbo::Vec2 {
                x: scroll.x * self.scale,
                y: scroll.y * self.scale,
            })
        } else if let Some(offset) = child.lifted_paint_offset(self.node.id) {
            parent_style_transform.pre_translate(kurbo::Vec2 {
                x: f64::from(offset.x) * self.scale,
                y: f64::from(offset.y) * self.scale,
            })
        } else {
            parent_style_transform
        }
    }

    fn draw_float_children(
        &self,
        scene: &mut impl PaintScene,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) {
        if !self.node.flags.is_inline_root() {
            return;
        }
        if let Some(children) = self.node.paint_children() {
            for child_id in children {
                let child = &self.context.dom.as_ref().tree()[*child_id];
                if self.is_float_under_text(child) {
                    let transform = self.child_transform(child, parent_style_transform);
                    self.render_node(scene, *child_id, transform, clip_rect);
                }
            }
        }
    }

    fn draw_children(
        &self,
        scene: &mut impl PaintScene,
        parent_style_transform: Affine,
        clip_rect: Rect,
        flush_from: Option<usize>,
    ) {
        // Negative z_index hoisted nodes

        if let Some(hoisted) = self.node.stacking_context() {
            for hoisted_child in hoisted.neg_z_hoisted_children() {
                self.render_hoisted_child(scene, hoisted_child, parent_style_transform, clip_rect);
            }
        }

        // Inline boxes on lines hidden by `line-clamp` are not painted.
        let clamped_boxes: Vec<u64> = self
            .element
            .inline_layout_data
            .as_ref()
            .filter(|_| self.node.flags.is_inline_root())
            .filter(|_| pageframe_dom::util::clamp_hides_lines(&self.style))
            .and_then(|text_layout| {
                let visible_lines =
                    pageframe_dom::util::clamped_line_count(&self.style, &text_layout.layout)?;
                Some(
                    text_layout
                        .layout
                        .lines()
                        .skip(visible_lines)
                        .flat_map(|line| {
                            line.items()
                                .filter_map(|item| match item {
                                    parley::PositionedLayoutItem::InlineBox(inline_box)
                                        if inline_box.kind == parley::InlineBoxKind::InFlow =>
                                    {
                                        Some(inline_box.id)
                                    }
                                    _ => None,
                                })
                                .collect::<Vec<_>>()
                        })
                        .collect(),
                )
            })
            .unwrap_or_default();

        // Regular children
        if let Some(children) = self.node.paint_children() {
            for child_id in children {
                if clamped_boxes.contains(&child_id.as_u64()) {
                    continue;
                }
                let child = &self.context.dom.as_ref().tree()[*child_id];
                if self.is_float_under_text(child) {
                    continue;
                }
                if child.is_hoisted_inline_layer() {
                    if let Some(root) = child.inline_root_ancestor() {
                        self.context.deferred_paints.borrow_mut().push(
                            DeferredPaint::InlineLayer {
                                root: root.id,
                                layer: *child_id,
                                transform: self.child_transform(root, parent_style_transform),
                            },
                        );
                    }
                    continue;
                }
                let child_transform = self.child_transform(child, parent_style_transform);
                let is_item = is_flex_or_grid(self.node);
                let level = if is_painted_above_text(child, is_item) {
                    Some(ElementLevel::Positioned)
                } else {
                    is_item.then_some(ElementLevel::Foreground)
                };
                if let Some(level) = level {
                    self.context
                        .deferred_paints
                        .borrow_mut()
                        .push(DeferredPaint::Element {
                            node_id: *child_id,
                            transform: child_transform,
                            clip_rect,
                            level,
                        });
                } else {
                    self.render_node(scene, *child_id, child_transform, clip_rect);
                }
            }
        }

        if let Some(base) = flush_from {
            self.context.flush_deferred_paints(scene, base);
        }

        // Positive z_index hoisted nodes
        if let Some(hoisted) = self.node.stacking_context() {
            for hoisted_child in hoisted.pos_z_hoisted_children() {
                self.render_hoisted_child(scene, hoisted_child, parent_style_transform, clip_rect);
            }
        }
    }

    fn render_hoisted_child(
        &self,
        scene: &mut impl PaintScene,
        hoisted_child: &HoistedPaintChild,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) {
        const FAR: f64 = 1.0e7;
        let tree = self.node.tree();
        let position = hoisted_child.position(tree, self.node.id);
        let pos = kurbo::Vec2 {
            x: f64::from(position.x) * self.scale,
            y: f64::from(position.y) * self.scale,
        };
        let transform = parent_style_transform.pre_translate(pos);
        let clip = hoisted_child.clip(tree, self.node.id).map(|clip| {
            let edge = |value: f32| (f64::from(value) * self.scale).clamp(-FAR, FAR);
            Rect::new(
                edge(clip.left),
                edge(clip.top),
                edge(clip.right),
                edge(clip.bottom),
            )
        });
        let pushed = self.context.layer_manager.maybe_push_layer(
            scene,
            clip.is_some(),
            BlendMode::default(),
            1.0,
            transform,
            &clip.unwrap_or(Rect::ZERO),
            None,
            None,
        );
        let rounded = hoisted_child.with_clippers(tree, self.node.id, |clippers| {
            let mut pushed = 0_usize;
            for &(clipper_id, origin) in clippers {
                let Some(clipper) = tree.get(clipper_id) else {
                    continue;
                };
                let Some(style) = clipper.primary_styles() else {
                    continue;
                };
                if !has_corner_radius(&style) {
                    continue;
                }
                let offset = kurbo::Vec2 {
                    x: f64::from(origin.x) * self.scale,
                    y: f64::from(origin.y) * self.scale,
                };
                let frame = create_css_rect(&style, clipper.final_layout(), self.scale)
                    .on_pixels(pixel_phase(transform.pre_translate(offset)));
                let is_pushed = self.context.layer_manager.maybe_push_layer(
                    scene,
                    frame.has_border_radius(),
                    BlendMode::default(),
                    1.0,
                    transform.pre_translate(offset),
                    &frame.padding_box_shape(),
                    None,
                    None,
                );
                pushed += usize::from(is_pushed);
            }
            pushed
        });
        self.render_node(scene, hoisted_child.node_id, transform, clip_rect);
        for _ in 0..rounded {
            self.context.layer_manager.maybe_pop_layer(scene, true);
        }
        self.context.layer_manager.maybe_pop_layer(scene, pushed);
    }

    #[cfg(feature = "svg")]
    fn draw_svg(&self, scene: &mut impl PaintScene) {
        use style::properties::generated::longhands::object_fit::computed_value::T as ObjectFit;

        let Some(svg) = self.svg else {
            return;
        };

        let width = self.frame.content_box.width().to_f32().unwrap_or(0.0);
        let height = self.frame.content_box.height().to_f32().unwrap_or(0.0);
        let svg_size = svg.tree.size();

        let origin_x = self.frame.content_box.origin().x;
        let origin_y = self.frame.content_box.origin().y;

        // An SVG with an aspect ratio but no natural size is sized by the default sizing
        // algorithm, which for `none` and `scale-down` contains it within the content box.
        let object_fit = match self.style.clone_object_fit() {
            ObjectFit::None | ObjectFit::ScaleDown
                if svg.intrinsic_width().is_none()
                    && svg.intrinsic_height().is_none()
                    && svg.viewbox_aspect_ratio().is_some() =>
            {
                ObjectFit::Contain
            }
            object_fit => object_fit,
        };
        let object_position = self.style.get_object_position();

        // Apply object-fit algorithm
        let container_size = taffy::Size { width, height };
        let object_size = taffy::Size {
            width: (f64::from(svg_size.width()) * self.scale)
                .to_f32()
                .unwrap_or(0.0),
            height: (f64::from(svg_size.height()) * self.scale)
                .to_f32()
                .unwrap_or(0.0),
        };
        let paint_size = compute_object_fit(container_size, Some(object_size), object_fit);

        // Compute object-position
        let scale_f32 = self.scale.to_f32().unwrap_or(1.0);
        let x_offset = object_position
            .horizontal
            .resolve(CSSPixelLength::new(container_size.width - paint_size.width) / scale_f32)
            * scale_f32;
        let y_offset = object_position
            .vertical
            .resolve(CSSPixelLength::new(container_size.height - paint_size.height) / scale_f32)
            * scale_f32;
        let pos_x = origin_x + f64::from(x_offset.px());
        let pos_y = origin_y + f64::from(y_offset.px());

        let viewport = svg_viewport_affine(svg, paint_size.width, paint_size.height);
        let transform = (self.transform * viewport).then_translate(Vec2 { x: pos_x, y: pos_y });

        self.with_replaced_content_clip(
            scene,
            container_size,
            paint_size,
            x_offset.px(),
            y_offset.px(),
            |scene| {
                pageframe_render::render_svg_tree(scene, &svg.tree, transform);
            },
        );
    }

    /// Clip replaced content to the content box when its object-fit/object-position
    /// rect overflows it.
    fn with_replaced_content_clip<S: PaintScene>(
        &self,
        scene: &mut S,
        container_size: taffy::Size<f32>,
        paint_size: taffy::Size<f32>,
        x_offset: f32,
        y_offset: f32,
        paint: impl FnOnce(&mut S),
    ) {
        let overflows = x_offset < 0.0
            || y_offset < 0.0
            || x_offset + paint_size.width > container_size.width
            || y_offset + paint_size.height > container_size.height;
        let pushed = if !overflows {
            false
        } else if !self.frame.has_border_radius() {
            self.context.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                self.transform,
                &self.frame.content_box,
                None,
                None,
            )
        } else {
            self.context.layer_manager.maybe_push_layer(
                scene,
                true,
                BlendMode::default(),
                1.0,
                self.transform,
                &self.frame.content_box_shape(),
                None,
                None,
            )
        };
        paint(scene);
        self.context.layer_manager.maybe_pop_layer(scene, pushed);
    }

    fn draw_image_fallback(&self, scene: &mut impl PaintScene) {
        let SpecialElementData::ImageFallback(fallback) = &self.element.special_data else {
            return;
        };
        if fallback.loading {
            return;
        }
        let rect = self.frame.content_box;
        if fallback.inset != 0.0 && rect.width() > 0.0 && rect.height() > 0.0 {
            let stroke = self.scale.min(rect.width()).min(rect.height());
            for edge in [
                Rect::new(rect.x0, rect.y0, rect.x1, rect.y0 + stroke),
                Rect::new(rect.x0, rect.y1 - stroke, rect.x1, rect.y1),
                Rect::new(rect.x0, rect.y0, rect.x0 + stroke, rect.y1),
                Rect::new(rect.x1 - stroke, rect.y0, rect.x1, rect.y1),
            ] {
                scene.fill(
                    Fill::NonZero,
                    self.transform,
                    Color::from_rgba8(192, 192, 192, 255),
                    None,
                    &edge,
                );
            }
        }
        let inset = f64::from(fallback.inset) * self.scale;
        let clip = Rect::new(
            rect.x0 + inset,
            rect.y0 + inset,
            (rect.x1 - inset).max(rect.x0 + inset),
            (rect.y1 - inset).max(rect.y0 + inset),
        );
        let transform = self.transform * Affine::translate((rect.x0 + inset, rect.y0 + inset));
        self.context.layer_manager.maybe_with_layer(
            scene,
            true,
            BlendMode::default(),
            1.0,
            self.transform,
            &clip,
            None,
            None,
            |scene| {
                broken_image::draw_broken_image_icon(scene, &fallback.layout.layout, transform);
                crate::text::stroke_text(
                    scene,
                    fallback.layout.layout.lines(),
                    self.context.dom,
                    transform,
                    TextPaintOptions {
                        scale: self.scale,
                        brush_override: None,
                        ellipsis: None,
                        text: None,
                        group: None,
                        flat_ancestors: true,
                        decorate: true,
                    },
                    broken_image::decoration_root(
                        self.context.dom,
                        self.node,
                        fallback.inset != 0.0,
                    ),
                    &mut self.context.draw_text_context.borrow_mut(),
                );
            },
        );
    }

    fn draw_image(&self, scene: &mut impl PaintScene) {
        let image = match &self.element.special_data {
            SpecialElementData::Image(image) => {
                let pageframe_dom::node::ImageData::Raster(image) = &**image else {
                    return;
                };
                image
            }
            SpecialElementData::ImageFallback(_) => {
                self.draw_image_fallback(scene);
                return;
            }
            _ => return,
        };
        {
            let width = whole_px_extent(self.frame.content_box.width());
            let height = whole_px_extent(self.frame.content_box.height());
            let origin_x = self.frame.content_box.origin().x;
            let origin_y = self.frame.content_box.origin().y;

            let object_fit = self.style.clone_object_fit();
            let object_position = self.style.get_object_position();
            let image_rendering = self.style.clone_image_rendering();
            let quality = to_image_quality(image_rendering);

            // Apply object-fit algorithm
            let container_size = taffy::Size {
                width: width.to_f32().unwrap_or(0.0),
                height: height.to_f32().unwrap_or(0.0),
            };
            let object_size = taffy::Size {
                width: (f64::from(image.width) * self.scale)
                    .to_f32()
                    .unwrap_or(0.0),
                height: (f64::from(image.height) * self.scale)
                    .to_f32()
                    .unwrap_or(0.0),
            };
            let paint_size = compute_object_fit(container_size, Some(object_size), object_fit);

            // Compute object-position
            let scale_f32 = self.scale.to_f32().unwrap_or(1.0);
            let x_offset = object_position
                .horizontal
                .resolve(CSSPixelLength::new(container_size.width - paint_size.width) / scale_f32)
                * scale_f32;
            let y_offset = object_position.vertical.resolve(
                CSSPixelLength::new(container_size.height - paint_size.height) / scale_f32,
            ) * scale_f32;
            let layout = self.node.final_layout();
            let unsnapped = self.node.layout_data().unsnapped;
            let drift = |offset: f32, border: f32, padding: f32, snapped: f32| {
                f64::from(offset + border + padding - snapped) * self.scale
            };
            let pos_x = origin_x
                + drift(
                    unsnapped.offset.x,
                    unsnapped.border.left,
                    unsnapped.padding.left,
                    layout.border.left + layout.padding.left,
                )
                + f64::from(x_offset.px());
            let pos_y = origin_y
                + drift(
                    unsnapped.offset.y,
                    unsnapped.border.top,
                    unsnapped.padding.top,
                    layout.border.top + layout.padding.top,
                )
                + f64::from(y_offset.px());
            let (snapped_x, width) = snap_span(pos_x, f64::from(paint_size.width));
            let (snapped_y, height) = snap_span(pos_y, f64::from(paint_size.height));

            let x_scale = width / f64::from(image.width);
            let y_scale = height / f64::from(image.height);
            let transform = self
                .transform
                .pre_translate(Vec2 {
                    x: snapped_x,
                    y: snapped_y,
                })
                .pre_scale_non_uniform(x_scale, y_scale);

            self.with_replaced_content_clip(
                scene,
                container_size,
                paint_size,
                x_offset.px(),
                y_offset.px(),
                |scene| {
                    let mut brush = to_peniko_image(image, quality);
                    brush.sampler.x_extend = peniko::Extend::Pad;
                    brush.sampler.y_extend = peniko::Extend::Pad;
                    scene.draw_image(brush.as_ref(), transform);
                },
            );
        }
    }

    #[cfg(feature = "custom-widget")]
    fn draw_custom_widget(&self, scene: &mut impl PaintScene) {
        if let Some(widget_scene) = self.custom_widget_scene {
            let origin_x = self.frame.content_box.origin().x;
            let origin_y = self.frame.content_box.origin().y;
            let transform = self.transform.then_translate(Vec2 {
                x: origin_x,
                y: origin_y,
            });

            // TODO: eliminate clone
            scene.append_scene(widget_scene.clone(), transform);
        }
    }

    fn draw_sub_document(&self, scene: &mut impl PaintScene) {
        if let Some(sub_doc) = self.element.sub_doc_data().map(|doc| doc.inner()) {
            let scale = self.scale;
            let width = whole_px_extent(self.frame.content_box.width());
            let height = whole_px_extent(self.frame.content_box.height());

            // TODO: Support arbitrary transforms of subdocuments
            let translation = self.transform.translation();
            let initial_x = translation.x + self.frame.content_box.origin().x;
            let initial_y = translation.y + self.frame.content_box.origin().y;
            // let transform = self.transform.then_translate(Vec2 { x, y });

            let painter = PageframeDomPainter::new(
                &sub_doc,
                scale,
                width,
                height,
                initial_x,
                initial_y,
                self.custom_widget_scenes,
            );
            painter.paint_scene(scene);
        }
    }

    fn stroke_devtools(&self, scene: &mut impl PaintScene) {
        if self.devtools.show_layout {
            let shape = &self.frame.border_box;
            let stroke = Stroke::new(self.scale);

            let stroke_color = match self.node.taffy_display() {
                taffy::Display::Block | taffy::Display::FlowRoot => {
                    Color::new([1.0, 0.0, 0.0, 1.0])
                }
                taffy::Display::Flex => Color::new([0.0, 1.0, 0.0, 1.0]),
                taffy::Display::Grid | taffy::Display::None => Color::new([0.0, 0.0, 1.0, 1.0]),
            };

            scene.stroke(&stroke, self.transform, stroke_color, None, &shape);
        }
    }
}
impl<'dom, 'a> std::ops::Deref for ElementCx<'dom, 'a> {
    type Target = PageframeDomPainter<'dom, 'a>;
    fn deref(&self) -> &Self::Target {
        self.context
    }
}

fn whole_device_px(width: f64) -> f64 {
    let whole = width.round();
    if (width - whole).abs() < 1e-3 {
        whole
    } else {
        width
    }
}

fn snap_span(start: f64, length: f64) -> (f64, f64) {
    let snapped = start.round();
    (snapped, (start + length).round() - snapped)
}

fn whole_px_extent(length: f64) -> u32 {
    whole_device_px(length).floor().to_u32().unwrap_or(0)
}

fn insets_from_taffy_rect(input: taffy::Rect<f64>) -> Insets {
    Insets {
        x0: input.left,
        y0: input.top,
        x1: input.right,
        y1: input.bottom,
    }
}

/// How many lines of an inline layout are painted, and where lines are cut short with an
/// ellipsis. `line-clamp` hides the lines after the last kept one, which ends in an ellipsis.
/// `text-overflow: ellipsis` cuts any line that overflows a clipping box. `width` is the
/// content box width in device pixels.
fn line_ellipsis(
    computed: &ComputedValues,
    layout: &parley::Layout<pageframe_dom::node::TextBrush>,
    width: f32,
    inherited_line: Option<usize>,
) -> (usize, Option<LineEllipsis>) {
    let clamped_lines = pageframe_dom::util::clamped_line_count(computed, layout);
    let on_overflow = matches!(
        computed.get_text().text_overflow.second,
        style::values::specified::text::TextOverflowSide::Ellipsis
    ) && computed.get_box().overflow_x
        != style::values::computed::Overflow::Visible;
    let on_line = clamped_lines.map(|lines| lines - 1).or(inherited_line);
    let ellipsis = (on_overflow || on_line.is_some()).then(|| LineEllipsis {
        width,
        on_overflow,
        on_line,
        rtl: computed.get_inherited_box().direction == style::computed_values::direction::T::Rtl,
    });
    let visible_lines = clamped_lines
        .filter(|_| pageframe_dom::util::clamp_hides_lines(computed))
        .unwrap_or(usize::MAX);
    (visible_lines, ellipsis)
}

fn has_corner_radius(style: &ComputedValues) -> bool {
    let border = style.get_border();
    [
        &border.border_top_left_radius,
        &border.border_top_right_radius,
        &border.border_bottom_right_radius,
        &border.border_bottom_left_radius,
    ]
    .iter()
    .any(|radius| {
        !style::Zero::is_zero(&radius.0.width.0) && !style::Zero::is_zero(&radius.0.height.0)
    })
}

fn pixel_phase(transform: Affine) -> Option<f64> {
    let [scale_x, skew_y, skew_x, scale_y, _, ty] = transform.as_coeffs();
    ((scale_x - 1.0).abs() < f64::EPSILON
        && skew_y == 0.0
        && skew_x == 0.0
        && (scale_y - 1.0).abs() < f64::EPSILON)
        .then(|| ty - ty.floor())
}

fn snap_vertical_baseline(transform: Affine, base: Affine) -> Affine {
    let [_, base_b, base_c, ..] = base.as_coeffs();
    if base_b != 0.0 || base_c != 0.0 {
        return transform;
    }
    let mut coeffs = transform.as_coeffs();
    coeffs[4] = coeffs[4].round();
    Affine::new(coeffs)
}

/// Convert Stylo and Taffy types into Kurbo types
fn create_css_rect(style: &ComputedValues, layout: &Layout, scale: f64) -> CssBox {
    // Resolve and rescale
    // We have to scale since document pixels are not same same as rendered pixels
    let width: f64 = f64::from(layout.size.width);
    let height: f64 = f64::from(layout.size.height);
    let border_box = Rect::new(0.0, 0.0, width * scale, height * scale);
    let border = insets_from_taffy_rect(
        layout
            .border
            .map(|width| whole_device_px(f64::from(width) * scale)),
    );
    let padding = insets_from_taffy_rect(layout.padding.map(|pad| f64::from(pad) * scale));
    let outline_width =
        table_borders::device_width(style.get_outline().outline_width.0.to_f64_px() * scale);

    let border_radii = corner_radii(style, border_box.size(), scale);

    CssBox::new(border_box, border, padding, outline_width, border_radii)
}

fn corner_radii(style: &ComputedValues, size: Size, scale: f64) -> NonUniformRoundedRectRadii {
    if !has_corner_radius(style) {
        return NonUniformRoundedRectRadii::default();
    }
    let resolve_w = CSSPixelLength::new((size.width / scale).to_f32().unwrap_or(0.0));
    let resolve_h = CSSPixelLength::new((size.height / scale).to_f32().unwrap_or(0.0));
    let resolve_radii = |radius: &BorderCornerRadius| -> Vec2 {
        Vec2 {
            x: scale * f64::from(radius.0.width.0.resolve(resolve_w).px()),
            y: scale * f64::from(radius.0.height.0.resolve(resolve_h).px()),
        }
    };
    let s_border = style.get_border();
    NonUniformRoundedRectRadii {
        top_left: resolve_radii(&s_border.border_top_left_radius),
        top_right: resolve_radii(&s_border.border_top_right_radius),
        bottom_right: resolve_radii(&s_border.border_bottom_right_radius),
        bottom_left: resolve_radii(&s_border.border_bottom_left_radius),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use style::color::AbsoluteColor;
    use style::computed_values::filter::single_value::T as StyloFilter;
    use style::values::generics::NonNegative;

    #[test]
    fn bgra_raster_under_brightness_filter_renders_opaque_rgba() {
        let bgra = Arc::new(vec![40, 120, 220, 255, 10, 50, 200, 255]);
        let raster = RasterImageData::with_format(2, 1, bgra, PixelFormat::Bgra8, true);
        let mut brush = to_peniko_image(&raster, peniko::ImageQuality::Low);
        assert_eq!(brush.image.data.id(), raster.data.id());
        assert_eq!(brush.image.format, peniko::ImageFormat::Bgra8);
        brush.sampler.x_extend = peniko::Extend::Pad;
        brush.sampler.y_extend = peniko::Extend::Pad;

        let mut recording = Scene::new();
        recording.draw_image(brush.as_ref(), Affine::IDENTITY);

        let filters = pixel_filters(
            &[StyloFilter::Brightness(NonNegative(1.0))],
            &AbsoluteColor::BLACK,
            1.0,
        );
        let FilterOutput::Image(filtered, region) =
            filtered_image(recording, &filters, Rect::new(0.0, 0.0, 2.0, 1.0))
        else {
            panic!("expected filtered image output");
        };
        assert_eq!(region, Rect::new(0.0, 0.0, 2.0, 1.0));
        let rendered = pageframe_render::render_to_buffer::<
            pageframe_render::VelloCpuImageRenderer,
            _,
        >(
            |scene| scene.draw_image(filtered.as_ref(), Affine::translate((region.x0, region.y0))),
            2,
            1,
        );
        assert_eq!(rendered, vec![220, 120, 40, 255, 200, 50, 10, 255]);
    }
}
