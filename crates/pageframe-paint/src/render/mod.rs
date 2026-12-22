mod backdrop;
mod background;
mod border;
mod box_geometry;
mod box_shadow;
mod broken_image;
mod children;
mod clip_path;
mod column_rule;
mod cx_style;
mod date_field;
mod effect_body;
mod element;
mod form_controls;
pub(crate) use form_controls::dark_canvas;
mod highlight;
mod inline_groups;
mod inline_layout;
mod list_marker;
mod mask;
mod miter;
mod outline;
#[cfg(feature = "scrollbars")]
mod overlay_scrollbar;
mod pixels;
pub(crate) use pixels::device_round;
mod projection;
mod replaced;
mod resizer;
mod retained_capture;
mod ring;
mod scene;
mod scrollbar;
mod select_popup;
#[cfg(feature = "svg")]
mod svg;
pub(crate) mod table_borders;
mod text_field;
mod text_mask;
mod tooltip;

use self::box_geometry::{convert_rect, create_css_rect, pixel_phase, whole_device_px};
use self::cx_style::CxStyle;
#[cfg(feature = "svg")]
use self::replaced::svg_viewport_affine;
use self::replaced::{to_image_quality, to_peniko_image};
use super::kurbo_css::CssBox;
use crate::CustomWidgetSceneMap;
use crate::layers::LayerManager;
use crate::retained::CaptureState;
use crate::text::{DrawTextContext, TextPaintOptions};
use kurbo::{Affine, Point, Rect};
use pageframe_dom::CopyStyleGetters;
use pageframe_dom::node::{ListItemLayout, TextInputData};
use pageframe_dom::{BaseDocument, ElementData, Node, NodeId};
use pageframe_render::{PaintScene, Scene};
use pageframe_traits::devtools::DevtoolSettings;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use style::computed_values::position::T as StyloPosition;
use style::properties::{
    ComputedValues, generated::longhands::visibility::computed_value::T as StyloVisibility,
    style_structs::Font,
};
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
    pub(crate) hovered_scrollbar: Option<pageframe_dom::node::ScrollbarRef>,
    pub(crate) scrollbar_drag_target: Option<pageframe_dom::node::ScrollbarRef>,
    pub(crate) layer_manager: LayerManager,
    /// Reusable scratch allocations shared by all text layouts painted for this document.
    pub(crate) draw_text_context: RefCell<DrawTextContext>,
    pub(crate) deferred_paints: RefCell<Vec<DeferredPaint>>,
    deferred_batches: RefCell<Vec<Vec<DeferredPaint>>>,
    pub(crate) table_edges: RefCell<HashMap<NodeId, Option<Arc<table_borders::Edges>>>>,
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
            hovered_scrollbar: dom.hovered_scrollbar(),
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

const COLUMN_CLIP_REACH: f64 = 1.0e7;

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

impl<'dom, 'a> std::ops::Deref for ElementCx<'dom, 'a> {
    type Target = PageframeDomPainter<'dom, 'a>;
    fn deref(&self) -> &Self::Target {
        self.context
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filters::{FilterOutput, filtered_image, pixel_filters};
    use pageframe_dom::node::{PixelFormat, RasterImageData};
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
