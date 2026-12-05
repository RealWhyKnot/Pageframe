use std::any::Any;
use std::cell::RefCell;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use anyrender::recording::RenderCommand;
use anyrender::{PaintRef, PaintScene, Scene};
use kurbo::{Affine, BezPath, PathEl, Rect};
use peniko::Fill;

thread_local! {
    static RETAINED_FRAGMENT_SUPPORT: RefCell<Vec<(&'static str, bool)>> =
        const { RefCell::new(Vec::new()) };
}

#[derive(Debug, Default)]
pub struct RetainedFragmentProbe {
    supported: AtomicBool,
}

impl RetainedFragmentProbe {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mark_supported(&self) {
        self.supported.store(true, Ordering::Relaxed);
    }

    #[must_use]
    pub fn is_supported(&self) -> bool {
        self.supported.load(Ordering::Relaxed)
    }
}

pub fn scene_supports_retained_fragments<SceneType: PaintScene>(scene: &mut SceneType) -> bool {
    let type_name = std::any::type_name::<SceneType>();
    if let Some(supported) = RETAINED_FRAGMENT_SUPPORT.with_borrow(|cache| {
        cache
            .iter()
            .find_map(|&(cached_name, supported)| (cached_name == type_name).then_some(supported))
    }) {
        return supported;
    }

    let probe = RetainedFragmentProbe::new();
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        PaintRef::Custom(&probe),
        None,
        &Rect::ZERO,
    );
    let supported = probe.is_supported();
    RETAINED_FRAGMENT_SUPPORT.with_borrow_mut(|cache| {
        if !cache
            .iter()
            .any(|&(cached_name, _)| cached_name == type_name)
        {
            cache.push((type_name, supported));
        }
    });
    supported
}

pub struct RetainedFragment {
    commands: Arc<Scene>,
    gpu_scene: OnceLock<Option<Box<dyn Any + Send + Sync>>>,
}

impl RetainedFragment {
    #[must_use]
    pub fn new(commands: Arc<Scene>) -> Self {
        Self {
            commands,
            gpu_scene: OnceLock::new(),
        }
    }

    #[must_use]
    pub fn commands(&self) -> &Scene {
        &self.commands
    }

    #[must_use]
    pub fn commands_arc(&self) -> &Arc<Scene> {
        &self.commands
    }

    #[must_use]
    pub fn gpu_scene(&self) -> &OnceLock<Option<Box<dyn Any + Send + Sync>>> {
        &self.gpu_scene
    }
}

impl fmt::Debug for RetainedFragment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RetainedFragment")
            .field("command_count", &self.commands.commands.len())
            .field("gpu_scene_initialized", &self.gpu_scene.get().is_some())
            .finish()
    }
}

pub fn submit_retained_fragment(
    scene: &mut impl PaintScene,
    fragment: &RetainedFragment,
    transform: Affine,
) {
    scene.fill(
        Fill::NonZero,
        transform,
        PaintRef::Custom(fragment),
        None,
        &Rect::ZERO,
    );
}

#[must_use]
fn bezpath_as_axis_aligned_rect(path: &BezPath) -> Option<Rect> {
    let [
        PathEl::MoveTo(pt0),
        PathEl::LineTo(pt1),
        PathEl::LineTo(pt2),
        PathEl::LineTo(pt3),
        PathEl::ClosePath,
    ] = path.elements()
    else {
        return None;
    };
    let horizontal_edges = pt0.y.to_bits() == pt1.y.to_bits() && pt2.y.to_bits() == pt3.y.to_bits();
    let vertical_edges = pt1.x.to_bits() == pt2.x.to_bits() && pt3.x.to_bits() == pt0.x.to_bits();
    if horizontal_edges && vertical_edges && pt0.x <= pt1.x && pt0.y <= pt2.y {
        Some(Rect::new(pt0.x, pt0.y, pt2.x, pt2.y))
    } else {
        None
    }
}

pub fn replay_scene_ref<Target: PaintScene>(scene: &Scene, target: &mut Target, transform: Affine) {
    for cmd in &scene.commands {
        match cmd {
            RenderCommand::PushLayer(layer) => target.push_layer(
                layer.fill,
                layer.blend,
                layer.alpha,
                transform * layer.transform,
                &layer.clip,
                layer.filter.as_ref().map(Arc::clone),
                layer.backdrop_filter.as_ref().map(Arc::clone),
            ),
            RenderCommand::PushClipLayer(clip) => {
                let clip_transform = transform * clip.transform;
                if let Some(rect) = bezpath_as_axis_aligned_rect(&clip.clip) {
                    target.push_clip_layer(clip.fill, clip_transform, &rect);
                } else {
                    target.push_clip_layer(clip.fill, clip_transform, &clip.clip);
                }
            }
            RenderCommand::PopLayer => target.pop_layer(),
            RenderCommand::Stroke(stroke) => target.stroke(
                &stroke.style,
                transform * stroke.transform,
                stroke.brush.as_ref(),
                stroke.brush_transform,
                &stroke.shape,
            ),
            RenderCommand::Fill(fill) => {
                let fill_transform = transform * fill.transform;
                if let Some(rect) = bezpath_as_axis_aligned_rect(&fill.shape) {
                    target.fill(
                        fill.fill,
                        fill_transform,
                        fill.brush.as_ref(),
                        fill.brush_transform,
                        &rect,
                    );
                } else {
                    target.fill(
                        fill.fill,
                        fill_transform,
                        fill.brush.as_ref(),
                        fill.brush_transform,
                        &fill.shape,
                    );
                }
            }
            RenderCommand::GlyphRun(glyph_run) => target.draw_glyphs(
                &glyph_run.font_data,
                glyph_run.font_size,
                glyph_run.hint,
                &glyph_run.normalized_coords,
                glyph_run.embolden,
                &glyph_run.style,
                glyph_run.brush.as_ref(),
                glyph_run.brush_alpha,
                transform * glyph_run.transform,
                glyph_run.glyph_transform,
                glyph_run.glyphs.iter().copied(),
            ),
            RenderCommand::BoxShadow(shadow) => target.draw_box_shadow(
                transform * shadow.transform,
                shadow.rect,
                shadow.brush,
                shadow.radius,
                shadow.std_dev,
            ),
        }
    }
}
