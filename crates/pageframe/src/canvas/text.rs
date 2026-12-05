use std::sync::PoisonError;

use kurbo::{Affine, Vec2};
use pageframe_render::{Glyph, PaintScene};
use parley::{FontFamily, FontStyle, FontWeight, Layout, PositionedLayoutItem, StyleProperty};
use peniko::Fill;

use super::gradient::Ink;
use super::outline::{Fit, Placed, glyph_path};
use super::{Canvas, finite};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextBaseline {
    #[default]
    Alphabetic,
    Top,
    Middle,
    Bottom,
}

impl Canvas {
    pub fn set_font(&mut self, family: &str, size: f32) -> &mut Self {
        if size.is_finite() && size > 0.0 {
            family.clone_into(&mut self.state.font_family);
            self.state.font_size = size;
        }
        self
    }

    pub fn set_font_weight(&mut self, weight: f32) -> &mut Self {
        if (1.0..=1000.0).contains(&weight) {
            self.state.font_weight = weight;
        }
        self
    }

    pub fn set_font_italic(&mut self, italic: bool) -> &mut Self {
        self.state.font_italic = italic;
        self
    }

    pub fn set_text_align(&mut self, align: TextAlign) -> &mut Self {
        self.state.text_align = align;
        self
    }

    pub fn set_text_baseline(&mut self, baseline: TextBaseline) -> &mut Self {
        self.state.text_baseline = baseline;
        self
    }

    pub fn measure_text(&mut self, text: &str) -> f64 {
        if text.is_empty() {
            return 0.0;
        }
        f64::from(self.shape(text).full_width())
    }

    pub fn fill_text(&mut self, text: &str, pos_x: f64, pos_y: f64) -> &mut Self {
        if text.is_empty() || !finite(&[pos_x, pos_y]) {
            return self;
        }
        let layout = self.shape(text);
        let width = f64::from(layout.full_width());
        let shift_x = match self.state.text_align {
            TextAlign::Left => 0.0,
            TextAlign::Center => -width / 2.0,
            TextAlign::Right => -width,
        };
        let baseline = self.state.text_baseline;
        let size = self.state.font_size;
        let shift_y = layout.root_span_metrics().map_or(0.0, |metrics| {
            let height = metrics.ascent + metrics.descent;
            let em = if height > 0.0 { size / height } else { 1.0 };
            let (ascent, descent) = (metrics.ascent * em, metrics.descent * em);
            match baseline {
                TextBaseline::Alphabetic => 0.0,
                TextBaseline::Top => ascent,
                TextBaseline::Middle => (ascent - descent) / 2.0,
                TextBaseline::Bottom => -descent,
            }
        });
        for line in layout.lines() {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                    continue;
                };
                let run = glyph_run.run();
                let origin = Vec2::new(
                    pos_x + shift_x,
                    pos_y + f64::from(shift_y) - f64::from(glyph_run.baseline()),
                );
                let skew = run
                    .synthesis()
                    .skew()
                    .map(|angle| f64::from(angle.to_radians().tan()));
                let place = self.state.transform * Affine::translate(origin);
                if matches!(self.state.fill, Ink::Gradient(_)) {
                    let [.., left, top] = place.as_coeffs();
                    let upright = place.as_coeffs()[..4] == [1.0, 0.0, 0.0, 1.0];
                    let (fit, nudge) = match skew {
                        None if upright => (Fit::Grid, Vec2::new(0.0, top.round() - top)),
                        _ => (
                            Fit::Smooth {
                                skew: skew.unwrap_or(0.0),
                            },
                            Vec2::ZERO,
                        ),
                    };
                    let paint = self.state.fill.paint(self.state.alpha, origin + nudge);
                    let Some(paint) = paint else {
                        continue;
                    };
                    let place = Affine::translate(nudge) * place;
                    let glyphs = glyph_run.positioned_glyphs().map(|glyph| {
                        let glyph_x = f64::from(glyph.x);
                        Placed {
                            id: glyph.id,
                            pos_x: match fit {
                                Fit::Grid => ((left + glyph_x) * 4.0).round() / 4.0 - left,
                                Fit::Smooth { .. } => glyph_x,
                            },
                            pos_y: f64::from(glyph.y),
                        }
                    });
                    let coords = bytemuck::cast_slice(run.normalized_coords());
                    let outline = glyph_path(run.font(), run.font_size(), coords, fit, glyphs);
                    if let Some(outline) = outline {
                        self.scene
                            .fill(Fill::NonZero, place, &paint, None, &outline);
                        continue;
                    }
                }
                let Some(paint) = self.state.fill.paint(self.state.alpha, origin) else {
                    continue;
                };
                let slant = skew.map(|tangent| Affine::skew(tangent, 0.0));
                self.scene.draw_glyphs(
                    run.font(),
                    run.font_size(),
                    true,
                    bytemuck::cast_slice(run.normalized_coords()),
                    Vec2::ZERO,
                    Fill::NonZero,
                    &paint,
                    1.0,
                    place,
                    slant,
                    glyph_run.positioned_glyphs().map(|glyph| Glyph {
                        id: glyph.id,
                        x: glyph.x,
                        y: glyph.y,
                    }),
                );
            }
        }
        self
    }

    fn shape(&mut self, text: &str) -> Layout<()> {
        let text: String = text
            .chars()
            .map(|ch| {
                if matches!(
                    ch,
                    '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
                ) {
                    ' '
                } else {
                    ch
                }
            })
            .collect();
        let mut fonts = self.fonts.lock().unwrap_or_else(PoisonError::into_inner);
        let mut builder = self.layouts.ranged_builder(&mut fonts, &text, 1.0, false);
        builder.push_default(FontFamily::from(self.state.font_family.as_str()));
        builder.push_default(StyleProperty::FontSize(self.state.font_size));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(
            self.state.font_weight,
        )));
        builder.push_default(StyleProperty::FontStyle(if self.state.font_italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        }));
        let mut layout = builder.build(&text);
        drop(fonts);
        layout.break_all_lines(None);
        layout
    }
}
