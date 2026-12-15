use std::sync::PoisonError;

use kurbo::{Affine, Rect, RoundedRect, Vec2};
use pageframe_dom::TooltipLayout;
use pageframe_render::{Glyph, Paint, PaintScene};
use parley::{FontFamily, LayoutContext, PositionedLayoutItem, StyleProperty};
use peniko::{Color, Fill};

use super::PageframeDomPainter;

const FONT_SIZE: f32 = 12.0;
const MAX_TEXT_WIDTH: f32 = 400.0;
const PAD_X: f64 = 7.0;
const PAD_Y: f64 = 4.0;
const CURSOR_GAP: f64 = 20.0;
const EDGE: f64 = 2.0;
const RADIUS: f64 = 4.0;

struct Palette {
    fill: Color,
    border: Color,
    text: Color,
}

fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            fill: Color::from_rgb8(43, 43, 43),
            border: Color::from_rgb8(72, 72, 72),
            text: Color::from_rgb8(255, 255, 255),
        }
    } else {
        Palette {
            fill: Color::from_rgb8(249, 249, 249),
            border: Color::from_rgb8(204, 204, 204),
            text: Color::from_rgb8(26, 26, 26),
        }
    }
}

fn place(start: f64, size: f64, limit: f64) -> f64 {
    start
        .min(limit - size - EDGE)
        .max(EDGE.min(limit - size).max(0.0))
}

impl PageframeDomPainter<'_, '_> {
    pub(super) fn draw_tooltip(&self, scene: &mut impl PaintScene) {
        let Some(tip) = self.dom.as_ref().tooltip_layout() else {
            return;
        };
        self.paint_tooltip(scene, &tip);
    }

    fn paint_tooltip(&self, scene: &mut impl PaintScene, tip: &TooltipLayout) {
        let fonts = self.dom.as_ref().font_context();
        let mut fonts = fonts.lock().unwrap_or_else(PoisonError::into_inner);
        let mut layouts = LayoutContext::<()>::new();
        let mut builder = layouts.ranged_builder(&mut fonts, &tip.text, 1.0, false);
        builder.push_default(FontFamily::from("\"Segoe UI\", system-ui, sans-serif"));
        builder.push_default(StyleProperty::FontSize(FONT_SIZE));
        let mut layout = builder.build(&tip.text);
        drop(fonts);
        layout.break_all_lines(Some(MAX_TEXT_WIDTH));

        let width = f64::from(layout.width()).ceil() + PAD_X * 2.0;
        let height = f64::from(layout.height()).ceil() + PAD_Y * 2.0;
        let view_width = f64::from(self.width) / self.scale;
        let view_height = f64::from(self.height) / self.scale;
        let below = f64::from(tip.client_y) + CURSOR_GAP;
        let top = if below + height <= view_height - EDGE {
            below
        } else {
            f64::from(tip.client_y) - height - EDGE
        };
        let left = place(f64::from(tip.client_x), width, view_width);
        let top = place(top, height, view_height);

        let transform = Affine::translate(Vec2::new(self.initial_x, self.initial_y))
            * Affine::scale(self.scale);
        let colors = palette(tip.dark);
        let outer =
            RoundedRect::from_rect(Rect::new(left, top, left + width, top + height), RADIUS);
        let inner = RoundedRect::from_rect(
            Rect::new(
                left + 1.0,
                top + 1.0,
                left + width - 1.0,
                top + height - 1.0,
            ),
            RADIUS - 1.0,
        );
        scene.fill(Fill::NonZero, transform, colors.border, None, &outer);
        scene.fill(Fill::NonZero, transform, colors.fill, None, &inner);

        let paint = Paint::from(colors.text);
        let origin = transform * Affine::translate(Vec2::new(left + PAD_X, top + PAD_Y));
        for line in layout.lines() {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                    continue;
                };
                let run = glyph_run.run();
                scene.draw_glyphs(
                    run.font(),
                    run.font_size(),
                    true,
                    bytemuck::cast_slice(run.normalized_coords()),
                    Vec2::ZERO,
                    Fill::NonZero,
                    &paint,
                    1.0,
                    origin,
                    None,
                    glyph_run.positioned_glyphs().map(|glyph| Glyph {
                        id: glyph.id,
                        x: glyph.x,
                        y: glyph.y,
                    }),
                );
            }
        }
    }
}
