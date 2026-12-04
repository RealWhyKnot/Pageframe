use crate::Node;
use kurbo::{Affine, BezPath, Point, Rect, Shape, SvgArc, Vec2};
use num_traits::ToPrimitive as _;
use pageframe_traits::node_id::NodeId;
use style::properties::ComputedValues;
use style::values::computed::basic_shape::{BasicShape, ClipPath};
use style::values::computed::{Angle, CSSPixelLength, LengthPercentage};
use style::values::generics::basic_shape::{
    ArcSize, ArcSweep, AxisEndPoint, CommandEndPoint, ControlPoint, ControlReference, FillRule,
    GenericBasicShape, GenericPathOrShapeFunction, GenericShapeCommand, GenericShapeRadius,
    ShapeBox, ShapeGeometryBox,
};
use style::values::generics::position::{GenericPosition, GenericPositionOrAuto};
use taffy::Layout;

pub struct ResolvedClipPath {
    pub path: BezPath,
    pub evenodd: bool,
}

impl ResolvedClipPath {
    #[must_use]
    pub fn contains(&self, point: Point) -> bool {
        let winding = self.path.winding(point);
        if self.evenodd {
            winding % 2 != 0
        } else {
            winding != 0
        }
    }
}

impl Node {
    pub fn clip_path(&self) -> Option<ResolvedClipPath> {
        self.clip_path_with(|id| self.node_with_id(id))
    }

    pub(crate) fn clip_path_with(
        &self,
        lookup: impl Fn(&str) -> Option<NodeId>,
    ) -> Option<ResolvedClipPath> {
        let style = self.primary_styles()?;
        if matches!(style.get_clip_path(), ClipPath::None) {
            return None;
        }
        let unsnapped = self.layout_data().unsnapped;
        let mut resolved = match style.get_clip_path() {
            ClipPath::None => return None,
            ClipPath::Url(url) => self.svg_clip(url, unsnapped.size, lookup)?,
            _ => {
                let mut layout = *self.final_layout();
                layout.size = unsnapped.size;
                layout.border = unsnapped.border;
                layout.padding = unsnapped.padding;
                ClipResolver {
                    style: &style,
                    layout: &layout,
                }
                .resolve()?
            }
        };
        resolved.path.apply_affine(Affine::translate((
            f64::from(unsnapped.offset.x),
            f64::from(unsnapped.offset.y),
        )));
        Some(resolved)
    }
}

struct ClipResolver<'a> {
    style: &'a ComputedValues,
    layout: &'a Layout,
}

impl ClipResolver<'_> {
    fn resolve(&self) -> Option<ResolvedClipPath> {
        let (path, evenodd) = match self.style.get_clip_path() {
            ClipPath::None | ClipPath::Url(_) => return None,
            ClipPath::Shape(shape, geometry_box) => {
                let reference = self.reference_box(*geometry_box);
                let evenodd = match &**shape {
                    GenericBasicShape::Polygon(poly) => poly.fill == FillRule::Evenodd,
                    GenericBasicShape::PathOrShape(GenericPathOrShapeFunction::Path(path)) => {
                        path.fill == FillRule::Evenodd
                    }
                    GenericBasicShape::PathOrShape(GenericPathOrShapeFunction::Shape(shape_fn)) => {
                        shape_fn.fill == FillRule::Evenodd
                    }
                    _ => false,
                };
                (Self::basic_shape_to_path(shape, reference)?, evenodd)
            }
            ClipPath::Box(geometry_box) => {
                let reference = self.reference_box(*geometry_box);
                let width = f64::from(self.layout.size.width);
                let height = f64::from(self.layout.size.height);
                let border = self.style.get_border();
                let mut radii = [
                    &border.border_top_left_radius,
                    &border.border_top_right_radius,
                    &border.border_bottom_right_radius,
                    &border.border_bottom_left_radius,
                ]
                .map(|rad| {
                    Vec2::new(
                        resolve_lp(&rad.0.width.0, width),
                        resolve_lp(&rad.0.height.0, height),
                    )
                });
                scale_radii(width, height, &mut radii);
                let right = width - reference.origin_x - reference.width;
                let bottom = height - reference.origin_y - reference.height;
                for (rad, inset) in radii.iter_mut().zip([
                    Vec2::new(reference.origin_x, reference.origin_y),
                    Vec2::new(right, reference.origin_y),
                    Vec2::new(right, bottom),
                    Vec2::new(reference.origin_x, bottom),
                ]) {
                    rad.x = (rad.x - inset.x).max(0.0);
                    rad.y = (rad.y - inset.y).max(0.0);
                }
                (rounded_rect(reference.into(), radii), false)
            }
        };
        Some(ResolvedClipPath { path, evenodd })
    }

    fn reference_box(&self, geometry_box: ShapeGeometryBox) -> ReferenceBox {
        let layout = self.layout;
        let (left, top, right, bottom) = match geometry_box {
            ShapeGeometryBox::ShapeBox(ShapeBox::PaddingBox) => (
                layout.border.left,
                layout.border.top,
                layout.border.right,
                layout.border.bottom,
            ),
            ShapeGeometryBox::FillBox | ShapeGeometryBox::ShapeBox(ShapeBox::ContentBox) => (
                layout.border.left + layout.padding.left,
                layout.border.top + layout.padding.top,
                layout.border.right + layout.padding.right,
                layout.border.bottom + layout.padding.bottom,
            ),
            _ => (0.0, 0.0, 0.0, 0.0),
        };
        ReferenceBox {
            origin_x: f64::from(left),
            origin_y: f64::from(top),
            width: f64::from((layout.size.width - left - right).max(0.0)),
            height: f64::from((layout.size.height - top - bottom).max(0.0)),
        }
    }

    fn basic_shape_to_path(shape: &BasicShape, reference_box: ReferenceBox) -> Option<BezPath> {
        let width = reference_box.width;
        let height = reference_box.height;
        let ox = reference_box.origin_x;
        let oy = reference_box.origin_y;

        match shape {
            GenericBasicShape::Circle(circle) => {
                let (cx, cy) = resolve_position(&circle.position, width, height, ox, oy);
                let radius = resolve_circle_radius(&circle.radius, width, height, cx - ox, cy - oy);
                Some(oval(Point::new(cx, cy), Vec2::new(radius, radius)))
            }
            GenericBasicShape::Ellipse(ellipse) => {
                let (cx, cy) = resolve_position(&ellipse.position, width, height, ox, oy);
                let rx = resolve_axis_radius(&ellipse.semiaxis_x, width, cx - ox);
                let ry = resolve_axis_radius(&ellipse.semiaxis_y, height, cy - oy);
                Some(oval(Point::new(cx, cy), Vec2::new(rx, ry)))
            }
            GenericBasicShape::Polygon(polygon) => {
                let mut path = BezPath::new();
                let coords = &polygon.coordinates;

                if coords.is_empty() {
                    return Some(BezPath::new());
                }

                for (idx, coord) in coords.iter().enumerate() {
                    let px = ox + resolve_lp(&coord.0, width);
                    let py = oy + resolve_lp(&coord.1, height);
                    if idx == 0 {
                        path.move_to(Point::new(px, py));
                    } else {
                        path.line_to(Point::new(px, py));
                    }
                }
                path.close_path();

                Some(path)
            }
            GenericBasicShape::Rect(inset_rect) => {
                let top = resolve_lp(&inset_rect.rect.0, height);
                let right = resolve_lp(&inset_rect.rect.1, width);
                let bottom = resolve_lp(&inset_rect.rect.2, height);
                let left = resolve_lp(&inset_rect.rect.3, width);

                let x0 = ox + left;
                let y0 = oy + top;
                let x1 = ox + width - right;
                let y1 = oy + height - bottom;

                if x1 <= x0 || y1 <= y0 {
                    return Some(BezPath::new());
                }

                let round = &inset_rect.round;
                let radii = [
                    &round.top_left,
                    &round.top_right,
                    &round.bottom_right,
                    &round.bottom_left,
                ]
                .map(|corner| {
                    Vec2::new(
                        resolve_lp(&corner.0.width.0, width),
                        resolve_lp(&corner.0.height.0, height),
                    )
                });
                Some(rounded_rect(Rect::new(x0, y0, x1, y1), radii))
            }
            GenericBasicShape::PathOrShape(path_or_shape) => match path_or_shape {
                GenericPathOrShapeFunction::Path(path) => svg_path_to_bezpath(
                    path.commands(),
                    |val| f64::from(*val),
                    |val| f64::from(*val),
                    |val| f64::from(*val),
                )
                .map(|mut bez| {
                    bez.apply_affine(kurbo::Affine::translate((ox, oy)));
                    bez
                }),
                GenericPathOrShapeFunction::Shape(shape) => svg_path_to_bezpath(
                    &shape.commands,
                    move |val: &LengthPercentage| resolve_lp(val, width),
                    move |val: &LengthPercentage| resolve_lp(val, height),
                    move |val: &Angle| f64::from(val.degrees()),
                )
                .map(|mut bez| {
                    bez.apply_affine(kurbo::Affine::translate((ox, oy)));
                    bez
                }),
            },
        }
    }
}

#[derive(Clone, Copy)]
struct ReferenceBox {
    origin_x: f64,
    origin_y: f64,
    width: f64,
    height: f64,
}

impl From<ReferenceBox> for kurbo::Rect {
    fn from(reference_box: ReferenceBox) -> Self {
        kurbo::Rect::new(
            reference_box.origin_x,
            reference_box.origin_y,
            reference_box.origin_x + reference_box.width,
            reference_box.origin_y + reference_box.height,
        )
    }
}

fn resolve_lp(lp: &LengthPercentage, basis: f64) -> f64 {
    let basis_css = CSSPixelLength::new(basis.to_f32().unwrap_or(0.0));
    f64::from(lp.resolve(basis_css).px())
}

fn resolve_position(
    position: &GenericPositionOrAuto<style::values::computed::Position>,
    width: f64,
    height: f64,
    ox: f64,
    oy: f64,
) -> (f64, f64) {
    match position {
        GenericPositionOrAuto::Auto => (ox + width / 2.0, oy + height / 2.0),
        GenericPositionOrAuto::Position(pos) => {
            let px = ox + resolve_lp(&pos.horizontal, width);
            let py = oy + resolve_lp(&pos.vertical, height);
            (px, py)
        }
    }
}

fn resolve_circle_radius(
    radius: &GenericShapeRadius<LengthPercentage>,
    primary_size: f64,
    secondary_size: f64,
    center_offset_primary: f64,
    center_offset_secondary: f64,
) -> f64 {
    match radius {
        GenericShapeRadius::Length(lp) => resolve_lp(
            &lp.0,
            primary_size.hypot(secondary_size) / std::f64::consts::SQRT_2,
        ),
        GenericShapeRadius::ClosestSide => center_offset_primary
            .abs()
            .min((primary_size - center_offset_primary).abs())
            .min(center_offset_secondary.abs())
            .min((secondary_size - center_offset_secondary).abs()),
        GenericShapeRadius::FarthestSide => center_offset_primary
            .max(primary_size - center_offset_primary)
            .max(center_offset_secondary)
            .max(secondary_size - center_offset_secondary),

        GenericShapeRadius::FarthestCorner => {
            let dp = center_offset_primary.max(primary_size - center_offset_primary);
            let ds = center_offset_secondary.max(secondary_size - center_offset_secondary);
            dp.hypot(ds)
        }
        GenericShapeRadius::ClosestCorner => {
            let dp = center_offset_primary
                .abs()
                .min((primary_size - center_offset_primary).abs());
            let ds = center_offset_secondary
                .abs()
                .min((secondary_size - center_offset_secondary).abs());
            dp.hypot(ds)
        }
    }
}

type GenericPathCommand<Angle, N> = GenericShapeCommand<Angle, N, GenericPosition<N, N>, N>;

fn svg_path_to_bezpath<Angle: Copy, N>(
    commands: &[GenericPathCommand<Angle, N>],
    resolve_x: impl Fn(&N) -> f64,
    resolve_y: impl Fn(&N) -> f64,
    resolve_angle: impl Fn(&Angle) -> f64,
) -> Option<BezPath> {
    if commands.is_empty() {
        return None;
    }

    let mut bez = BezPath::new();
    let mut cur = Point::ZERO;
    let mut subpath_start = cur;
    let mut last_control: Option<Point> = None;

    for cmd in commands {
        match &cmd {
            GenericShapeCommand::Close => {
                bez.close_path();
                cur = subpath_start;
                last_control = None;
            }
            GenericShapeCommand::Move { point } => {
                let pt = resolve_endpoint(point, cur, &resolve_x, &resolve_y);
                bez.move_to(pt);
                cur = pt;
                subpath_start = pt;
                last_control = None;
            }
            GenericShapeCommand::Line { point } => {
                let pt = resolve_endpoint(point, cur, &resolve_x, &resolve_y);
                bez.line_to(pt);
                cur = pt;
                last_control = None;
            }
            GenericShapeCommand::HLine { x: hx } => {
                cur.x = resolve_axis_endpoint(hx, cur.x, &resolve_x);
                bez.line_to(cur);
                last_control = None;
            }
            GenericShapeCommand::VLine { y: vy } => {
                cur.y = resolve_axis_endpoint(vy, cur.y, &resolve_y);
                bez.line_to(cur);
                last_control = None;
            }
            GenericShapeCommand::CubicCurve {
                point,
                control1,
                control2,
            } => {
                let pt = resolve_endpoint(point, cur, &resolve_x, &resolve_y);
                let c1 = resolve_control_point(control1, cur, pt, &resolve_x, &resolve_y);
                let c2 = resolve_control_point(control2, cur, pt, &resolve_x, &resolve_y);
                bez.curve_to(c1, c2, pt);
                last_control = Some(c2);
                cur = pt;
            }
            GenericShapeCommand::QuadCurve { point, control1 } => {
                let pt = resolve_endpoint(point, cur, &resolve_x, &resolve_y);
                let c1 = resolve_control_point(control1, cur, pt, &resolve_x, &resolve_y);
                bez.quad_to(c1, pt);
                last_control = Some(c1);
                cur = pt;
            }
            GenericShapeCommand::SmoothCubic { point, control2 } => {
                let pt = resolve_endpoint(point, cur, &resolve_x, &resolve_y);
                let c2 = resolve_control_point(control2, cur, pt, &resolve_x, &resolve_y);
                let c1 = reflect_point(last_control, cur);
                bez.curve_to(c1, c2, pt);
                last_control = Some(c2);
                cur = pt;
            }
            GenericShapeCommand::SmoothQuad { point } => {
                let pt = resolve_endpoint(point, cur, &resolve_x, &resolve_y);
                let c1 = reflect_point(last_control, cur);
                bez.quad_to(c1, pt);
                last_control = Some(c1);
                cur = pt;
            }
            GenericShapeCommand::Arc {
                point,
                radii,
                arc_sweep,
                arc_size,
                rotate,
            } => {
                let pt = resolve_endpoint(point, cur, &resolve_x, &resolve_y);
                let arc_radii = Vec2 {
                    x: resolve_x(&radii.rx),
                    y: resolve_y(radii.ry.as_ref().unwrap_or(&radii.rx)),
                };
                append_svg_arc(
                    &mut bez,
                    cur,
                    pt,
                    arc_radii,
                    resolve_angle(rotate),
                    *arc_size,
                    *arc_sweep,
                )?;
                last_control = None;
                cur = pt;
            }
        }
    }

    Some(bez)
}

fn append_svg_arc(
    bez: &mut BezPath,
    from: Point,
    to: Point,
    radii: Vec2,
    x_rotation: f64,
    arc_size: ArcSize,
    arc_sweep: ArcSweep,
) -> Option<()> {
    let svg_arc = SvgArc {
        from,
        to,
        radii,
        x_rotation,
        large_arc: matches!(arc_size, ArcSize::Large),
        sweep: matches!(arc_sweep, ArcSweep::Ccw),
    };
    let arc = kurbo::Arc::from_svg_arc(&svg_arc)?;
    for el in arc.append_iter(0.1) {
        bez.push(el);
    }
    Some(())
}

fn resolve_endpoint<N>(
    endpoint: &CommandEndPoint<GenericPosition<N, N>, N>,
    cur: Point,
    resolve_x: impl Fn(&N) -> f64,
    resolve_y: impl Fn(&N) -> f64,
) -> Point {
    match endpoint {
        CommandEndPoint::ToPosition(pos) => {
            Point::new(resolve_x(&pos.horizontal), resolve_y(&pos.vertical))
        }
        CommandEndPoint::ByCoordinate(coord) => {
            Point::new(cur.x + resolve_x(&coord.x), cur.y + resolve_y(&coord.y))
        }
    }
}

fn resolve_control_point<N>(
    control_point: &ControlPoint<GenericPosition<N, N>, N>,
    cur: Point,
    end: Point,
    resolve_x: impl Fn(&N) -> f64,
    resolve_y: impl Fn(&N) -> f64,
) -> Point {
    match control_point {
        ControlPoint::Absolute(pos) => {
            Point::new(resolve_x(&pos.horizontal), resolve_y(&pos.vertical))
        }
        ControlPoint::Relative(rel) => {
            let base = match rel.reference {
                ControlReference::Start => cur,
                ControlReference::End => end,
                ControlReference::Origin => Point::ZERO,
            };
            Point::new(
                base.x + resolve_x(&rel.coord.x),
                base.y + resolve_y(&rel.coord.y),
            )
        }
    }
}

fn reflect_point(last_control: Option<Point>, cur: Point) -> Point {
    match last_control {
        Some(ctrl) => Point::new(2.0 * cur.x - ctrl.x, 2.0 * cur.y - ctrl.y),
        None => cur,
    }
}

fn resolve_axis_endpoint<N>(
    endpoint: &AxisEndPoint<N, N>,
    cur_val: f64,
    resolve: impl Fn(&N) -> f64,
) -> f64 {
    match endpoint {
        AxisEndPoint::ToPosition(pos) => resolve(pos),
        AxisEndPoint::ByCoordinate(val) => cur_val + resolve(val),
    }
}

fn resolve_axis_radius(
    radius: &GenericShapeRadius<LengthPercentage>,
    size: f64,
    center: f64,
) -> f64 {
    match radius {
        GenericShapeRadius::Length(lp) => resolve_lp(&lp.0, size),
        GenericShapeRadius::ClosestSide | GenericShapeRadius::ClosestCorner => {
            center.abs().min((size - center).abs())
        }
        GenericShapeRadius::FarthestSide | GenericShapeRadius::FarthestCorner => {
            center.abs().max((size - center).abs())
        }
    }
}

fn scale_radii(width: f64, height: f64, radii: &mut [Vec2; 4]) {
    let factor = (width / (radii[0].x + radii[1].x))
        .min(width / (radii[3].x + radii[2].x))
        .min(height / (radii[0].y + radii[3].y))
        .min(height / (radii[1].y + radii[2].y))
        .min(1.0);
    if factor < 1.0 {
        for radius in radii {
            *radius *= factor;
        }
    }
}

fn oval(center: Point, radii: Vec2) -> BezPath {
    let rect = Rect::from_center_size(center, (radii * 2.0).to_size());
    rounded_rect(rect, [radii; 4])
}

pub(crate) fn rounded_rect(rect: Rect, mut radii: [Vec2; 4]) -> BezPath {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return BezPath::new();
    }
    scale_radii(rect.width(), rect.height(), &mut radii);
    for radius in &mut radii {
        if radius.x == 0.0 || radius.y == 0.0 {
            *radius = Vec2::ZERO;
        }
    }
    let Rect { x0, y0, x1, y1 } = rect;
    let kappa = 0.552_284_749_830_793_6;
    let mut path = BezPath::new();
    path.move_to((x0 + radii[0].x, y0));
    path.line_to((x1 - radii[1].x, y0));
    path.curve_to(
        (x1 - radii[1].x * (1.0 - kappa), y0),
        (x1, y0 + radii[1].y * (1.0 - kappa)),
        (x1, y0 + radii[1].y),
    );
    path.line_to((x1, y1 - radii[2].y));
    path.curve_to(
        (x1, y1 - radii[2].y * (1.0 - kappa)),
        (x1 - radii[2].x * (1.0 - kappa), y1),
        (x1 - radii[2].x, y1),
    );
    path.line_to((x0 + radii[3].x, y1));
    path.curve_to(
        (x0 + radii[3].x * (1.0 - kappa), y1),
        (x0, y1 - radii[3].y * (1.0 - kappa)),
        (x0, y1 - radii[3].y),
    );
    path.line_to((x0, y0 + radii[0].y));
    path.curve_to(
        (x0, y0 + radii[0].y * (1.0 - kappa)),
        (x0 + radii[0].x * (1.0 - kappa), y0),
        (x0 + radii[0].x, y0),
    );
    path.close_path();
    path
}
