use super::*;
use pageframe_dom::{
    DISCLOSURE_MARKER_SPACER,
    node::{ListItemLayoutPosition, Marker},
};
use std::ops::Range;
use style::logical_geometry::WritingMode;

type DisclosureInfo = (Range<usize>, char, WritingMode, Option<Color>);

struct LineRunState<'a> {
    doc: &'a BaseDocument,
    transform: Affine,
    options: TextPaintOptions<'a>,
    inline_root_id: NodeId,
    ancestors: &'a [NodeId],
    disclosure: Option<&'a DisclosureInfo>,
    cut: Option<LineCut>,
}

pub(crate) fn stroke_text<'a>(
    scene: &mut impl PaintScene,
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    transform: Affine,
    options: TextPaintOptions<'_>,
    inline_root_id: NodeId,
    context: &mut DrawTextContext,
) {
    let TextPaintOptions {
        ellipsis,
        text: layout_text,
        flat_ancestors,
        decorate,
        ..
    } = options;
    context.stack.clear();
    context.path_scratch.clear();
    context.deco_boxes.clear();
    let root_node = doc.get_node(inline_root_id);
    let trim_root = root_node.zip(layout_text).filter(|_| !flat_ancestors);
    let ancestors = if flat_ancestors {
        outer::Ancestors::new()
    } else {
        outer::decorating_ancestors(doc, inline_root_id)
    };
    let disclosure = disclosure_info(root_node, layout_text, decorate);

    // Persistent stack mirroring the ancestor path (inline root -> current run's
    // node) as we walk the runs. The `text-decoration-*` properties are *not*
    // inherited; instead a decoration set on an ancestor is propagated to the
    // descendant text it wraps. Rather than re-resolving styles for the whole
    // ancestor chain on every run, we cache each node's resolved values here and,
    // for each run, only resolve styles for the nodes newly descended into (popping
    // as we ascend). `path_scratch` is a reusable buffer for the run's node path.
    for (line_index, line) in lines.enumerate() {
        let cut = ellipsis.and_then(|ellipsis| compute_line_cut(&line, ellipsis, line_index));
        let state = LineRunState {
            doc,
            transform,
            options,
            inline_root_id,
            ancestors: &ancestors,
            disclosure: disclosure.as_ref(),
            cut,
        };

        // Decorations accumulated for this line, keyed by decorating box, so each box is
        // painted once (spanning all its runs) using its own font — matching Firefox, which
        // draws one decoration per box rather than one stepped segment per differently-sized
        // run. Clearing preserves the allocation for the next line and inline context.
        context.deco_boxes.clear();
        let mut holes: SmallVec<[(f64, f64); 2]> = SmallVec::new();

        for (item_index, item) in line.items().enumerate() {
            if let PositionedLayoutItem::InlineBox(inline_box) = &item
                && inline_box.kind == parley::InlineBoxKind::InFlow
            {
                let left = f64::from(inline_box.x);
                holes.push((left, left + f64::from(inline_box.width)));
            }
            if let PositionedLayoutItem::GlyphRun(glyph_run) = item {
                paint_glyph_run(scene, &state, &glyph_run, item_index, &mut holes, context);
            }
        }

        if !context.deco_boxes.is_empty()
            && let Some((left, right)) =
                trim_root.and_then(|(root, text)| LineTrim::new(root, &line, text).hung_span())
        {
            holes.insert(0, (f64::from(left), f64::from(right)));
        }
        holes.sort_by(|left, right| left.0.total_cmp(&right.0));
        flush_line_decorations(
            scene,
            transform,
            options,
            &context.deco_boxes,
            &mut context.win_ascent_ratios,
            &mut LineInk {
                line: &line,
                cut,
                cache: &mut context.ink,
                holes,
            },
        );
    }
}

fn disclosure_info(
    root_node: Option<&pageframe_dom::Node>,
    layout_text: Option<&str>,
    decorate: bool,
) -> Option<DisclosureInfo> {
    let node = root_node?;
    let list = node.element_data()?.list_item_data()?;
    let Marker::Char(marker) = list.marker else {
        return None;
    };
    let start = match (&list.position, layout_text) {
        (ListItemLayoutPosition::Inside, Some(text)) => {
            let after_controls = text.trim_start_matches(pageframe_dom::util::is_bidi_control);
            after_controls.strip_prefix(DISCLOSURE_MARKER_SPACER)?;
            text.len() - after_controls.len()
        }
        (ListItemLayoutPosition::Outside(_), None) if !decorate => 0,
        _ => return None,
    };
    let range = start..start + DISCLOSURE_MARKER_SPACER.len();
    let writing_mode = node.primary_styles()?.writing_mode;
    let color = list
        .marker_color
        .as_ref()
        .map(crate::color::ToColorColor::as_srgb_color);
    Some((range, marker, writing_mode, color))
}

fn compute_line_cut(
    line: &Line<'_, TextBrush>,
    ellipsis: LineEllipsis,
    line_index: usize,
) -> Option<LineCut> {
    let metrics = line.metrics();
    let origin = metrics.offset + metrics.inline_min_coord;
    let line_end = metrics.inline_max_coord.min(ellipsis.width);
    let overflows = origin < 0.0 || origin + metrics.advance - metrics.hanging_advance > line_end;
    let is_clamped = ellipsis.on_line == Some(line_index);
    ((ellipsis.on_overflow && overflows) || is_clamped)
        .then(|| line_cut(line, ellipsis, is_clamped))
        .flatten()
}

fn reconcile_decoration_stack(
    state: &LineRunState<'_>,
    run_node_id: NodeId,
    context: &mut DrawTextContext,
) {
    let path_scratch = &mut context.path_scratch;
    let stack = &mut context.stack;
    path_scratch.clear();
    let mut walk_id = Some(run_node_id);
    while let Some(node_id) = walk_id {
        path_scratch.push(node_id);
        if node_id == state.inline_root_id {
            break;
        }
        walk_id = state.doc.get_node(node_id).and_then(|node| node.parent);
    }
    if path_scratch.last() == Some(&state.inline_root_id) {
        path_scratch.extend_from_slice(state.ancestors);
    }
    path_scratch.reverse();

    let shared = stack
        .iter()
        .zip(path_scratch.iter())
        .take_while(|(entry, node_id)| entry.node_id == **node_id)
        .count();
    stack.truncate(shared);
    for &node_id in &path_scratch[shared..] {
        let mut entry = resolve_decoration_entry(state.doc, node_id);
        if node_id == state.inline_root_id
            || state.options.flat_ancestors
            || state.ancestors.contains(&node_id)
        {
            entry.shift = Vec2::ZERO;
            entry.group = None;
        } else if let Some(outer) = stack.last() {
            entry.shift = outer.shift + entry.shift * state.options.scale;
            entry.group = entry.group.or(outer.group);
        } else {
            entry.shift *= state.options.scale;
        }
        stack.push(entry);
    }
}

fn paint_glyph_run(
    scene: &mut impl PaintScene,
    state: &LineRunState<'_>,
    glyph_run: &parley::GlyphRun<'_, TextBrush>,
    item_index: usize,
    holes: &mut SmallVec<[(f64, f64); 2]>,
    context: &mut DrawTextContext,
) {
    let run = glyph_run.run();
    let run_text = state
        .options
        .text
        .and_then(|text| text.get(run.text_range()))
        .unwrap_or_default();
    let snap_origin = covers_its_start(state.doc, glyph_run.style().brush.id, run.is_rtl())
        .then(|| state.transform.translation().x);
    push_spacer_holes(glyph_run, run_text, snap_origin, holes);
    if is_invisible(state.doc, glyph_run.style().brush.id) {
        let left = f64::from(glyph_run.offset());
        holes.push((left, left + f64::from(glyph_run.advance())));
        return;
    }

    let style = glyph_run.style();
    reconcile_decoration_stack(state, style.brush.id, context);
    if context.stack.last().and_then(|entry| entry.group) != state.options.group {
        let start = f64::from(glyph_run.offset());
        holes.push((start, start + f64::from(glyph_run.advance())));
        return;
    }
    let transform = state.transform
        * Affine::translate(context.stack.last().map_or(Vec2::ZERO, |entry| entry.shift));

    paint_run_ink(scene, state, glyph_run, item_index, transform, context);

    if state.options.decorate {
        let css_font_size = f64::from(run.font_size()) / state.options.scale;
        accumulate_run_decorations(
            state,
            glyph_run,
            item_index,
            css_font_size,
            &context.stack,
            &mut context.deco_boxes,
        );
    }
}

struct RunInkStyle {
    fill_color: Color,
    symbol: Option<[Point; 3]>,
    embolden: Vec2,
    glyph_xform: Option<Affine>,
}

fn resolve_run_ink_style(
    state: &LineRunState<'_>,
    glyph_run: &parley::GlyphRun<'_, TextBrush>,
    transform: Affine,
    stack: &[DecorationStackEntry],
) -> RunInkStyle {
    let run = glyph_run.run();
    let font_size = run.font_size();
    let style = glyph_run.style();
    let synthesis = run.synthesis();
    let skew = synthesis
        .skew()
        .map(|angle| Affine::skew(synthetic_skew(angle), 0.0));
    let glyph_xform = if run.is_upright() {
        Some(UPRIGHT_GLYPH * skew.unwrap_or(Affine::IDENTITY))
    } else {
        skew
    };

    let disclosure_marker = state.disclosure.filter(|(range, ..)| {
        style.brush.id == state.inline_root_id && glyph_run.text_range() == *range
    });
    let fill_color = state
        .options
        .brush_override
        .or_else(|| disclosure_marker.and_then(|(_, _, _, color)| *color))
        .unwrap_or_else(|| stack.last().map_or(Color::BLACK, |entry| entry.fill_color));
    let symbol = disclosure_marker.and_then(|(_, marker, writing_mode, _)| {
        disclosure_symbol(
            *marker,
            *writing_mode,
            Point::new(
                f64::from(glyph_run.offset()),
                f64::from(glyph_run.baseline()),
            ),
            f64::from(glyph_run.advance()),
            f64::from(font_size) * DISCLOSURE_MARKER_SIZE_EM,
        )
    });

    let embolden = if FONT_EMBOLDEN_ENABLED {
        font_embolden(f64::from(font_size), fill_color, transform)
    } else if cfg!(target_os = "windows") && synthesis.embolden() {
        synthetic_bold(f64::from(font_size))
    } else {
        kurbo::Vec2::default()
    };

    RunInkStyle {
        fill_color,
        symbol,
        embolden,
        glyph_xform,
    }
}

fn paint_run_ink(
    scene: &mut impl PaintScene,
    state: &LineRunState<'_>,
    glyph_run: &parley::GlyphRun<'_, TextBrush>,
    item_index: usize,
    transform: Affine,
    context: &mut DrawTextContext,
) {
    let run = glyph_run.run();
    let font = run.font();
    let font_size = run.font_size();
    let metrics = run.font_metrics();
    let RunInkStyle {
        fill_color,
        symbol,
        embolden,
        glyph_xform,
    } = resolve_run_ink_style(state, glyph_run, transform, &context.stack);

    let normalized_coords: &[i16] = bytemuck::cast_slice(run.normalized_coords());
    context
        .upright
        .place_run(&mut context.upright_x, transform, glyph_run);
    let placed: &[f32] = &context.upright_x;
    let cut = state.cut;
    let glyphs = || {
        glyph_run
            .positioned_glyphs()
            .enumerate()
            .filter(move |(_, glyph)| cut.is_none_or(|cut| cut.keeps(glyph)))
            .map(|(index, glyph)| pageframe_render::Glyph {
                id: glyph.id,
                x: placed.get(index).copied().unwrap_or(glyph.x),
                y: glyph.y,
            })
            .chain(
                cut.filter(|cut| cut.run_index == item_index)
                    .into_iter()
                    .flat_map(LineCut::glyphs),
            )
    };

    let face = RunFace {
        #[cfg(target_os = "windows")]
        installed: symbol.is_none().then_some(state.doc),
        font,
        font_size,
        coords: normalized_coords,
        embolden,
        glyph_xform,
    };

    let shadows = match (state.options.brush_override, context.stack.last()) {
        (None, Some(entry)) if font_size > 0.0 => entry.shadows.as_slice(),
        _ => &[],
    };
    if !shadows.is_empty() {
        let run_x0 = f64::from(glyph_run.offset());
        let baseline = f64::from(glyph_run.baseline());
        let ink_margin = f64::from(font_size);
        let bounds = Rect::new(
            run_x0 - ink_margin,
            baseline - f64::from(metrics.ascent.abs()) - ink_margin,
            run_x0 + f64::from(glyph_run.advance()) + ink_margin,
            baseline + f64::from(metrics.descent.abs()) + ink_margin,
        );
        paint_run_shadows(
            scene,
            &mut context.sampled,
            &mut context.sampled_paths,
            &face,
            (transform, state.options.scale, bounds, symbol),
            shadows,
            &glyphs,
        );
    }

    // Zero-size text is invisible, but hinting can give its glyphs ink.
    if font_size > 0.0 {
        match symbol {
            Some(points) => {
                fill_disclosure_symbol(scene, points, transform, fill_color);
            }
            None => fill_glyphs(
                scene,
                &mut context.sampled,
                &mut context.sampled_paths,
                &face,
                (transform, fill_color),
                glyphs,
            ),
        }
        if symbol.is_none()
            && let Some(stroke) = context.stack.last().and_then(|entry| entry.stroke)
        {
            let color = state.options.brush_override.unwrap_or(stroke.color);
            let width = stroke.width * state.options.scale;
            stroke_glyphs(scene, &face, (transform, color, width), glyphs());
        }
    }
}

fn stroke_glyphs(
    scene: &mut impl PaintScene,
    face: &RunFace<'_>,
    (transform, color, width): (Affine, Color, f64),
    glyphs: impl Iterator<Item = pageframe_render::Glyph> + Clone,
) {
    let style = kurbo::Stroke::new(width)
        .with_caps(kurbo::Cap::Butt)
        .with_join(kurbo::Join::Miter)
        .with_miter_limit(4.0);
    scene.draw_glyphs(
        face.font,
        face.font_size,
        false,
        face.coords,
        face.embolden,
        &style,
        &pageframe_render::Paint::from(color),
        1.0,
        transform,
        face.glyph_xform,
        glyphs,
    );
}

fn paint_run_shadows<I: Iterator<Item = pageframe_render::Glyph> + Clone>(
    scene: &mut impl PaintScene,
    sampled: &mut sampled::SampledCache,
    sampled_paths: &mut Vec<Arc<BezPath>>,
    face: &RunFace<'_>,
    (transform, scale, bounds, symbol): (Affine, f64, Rect, Option<[Point; 3]>),
    shadows: &[ResolvedTextShadow],
    glyphs: &impl Fn() -> I,
) {
    for shadow in shadows
        .iter()
        .rev()
        .filter(|shadow| shadow.color.components[3] > 0.0)
    {
        let shadow_transform = transform * Affine::translate(shadow.offset * scale);
        // A shadow's blur radius is twice the standard deviation of its Gaussian.
        let std_deviation = shadow.blur * scale / 2.0;
        #[cfg(target_os = "windows")]
        let native_shadow = symbol.is_none()
            && std_deviation > 0.0
            && windows::renderer(scene, face, shadow_transform);
        let blurred = (std_deviation > 0.0)
            .then(|| {
                blurred_shadow_image(
                    bounds,
                    std_deviation,
                    shadow.color,
                    |hasher, origin| {
                        #[cfg(target_os = "windows")]
                        native_shadow.hash(hasher);
                        hash_shadow_face(hasher, origin, face, symbol, glyphs);
                    },
                    |scene, offset| {
                        if let Some(points) = symbol {
                            fill_disclosure_symbol(scene, points, offset, Color::BLACK);
                            return;
                        }
                        #[cfg(target_os = "windows")]
                        if native_shadow
                            && windows::draw(scene, face, offset, Color::BLACK, glyphs())
                        {
                            return;
                        }
                        scene.draw_glyphs(
                            face.font,
                            face.font_size,
                            false,
                            face.coords,
                            face.embolden,
                            Fill::NonZero,
                            &pageframe_render::Paint::from(Color::BLACK),
                            1.0,
                            offset,
                            face.glyph_xform,
                            glyphs(),
                        );
                    },
                )
            })
            .flatten();
        match (blurred, symbol) {
            (Some((image, origin)), _) => {
                scene.draw_image(image.as_ref(), shadow_transform * Affine::translate(origin));
            }
            (None, Some(points)) => {
                fill_disclosure_symbol(scene, points, shadow_transform, shadow.color);
            }
            (None, None) => fill_glyphs(
                scene,
                sampled,
                sampled_paths,
                face,
                (shadow_transform, shadow.color),
                glyphs,
            ),
        }
    }
}

fn hash_shadow_face<I: Iterator<Item = pageframe_render::Glyph> + Clone>(
    hasher: &mut DefaultHasher,
    origin: Vec2,
    face: &RunFace<'_>,
    symbol: Option<[Point; 3]>,
    glyphs: &impl Fn() -> I,
) {
    face.font.data.id().hash(hasher);
    face.font.index.hash(hasher);
    face.font_size.to_bits().hash(hasher);
    face.coords.hash(hasher);
    [face.embolden.x, face.embolden.y]
        .map(f64::to_bits)
        .hash(hasher);
    face.glyph_xform
        .map(|xform| xform.as_coeffs().map(f64::to_bits))
        .hash(hasher);
    for glyph in glyphs() {
        glyph.id.hash(hasher);
        (f64::from(glyph.x) - origin.x).to_bits().hash(hasher);
        (f64::from(glyph.y) - origin.y).to_bits().hash(hasher);
    }
    symbol
        .map(|points| {
            points.map(|point| {
                [
                    (point.x - origin.x).to_bits(),
                    (point.y - origin.y).to_bits(),
                ]
            })
        })
        .hash(hasher);
}

fn accumulate_run_decorations(
    state: &LineRunState<'_>,
    glyph_run: &parley::GlyphRun<'_, TextBrush>,
    item_index: usize,
    css_font_size: f64,
    stack: &[DecorationStackEntry],
    deco_boxes: &mut Vec<LineDecoration>,
) {
    let run = glyph_run.run();
    let metrics = run.font_metrics();
    let geometry = DecorationRunGeometry {
        baseline: glyph_run.baseline(),
        ascent: metrics.ascent,
        descent: metrics.descent,
        underline_offset: metrics.underline_offset,
        underline_size: metrics.underline_size,
        strikethrough_size: metrics.strikethrough_size,
        font: run.font().clone(),
        font_size: run.font_size(),
        css_font_size,
    };
    let run_node_id = glyph_run.style().brush.id;
    let is_edge_run = state
        .options
        .text
        .and_then(|text| text.get(run.text_range()))
        .is_some_and(|text| {
            !text.is_empty()
                && text.chars().all(|ch| {
                    pageframe_dom::util::INLINE_EDGE_START.contains(ch)
                        || pageframe_dom::util::INLINE_EDGE_END.contains(ch)
                })
        });
    let mut run_x0 = f64::from(glyph_run.offset());
    let mut run_x1 = run_x0 + f64::from(glyph_run.advance());
    if let Some(cut) = state.cut {
        run_x0 = run_x0.max(f64::from(cut.start)).min(f64::from(cut.end));
        run_x1 = run_x1.max(f64::from(cut.start)).min(f64::from(cut.end));
    }

    for entry in stack {
        let Some(deco) = entry.decoration.as_ref() else {
            continue;
        };
        if is_edge_run && entry.node_id == run_node_id {
            continue;
        }
        let idx = if let Some(idx) = deco_boxes
            .iter()
            .position(|deco_box| deco_box.node_id == entry.node_id)
        {
            idx
        } else {
            deco_boxes.push(LineDecoration {
                node_id: entry.node_id,
                deco: deco.clone(),
                min_x: f64::INFINITY,
                max_x: f64::NEG_INFINITY,
                own: None,
                first: None,
                runs: SmallVec::new(),
                shift: entry.shift,
                on_line_baseline: entry.node_id == state.inline_root_id
                    || state.ancestors.contains(&entry.node_id),
            });
            deco_boxes.len() - 1
        };
        let acc = &mut deco_boxes[idx];
        acc.min_x = acc.min_x.min(run_x0);
        acc.max_x = acc.max_x.max(run_x1);
        acc.runs.push(item_index);
        if acc.first.is_none() {
            acc.first = Some(geometry.clone());
        }
        // A run whose innermost node is the box itself is the box's own text, so
        // its font is the one Firefox positions and sizes the decoration with.
        if entry.node_id == run_node_id {
            acc.own = Some(geometry.clone());
        }
    }
}

fn synthetic_skew(angle: f32) -> f64 {
    if cfg!(target_os = "windows") {
        0.25
    } else {
        f64::from(angle).to_radians().tan()
    }
}

fn synthetic_bold(font_size: f64) -> kurbo::Vec2 {
    let ratio = 1.0 / 24.0 - (1.0 / 24.0 - 1.0 / 32.0) * ((font_size - 9.0) / 27.0).clamp(0.0, 1.0);
    let side = font_size * ratio / 2.0;
    if side.is_finite() && side > 0.0 {
        kurbo::Vec2::new(side, side)
    } else {
        kurbo::Vec2::default()
    }
}

/// Approximates macOS font smoothing (stem dilation). CoreGraphics dilates each side by an amount
/// in device pixels that grows with the device ppem up to 0.3px (fitted to Safari's ink at 9-72px
/// and 1x-3x scale), and keeps dilating at large sizes, so there is no ppem cutoff. glifo applies
/// the embolden in user units, so the device amounts are divided by the transform's scale.
fn font_embolden(font_size: f64, color: Color, transform: Affine) -> kurbo::Vec2 {
    const MAX_DEVICE_EMBOLDEN: f64 = 0.3;
    let [scale_xx, shear_yx, shear_xy, scale_yy, _, _] = transform.as_coeffs();
    let (scale_x, scale_y) = (scale_xx.hypot(shear_yx), shear_xy.hypot(scale_yy));
    let device_ppem = font_size * (scale_xx * scale_yy - shear_yx * shear_xy).abs().sqrt();
    if scale_x == 0.0 || scale_y == 0.0 || !device_ppem.is_finite() {
        return kurbo::Vec2::default();
    }
    let fs = device_ppem * embolden_scale(color);
    kurbo::Vec2::new(
        (0.0121 * fs).min(MAX_DEVICE_EMBOLDEN) / scale_x,
        (0.015_125 * fs).min(MAX_DEVICE_EMBOLDEN) / scale_y,
    )
}

/// Scales Pathfinder's stem-darkening factors by the text's relative luminance. CoreText
/// dilates light text more than dark text; the points are fitted to Safari's ink for text
/// colours from black to white on black and white backgrounds.
fn embolden_scale(color: Color) -> f64 {
    const POINTS: [(f64, f64); 4] = [(0.1, 0.5), (0.125, 0.72), (0.35, 0.72), (1.0, 1.3)];
    let lum = f64::from(color.discard_alpha().relative_luminance());
    let mut prev = POINTS[0];
    if lum <= prev.0 {
        return prev.1;
    }
    for point in &POINTS[1..] {
        if lum <= point.0 {
            return prev.1 + (point.1 - prev.1) * (lum - prev.0) / (point.0 - prev.0);
        }
        prev = *point;
    }
    prev.1
}

pub(crate) fn disclosure_symbol(
    marker: char,
    writing_mode: WritingMode,
    start: Point,
    advance: f64,
    size: f64,
) -> Option<[Point; 3]> {
    let ltr = writing_mode.is_bidi_ltr();
    let points = match (marker, ltr) {
        ('▾', _) if writing_mode.is_vertical_lr() && !writing_mode.is_sideways() => {
            [(0.0, 0.93), (0.5, 0.07), (1.0, 0.93)]
        }
        ('▾', _) => [(0.0, 0.07), (0.5, 0.93), (1.0, 0.07)],
        ('▸', true) => [(0.0, 0.0), (0.86, 0.5), (0.0, 1.0)],
        ('▸', false) => [(1.0, 0.0), (0.14, 0.5), (1.0, 1.0)],
        _ => return None,
    };
    let size = (size * 64.0).trunc() / 64.0;
    if !size.is_finite() || size <= 0.0 {
        return None;
    }
    let left = if ltr {
        start.x
    } else {
        start.x + advance - size
    };
    let origin = Point::new(left, start.y - size);
    Some(points.map(|(px, py)| origin + Vec2::new(px * size, py * size)))
}

pub(crate) fn fill_disclosure_symbol(
    scene: &mut impl PaintScene,
    points: [Point; 3],
    transform: Affine,
    color: Color,
) {
    let [scale_x, shear_y, shear_x, scale_y, _, _] = transform.as_coeffs();
    let snap = shear_y == 0.0 && shear_x == 0.0 && scale_x > 0.0 && scale_y > 0.0;
    let [start, middle, end] = points.map(|point| {
        let device = transform * point;
        if snap {
            Point::new(
                (device.x * 256.0).trunc() / 256.0,
                (device.y * 4.0 + 0.5).floor() / 4.0,
            )
        } else {
            device
        }
    });
    if ![start, middle, end].iter().all(|point| point.is_finite()) {
        return;
    }
    let mut path = BezPath::new();
    path.move_to(start);
    path.line_to(middle);
    path.line_to(end);
    path.close_path();
    scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &path);
}
