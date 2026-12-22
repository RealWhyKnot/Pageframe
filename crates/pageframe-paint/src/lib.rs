mod blend;
mod color;
mod debug_overlay;
mod filters;
mod gradient;
mod image_cache;
mod kurbo_css;
mod layers;
mod render;
mod retained;
mod sizing;
mod text;

pub use retained::{RetainedSceneCacheStats, retained_scene_cache_stats};

#[cfg(feature = "custom-widget")]
use pageframe_traits::deep_stack::with_deep_stack;

use std::collections::HashMap;

use kurbo::{Affine, Rect};
use pageframe_dom::{BaseDocument, NodeId, util::Color};
use pageframe_render::{PaintScene, Scene};
use peniko::Fill;
use render::PageframeDomPainter;

const FONT_EMBOLDEN_ENABLED: bool = cfg!(any(
    feature = "font-embolden",
    all(feature = "apple-font-embolden", target_os = "macos"),
    all(feature = "apple-font-embolden", target_os = "ios"),
));

/// The default color for text selection highlights
const SELECTION_COLOR: Color = Color::from_rgb8(180, 213, 255);

/// Pre-computed `Scene`s for each `CustomWidget`, keyed by `(document id, node id)`
type CustomWidgetSceneMap = HashMap<(usize, NodeId), Scene>;

pub fn paint_canvas(scene: &mut impl PaintScene, doc: &BaseDocument, width: u32, height: u32) {
    if let Some(canvas) = render::dark_canvas(doc) {
        let window = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        scene.fill(Fill::NonZero, Affine::IDENTITY, canvas, None, &window);
    }
}

pub fn paint_scene(
    scene: &mut impl PaintScene,
    doc: &mut BaseDocument,
    scale: f64,
    width: u32,
    height: u32,
    x_offset: u32,
    y_offset: u32,
) {
    // Run `.paint()` on every custom widget in the document (and all subdocuments) ahead of time.
    // This helps us avoid borrow-checker issues as we recurse down the tree (`.paint()` require `&mut self`).
    //
    // TODO: Take widget and sub-document visibility into account
    #[cfg(feature = "custom-widget")]
    let custom_widget_scenes = {
        let mut scenes: CustomWidgetSceneMap = HashMap::new();
        build_custom_widget_scenes(&mut scenes, doc, scene, scale);
        scenes
    };
    #[cfg(not(feature = "custom-widget"))]
    let custom_widget_scenes: CustomWidgetSceneMap = HashMap::new();

    let generator = PageframeDomPainter::new(
        doc,
        scale,
        width,
        height,
        f64::from(x_offset),
        f64::from(y_offset),
        &custom_widget_scenes,
    );
    generator.paint_scene(scene);

    // println!(
    //     "Rendered using {} clips (depth: {}) (wanted: {})",
    //     CLIPS_USED.load(atomic::Ordering::SeqCst),
    //     CLIP_DEPTH_USED.load(atomic::Ordering::SeqCst),
    //     CLIPS_WANTED.load(atomic::Ordering::SeqCst)
    // );
}

#[cfg(feature = "custom-widget")]
fn build_custom_widget_scenes(
    custom_widget_scenes: &mut CustomWidgetSceneMap,
    doc: &mut BaseDocument,
    render_ctx: &mut impl pageframe_render::RenderContext,
    scale: f64,
) {
    let doc_id = doc.id();

    // Process scenes for every custom widget in the document
    let custom_widget_node_ids = doc.custom_widget_node_ids();
    for node_id in custom_widget_node_ids {
        if let Some(scene) = process_custom_widget_node(doc, render_ctx, node_id, scale) {
            custom_widget_scenes.insert((doc_id, node_id), scene);
        }
    }

    // Recurse into sub documents
    let sub_document_node_ids = doc.sub_document_node_ids();
    for node_id in sub_document_node_ids {
        if let Some(sub_doc) = doc.get_node_mut(node_id).and_then(|node| node.subdoc_mut()) {
            let mut inner = sub_doc.inner_mut();
            with_deep_stack(|| {
                build_custom_widget_scenes(custom_widget_scenes, &mut inner, render_ctx, scale);
            });
        }
    }
}

#[cfg(feature = "custom-widget")]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "scaled non-negative layout dimensions are truncated to u32 widget pixel extents"
)]
fn scaled_dimension_to_u32(dimension: f32, scale: f64) -> u32 {
    (f64::from(dimension) * scale) as u32
}

#[cfg(feature = "custom-widget")]
fn process_custom_widget_node(
    doc: &mut BaseDocument,
    render_ctx: &mut impl pageframe_render::RenderContext,
    node_id: NodeId,
    scale: f64,
) -> Option<Scene> {
    use pageframe_dom::node::{CustomWidgetStatus, ProxyRenderContext};

    let node = doc.get_node_mut(node_id)?;
    if !node.flags.is_in_document() {
        return None;
    }
    let width = scaled_dimension_to_u32(node.final_layout().content_box_width(), scale);
    let height = scaled_dimension_to_u32(node.final_layout().content_box_height(), scale);

    if width == 0 || height == 0 {
        return None;
    }

    let style = (*node.stylo_element_data().primary_styles()?).clone();
    let element = node.data.downcast_element_mut()?;
    let widget_data = element.custom_widget_data_mut()?;

    let mut render_ctx = ProxyRenderContext {
        inner: render_ctx,
        resource_ids: &mut widget_data.active_resource_ids,
    };

    if widget_data.status == CustomWidgetStatus::Suspended {
        widget_data.widget.can_create_surfaces(&mut render_ctx);
        widget_data.status = CustomWidgetStatus::Active;
    }

    let widget_scene = widget_data
        .widget
        .paint(&mut render_ctx, &style, width, height, scale);

    Some(widget_scene)
}
