use super::*;

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "stylo Length and parley decoration offsets use f32 while layout geometry uses f64"
)]
#[inline]
fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

/// The font's OS/2 `usWinAscent`, in the same (device) pixels as `font_size`.
///
/// This is the ascent browsers use as the top of the "em box" when positioning overlines. It
/// is typically taller than the hhea ascent Parley exposes via [`parley::layout::run::RunMetrics`].
/// Returns `None` when the font has no OS/2 table.
const MAX_WIN_ASCENT_FACES: usize = 256;

fn win_ascent(cache: &mut WinAscentCache, font: &parley::FontData, font_size: f32) -> Option<f32> {
    let key = (font.data.id(), font.index);
    if let Some(&ratio) = cache.get(&key) {
        return Some(ratio? * font_size);
    }
    if cache.len() >= MAX_WIN_ASCENT_FACES {
        cache.clear();
    }
    let ratio = win_ascent_ratio(font);
    cache.insert(key, ratio);
    Some(ratio? * font_size)
}

/// The unitless `usWinAscent / unitsPerEm` ratio for a font face, or `None` when the font
/// has no usable head/OS/2 table.
fn win_ascent_ratio(font: &parley::FontData) -> Option<f32> {
    use skrifa::raw::{FontRef, TableProvider as _};
    let font_ref = FontRef::from_index(font.data.as_ref(), font.index).ok()?;
    let units_per_em = font_ref.head().ok()?.units_per_em();
    let win_ascent = font_ref.os2().ok()?.us_win_ascent();
    Some(f32::from(win_ascent) / f32::from(units_per_em))
}

/// Mirrors Blink's `SelectBestDashGap`: choose the gap length (as close as possible to
/// `gap_length`) that fits a whole number of `dash_length` dashes across `stroke_length`,
/// so dashes are evenly distributed and a dash lands at each end of the line.
fn select_best_dash_gap(stroke_length: f64, dash_length: f64, gap_length: f64) -> f64 {
    let available_length = stroke_length + gap_length;
    let min_num_dashes = (available_length / (dash_length + gap_length)).floor();
    let max_num_dashes = min_num_dashes + 1.0;
    let min_num_gaps = min_num_dashes - 1.0;
    let max_num_gaps = max_num_dashes - 1.0;
    let min_gap = (stroke_length - min_num_dashes * dash_length) / min_num_gaps;
    let max_gap = (stroke_length - max_num_dashes * dash_length) / max_num_gaps;
    if max_gap <= 0.0 || (min_gap - gap_length).abs() < (max_gap - gap_length).abs() {
        min_gap
    } else {
        max_gap
    }
}

/// Resolve the CSS `text-decoration-thickness` to a device-pixel size.
///
/// - Percentages are resolved against the font size,
/// - `from-font` uses the metrics from Parley,
/// - `auto` uses a thickness of `font-size / 10` (minimum: 1px).
///
/// The result is floored to a whole number of device pixels (minimum 1), matching
/// browsers, which snap decoration thickness to whole pixels.
fn decoration_size(
    thickness: &TextDecorationLength,
    metric_size: f32,
    css_font_size: f64,
    scale: f64,
) -> f32 {
    f64_to_f32(
        decoration_thickness(thickness, metric_size, css_font_size, scale)
            .floor()
            .max(1.0),
    )
}

fn decoration_thickness(
    thickness: &TextDecorationLength,
    metric_size: f32,
    css_font_size: f64,
    scale: f64,
) -> f64 {
    match thickness {
        GenericTextDecorationLength::LengthPercentage(lp) => {
            (f64::from(lp.resolve(Length::new(f64_to_f32(css_font_size))).px()) * scale)
                .round()
                .max(1.0)
        }
        GenericTextDecorationLength::FromFont => f64::from(metric_size),
        GenericTextDecorationLength::Auto => (css_font_size / 10.0).max(1.0) * scale,
    }
}

struct DecorationLineSpec<'a> {
    transform: Affine,
    scale: f64,
    x0: f64,
    width: f64,
    baseline: f32,
    offset: f32,
    size: f32,
    brush: &'a pageframe_render::Paint,
    kind: DecorationKind,
    thickness: f64,
    deco_style: TextDecorationStyle,
    inset_start: f64,
    inset_end: f64,
}

/// Draws a single decoration line of the given `text-decoration-style` spanning
/// `[x0, x0 + width]`. `baseline` is the line's baseline and `offset` positions the line
/// relative to it (`y = baseline - offset + size / 2`, growing downward). Geometry is built
/// explicitly (rather than relying on backend dash support) so it renders consistently
/// across renderers.
fn draw_decoration_line(
    scene: &mut impl PaintScene,
    spec: &DecorationLineSpec<'_>,
    skips: &[(f64, f64)],
) {
    // Inset the line from the box's start/end edges (assumes LTR: start is the left edge).
    // Negative insets extend the line past the text.
    let start_x = spec.x0 + spec.inset_start;
    let span_width = spec.width - spec.inset_start - spec.inset_end;
    if span_width <= 0.0 {
        return;
    }
    let top = decoration_top(spec.transform, spec.baseline, spec.offset);
    let size = f64::from(spec.size);
    let mid_y = top + size / 2.0;
    let butt_stroke = Stroke::new(size).with_caps(Cap::Butt);
    let spans = visible_spans(start_x, start_x + span_width, skips);
    let is_clipped = matches!(spec.deco_style, TextDecorationStyle::Wavy)
        || (!skips.is_empty()
            && matches!(
                spec.deco_style,
                TextDecorationStyle::Dotted | TextDecorationStyle::Dashed
            ));
    if is_clipped {
        let reach = (4.0 * size).max(6.0 * spec.thickness) + spec.scale + 2.0;
        let mut clip = BezPath::new();
        for &(start, end) in &spans {
            clip.extend(Rect::new(start, mid_y - reach, end, mid_y + reach).path_elements(0.1));
        }
        scene.push_clip_layer(Fill::NonZero, spec.transform, &clip);
    }

    match spec.deco_style {
        TextDecorationStyle::None => {
            // no line. Equivalent to `text-decoration-line: none`
        }
        // `solid`
        TextDecorationStyle::Solid => {
            for &(start, end) in &spans {
                let line = kurbo::Line::new((start, mid_y), (end, mid_y));
                scene.stroke(&butt_stroke, spec.transform, spec.brush, None, &line);
            }
        }
        // Two lines, each `size` thick, separated by a 1px (device) gap. This
        // matches Chrome, where the second line is offset by `size + 1px`
        // and sits further from the text (below for underline, above for
        // overline).
        TextDecorationStyle::Double => {
            let away = if matches!(spec.kind, DecorationKind::Overline) {
                -1.0
            } else {
                1.0
            };
            for cy in [mid_y, mid_y + away * (size + 1.0)] {
                for &(start, end) in &spans {
                    let line = kurbo::Line::new((start, cy), (end, cy));
                    scene.stroke(&butt_stroke, spec.transform, spec.brush, None, &line);
                }
            }
        }
        TextDecorationStyle::Dotted | TextDecorationStyle::Dashed => {
            draw_dotted_or_dashed_decoration(scene, spec, start_x, span_width, top);
        }
        TextDecorationStyle::Wavy => {
            draw_wavy_decoration(scene, spec, start_x, span_width, top);
        }
    }
    if is_clipped {
        scene.pop_layer();
    }
}

fn draw_dotted_or_dashed_decoration(
    scene: &mut impl PaintScene,
    spec: &DecorationLineSpec<'_>,
    start_x: f64,
    span_width: f64,
    top: f64,
) {
    let dotted = matches!(spec.deco_style, TextDecorationStyle::Dotted);
    let thickness = spec.thickness.max(1.0);
    let whole = thickness.round();
    let origin = spec.transform.translation();
    let start = (start_x + origin.x).trunc() - origin.x;
    let end = (start_x + span_width + origin.x).trunc() - origin.x;
    let length = (start_x + span_width + origin.x).trunc() - (start_x + origin.x).trunc();
    let mut middle = (top + origin.y + (thickness / 2.0).max(0.5)).floor() - origin.y;
    if (whole % 2.0 - 1.0).abs() < f64::EPSILON {
        middle += 0.5;
    }
    let quarter = |value: f64| ((value + origin.y) * 4.0).round() / 4.0 - origin.y;
    if dotted && whole > 3.0 {
        let first = start + whole / 2.0;
        let last = end - whole / 2.0;
        let step = if length < 2.0 * whole {
            2.0 * whole
        } else {
            select_best_dash_gap(length, whole, whole) + whole - 0.01
        };
        let radius = thickness / 2.0;
        let mut dots = BezPath::new();
        if step.is_finite() {
            let mut centre = first;
            while centre <= last || (centre - first).abs() < f64::EPSILON {
                let circle = Circle::new((centre, middle), radius);
                kurbo::flatten(circle.path_elements(0.01), 0.01, |element| {
                    dots.push(element);
                });
                centre += step;
            }
        } else if step.is_infinite() {
            let capsule = RoundedRect::new(
                first - radius,
                middle - radius,
                last + radius,
                middle + radius,
                radius,
            );
            kurbo::flatten(capsule.path_elements(0.01), 0.01, |element| {
                dots.push(element);
            });
        }
        scene.fill(Fill::NonZero, spec.transform, spec.brush, None, &dots);
    } else {
        let (dash, gap) = match (dotted, whole >= 3.0) {
            (true, _) => (whole, whole),
            (false, true) => (2.0 * whole, whole),
            (false, false) => (3.0 * whole, 2.0 * whole),
        };
        let (dash, gap) = if length <= 2.0 * dash {
            (length, 0.0)
        } else if length <= 2.0 * dash + gap {
            let squeeze = length / (2.0 * dash + gap);
            (dash * squeeze, gap * squeeze)
        } else if dotted {
            (dash, gap)
        } else {
            (dash, select_best_dash_gap(length, dash, gap))
        };
        let (upper, lower) = if dotted {
            (middle - thickness / 2.0, middle + thickness / 2.0)
        } else {
            (
                quarter(middle - thickness / 2.0),
                quarter(middle + thickness / 2.0),
            )
        };
        let mut from = start;
        while from < end && dash > 0.0 {
            let rect = Rect::new(from, upper, (from + dash).min(end), lower);
            scene.fill(Fill::NonZero, spec.transform, spec.brush, None, &rect);
            from += dash + gap;
        }
    }
}

fn draw_wavy_decoration(
    scene: &mut impl PaintScene,
    spec: &DecorationLineSpec<'_>,
    start_x: f64,
    span_width: f64,
    top: f64,
) {
    let thickness = spec.thickness.max(1.0);
    let wavelength = 1.0 + 2.0 * (2.0 * thickness + 0.5).round();
    let control = 0.5 + (3.0 * thickness + 0.5).round();
    let shift = match spec.kind {
        DecorationKind::Underline => thickness + 1.0,
        DecorationKind::Overline => -(thickness + 1.0),
        DecorationKind::LineThrough => 0.0,
    };
    let origin_y = spec.transform.translation().y;
    let middle = (top + origin_y + shift - 0.5).ceil() - origin_y + 0.5;
    let mut start = start_x - wavelength;
    let mut path = BezPath::new();
    path.move_to((start, middle));
    while start < start_x + span_width + wavelength {
        let half = start + wavelength / 2.0;
        path.curve_to(
            (half, middle + control),
            (half, middle - control),
            (start + wavelength, middle),
        );
        start += wavelength;
    }
    if thickness <= 1.0 {
        scene.fill(
            Fill::NonZero,
            spec.transform,
            spec.brush,
            None,
            &hairline(&path),
        );
    } else {
        let stroke = Stroke::new(thickness).with_caps(Cap::Butt);
        scene.stroke(&stroke, spec.transform, spec.brush, None, &path);
    }
}

fn hairline(path: &BezPath) -> BezPath {
    let mut ribbon = BezPath::new();
    let mut previous: Option<Point> = None;
    kurbo::flatten(path, 0.05, |element| match element {
        PathEl::MoveTo(point) => previous = Some(point),
        PathEl::LineTo(point) => {
            if let Some(from) = previous {
                let delta = point - from;
                let (start, end, half) = if delta.x.abs() >= delta.y.abs() {
                    let (start, end) = if from.x <= point.x {
                        (from, point)
                    } else {
                        (point, from)
                    };
                    (start, end, Vec2::new(0.0, 0.5))
                } else {
                    let (start, end) = if from.y <= point.y {
                        (from, point)
                    } else {
                        (point, from)
                    };
                    (start, end, Vec2::new(-0.5, 0.0))
                };
                ribbon.move_to(start - half);
                ribbon.line_to(end - half);
                ribbon.line_to(end + half);
                ribbon.line_to(start + half);
                ribbon.close_path();
            }
            previous = Some(point);
        }
        _ => {}
    });
    ribbon
}

#[derive(Clone, Copy)]
enum DecorationKind {
    Underline,
    Overline,
    LineThrough,
}

fn decoration_top(transform: Affine, baseline: f32, offset: f32) -> f64 {
    let origin_y = transform.translation().y;
    crate::render::device_round(f64::from(baseline - offset) + origin_y) - origin_y
}

fn visible_spans(start: f64, end: f64, skips: &[(f64, f64)]) -> SmallVec<[(f64, f64); 4]> {
    let mut spans = SmallVec::new();
    let mut from = start;
    for &(skip_start, skip_end) in skips {
        if from >= end {
            break;
        }
        if skip_start > from {
            spans.push((from, skip_start.min(end)));
        }
        from = from.max(skip_end);
    }
    if from < end {
        spans.push((from, end));
    }
    spans
}

struct BoxDecorationContext<'a> {
    acc: &'a LineDecoration,
    geom: &'a DecorationRunGeometry,
    transform: Affine,
    scale: f64,
    width: f64,
    ascent_shift: f64,
    ink_thickness: f64,
    brush: pageframe_render::Paint,
    inset_start: f64,
    inset_end: f64,
}

impl BoxDecorationContext<'_> {
    fn line_spec(
        &self,
        offset: f32,
        size: f32,
        kind: DecorationKind,
        thickness: f64,
    ) -> DecorationLineSpec<'_> {
        DecorationLineSpec {
            transform: self.transform,
            scale: self.scale,
            x0: self.acc.min_x,
            width: self.width,
            baseline: self.geom.baseline,
            offset,
            size,
            brush: &self.brush,
            kind,
            thickness,
            deco_style: self.acc.deco.style,
            inset_start: self.inset_start,
            inset_end: self.inset_end,
        }
    }
}

/// Paint the decorations accumulated for one line, one line per decorating box.
pub(super) fn flush_line_decorations(
    scene: &mut impl PaintScene,
    transform: Affine,
    options: TextPaintOptions<'_>,
    deco_boxes: &[LineDecoration],
    win_ascent_ratios: &mut WinAscentCache,
    ink: &mut LineInk<'_, '_>,
) {
    let TextPaintOptions {
        scale,
        brush_override,
        ..
    } = options;
    // Draw innermost boxes first so ancestors' decorations paint on top, matching the
    // per-run drawing order this replaced (`stack.iter().rev()`).
    for acc in deco_boxes.iter().rev() {
        let deco = &acc.deco;
        let transform = transform * Affine::translate(acc.shift);
        // Prefer the decorating box's own font; fall back to the first run it covers.
        let geom = match (&acc.own, &acc.first) {
            (Some(own), _) => own.clone(),
            (None, Some(first)) => {
                let mut geom = first.clone();
                // A descendant run's baseline may be shifted by `vertical-align`, but the
                // decoration is positioned from the decorating box's own baseline. For the
                // inline root that is the line's baseline.
                if acc.on_line_baseline {
                    geom.baseline = ink.line.metrics().baseline;
                }
                geom
            }
            (None, None) => continue,
        };
        let width = acc.max_x - acc.min_x;
        if width <= 0.0 {
            continue;
        }
        let ascent_shift = win_ascent(win_ascent_ratios, &geom.font, geom.font_size)
            .map_or(0.0, |ascent| f64::from(ascent - ascent.round()));
        let ink_thickness = decoration_thickness(
            &deco.thickness,
            geom.underline_size,
            geom.css_font_size,
            scale,
        );
        let brush = pageframe_render::Paint::from(brush_override.unwrap_or(deco.color));

        // `text-decoration-inset` shortens (or, when negative, extends) the line from the
        // inline-start/end edges. Percentages resolve against the decoration line length
        // (the box's total advance on this line); `auto` is no inset.
        let (inset_start, inset_end) = match &deco.inset {
            GenericTextDecorationInset::LengthPercentage { start, end } => {
                // The extent is in device pixels; convert to CSS pixels so the resolved
                // result can be scaled back.
                let line_length = Length::new(f64_to_f32(width / scale));
                (
                    f64::from(start.resolve(line_length).px()) * scale,
                    f64::from(end.resolve(line_length).px()) * scale,
                )
            }
            GenericTextDecorationInset::Auto => (0.0, 0.0),
        };

        let ctx = BoxDecorationContext {
            acc,
            geom: &geom,
            transform,
            scale,
            width,
            ascent_shift,
            ink_thickness,
            brush,
            inset_start,
            inset_end,
        };

        if deco.line.contains(TextDecorationLine::UNDERLINE) {
            paint_underline(scene, &ctx, ink);
        }
        if deco.line.contains(TextDecorationLine::OVERLINE) {
            paint_overline(scene, &ctx, win_ascent_ratios, ink);
        }
        if deco.line.contains(TextDecorationLine::LINE_THROUGH) {
            paint_line_through(scene, &ctx, win_ascent_ratios, ink);
        }
    }
}

fn paint_underline(
    scene: &mut impl PaintScene,
    ctx: &BoxDecorationContext<'_>,
    ink: &mut LineInk<'_, '_>,
) {
    let deco = &ctx.acc.deco;
    let geom = ctx.geom;
    let size = decoration_size(
        &deco.thickness,
        geom.underline_size,
        geom.css_font_size,
        ctx.scale,
    );

    // `text-underline-offset` moves the underline away from the text. `auto` keeps
    // the font's suggested position; otherwise it resolves against the font size
    // (percentages relative to 1em).
    let extra_underline_offset = deco.underline_offset.as_ref().map_or(0.0, |lp| {
        f64::from(lp.resolve(Length::new(f64_to_f32(geom.css_font_size))).px()) * ctx.scale
    });

    // `text-underline-position: under` places the underline below the glyph box
    // (below descenders) rather than at the font's suggested position near the
    // alphabetic baseline. We anchor the top of the line at the descent so it clears
    // descending glyphs like "gqy".
    // An explicit offset under `auto` is taken from the alphabetic
    // baseline, as CSS and Chrome have it, not from the auto gap.
    let base_offset = if deco.underline_under {
        -geom.descent
    } else if deco.underline_offset.is_some() && !deco.underline_from_font {
        0.0
    } else if deco.underline_from_font {
        geom.underline_offset
    } else {
        let thickness = decoration_thickness(
            &deco.thickness,
            geom.underline_size,
            geom.css_font_size,
            ctx.scale,
        );
        -(thickness / 2.0).ceil().max(1.0).to_f32().unwrap_or(1.0)
    };
    let offset = base_offset - f64_to_f32(extra_underline_offset);
    let top = decoration_top(ctx.transform, geom.baseline, offset);
    let skips = ink.skips(
        ctx.acc,
        ctx.transform,
        top + ctx.ascent_shift,
        ctx.ink_thickness,
    );

    // A `double` underline extends downward, away from the text.
    let spec = ctx.line_spec(offset, size, DecorationKind::Underline, ctx.ink_thickness);
    draw_decoration_line(scene, &spec, &skips);
}

fn paint_overline(
    scene: &mut impl PaintScene,
    ctx: &BoxDecorationContext<'_>,
    win_ascent_ratios: &mut WinAscentCache,
    ink: &mut LineInk<'_, '_>,
) {
    let deco = &ctx.acc.deco;
    let geom = ctx.geom;
    // Fonts don't provide a dedicated overline metric, so reuse the underline
    // thickness. The line sits at the top of the "em box": its lower edge rests on
    // the ascent so it clears the glyphs, and it extends upward from there.
    //
    // Browsers use the OS/2 `usWinAscent` for this edge, which is taller than the
    // hhea-based ascent Parley reports; using the smaller value would draw the
    // overline too low. Fall back to Parley's ascent for fonts without a usable
    // OS/2 table.
    let size = decoration_size(
        &deco.thickness,
        geom.underline_size,
        geom.css_font_size,
        ctx.scale,
    );
    let ascent = win_ascent(win_ascent_ratios, &geom.font, geom.font_size).unwrap_or(geom.ascent);
    let offset = ascent + size;
    let top = decoration_top(ctx.transform, geom.baseline, offset);
    let skips = ink.skips(
        ctx.acc,
        ctx.transform,
        top + ctx.ascent_shift,
        ctx.ink_thickness,
    );

    // A `double` overline extends upward, away from the text.
    let spec = ctx.line_spec(offset, size, DecorationKind::Overline, ctx.ink_thickness);
    draw_decoration_line(scene, &spec, &skips);
}

fn paint_line_through(
    scene: &mut impl PaintScene,
    ctx: &BoxDecorationContext<'_>,
    win_ascent_ratios: &mut WinAscentCache,
    ink: &LineInk<'_, '_>,
) {
    let deco = &ctx.acc.deco;
    let geom = ctx.geom;
    let size = decoration_size(
        &deco.thickness,
        geom.strikethrough_size,
        geom.css_font_size,
        ctx.scale,
    );

    // Centre the line-through a third of the ascent above the baseline, matching
    // Chrome (which places it `2/3 * ascent` below the text-top). Parley's
    // `strikethrough_offset` (the font's `yStrikeoutPosition`) sits lower and would
    // draw the line too close to the baseline.
    let ascent = win_ascent(win_ascent_ratios, &geom.font, geom.font_size).unwrap_or(geom.ascent);
    let half_thickness = decoration_thickness(
        &deco.thickness,
        geom.strikethrough_size,
        geom.css_font_size,
        ctx.scale,
    ) / 2.0;
    let ascent = ascent.round();
    let offset = ascent
        - (f64::from(ascent) * 2.0 / 3.0 - half_thickness)
            .round()
            .to_f32()
            .unwrap_or(0.0);

    let spec = ctx.line_spec(
        offset,
        size,
        DecorationKind::LineThrough,
        2.0 * half_thickness,
    );
    draw_decoration_line(scene, &spec, &ink.holes);
}
