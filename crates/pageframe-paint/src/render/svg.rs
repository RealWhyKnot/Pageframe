use super::{Affine, ElementCx, PaintScene, Rect, svg_viewport_affine};
use crate::retained::rect_contains_rect;
use crate::sizing::compute_object_fit;
use kurbo::Vec2;
use num_traits::ToPrimitive as _;
use pageframe_dom::CopyStyleGetters as _;
use pageframe_dom::node::SvgImageData;
use peniko::Fill;
use style::dom::TElement as _;
use style::values::computed::{CSSPixelLength, Overflow};

pub(super) struct Viewport<'a> {
    image: &'a SvgImageData,
    transform: Affine,
    rect: Rect,
    clip: bool,
}
impl<'a> Viewport<'a> {
    pub(super) fn new(image: &'a SvgImageData, width: f32, height: f32, clip: bool) -> Self {
        let transform = svg_viewport_affine(image, width, height);
        let rect = Rect::new(0., 0., f64::from(width), f64::from(height));
        let ink = image.tree.root().abs_layer_bounding_box().map(|bounds| {
            Rect::new(
                f64::from(bounds.left()),
                f64::from(bounds.top()),
                f64::from(bounds.right()),
                f64::from(bounds.bottom()),
            )
        });
        let overflows =
            ink.is_some_and(|ink| !rect_contains_rect(rect, transform.transform_rect_bbox(ink)));
        Self {
            image,
            transform,
            rect,
            clip: clip && overflows,
        }
    }

    pub(super) fn paint(
        &self,
        cx: &ElementCx<'_, '_>,
        scene: &mut impl PaintScene,
        origin: Affine,
    ) {
        cx.context.layer_manager.maybe_with_clip_layer(
            scene,
            self.clip,
            Fill::NonZero,
            origin,
            &self.rect,
            |scene| {
                pageframe_render::render_svg_tree(scene, &self.image.tree, origin * self.transform);
            },
        );
    }
}

impl ElementCx<'_, '_> {
    pub(super) fn draw_svg(&self, scene: &mut impl PaintScene) {
        use style::properties::generated::longhands::object_fit::computed_value::T as ObjectFit;

        let Some(svg) = self.svg else {
            return;
        };

        let width = self.frame.content_box.width().to_f32().unwrap_or(0.0);
        let height = self.frame.content_box.height().to_f32().unwrap_or(0.0);
        let svg_size = svg.tree.size();

        let origin_x = self.frame.content_box.origin().x;
        let origin_y = self.frame.content_box.origin().y;

        let object_fit = match self.style.clone_object_fit() {
            ObjectFit::None | ObjectFit::ScaleDown
                if svg.intrinsic_width().is_none()
                    && svg.intrinsic_height().is_none()
                    && svg.viewbox_aspect_ratio().is_some() =>
            {
                ObjectFit::Contain
            }
            object_fit => object_fit,
        };
        let object_position = self.style.get_object_position();

        let container_size = taffy::Size { width, height };
        let object_size = taffy::Size {
            width: (f64::from(svg_size.width()) * self.scale)
                .to_f32()
                .unwrap_or(0.0),
            height: (f64::from(svg_size.height()) * self.scale)
                .to_f32()
                .unwrap_or(0.0),
        };
        let paint_size = compute_object_fit(container_size, Some(object_size), object_fit);

        let scale_f32 = self.scale.to_f32().unwrap_or(1.0);
        let x_offset = object_position
            .horizontal
            .resolve(CSSPixelLength::new(container_size.width - paint_size.width) / scale_f32)
            * scale_f32;
        let y_offset = object_position
            .vertical
            .resolve(CSSPixelLength::new(container_size.height - paint_size.height) / scale_f32)
            * scale_f32;
        let pos_x = origin_x + f64::from(x_offset.px());
        let pos_y = origin_y + f64::from(y_offset.px());

        let style = self.style.get_box();
        let clip = self.node.local_name() != "svg"
            || style.overflow_x != Overflow::Visible
            || style.overflow_y != Overflow::Visible;
        let viewport = Viewport::new(svg, paint_size.width, paint_size.height, clip);
        let origin = self.transform.pre_translate(Vec2 { x: pos_x, y: pos_y });
        self.with_replaced_content_clip(
            scene,
            container_size,
            paint_size,
            x_offset.px(),
            y_offset.px(),
            |scene| viewport.paint(self, scene, origin),
        );
    }
}
