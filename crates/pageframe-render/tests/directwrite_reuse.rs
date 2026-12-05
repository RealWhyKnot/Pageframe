#![cfg(target_os = "windows")]

use std::{path::Path, sync::Arc, sync::Barrier, thread};

use kurbo::{Affine, Shape};
use pageframe_render::directwrite::{FontSource, GlyphPaint, GlyphRun, supported};
use pageframe_render::{
    Filter, Glyph, NormalizedCoord, NullScenePainter, Paint, PaintRef, PaintScene, RenderContext,
    Scene,
};
use peniko::{BlendMode, Blob, Color, Fill, FontData, ImageData, StyleRef};

#[derive(Default)]
struct Recorder {
    images: Vec<ImageData>,
}

impl RenderContext for Recorder {}

impl PaintScene for Recorder {
    fn reset(&mut self) {
        self.images.clear();
    }

    fn push_layer(
        &mut self,
        _: Fill,
        _: impl Into<BlendMode>,
        _: f32,
        _: Affine,
        _: &impl Shape,
        _: Option<Arc<Filter>>,
        _: Option<Arc<Filter>>,
    ) {
    }

    fn push_clip_layer(&mut self, _: Fill, _: Affine, _: &impl Shape) {}

    fn pop_layer(&mut self) {}

    fn stroke<'paint>(
        &mut self,
        _: &kurbo::Stroke,
        _: Affine,
        _: impl Into<PaintRef<'paint>>,
        _: Option<Affine>,
        _: &impl Shape,
    ) {
    }

    fn fill<'paint>(
        &mut self,
        _: Fill,
        _: Affine,
        paint: impl Into<PaintRef<'paint>>,
        _: Option<Affine>,
        _: &impl Shape,
    ) {
        if let Paint::Image(image) = paint.into() {
            self.images.push(image.image.clone());
        }
    }

    fn draw_glyphs<'paint, 'scene: 'paint>(
        &'scene mut self,
        font: &'paint FontData,
        font_size: f32,
        _: bool,
        _: &'paint [NormalizedCoord],
        _: kurbo::Vec2,
        _: impl Into<StyleRef<'paint>>,
        paint: impl Into<PaintRef<'paint>>,
        _: f32,
        transform: Affine,
        _: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph>,
    ) {
        if let Paint::Custom(custom) = paint.into()
            && let Some(native) = custom.downcast_ref::<GlyphPaint>()
        {
            native.draw(self, font, font_size, transform, glyphs);
        }
    }

    fn draw_box_shadow(&mut self, _: Affine, _: kurbo::Rect, _: Color, _: f64, _: f64) {}
}

fn system_font(file: &str) -> FontData {
    let windows = std::env::var("WINDIR").expect("WINDIR is set on Windows");
    let bytes =
        std::fs::read(Path::new(&windows).join("Fonts").join(file)).expect("font is installed");
    FontData::new(Blob::new(Arc::new(bytes)), 0)
}

fn frame(scene: &mut Recorder, font: &FontData, colors: &[Color], oblique: bool) -> Vec<u64> {
    scene.reset();
    for (row, &color) in (0u8..).zip(colors) {
        let glyphs = (36..44).map(|id| Glyph {
            id,
            x: f32::from(u8::try_from(id - 36).unwrap_or(0)) * 9.25,
            y: 0.0,
        });
        let run = GlyphRun {
            font,
            font_size: 16.0,
            transform: Affine::translate((4.0, 20.0 + f64::from(row) * 20.0)),
            color,
            coords: &[],
            bold: false,
            oblique,
        };
        let source = || {
            Some(FontSource {
                gasp_version: None,
                ranges: Vec::new(),
                strikes: Vec::new(),
                hinted: true,
                axes: Box::new(|_| Vec::new()),
            })
        };
        assert!(run.draw(scene, source, glyphs), "row {row} is painted");
    }
    scene.images.iter().map(|image| image.data.id()).collect()
}

#[test]
fn probe_tells_native_scenes_apart() {
    let font = system_font("arial.ttf");
    assert!(supported(&mut Recorder::default(), &font));
    assert!(!supported(&mut NullScenePainter, &font));
    assert!(!supported(&mut Scene::new(), &font));
}

#[test]
fn repeated_frames_reuse_every_glyph_image() {
    let font = system_font("arial.ttf");
    let colors = [
        Color::BLACK,
        Color::from_rgb8(200, 30, 30),
        Color::BLACK,
        Color::from_rgb8(30, 30, 200),
        Color::from_rgb8(30, 140, 30),
        Color::from_rgb8(90, 90, 90),
        Color::from_rgb8(220, 120, 0),
    ];
    let mut scene = Recorder::default();
    let first = frame(&mut scene, &font, &colors, false);
    let second = frame(&mut scene, &font, &colors, false);
    assert_eq!(first.len(), colors.len() * 8);
    assert_eq!(first, second);
    assert_eq!(first[..8], first[16..24]);
    assert!(first[..8].iter().all(|id| !first[8..16].contains(id)));
}

#[test]
fn synthetic_oblique_runs_get_their_own_glyph_images() {
    let font = system_font("arial.ttf");
    let mut scene = Recorder::default();
    let upright = frame(&mut scene, &font, &[Color::BLACK], false);
    let oblique = frame(&mut scene, &font, &[Color::BLACK], true);
    assert!(upright.iter().all(|id| !oblique.contains(id)));
}

#[test]
fn memory_fonts_paint_on_every_thread() {
    let font = system_font("arial.ttf");
    let barrier = Barrier::new(2);
    let render = || {
        barrier.wait();
        frame(&mut Recorder::default(), &font, &[Color::BLACK], false)
    };
    thread::scope(|scope| {
        let other = scope.spawn(render);
        assert_eq!(render().len(), 8);
        assert_eq!(other.join().expect("render thread finishes").len(), 8);
    });
}

const VERDANA_V_20PX: [u8; 225] = [
    0, 133, 255, 128, 0, 0, 0, 0, 0, 0, 0, 4, 167, 254, 68, 0, 57, 249, 203, 17, 0, 0, 0, 0, 0, 0,
    34, 231, 203, 17, 0, 15, 200, 251, 60, 0, 0, 0, 0, 0, 0, 91, 255, 128, 0, 0, 0, 128, 255, 146,
    0, 0, 0, 0, 0, 8, 181, 249, 57, 0, 0, 0, 51, 245, 213, 20, 0, 0, 0, 0, 41, 237, 200, 15, 0, 0,
    0, 9, 184, 254, 68, 0, 0, 0, 0, 103, 255, 119, 0, 0, 0, 0, 0, 108, 255, 148, 1, 0, 0, 9, 184,
    239, 44, 0, 0, 0, 0, 0, 41, 237, 215, 23, 0, 0, 44, 239, 184, 9, 0, 0, 0, 0, 0, 4, 172, 254,
    72, 0, 0, 108, 255, 103, 0, 0, 0, 0, 0, 0, 0, 91, 255, 159, 1, 9, 184, 231, 34, 0, 0, 0, 0, 0,
    0, 0, 33, 228, 224, 27, 51, 245, 172, 4, 0, 0, 0, 0, 0, 0, 0, 4, 167, 255, 88, 119, 255, 88, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 78, 255, 186, 206, 228, 33, 0, 0, 0, 0, 0, 0, 0, 0, 0, 23, 215, 254,
    255, 159, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 148, 255, 254, 72, 0, 0, 0, 0, 0,
];

#[test]
fn installed_fonts_rasterize_like_chrome() {
    let font = system_font("verdana.ttf");
    let mut scene = Recorder::default();
    let run = GlyphRun {
        font: &font,
        font_size: 20.0,
        transform: Affine::translate((0.0, 130.0)),
        color: Color::BLACK,
        coords: &[],
        bold: false,
        oblique: false,
    };
    let source = || {
        Some(FontSource {
            gasp_version: Some(1),
            ranges: vec![(8, 10), (u16::MAX, 15)],
            strikes: Vec::new(),
            hinted: true,
            axes: Box::new(|_| Vec::new()),
        })
    };
    let glyph = Glyph {
        id: 57,
        x: 0.0,
        y: 0.0,
    };
    assert!(run.draw(&mut scene, source, std::iter::once(glyph)));
    let [image] = scene.images.as_slice() else {
        panic!("one glyph image, got {}", scene.images.len());
    };
    assert_eq!((image.width, image.height), (15, 15));
    let (pixels, _) = image.data.as_ref().as_chunks::<4>();
    let alpha: Vec<u8> = pixels.iter().map(|px| px[3]).collect();
    assert_eq!(alpha, VERDANA_V_20PX);
}
