use super::ElementCx;
use super::box_geometry::{create_css_rect, pixel_phase};
use super::cx_style::CxStyle;
use crate::color::{Color, ToColorColor as _};
use kurbo::{Arc, BezPath, Point, Rect, Vec2};
use num_traits::ToPrimitive as _;
use pageframe_dom::node::{
    ClassicScrollbar, ScrollbarArrow, ScrollbarColor, ScrollbarPart, ScrollbarRef,
};
use pageframe_dom::{BarLook, BarMoment, BarPiece, CustomScrollbar};
use pageframe_render::PaintScene;
use peniko::Fill;
use style::properties::generated::longhands::visibility::computed_value::T as Visibility;
use style::servo_arc::Arc as ServoArc;
use style::values::computed::{BorderSideWidth, BorderStyle};
use style::values::generics::image::GenericImage;
use taffy::{AbsoluteAxis, Layout};

const HOVER_CONTRAST: f32 = 1.8;
const ARC_TOLERANCE: f64 = 0.01;

struct Palette {
    track: Color,
    thumb: Color,
    lit_thumb: Color,
}

impl ElementCx<'_, '_> {
    pub(super) fn draw_classic_scrollbars(&self, scene: &mut impl PaintScene) {
        let clip = self.frame.padding_box;
        if self.scrolls_viewport() || clip.width() <= 0.0 || clip.height() <= 0.0 {
            return;
        }
        let bars = [AbsoluteAxis::Vertical, AbsoluteAxis::Horizontal]
            .map(|axis| self.node.classic_scrollbar(axis));
        if bars.iter().all(Option::is_none) {
            return;
        }
        let needs_clip = bars
            .iter()
            .flatten()
            .any(|bar| self.bar_exceeds_scrollport(bar));
        if needs_clip {
            scene.push_clip_layer(Fill::NonZero, self.transform, &clip);
        }
        self.draw_bars(scene, self.node.custom_scrollbar(), &bars);
        if needs_clip {
            scene.pop_layer();
        }
    }

    pub(super) fn draw_viewport_scrollbars(&self, scene: &mut impl PaintScene, canvas: Color) {
        let bars = [AbsoluteAxis::Vertical, AbsoluteAxis::Horizontal]
            .map(|axis| self.node.classic_scrollbar(axis));
        let custom = self.context.dom.viewport_custom_scrollbar();
        if custom.is_some() {
            for bar in bars.iter().flatten() {
                let bar = self.device_bar_rect(bar.bar);
                scene.fill(Fill::NonZero, self.transform, canvas, None, &bar);
            }
        }
        self.draw_bars(scene, custom, &bars);
    }

    fn draw_bars(
        &self,
        scene: &mut impl PaintScene,
        custom: Option<&CustomScrollbar>,
        bars: &[Option<ClassicScrollbar>; 2],
    ) {
        if let Some(custom) = custom {
            self.draw_custom_scrollbars(scene, custom, bars);
            return;
        }
        let palette = self.scrollbar_palette();
        for bar in bars.iter().flatten() {
            self.draw_classic_scrollbar(scene, bar, &palette);
        }
        if let Some(corner) = self.node.scrollbar_corner() {
            let corner = self.device_bar_rect(corner);
            scene.fill(Fill::NonZero, self.transform, palette.track, None, &corner);
        }
    }

    fn scrolls_viewport(&self) -> bool {
        Some(self.node.id) == self.context.root_element_id
    }

    fn draw_custom_scrollbars(
        &self,
        scene: &mut impl PaintScene,
        custom: &CustomScrollbar,
        bars: &[Option<ClassicScrollbar>; 2],
    ) {
        let corner = self.node.scrollbar_corner();
        for bar in bars.iter().flatten() {
            let part_of_this = |target: Option<ScrollbarRef>| {
                target
                    .filter(|target| target.node_id == self.node.id && target.axis == bar.axis)
                    .map(|target| target.part)
            };
            let pressed = part_of_this(self.context.scrollbar_drag_target);
            let moment = BarMoment {
                axis: bar.axis,
                hovered: pressed.or_else(|| part_of_this(self.context.hovered_scrollbar)),
                pressed,
                is_enabled: bar.is_enabled,
                has_corner: corner.is_some(),
            };
            let mut draw = |piece: BarPiece, place: Option<Rect>| {
                if let Some((look, place)) = custom.look(piece, moment).zip(place) {
                    self.draw_bar_part(scene, look, place);
                }
            };
            draw(BarPiece::Bar, Some(bar.bar));
            for button in [
                ScrollbarPart::StartButton,
                ScrollbarPart::EndBackButton,
                ScrollbarPart::StartForwardButton,
                ScrollbarPart::EndButton,
            ] {
                draw(BarPiece::Part(button), bar.part_rect(button));
            }
            draw(BarPiece::Track, Some(bar.track()));
            for part in [
                ScrollbarPart::TrackBeforeThumb,
                ScrollbarPart::TrackAfterThumb,
                ScrollbarPart::Thumb,
            ] {
                draw(BarPiece::Part(part), bar.part_rect(part));
            }
        }
        let Some(corner) = corner else {
            return;
        };
        if let Some(look) = custom.corner() {
            self.draw_bar_part(scene, look, corner);
        } else {
            let corner = self.device_bar_rect(corner);
            scene.fill(Fill::NonZero, self.transform, Color::WHITE, None, &corner);
        }
    }

    fn draw_bar_part(&self, scene: &mut impl PaintScene, look: &BarLook, part: Rect) {
        let style = &look.style;
        let place = self.device_bar_rect(part);
        if place.width() <= 0.0
            || place.height() <= 0.0
            || style.get_inherited_box().visibility != Visibility::Visible
        {
            return;
        }
        let border = style.get_border();
        let line = |kind: BorderStyle, width: &BorderSideWidth| {
            if matches!(kind, BorderStyle::None | BorderStyle::Hidden) {
                0.0
            } else {
                width.0.to_f32_px()
            }
        };
        let css_px = |device: f64| (device / self.scale).to_f32().unwrap_or(0.0);
        let layout = Layout {
            size: taffy::Size {
                width: css_px(place.width()),
                height: css_px(place.height()),
            },
            border: taffy::Rect {
                left: line(border.border_left_style, &border.border_left_width),
                right: line(border.border_right_style, &border.border_right_width),
                top: line(border.border_top_style, &border.border_top_width),
                bottom: line(border.border_bottom_style, &border.border_bottom_width),
            },
            ..Layout::new()
        };
        let transform = self.transform.pre_translate(place.origin().to_vec2());
        let part = ElementCx {
            frame: create_css_rect(style, &layout, self.scale).on_pixels(pixel_phase(transform)),
            style: CxStyle::Owned(ServoArc::clone(style)),
            transform,
            ..*self
        };
        part.draw_outset_box_shadow(scene);
        part.draw_background_layers(scene, false, &look.background_images);
        part.draw_inset_box_shadow(scene);
        if !matches!(border.border_image_source, GenericImage::Url(_)) {
            part.draw_border(scene, false);
        }
        part.draw_outline(scene);
    }

    fn bar_exceeds_scrollport(&self, bar: &ClassicScrollbar) -> bool {
        let layout = self.node.final_layout();
        let inner_width = f64::from(layout.size.width - layout.border.left - layout.border.right);
        let inner_height = f64::from(layout.size.height - layout.border.top - layout.border.bottom);
        match bar.axis {
            AbsoluteAxis::Vertical => inner_width < bar.bar.width(),
            AbsoluteAxis::Horizontal => inner_height < bar.bar.height(),
        }
    }

    fn scrollbar_palette(&self) -> Palette {
        match self.node.scrollbar_color() {
            ScrollbarColor::Colors { thumb, track } => {
                let thumb = thumb.as_srgb_color();
                Palette {
                    track: track.as_srgb_color(),
                    thumb,
                    lit_thumb: lit_author_thumb(thumb),
                }
            }
            ScrollbarColor::Auto if self.dark_controls() => Palette {
                track: Color::from_rgb8(44, 44, 44),
                thumb: Color::from_rgb8(159, 159, 159),
                lit_thumb: Color::from_rgb8(209, 209, 209),
            },
            ScrollbarColor::Auto => Palette {
                track: Color::from_rgb8(252, 252, 252),
                thumb: Color::from_rgb8(139, 139, 139),
                lit_thumb: Color::from_rgb8(99, 99, 99),
            },
        }
    }

    fn device_bar_offset(&self) -> Vec2 {
        if self.scrolls_viewport() {
            return Vec2::ZERO;
        }
        let border = self.node.final_layout().border;
        let padding_box = self.frame.padding_box;
        Vec2::new(
            padding_box.x0 - f64::from(border.left) * self.scale,
            padding_box.y0 - f64::from(border.top) * self.scale,
        )
    }

    fn device_bar_rect(&self, rect: Rect) -> Rect {
        let rect = rect.scale_from_origin(self.scale) + self.device_bar_offset();
        Rect::new(
            rect.x0.round(),
            rect.y0.round(),
            rect.x1.round(),
            rect.y1.round(),
        )
    }

    fn draw_classic_scrollbar(
        &self,
        scene: &mut impl PaintScene,
        bar: &ClassicScrollbar,
        palette: &Palette,
    ) {
        let lit_part = |part: ScrollbarPart| {
            let this = Some(ScrollbarRef {
                node_id: self.node.id,
                axis: bar.axis,
                part,
            });
            self.context.hovered_scrollbar == this || self.context.scrollbar_drag_target == this
        };
        let color_of = |part: ScrollbarPart| {
            if lit_part(part) {
                palette.lit_thumb
            } else {
                palette.thumb
            }
        };
        let track = self.device_bar_rect(bar.bar);
        if track.width() <= 0.0 || track.height() <= 0.0 {
            return;
        }
        scene.fill(Fill::NonZero, self.transform, palette.track, None, &track);
        if let Some(thumb) = bar.thumb {
            let thumb = self.device_bar_rect(thumb);
            let radius = thumb.width().min(thumb.height()) / 2.0;
            scene.fill(
                Fill::NonZero,
                self.transform,
                color_of(ScrollbarPart::Thumb),
                None,
                &thumb.to_rounded_rect(radius),
            );
        }
        let full_button = if bar.is_thin { 12.0 } else { 18.0 };
        if bar.button_length() < full_button / 2.0 {
            return;
        }
        let offset = self.device_bar_offset();
        for (is_at_end, part) in [
            (false, ScrollbarPart::StartButton),
            (true, ScrollbarPart::EndButton),
        ] {
            let path = arrow_path(bar.arrow(is_at_end, self.scale), self.scale, offset);
            scene.fill(Fill::NonZero, self.transform, color_of(part), None, &path);
        }
    }
}

fn lit_author_thumb(thumb: Color) -> Color {
    let lit = crate::color::blend_for_contrast(thumb, HOVER_CONTRAST);
    if lit.components[3] > 0.0 {
        lit.with_alpha(1.0)
    } else {
        lit
    }
}

fn arrow_path(arrow: ScrollbarArrow, scale: f64, offset: Vec2) -> BezPath {
    let points = arrow
        .points
        .map(|point| Point::new(point.x * scale, point.y * scale) + offset);
    let radius = arrow.rounding * scale;
    let centre = points[0].to_vec2() + points[1].to_vec2() + points[2].to_vec2();
    let centre = (centre / 3.0).to_point();
    let outward = |from: Point, to: Point| {
        let along = (to - from).normalize();
        let normal = Vec2::new(along.y, -along.x);
        if normal.dot(from.midpoint(to) - centre) < 0.0 {
            -normal
        } else {
            normal
        }
    };
    let mut path = BezPath::new();
    for index in 0..points.len() {
        let before = points[(index + points.len() - 1) % points.len()];
        let here = points[index];
        let after = points[(index + 1) % points.len()];
        let enter = outward(before, here);
        let leave = outward(here, after);
        let start = here + enter * radius;
        if index == 0 {
            path.move_to(start);
        } else {
            path.line_to(start);
        }
        let mut sweep = leave.atan2() - enter.atan2();
        if sweep > std::f64::consts::PI {
            sweep -= std::f64::consts::TAU;
        } else if sweep < -std::f64::consts::PI {
            sweep += std::f64::consts::TAU;
        }
        let arc = Arc::new(here, (radius, radius), enter.atan2(), sweep, 0.0);
        arc.to_cubic_beziers(ARC_TOLERANCE, |first, second, end| {
            path.curve_to(first, second, end);
        });
    }
    path.close_path();
    path
}
