use std::fmt;
use std::sync::Arc;
#[cfg(feature = "vello")]
use std::sync::OnceLock;

use kurbo::{Affine, BezPath, PathEl, Rect};

use crate::recording::RenderCommand;
use crate::{PaintScene, Scene};

pub struct RetainedFragment {
    commands: Arc<Scene>,
    #[cfg(feature = "vello")]
    gpu_scene: OnceLock<Option<::vello::Scene>>,
}

impl RetainedFragment {
    #[must_use]
    pub fn new(commands: Arc<Scene>) -> Self {
        Self {
            commands,
            #[cfg(feature = "vello")]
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

    #[cfg(feature = "vello")]
    #[must_use]
    pub(crate) fn gpu_scene(&self) -> &OnceLock<Option<::vello::Scene>> {
        &self.gpu_scene
    }
}

impl fmt::Debug for RetainedFragment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("RetainedFragment");
        debug.field("command_count", &self.commands.commands.len());
        #[cfg(feature = "vello")]
        debug.field("gpu_scene_initialized", &self.gpu_scene.get().is_some());
        debug.finish()
    }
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

pub fn replay_scene_ref<Target: PaintScene + ?Sized>(
    scene: &Scene,
    target: &mut Target,
    transform: Affine,
) {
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
