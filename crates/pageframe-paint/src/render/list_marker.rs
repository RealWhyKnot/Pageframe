use super::{ElementCx, box_geometry::snap_vertical_baseline};
use crate::color::{Color, ToColorColor as _};
use crate::text::TextPaintOptions;
use kurbo::{Affine, Point, Rect, Shape, Stroke};
use pageframe_dom::DISCLOSURE_MARKER_SIZE_EM;
use pageframe_dom::node::{
    ListItemLayout, ListItemLayoutPosition, Marker, MarkerShape, MarkerSymbol, TextBrush,
};
use pageframe_dom::{CopyStyleGetters, WritingModeExt as _};
use pageframe_render::PaintScene;
use peniko::Fill;
use style::computed_values::direction::T as Direction;

const DISCLOSURE_OUTSIDE_GAP: f64 = 8.0;
const MARKER_LINE_SEARCH_DEPTH: usize = 8;
const SIDEWAYS_LR_SYMBOL_SHIFT: f64 = 2.0;

impl ElementCx<'_, '_> {
    pub(super) fn draw_marker(&self, scene: &mut impl PaintScene, pos: Point) {
        let Some(list_item) = self.list_item.filter(|_| !self.is_hidden()) else {
            return;
        };
        let subpixel_offset = list_item.content_box_subpixel_offset;
        let origin = Point {
            x: pos.x + f64::from(subpixel_offset.x),
            y: pos.y + f64::from(subpixel_offset.y),
        };
        if self.style.writing_mode.is_vertical() {
            let transform = self.transform
                * Affine::translate((pos.x * self.scale, pos.y * self.scale))
                * self.inline_axes(true);
            let logical = ElementCx {
                frame: self.frame.clone(),
                style: self.style.shared(),
                transform: snap_vertical_baseline(transform, self.transform),
                ..*self
            };
            let origin = if self.style.writing_mode.line_left_is_bottom() {
                Point {
                    x: -f64::from(subpixel_offset.y),
                    y: f64::from(subpixel_offset.x),
                }
            } else {
                Point {
                    x: f64::from(subpixel_offset.y),
                    y: -f64::from(subpixel_offset.x),
                }
            };
            logical.draw_list_marker(scene, list_item, origin, origin);
            return;
        }
        self.draw_list_marker(scene, list_item, pos, origin);
    }

    fn draw_list_marker(
        &self,
        scene: &mut impl PaintScene,
        list_item: &ListItemLayout,
        pos: Point,
        origin: Point,
    ) {
        match (&list_item.marker, &list_item.position) {
            (Marker::Symbol(symbol), ListItemLayoutPosition::Outside(layout)) => {
                self.draw_outside_symbol(scene, pos, origin, symbol, layout);
            }
            (Marker::Symbol(symbol), ListItemLayoutPosition::Inside) => {
                self.draw_inside_symbol(scene, origin, symbol);
            }
            (Marker::Char(marker), ListItemLayoutPosition::Inside) => {
                self.draw_inside_disclosure_without_run(scene, origin, *marker);
            }
            (Marker::Char(_) | Marker::String(_), ListItemLayoutPosition::Outside(layout)) => {
                self.draw_outside_marker_text(scene, pos, origin, list_item, layout);
            }
            (Marker::String(_), ListItemLayoutPosition::Inside) => {}
        }
    }

    fn marker_color(&self) -> Option<Color> {
        let color = self.list_item?.marker_color.as_ref()?;
        Some(color.as_srgb_color())
    }

    pub(super) fn is_rtl(&self) -> bool {
        self.style.clone_direction() == Direction::Rtl
    }

    fn border_box_inline_edges(&self, pos: Point) -> (f64, f64) {
        let item_layout = self.node.final_layout();
        let (start, size) = if self.style.writing_mode.line_left_is_bottom() {
            (
                item_layout.padding.bottom + item_layout.border.bottom,
                item_layout.size.height,
            )
        } else if self.style.writing_mode.is_vertical() {
            (
                item_layout.padding.top + item_layout.border.top,
                item_layout.size.height,
            )
        } else {
            (
                item_layout.padding.left + item_layout.border.left,
                item_layout.size.width,
            )
        };
        let left = pos.x - f64::from(start);
        (left, left + f64::from(size))
    }

    fn first_line_baseline(&self) -> Option<f64> {
        let is_vertical = self.style.writing_mode.is_vertical();
        let is_counter_clockwise = self.style.writing_mode.line_left_is_bottom();
        let block_start = |layout: &taffy::Layout| {
            if is_counter_clockwise {
                layout.border.left + layout.padding.left
            } else if is_vertical {
                layout.border.right + layout.padding.right
            } else {
                layout.border.top + layout.padding.top
            }
        };
        let mut node = self.node;
        let mut top = -f64::from(block_start(self.node.final_layout()));
        for _ in 0..MARKER_LINE_SEARCH_DEPTH {
            let layout = node.final_layout();
            let content_top = top + f64::from(block_start(layout));
            if node.flags.is_inline_root() {
                let text_layout = node.element_data()?.inline_layout_data.as_ref()?;
                let line = text_layout.layout.lines().next()?;
                let line_top = content_top + f64::from(text_layout.block_offset);
                return Some(f64::from(line.metrics().baseline) + line_top * self.scale);
            }
            let first_child = *node.layout_children()?.first()?;
            node = &self.context.dom.as_ref().tree()[first_child];
            let child = node.final_layout();
            top += f64::from(if is_counter_clockwise {
                child.location.x
            } else if is_vertical {
                layout.size.width - child.location.x - child.size.width
            } else {
                child.location.y
            });
        }
        None
    }

    fn draw_outside_symbol(
        &self,
        scene: &mut impl PaintScene,
        pos: Point,
        origin: Point,
        symbol: &MarkerSymbol,
        layout: &parley::Layout<TextBrush>,
    ) {
        let writing_mode = self.style.writing_mode;
        let is_central = writing_mode.is_vertical() && !writing_mode.is_sideways();
        let own_baseline = layout.lines().next().map(|line| {
            let metrics = line.metrics();
            if is_central {
                f64::from(metrics.block_min_coord + metrics.block_max_coord) / 2.0
            } else {
                f64::from(metrics.baseline)
            }
        });
        let Some(baseline) = self.first_line_baseline().or(own_baseline) else {
            return;
        };
        let size = f64::from(symbol.size());
        let reach = f64::from(symbol.offset() + MarkerSymbol::OUTSIDE_GAP);
        let (left, right) = self.border_box_inline_edges(pos);
        let marker_x = if self.is_rtl() {
            right * self.scale + reach - size
        } else {
            left * self.scale - reach
        };
        let line_top = origin.y * self.scale + baseline;
        let marker_y = if is_central {
            (line_top + f64::from(symbol.top_from_central_baseline()) - 0.5).ceil()
        } else {
            line_top + f64::from(symbol.top_from_baseline())
        };
        self.draw_symbol(scene, symbol, marker_x, marker_y);
    }

    fn draw_inside_symbol(
        &self,
        scene: &mut impl PaintScene,
        origin: Point,
        symbol: &MarkerSymbol,
    ) {
        let Some(text_layout) = self.element.inline_layout_data.as_ref() else {
            return;
        };
        let Some(line) = text_layout.layout.lines().next() else {
            return;
        };
        let size = f64::from(symbol.size());
        let marker_run = line.items().find_map(|item| match item {
            parley::PositionedLayoutItem::GlyphRun(glyph_run)
                if glyph_run.run().text_range().start == 0 =>
            {
                let start = f64::from(glyph_run.offset());
                let marker_x = if glyph_run.run().is_rtl() {
                    start + f64::from(glyph_run.advance()) - size
                } else {
                    start
                };
                Some((marker_x, f64::from(glyph_run.baseline())))
            }
            _ => None,
        });
        let Some((marker_x, baseline)) = marker_run else {
            return;
        };
        let top = (origin.y + f64::from(text_layout.block_offset)) * self.scale;
        self.draw_symbol(
            scene,
            symbol,
            origin.x * self.scale + marker_x,
            top + baseline + f64::from(symbol.top_from_baseline()),
        );
    }

    fn draw_symbol(
        &self,
        scene: &mut impl PaintScene,
        symbol: &MarkerSymbol,
        pos_x: f64,
        pos_y: f64,
    ) {
        let size = f64::from(symbol.size());
        let pos_x = if self.style.writing_mode.line_left_is_bottom() {
            pos_x + SIDEWAYS_LR_SYMBOL_SHIFT
        } else {
            pos_x
        };
        let rect = Rect::new(
            pos_x.round(),
            pos_y.round(),
            pos_x.round() + size,
            pos_y.round() + size,
        );
        let color = self
            .marker_color()
            .unwrap_or_else(|| self.style.clone_color().as_srgb_color());
        match symbol.shape {
            MarkerShape::Disc => scene.fill(
                Fill::NonZero,
                self.transform,
                color,
                None,
                &kurbo::Ellipse::from_rect(rect),
            ),
            MarkerShape::Circle => {
                let mut ring: kurbo::BezPath =
                    kurbo::Ellipse::from_rect(rect).path_elements(0.1).collect();
                ring.close_path();
                scene.stroke(&Stroke::new(1.0), self.transform, color, None, &ring);
            }
            MarkerShape::Square => {
                scene.fill(Fill::NonZero, self.transform, color, None, &rect);
            }
        }
    }

    fn draw_inside_disclosure_without_run(
        &self,
        scene: &mut impl PaintScene,
        origin: Point,
        marker: char,
    ) {
        let Some(text_layout) = self.element.inline_layout_data.as_ref() else {
            return;
        };
        let Some(line) = text_layout.layout.lines().next() else {
            return;
        };
        if line
            .items()
            .any(|item| matches!(item, parley::PositionedLayoutItem::GlyphRun(_)))
        {
            return;
        }

        let metrics = line.metrics();
        let font_size = f64::from(self.style.get_font().font_size.used_size().px());
        let size = font_size * self.scale * DISCLOSURE_MARKER_SIZE_EM;
        let inline_start = f64::from(metrics.inline_min_coord + metrics.offset);
        let left = if self.is_rtl() {
            inline_start - size
        } else {
            inline_start
        };
        let writing_mode = self.style.writing_mode;
        let baseline = if !writing_mode.is_vertical_lr()
            && !writing_mode.is_sideways()
            && (writing_mode.is_vertical() || line.is_empty())
        {
            let center = metrics.block_min_coord.midpoint(metrics.block_max_coord);
            f64::from(center) + (size / 2.0).ceil()
        } else {
            f64::from(metrics.baseline)
        };
        let start = Point::new(
            origin.x * self.scale + left,
            (origin.y + f64::from(text_layout.block_offset)) * self.scale + baseline,
        );
        self.draw_disclosure(scene, marker, start, size, self.transform);
    }

    fn draw_disclosure(
        &self,
        scene: &mut impl PaintScene,
        marker: char,
        start: Point,
        size: f64,
        transform: Affine,
    ) {
        let Some(points) =
            crate::text::disclosure_symbol(marker, self.style.writing_mode, start, size, size)
        else {
            return;
        };
        let color = self
            .marker_color()
            .unwrap_or_else(|| self.style.clone_color().as_srgb_color());
        crate::text::fill_disclosure_symbol(scene, points, transform, color);
    }

    fn draw_outside_marker_text(
        &self,
        scene: &mut impl PaintScene,
        pos: Point,
        origin: Point,
        list_item: &ListItemLayout,
        layout: &parley::Layout<TextBrush>,
    ) {
        let Some(marker_line) = layout.lines().next() else {
            return;
        };
        let layout_scale = f64::from(layout.scale());
        let mut width = f64::from(layout.full_width());
        let mut gap = 0.0;
        let mut block_shift = 0.0;
        let mut disclosure_without_run = None;
        let metrics = marker_line.metrics();
        let marker_baseline = f64::from(metrics.baseline);
        if let Marker::Char(marker) = list_item.marker {
            gap = DISCLOSURE_OUTSIDE_GAP / self.scale;
            if marker_line.items().next().is_none() {
                width = f64::from(list_item.marker_font_size)
                    * layout_scale
                    * DISCLOSURE_MARKER_SIZE_EM;
                disclosure_without_run = Some(marker);
            }
            let writing_mode = self.style.writing_mode;
            if writing_mode.is_vertical() && !writing_mode.is_sideways() {
                let line_center =
                    f64::from(metrics.block_min_coord + metrics.block_max_coord) / 2.0;
                block_shift = (marker_baseline - line_center) / layout_scale;
            }
        }
        let (left, right) = self.border_box_inline_edges(pos);
        let marker_x = if self.is_rtl() {
            right + gap
        } else {
            left - gap - width / layout_scale
        };
        let marker_y = match self.first_line_baseline() {
            Some(baseline) => origin.y + (baseline - marker_baseline) / layout_scale + block_shift,
            None => origin.y,
        };

        let transform =
            self.transform * Affine::translate((marker_x * self.scale, marker_y * self.scale));
        if let Some(marker) = disclosure_without_run {
            self.draw_disclosure(
                scene,
                marker,
                Point::new(0.0, marker_baseline),
                width,
                transform,
            );
            return;
        }

        let mut draw_text_context = self.context.draw_text_context.borrow_mut();
        crate::text::stroke_text(
            scene,
            layout.lines(),
            self.context.dom,
            transform,
            TextPaintOptions {
                scale: self.scale,
                brush_override: self.marker_color(),
                ellipsis: None,
                text: None,
                group: None,
                flat_ancestors: false,
                decorate: false,
            },
            self.node.id,
            &mut draw_text_context,
        );
    }
}
