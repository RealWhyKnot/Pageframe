mod color;
mod draw;
mod font;
mod image;
mod paint;
mod path;
mod raster;
mod shadow;
mod text;

use std::rc::Rc;
use std::sync::Arc;

pub use kurbo::{Affine, Cap, Join, Point, Rect, Vec2};
use markup5ever::local_name;
use parley::FontContext;

pub use color::Rgba;
pub use font::{FontSlant, FontSpec};
pub use image::ImageSource;
pub use paint::{CompositeOp, Gradient, GradientKind, Paint};
pub use path::Radii;
pub use raster::FillRule;
pub use text::{TextAlign, TextBaseline, TextMetrics};

use crate::BaseDocument;
use crate::layout::damage::ALL_DAMAGE;
use crate::node::{ImageData, RasterImageData, SpecialElementData};
use pageframe_traits::node_id::NodeId;

pub const MAX_AREA: u64 = 268_435_456;
pub const MAX_SIDE: u32 = 32_767;
const MAX_SAVES: usize = 4096;

const UNPREMUL_RECIP: [u64; 256] = {
    let mut table = [0u64; 256];
    let mut index: usize = 1;
    let mut alpha: u64 = 1;
    while index < 255 {
        table[index] = (255u64 << 24).div_ceil(alpha);
        index += 1;
        alpha += 1;
    }
    table
};

#[derive(Clone, Debug, Default)]
pub(crate) enum ClipState {
    #[default]
    None,
    Rect {
        x0: usize,
        y0: usize,
        x1: usize,
        y1: usize,
    },
    Mask(Rc<Vec<f32>>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SmoothingQuality {
    #[default]
    Low,
    Medium,
    High,
}

#[derive(Clone, Debug)]
pub struct DrawState {
    pub transform: Affine,
    pub fill: Paint,
    pub stroke: Paint,
    pub global_alpha: f64,
    pub composite: CompositeOp,
    pub composite_name: &'static str,
    pub line_width: f64,
    pub line_cap: Cap,
    pub line_join: Join,
    pub miter_limit: f64,
    pub dash: Rc<[f64]>,
    pub dash_offset: f64,
    pub font: FontSpec,
    pub text_align: TextAlign,
    pub text_baseline: TextBaseline,
    pub shadow_color: Rgba,
    pub shadow_blur: f64,
    pub shadow_offset_x: f64,
    pub shadow_offset_y: f64,
    pub image_smoothing: bool,
    pub smoothing_quality: SmoothingQuality,
    pub(crate) clip: ClipState,
}

impl Default for DrawState {
    fn default() -> Self {
        Self {
            transform: Affine::IDENTITY,
            fill: Paint::default(),
            stroke: Paint::default(),
            global_alpha: 1.0,
            composite: CompositeOp::SourceOver,
            composite_name: "source-over",
            line_width: 1.0,
            line_cap: Cap::Butt,
            line_join: Join::Miter,
            miter_limit: 10.0,
            dash: Rc::default(),
            dash_offset: 0.0,
            font: FontSpec::default(),
            text_align: TextAlign::Start,
            text_baseline: TextBaseline::Alphabetic,
            shadow_color: Rgba::TRANSPARENT,
            shadow_blur: 0.0,
            shadow_offset_x: 0.0,
            shadow_offset_y: 0.0,
            image_smoothing: true,
            smoothing_quality: SmoothingQuality::Low,
            clip: ClipState::None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Canvas2D {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    state: DrawState,
    stack: Vec<DrawState>,
    overflow: usize,
    path: path::Path,
    dirty: bool,
    all_transparent: bool,
    known_opaque: bool,
}

impl Canvas2D {
    #[must_use]
    pub fn new(width: u32, height: u32) -> Self {
        let mut canvas = Self {
            width: 0,
            height: 0,
            pixels: Vec::new(),
            state: DrawState::default(),
            stack: Vec::new(),
            overflow: 0,
            path: path::Path::default(),
            dirty: true,
            all_transparent: true,
            known_opaque: false,
        };
        canvas.resize(width, height);
        canvas
    }

    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let usable = width <= MAX_SIDE
            && height <= MAX_SIDE
            && u64::from(width) * u64::from(height) <= MAX_AREA;
        let (mut width, mut height, mut byte_len) =
            if usable && let Ok(len) = usize::try_from(u64::from(width) * u64::from(height) * 4) {
                (width, height, len)
            } else {
                (0, 0, 0)
            };
        self.pixels = Vec::new();
        if self.pixels.try_reserve_exact(byte_len).is_err() {
            (width, height, byte_len) = (0, 0, 0);
        }
        self.width = width;
        self.height = height;
        self.pixels.resize(byte_len, 0);
        self.state = DrawState::default();
        self.stack.clear();
        self.overflow = 0;
        self.path = path::Path::default();
        self.dirty = true;
        self.all_transparent = true;
        self.known_opaque = false;
    }

    pub fn reset(&mut self) {
        self.resize(self.width, self.height);
    }

    #[must_use]
    pub fn state(&self) -> &DrawState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut DrawState {
        &mut self.state
    }

    pub fn save(&mut self) {
        if self.stack.len() < MAX_SAVES {
            self.stack.push(self.state.clone());
        } else {
            self.overflow = self.overflow.saturating_add(1);
        }
    }

    pub fn restore(&mut self) {
        if self.overflow > 0 {
            self.overflow -= 1;
        } else if let Some(state) = self.stack.pop() {
            self.state = state;
        }
    }

    pub fn set_composite(&mut self, name: &str) -> bool {
        let Some(name) = CompositeOp::NAMES
            .iter()
            .find(|candidate| **candidate == name)
        else {
            return false;
        };
        self.state.composite_name = name;
        self.state.composite = CompositeOp::from_name(name);
        true
    }

    pub fn set_transform(&mut self, transform: Affine) {
        if transform.as_coeffs().iter().all(|coeff| coeff.is_finite()) {
            self.state.transform = transform;
        }
    }

    pub fn transform(&mut self, transform: Affine) {
        self.set_transform(self.state.transform * transform);
    }

    #[must_use]
    pub fn premultiplied_pixels(&self) -> &[u8] {
        &self.pixels
    }

    #[must_use]
    pub fn is_known_opaque(&self) -> bool {
        self.known_opaque
    }

    #[must_use]
    pub fn to_straight_rgba(&self) -> Vec<u8> {
        let mut out = self.pixels.clone();
        if self.known_opaque || self.all_transparent {
            return out;
        }
        let (pairs, tail) = out.as_chunks_mut::<8>();
        for pair in pairs {
            if u64::from_ne_bytes(*pair) == 0 {
                continue;
            }
            for px in pair.as_chunks_mut::<4>().0 {
                let alpha = px[3];
                if alpha != 0 && alpha != 255 {
                    let recip = UNPREMUL_RECIP[usize::from(alpha)];
                    for channel in &mut px[..3] {
                        let value = ((u64::from(*channel) * recip + (1 << 23)) >> 24).min(255);
                        *channel = u8::try_from(value).unwrap_or(255);
                    }
                }
            }
        }
        for px in tail.as_chunks_mut::<4>().0 {
            let alpha = px[3];
            if alpha != 0 && alpha != 255 {
                let recip = UNPREMUL_RECIP[usize::from(alpha)];
                for channel in &mut px[..3] {
                    let value = ((u64::from(*channel) * recip + (1 << 23)) >> 24).min(255);
                    *channel = u8::try_from(value).unwrap_or(255);
                }
            }
        }
        out
    }

    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    fn touch(&mut self) {
        self.dirty = true;
    }

    pub fn measure_text(&self, fonts: &mut FontContext, text: &str) -> TextMetrics {
        let shaped = text::shape(fonts, &self.state.font, &text::prepare(text));
        text::measure(&shaped, self.state.text_align, self.state.text_baseline)
    }
}

pub fn with_fonts<R>(doc: &BaseDocument, func: impl FnOnce(&mut FontContext) -> R) -> Option<R> {
    let mut fonts = doc.font_ctx.lock().ok()?;
    Some(func(&mut fonts))
}

pub fn present(doc: &mut BaseDocument, node_id: NodeId, canvas: &Canvas2D) {
    let Some(node) = doc.get_node_mut(node_id) else {
        return;
    };
    let Some(element) = node.element_data_mut() else {
        return;
    };
    if element.name.local != local_name!("canvas") || element.attr(local_name!("src")).is_some() {
        return;
    }
    let (width, height) = (canvas.width(), canvas.height());
    let same_size = element
        .raster_image_data()
        .is_some_and(|data| data.width == width && data.height == height);
    element.special_data = if width == 0 || height == 0 {
        SpecialElementData::None
    } else {
        let data = Arc::new(canvas.to_straight_rgba());
        SpecialElementData::Image(Box::new(ImageData::Raster(RasterImageData::with_format(
            width,
            height,
            data,
            crate::node::PixelFormat::Rgba8,
            canvas.is_known_opaque(),
        ))))
    };
    if !same_size {
        node.clear_layout_cache();
        node.insert_damage(ALL_DAMAGE);
    }
    doc.invalidate_paint_epochs_for_node(node_id);
    doc.canvas_dirty = true;
    doc.shell_provider.request_redraw();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_straight_rgba_opaque_and_translucent_and_composite_flags() {
        let mut canvas = Canvas2D::new(4, 4);
        assert!(!canvas.is_known_opaque());
        assert!(canvas.all_transparent);

        canvas.state_mut().fill = Paint::Color(Rgba {
            r: 0.4,
            g: 0.6,
            b: 0.8,
            a: 1.0,
        });
        canvas.fill_rect(0.0, 0.0, 4.0, 4.0);
        assert!(canvas.is_known_opaque());
        assert!(!canvas.all_transparent);
        assert_eq!(canvas.to_straight_rgba(), canvas.premultiplied_pixels());

        canvas.set_composite("destination-out");
        canvas.state_mut().fill = Paint::Color(Rgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.5,
        });
        canvas.fill_rect(0.0, 0.0, 2.0, 2.0);
        assert!(!canvas.is_known_opaque());
        let straight = canvas.to_straight_rgba();
        assert_eq!(straight[3], 128);
        assert!(straight[0].abs_diff(102) <= 2);

        canvas.resize(4, 4);
        assert!(!canvas.is_known_opaque());
        assert!(canvas.all_transparent);
    }

    #[test]
    fn fast_paths_handle_full_hd_frames_quickly() {
        let mut src = Canvas2D::new(640, 360);
        src.state_mut().fill = Paint::Color(Rgba {
            r: 0.2,
            g: 0.5,
            b: 0.8,
            a: 1.0,
        });
        src.fill_rect(0.0, 0.0, 640.0, 360.0);

        let mut dst = Canvas2D::new(640, 360);
        let start = std::time::Instant::now();
        for _ in 0..10 {
            dst.clear_rect(0.0, 0.0, 640.0, 360.0);
            dst.save();
            dst.begin_path();
            dst.rect(10.0, 10.0, 620.0, 340.0);
            dst.clip(FillRule::NonZero);
            dst.state_mut().fill = Paint::Color(Rgba {
                r: 0.1,
                g: 0.1,
                b: 0.1,
                a: 1.0,
            });
            dst.fill_rect(0.0, 0.0, 640.0, 360.0);
            let img = ImageSource {
                width: src.width(),
                height: src.height(),
                premultiplied: src.premultiplied_pixels(),
            };
            dst.draw_opaque_image(
                &img,
                Rect::new(0.0, 0.0, 640.0, 360.0),
                Rect::new(0.0, 0.0, 640.0, 360.0),
            );
            dst.state_mut().fill = Paint::Color(Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.25,
            });
            dst.fill_rect(20.0, 20.0, 200.0, 100.0);
            dst.restore();
            let _ = dst.to_straight_rgba();
        }
        assert!(start.elapsed().as_secs_f64() < 5.0);
    }

    #[test]
    fn unpremul_recip_matches_exact_integer_division() {
        for alpha in 1u8..=254 {
            let recip = UNPREMUL_RECIP[usize::from(alpha)];
            for channel in 0u8..=255 {
                let expected = u8::try_from(
                    ((u32::from(channel) * 255 + u32::from(alpha) / 2) / u32::from(alpha)).min(255),
                )
                .unwrap_or(255);
                let actual =
                    u8::try_from(((u64::from(channel) * recip + (1 << 23)) >> 24).min(255))
                        .unwrap_or(255);
                assert_eq!(actual, expected, "alpha={alpha}, channel={channel}");
            }
        }
        let empty = Canvas2D::new(8, 8);
        assert!(empty.all_transparent);
        assert_eq!(empty.to_straight_rgba(), vec![0u8; 8 * 8 * 4]);
    }
}
