use kurbo::{Arc, BezPath, Insets, PathEl, Point, Rect, Shape as _, Vec2};
use std::{f64::consts::FRAC_PI_2, f64::consts::PI};

use super::box_path::BoxPath;
use super::corner::arc_points;
use super::non_uniform_radii::NonUniformRoundedRectRadii;
use super::{Corner, CssBoxKind, Direction, Edge, EdgeEnd, add_insets, get_corner_insets};

const ROUNDED_PATH_CAPACITY: usize = 32;

/// There are several nested boxes at play here:
/// We have 4 boxes, 4 corners, and clockwise/anticlockwise for a total of 16 different options
///
/// ```a
///    *--------------------------------------------------------*
///    |                         Outline                        |
///    |    *----------------------------------------------*    |  <--- CssBox::BorderBox
///    |    |                    Border                    |    |
///    |    |    *------------------------------------*    |    |  <--- CssBox::PaddingBox
///    |    |    |               Padding              |    |    |
///    |    |    |    *--------------------------*    |    |    |  <--- CssBox::ContentBox
///    |    |    |    |          Content         |    |    |    |
///    |    |    |    |                          |    |    |    |
///    |    |    |    |                          |    |    |    |
///    |    |    |    |                          |    |    |    |
///    |    |    |    *--------------------------*    |    |    |
///    |    |    |                                    |    |    |
///    |    |    *------------------------------------*    |    |
///    |    |                                              |    |
///    |    *----------------------------------------------*    |
///    |                                                        |
///    *--------------------------------------------------------*
/// ```
///
#[derive(Debug, Clone)]
pub(crate) struct CssBox {
    pub(crate) border_box: Rect,
    pub(crate) padding_box: Rect,
    pub(crate) content_box: Rect,

    pub(crate) padding_width: Insets,
    pub(crate) border_width: Insets,
    pub(crate) outline_width: f64,

    pub(crate) border_radii: NonUniformRoundedRectRadii,
    pub(crate) pixel_phase: Option<f64>,
}

impl CssBox {
    pub(crate) fn new(
        border_box: Rect,
        border: Insets,
        padding: Insets,
        outline_width: f64,
        mut border_radii: NonUniformRoundedRectRadii,
    ) -> Self {
        let padding_box = border_box - border;
        let content_box = padding_box - padding;

        // Correct the border radii if they are too big if two border radii would intersect, then we need to shrink
        // ALL border radii by the same factor such that they do not
        let has_radii = border_radii.top_left.x > 0.0
            || border_radii.top_left.y > 0.0
            || border_radii.top_right.x > 0.0
            || border_radii.top_right.y > 0.0
            || border_radii.bottom_right.x > 0.0
            || border_radii.bottom_right.y > 0.0
            || border_radii.bottom_left.x > 0.0
            || border_radii.bottom_left.y > 0.0;
        if has_radii {
            let top_overlap_factor =
                border_box.width() / (border_radii.top_left.x + border_radii.top_right.x);
            let bottom_overlap_factor =
                border_box.width() / (border_radii.bottom_left.x + border_radii.bottom_right.x);
            let left_overlap_factor =
                border_box.height() / (border_radii.top_left.y + border_radii.bottom_left.y);
            let right_overlap_factor =
                border_box.height() / (border_radii.top_right.y + border_radii.bottom_right.y);

            let min_factor = top_overlap_factor
                .min(bottom_overlap_factor)
                .min(left_overlap_factor)
                .min(right_overlap_factor)
                .min(1.0);
            if min_factor < 1.0 {
                border_radii *= min_factor;
            }
        }

        Self {
            padding_box,
            border_box,
            content_box,
            outline_width,
            padding_width: padding,
            border_width: border,
            border_radii,
            pixel_phase: None,
        }
    }

    pub(crate) fn on_pixels(mut self, phase: Option<f64>) -> Self {
        self.pixel_phase = phase;
        self
    }

    pub(crate) fn outset_border_box(&self, by: f64) -> CssBox {
        self.outset(self.border_box, self.border_radii, by, grown_radius)
    }

    pub(crate) fn outset_padding_box(&self, by: f64) -> CssBox {
        let inner = |radius: Vec2, corner: Corner| {
            rounded_or_sharp(radius - get_corner_insets(self.border_width, corner))
        };
        let radii = NonUniformRoundedRectRadii {
            top_left: inner(self.border_radii.top_left, Corner::TopLeft),
            top_right: inner(self.border_radii.top_right, Corner::TopRight),
            bottom_right: inner(self.border_radii.bottom_right, Corner::BottomRight),
            bottom_left: inner(self.border_radii.bottom_left, Corner::BottomLeft),
        };
        self.outset(self.padding_box, radii, by, grown_radius)
    }

    fn outset(
        &self,
        rect: Rect,
        radii: NonUniformRoundedRectRadii,
        by: f64,
        rule: fn(f64, f64) -> f64,
    ) -> CssBox {
        let grow =
            |radius: Vec2| rounded_or_sharp(Vec2::new(rule(radius.x, by), rule(radius.y, by)));
        let radii = NonUniformRoundedRectRadii {
            top_left: grow(radii.top_left),
            top_right: grow(radii.top_right),
            bottom_right: grow(radii.bottom_right),
            bottom_left: grow(radii.bottom_left),
        };
        let width = (rect.width() + 2.0 * by).max(0.0);
        let height = (rect.height() + 2.0 * by).max(0.0);
        let grown = Rect::from_center_size(rect.center(), (width, height));
        CssBox::new(grown, Insets::ZERO, Insets::ZERO, 0.0, radii).on_pixels(self.pixel_phase)
    }

    fn add_arc(&self, path: &mut BezPath, arc: Arc) {
        match self.pixel_phase {
            Some(phase) => {
                for point in arc_points(&arc, phase) {
                    path.insert_point(point);
                }
            }
            None => path.insert_arc(arc),
        }
    }

    /// Construct a `BezPath` representing one edge of a box's border.
    /// Takes into account border-radius and the possibility that the edges
    /// are different colors.
    ///
    /// Will construct the border by:
    /// - drawing an inner arc
    /// - jumping to an outer arc
    /// - jumping to the next outer arc (completing the edge with the previous)
    /// - drawing an inner arc
    pub(crate) fn border_edge_shape(&self, edge: Edge) -> BezPath {
        self.border_edge_shape_with_ends(edge, [EdgeEnd::Mitered; 2])
    }

    pub(crate) fn border_edge_shape_with_ends(&self, edge: Edge, ends: [EdgeEnd; 2]) -> BezPath {
        use {
            Corner::{BottomLeft, BottomRight, TopLeft, TopRight},
            CssBoxKind::{BorderBox, PaddingBox},
            Direction::{Anticlockwise, Clockwise},
            Edge::{Bottom, Left, Right, Top},
        };

        let mut path = BezPath::new();

        let (c0, c1) = match edge {
            Top => (TopLeft, TopRight),
            Right => (TopRight, BottomRight),
            Bottom => (BottomRight, BottomLeft),
            Left => (BottomLeft, TopLeft),
        };

        // 1. First corner
        // if the radius is bigger than the border, we need to draw the inner arc to fill in the gap
        if self.is_sharp(c0, BorderBox) {
            let (inner, outer) = self.edge_corner(c0, edge, ends[0]);
            path.move_to(inner);
            path.line_to(outer);
        } else {
            if self.corner_needs_infill(c0) {
                self.add_arc(
                    &mut path,
                    self.partial_corner_arc(c0, PaddingBox, edge, Anticlockwise),
                );
            } else {
                path.move_to(self.corner(c0, PaddingBox));
            }
            self.add_arc(
                &mut path,
                self.partial_corner_arc(c0, BorderBox, edge, Clockwise),
            );
        }

        // 2. Second corner
        if self.is_sharp(c1, BorderBox) {
            let (inner, outer) = self.edge_corner(c1, edge, ends[1]);
            path.line_to(outer);
            path.line_to(inner);
        } else {
            self.add_arc(
                &mut path,
                self.partial_corner_arc(c1, BorderBox, edge, Clockwise),
            );
            if self.corner_needs_infill(c1) {
                self.add_arc(
                    &mut path,
                    self.partial_corner_arc(c1, PaddingBox, edge, Anticlockwise),
                );
            } else {
                path.line_to(self.corner(c1, PaddingBox));
            }
        }

        path
    }

    fn edge_corner(&self, corner: Corner, edge: Edge, end: EdgeEnd) -> (Point, Point) {
        let inner = self.corner(corner, CssBoxKind::PaddingBox);
        let outer = self.corner(corner, CssBoxKind::BorderBox);
        let horizontal = matches!(edge, Edge::Top | Edge::Bottom);
        match (end, horizontal) {
            (EdgeEnd::Mitered, _) => (inner, outer),
            (EdgeEnd::Full, true) => (Point::new(outer.x, inner.y), outer),
            (EdgeEnd::Full, false) => (Point::new(inner.x, outer.y), outer),
            (EdgeEnd::Butt, true) => (inner, Point::new(inner.x, outer.y)),
            (EdgeEnd::Butt, false) => (inner, Point::new(outer.x, inner.y)),
        }
    }

    /// Whether any corner of this box has a non-zero border radius.
    pub(crate) fn has_border_radius(&self) -> bool {
        let radii = &self.border_radii;
        [
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        ]
        .iter()
        .any(|radius| radius.x > 0.0 || radius.y > 0.0)
    }

    /// Construct a new [`CssBox`] representing a "slice" of this box's border,
    /// running from `start_frac` to `end_frac` of the border width (measured as
    /// a fraction from the outer border-box edge inwards).
    ///
    /// The returned box's border region is exactly the requested slice, so
    /// [`CssBox::border_edge_shape`] can then be used to render it. This is used
    /// to draw the two lines of a `double` border.
    pub(crate) fn border_slice(&self, start_frac: f64, end_frac: f64) -> CssBox {
        let scale_insets = |frac: f64| Insets {
            x0: self.border_width.x0 * frac,
            y0: self.border_width.y0 * frac,
            x1: self.border_width.x1 * frac,
            y1: self.border_width.y1 * frac,
        };
        self.border_slice_between(scale_insets(start_frac), scale_insets(end_frac))
    }

    pub(crate) fn double_stripes(&self) -> [CssBox; 2] {
        let rounded = |part: f64| Insets {
            x0: (self.border_width.x0 * part)
                .round()
                .min(self.border_width.x0),
            y0: (self.border_width.y0 * part)
                .round()
                .min(self.border_width.y0),
            x1: (self.border_width.x1 * part)
                .round()
                .min(self.border_width.x1),
            y1: (self.border_width.y1 * part)
                .round()
                .min(self.border_width.y1),
        };
        [
            self.border_slice_between(Insets::ZERO, rounded(1.0 / 3.0)),
            self.border_slice_between(rounded(2.0 / 3.0), self.border_width),
        ]
    }

    pub(crate) fn groove_halves(&self, edge: Edge) -> [CssBox; 2] {
        let split = |width: f64, round: fn(f64) -> f64| {
            if width.fract() == 0.0 {
                round(width / 2.0)
            } else {
                width / 2.0
            }
        };
        let widths = self.border_width;
        let half = if self.has_border_radius() {
            Insets {
                x0: split(widths.x0, f64::floor),
                y0: split(widths.y0, f64::floor),
                x1: split(widths.x1, f64::floor),
                y1: split(widths.y1, f64::floor),
            }
        } else {
            let (width, round): (f64, fn(f64) -> f64) = match edge {
                Edge::Top => (widths.y0, f64::ceil),
                Edge::Left => (widths.x0, f64::ceil),
                Edge::Bottom => (widths.y1, f64::floor),
                Edge::Right => (widths.x1, f64::floor),
            };
            let ratio = split(width, round) / width;
            Insets {
                x0: widths.x0 * ratio,
                y0: widths.y0 * ratio,
                x1: widths.x1 * ratio,
                y1: widths.y1 * ratio,
            }
        };
        [
            self.border_slice_between(Insets::ZERO, half),
            self.border_slice_between(half, self.border_width),
        ]
    }

    fn border_slice_between(&self, start_insets: Insets, end_insets: Insets) -> CssBox {
        use Corner::{BottomLeft, BottomRight, TopLeft, TopRight};

        let slice_border = Insets {
            x0: end_insets.x0 - start_insets.x0,
            y0: end_insets.y0 - start_insets.y0,
            x1: end_insets.x1 - start_insets.x1,
            y1: end_insets.y1 - start_insets.y1,
        };

        // Move the outer edge of the box inwards to the start of the slice.
        let slice_border_box = self.border_box - start_insets;

        // Border radii shrink as we move inwards through the border, matching the
        // model used when computing inner (padding/content) box radii.
        let reduce = |radius: Vec2, corner: Corner| {
            let inset = get_corner_insets(start_insets, corner);
            Vec2 {
                x: (radius.x - inset.x).max(0.0),
                y: (radius.y - inset.y).max(0.0),
            }
        };
        let slice_radii = NonUniformRoundedRectRadii {
            top_left: reduce(self.border_radii.top_left, TopLeft),
            top_right: reduce(self.border_radii.top_right, TopRight),
            bottom_right: reduce(self.border_radii.bottom_right, BottomRight),
            bottom_left: reduce(self.border_radii.bottom_left, BottomLeft),
        };

        CssBox::new(
            slice_border_box,
            slice_border,
            Insets::ZERO,
            0.0,
            slice_radii,
        )
        .on_pixels(self.pixel_phase)
    }

    /// Construct a bezpath drawing the outline
    pub(crate) fn outline(&self, offset: f64) -> BezPath {
        let deepest = -self.border_box.width().min(self.border_box.height()) / 2.0;
        if offset <= deepest {
            return BezPath::new();
        }
        let ring = |by: f64| {
            self.outset(self.border_box, self.border_radii, by, moved_radius)
                .border_box_path()
        };
        let mut path = ring(offset + self.outline_width);
        path.extend(ring(offset));
        path
    }

    pub(crate) fn outline_frame(&self, offset: f64) -> Option<CssBox> {
        let deepest = -self.border_box.width().min(self.border_box.height()) / 2.0;
        if offset <= deepest {
            return None;
        }
        let outer = self.outset(
            self.border_box,
            self.border_radii,
            offset + self.outline_width,
            moved_radius,
        );
        let frame = CssBox::new(
            outer.border_box,
            Insets::uniform(self.outline_width),
            Insets::ZERO,
            0.0,
            outer.border_radii,
        );
        Some(frame.on_pixels(self.pixel_phase))
    }

    /// Construct a bezpath drawing the frame border
    pub(crate) fn border_box_path(&self) -> BezPath {
        let mut path = BezPath::with_capacity(ROUNDED_PATH_CAPACITY);
        self.shape(&mut path, CssBoxKind::BorderBox, Direction::Clockwise);
        path
    }

    /// Construct a bezpath drawing the frame padding
    pub(crate) fn padding_box_path(&self) -> BezPath {
        let mut path = BezPath::with_capacity(ROUNDED_PATH_CAPACITY);
        self.shape(&mut path, CssBoxKind::PaddingBox, Direction::Clockwise);
        path
    }

    pub(crate) fn border_box_shape(&self) -> BoxPath {
        self.box_shape(CssBoxKind::BorderBox)
    }

    pub(crate) fn padding_box_shape(&self) -> BoxPath {
        self.box_shape(CssBoxKind::PaddingBox)
    }

    pub(crate) fn content_box_shape(&self) -> BoxPath {
        self.box_shape(CssBoxKind::ContentBox)
    }

    fn box_shape(&self, kind: CssBoxKind) -> BoxPath {
        use Corner::{BottomLeft, BottomRight, TopLeft, TopRight};

        let all_sharp = [TopLeft, TopRight, BottomRight, BottomLeft]
            .into_iter()
            .all(|corner| self.is_sharp(corner, kind));
        if !all_sharp {
            let mut path = BezPath::with_capacity(ROUNDED_PATH_CAPACITY);
            self.shape(&mut path, kind, Direction::Clockwise);
            return BoxPath::Curved(path);
        }
        BoxPath::Open(match kind {
            CssBoxKind::BorderBox => self.border_box,
            CssBoxKind::PaddingBox => self.padding_box,
            CssBoxKind::ContentBox => self.content_box,
        })
    }

    pub(crate) fn text_input_clip_rect(&self) -> Rect {
        Rect::new(
            self.content_box.x0,
            self.padding_box.y0,
            self.content_box.x1,
            self.padding_box.y1,
        )
    }

    /// Whether the border box is a full ellipse (which includes a circle): every
    /// corner radius equals half the box in that axis, i.e. `border-radius: 50%`.
    /// Such a border is a single continuous curve with no straight edges; it is best
    /// drawn as a stroked ellipse rather than a filled two-contour annulus
    /// (see `draw_border`), which otherwise leaves seam notches on a thin ring where
    /// the quarter-arcs meet. Circles are already covered by the stroked-rounded-rect
    /// path (see [`Self::is_uniform_corner_border`]); this catches the true ellipses
    /// (unequal axes) that a rounded rect can't represent.
    pub(crate) fn is_elliptical_border(&self) -> bool {
        let (rx, ry) = (
            self.border_box.width() / 2.0,
            self.border_box.height() / 2.0,
        );
        let is_half = |corner: Vec2| (corner.x - rx).abs() < 0.01 && (corner.y - ry).abs() < 0.01;
        let radii = &self.border_radii;
        is_half(radii.top_left)
            && is_half(radii.top_right)
            && is_half(radii.bottom_right)
            && is_half(radii.bottom_left)
    }

    /// Whether every corner has an equal x and y radius, i.e. each corner is a
    /// circular (not elliptical) arc. Corners may still differ from one another, so
    /// this also covers plain rectangles (radius 0) and ordinary rounded rectangles,
    /// not just circles. Such a border can be drawn as a single stroked
    /// `kurbo::RoundedRect` rather than the filled per-edge annulus in
    /// `draw_border` — simpler and faster, since it avoids building and filling a
    /// separate path per edge. (`draw_border` additionally requires uniform border
    /// width/color and each radius to be 0 or ≥ the border width for the stroke to
    /// reproduce the CSS shape exactly.)
    pub(crate) fn is_uniform_corner_border(&self) -> bool {
        let is_circular = |corner: Vec2| (corner.x - corner.y).abs() < 0.01;
        let radii = &self.border_radii;
        is_circular(radii.top_left)
            && is_circular(radii.top_right)
            && is_circular(radii.bottom_right)
            && is_circular(radii.bottom_left)
    }

    fn shape(&self, path: &mut BezPath, line: CssBoxKind, direction: Direction) {
        use Corner::{BottomLeft, BottomRight, TopLeft, TopRight};

        let route = match direction {
            Direction::Clockwise => [TopLeft, TopRight, BottomRight, BottomLeft],
            Direction::Anticlockwise => [TopLeft, BottomLeft, BottomRight, TopRight],
        };

        for corner in route {
            if self.is_sharp(corner, line) {
                path.insert_point(self.corner(corner, line));
            } else {
                self.add_arc(path, self.corner_arc(corner, line, direction));
            }
        }
    }

    /// Construct a bezpath drawing the frame
    pub(crate) fn shadow_clip(&self, shadow_rect: Rect) -> BezPath {
        let mut path = BezPath::new();
        self.shadow_clip_shape(&mut path, shadow_rect);
        path
    }

    fn shadow_clip_shape(&self, path: &mut BezPath, shadow_rect: Rect) {
        use Corner::{BottomLeft, BottomRight, TopLeft, TopRight};

        for corner in [TopLeft, TopRight, BottomRight, BottomLeft] {
            path.insert_point(Self::shadow_clip_corner(corner, shadow_rect));
        }

        if self.is_sharp(TopLeft, CssBoxKind::BorderBox) {
            path.move_to(self.corner(TopLeft, CssBoxKind::BorderBox));
        } else {
            const TOLERANCE: f64 = 0.1;
            let arc = self.corner_arc(TopLeft, CssBoxKind::BorderBox, Direction::Anticlockwise);
            match self.pixel_phase {
                Some(phase) => {
                    for (index, point) in arc_points(&arc, phase).into_iter().enumerate() {
                        if index == 0 {
                            path.move_to(point);
                        } else {
                            path.line_to(point);
                        }
                    }
                }
                None => path.extend(arc.path_elements(TOLERANCE)),
            }
        }

        for corner in [/*TopLeft, */ BottomLeft, BottomRight, TopRight] {
            if self.is_sharp(corner, CssBoxKind::BorderBox) {
                path.insert_point(self.corner(corner, CssBoxKind::BorderBox));
            } else {
                self.add_arc(
                    path,
                    self.corner_arc(corner, CssBoxKind::BorderBox, Direction::Anticlockwise),
                );
            }
        }
    }

    fn corner(&self, corner: Corner, css_box: CssBoxKind) -> Point {
        let Rect { x0, y0, x1, y1 } = match css_box {
            CssBoxKind::BorderBox => self.border_box,
            CssBoxKind::PaddingBox => self.padding_box,
            CssBoxKind::ContentBox => self.content_box,
        };
        match corner {
            Corner::TopLeft => Point { x: x0, y: y0 },
            Corner::TopRight => Point { x: x1, y: y0 },
            Corner::BottomLeft => Point { x: x0, y: y1 },
            Corner::BottomRight => Point { x: x1, y: y1 },
        }
    }

    fn shadow_clip_corner(corner: Corner, shadow_rect: Rect) -> Point {
        let (coord_x, coord_y) = match corner {
            Corner::TopLeft => (shadow_rect.x0, shadow_rect.y0),
            Corner::TopRight => (shadow_rect.x1, shadow_rect.y0),
            Corner::BottomRight => (shadow_rect.x1, shadow_rect.y1),
            Corner::BottomLeft => (shadow_rect.x0, shadow_rect.y1),
        };

        Point::new(coord_x, coord_y)
    }

    /// Check if the corner width is smaller than the radius.
    /// If it is, we need to fill in the gap with an arc
    fn corner_needs_infill(&self, corner: Corner) -> bool {
        match corner {
            Corner::TopLeft => {
                self.border_radii.top_left.x > self.border_width.x0
                    && self.border_radii.top_left.y > self.border_width.y0
            }
            Corner::TopRight => {
                self.border_radii.top_right.x > self.border_width.x1
                    && self.border_radii.top_right.y > self.border_width.y0
            }
            Corner::BottomRight => {
                self.border_radii.bottom_right.x > self.border_width.x1
                    && self.border_radii.bottom_right.y > self.border_width.y1
            }
            Corner::BottomLeft => {
                self.border_radii.bottom_left.x > self.border_width.x0
                    && self.border_radii.bottom_left.y > self.border_width.y1
            }
        }
    }

    /// Get the complete arc for a corner, skipping the need for splitting the arc into pieces
    fn corner_arc(&self, corner: Corner, css_box: CssBoxKind, direction: Direction) -> Arc {
        let (center, radii) = self.ellipse(corner, css_box);

        // Sweep clockwise for outer arcs, counter clockwise for inner arcs
        let sweep_direction = match direction {
            Direction::Anticlockwise => -1.0,
            Direction::Clockwise => 1.0,
        };

        let offset = match corner {
            Corner::TopLeft => -FRAC_PI_2,
            Corner::TopRight => 0.0,
            Corner::BottomRight => FRAC_PI_2,
            Corner::BottomLeft => PI,
        };

        let offset = match direction {
            Direction::Clockwise => offset,
            Direction::Anticlockwise => offset + FRAC_PI_2,
        };

        Arc::new(
            center,
            radii,
            // Note that we apply a fixed offset to get us in the unit circle coordinate system
            // vello chooses the x axis as the start of the arc, so we need to offset by 3pi/2
            offset + PI + FRAC_PI_2,
            FRAC_PI_2 * sweep_direction,
            0.0,
        )
    }

    /// Get the arc for a half of a corner.
    /// This handles the case where adjacent border sides have different colors and thus
    /// the corner between the side changes color in the middle. We draw these as separate shapes
    /// and thus need to to get the arc up to the "middle point".
    ///
    /// The angle at which the color changes depends on the ratio of the border widths and radii of the corner
    fn partial_corner_arc(
        &self,
        corner: Corner,
        css_box: CssBoxKind,
        edge: Edge,
        direction: Direction,
    ) -> Arc {
        use Corner::{BottomLeft, BottomRight, TopLeft, TopRight};
        use CssBoxKind::{BorderBox, PaddingBox};
        use Edge::{Bottom, Left, Right, Top};

        let (center, radii) = self.ellipse(corner, css_box);

        // We solve a tiny system of equations to find the start angle
        // This is fixed to a single coordinate system, so we need to adjust the start angle
        let theta = self.start_angle(corner, radii);

        // Sweep clockwise for outer arcs, counter clockwise for inner arcs
        let sweep_direction = match direction {
            Direction::Anticlockwise => -1.0,
            Direction::Clockwise => 1.0,
        };

        // Easier to reason about if we think about just offsetting the turns from the start
        let offset = match edge {
            Top => 0.0,
            Right => FRAC_PI_2,
            Bottom => PI,
            Left => PI + FRAC_PI_2,
        };

        // On left/right gets theta, on top/bottom gets pi/2 - theta
        let theta = match edge {
            Top | Bottom => FRAC_PI_2 - theta,
            Right | Left => theta,
        };

        // Depededning on the edge, we need to adjust the start angle
        // We still sweep the same, but the theta split is different since we're cutting in half
        // I imagine you could mnake this simpler using a bit more math
        let start = match (edge, corner, css_box) {
            (Top, TopLeft, PaddingBox)
            | (Top, TopRight, BorderBox)
            | (Right, TopRight, PaddingBox)
            | (Right, BottomRight, BorderBox)
            | (Bottom, BottomRight, PaddingBox)
            | (Bottom, BottomLeft, BorderBox)
            | (Left, BottomLeft, PaddingBox)
            | (Left, TopLeft, BorderBox) => 0.0,
            (Top, TopLeft, BorderBox)
            | (Right, TopRight, BorderBox)
            | (Bottom, BottomRight, BorderBox)
            | (Left, BottomLeft, BorderBox) => -theta,
            (Top, TopRight, PaddingBox)
            | (Right, BottomRight, PaddingBox)
            | (Bottom, BottomLeft, PaddingBox)
            | (Left, TopLeft, PaddingBox) => theta,
            _ => unreachable!("Invalid edge/corner combination"),
        };

        Arc::new(
            center,
            radii,
            // Note that we apply a fixed offset to get us in the unit circle coordinate system
            // vello chooses the x axis as the start of the arc, so we need to offset by 3pi/2
            start + offset + PI + FRAC_PI_2,
            theta * sweep_direction,
            0.0,
        )
    }

    /// Check if a corner is sharp (IE the absolute radius is 0)
    fn is_sharp(&self, corner: Corner, side: CssBoxKind) -> bool {
        use Corner::{BottomLeft, BottomRight, TopLeft, TopRight};
        use CssBoxKind::{BorderBox, ContentBox, PaddingBox};

        let corner_radii = match corner {
            TopLeft => self.border_radii.top_left,
            TopRight => self.border_radii.top_right,
            BottomLeft => self.border_radii.bottom_left,
            BottomRight => self.border_radii.bottom_right,
        };
        let is_sharp = (corner_radii.x == 0.0) || (corner_radii.y == 0.0);
        if is_sharp {
            return true;
        }

        let css_box: Insets = match side {
            BorderBox => return false,
            PaddingBox => self.border_width,
            ContentBox => add_insets(self.border_width, self.padding_width),
        };
        match corner {
            TopLeft => (corner_radii.x <= css_box.x0) || (corner_radii.y <= css_box.y0),
            TopRight => (corner_radii.x <= css_box.x1) || (corner_radii.y <= css_box.y0),
            BottomLeft => (corner_radii.x <= css_box.x0) || (corner_radii.y <= css_box.y1),
            BottomRight => (corner_radii.x <= css_box.x1) || (corner_radii.y <= css_box.y1),
        }
    }

    /// The `(center, radii)` of the ellipse that a given corner traces along the
    /// given box edge.
    ///
    /// The radii are returned as an axis-aligned `(x, y)` pair, matching the CSS
    /// `border-radius` horizontal/vertical radii. We deliberately do *not* return
    /// a [`kurbo::Ellipse`]: `Ellipse::radii()` canonicalises the ellipse via an
    /// SVD, which swaps the axes and introduces a `π/2` rotation whenever the
    /// vertical radius exceeds the horizontal one (`ry > rx`). Callers here build
    /// [`kurbo::Arc`]s with a fixed `x_rotation` of `0`, so that swap would draw
    /// the corner with its axes transposed. Returning the raw radii avoids the
    /// round-trip entirely.
    fn ellipse(&self, corner: Corner, side: CssBoxKind) -> (Point, Vec2) {
        use {
            Corner::{BottomLeft, BottomRight, TopLeft, TopRight},
            CssBoxKind::{BorderBox, ContentBox, PaddingBox},
        };
        let CssBox {
            border_box,
            padding_width,
            border_width,
            border_radii,
            ..
        } = self;

        let corner_radii = match corner {
            TopLeft => border_radii.top_left,
            TopRight => border_radii.top_right,
            BottomLeft => border_radii.bottom_left,
            BottomRight => border_radii.bottom_right,
        };

        let center = match corner {
            TopLeft => corner_radii,
            TopRight => Vec2 {
                x: border_box.width() - corner_radii.x,
                y: corner_radii.y,
            },
            BottomLeft => Vec2 {
                x: corner_radii.x,
                y: border_box.height() - corner_radii.y,
            },
            BottomRight => Vec2 {
                x: border_box.width() - corner_radii.x,
                y: border_box.height() - corner_radii.y,
            },
        };

        let radii: Vec2 = match side {
            BorderBox => corner_radii,
            PaddingBox => corner_radii - get_corner_insets(*border_width, corner),
            ContentBox => {
                corner_radii - get_corner_insets(add_insets(*border_width, *padding_width), corner)
            }
        };

        (border_box.origin() + center, radii)
    }

    fn start_angle(&self, corner: Corner, radii: Vec2) -> f64 {
        let corner_insets = get_corner_insets(self.border_width, corner);
        start_angle(corner_insets.y, corner_insets.x, radii)
    }
}

/// Makes it easier to insert objects into a bezpath without having to do checks
/// Mostly because I consider the vello api slightly defficient
trait BuildBezpath {
    const TOLERANCE: f64;
    fn insert_arc(&mut self, arc: Arc);
    fn insert_point(&mut self, point: Point);
}

impl BuildBezpath for BezPath {
    /// Vello uses an inner tolerance for creating segments
    /// We're just reusing the value here
    const TOLERANCE: f64 = 0.1;

    fn insert_arc(&mut self, arc: Arc) {
        let mut elements = arc.path_elements(Self::TOLERANCE);
        if let Some(first) = elements.next() {
            match first {
                PathEl::MoveTo(point) if !self.elements().is_empty() => {
                    self.push(PathEl::LineTo(point));
                }
                el => self.push(el),
            }
        }
        self.extend(elements);
    }

    fn insert_point(&mut self, point: Point) {
        if self.elements().is_empty() {
            self.push(PathEl::MoveTo(point));
        } else {
            self.push(PathEl::LineTo(point));
        }
    }
}

fn rounded_or_sharp(radius: Vec2) -> Vec2 {
    if radius.x > 0.0 && radius.y > 0.0 {
        radius
    } else {
        Vec2::ZERO
    }
}

fn moved_radius(radius: f64, by: f64) -> f64 {
    if radius <= 0.0 {
        return 0.0;
    }
    (radius + by).max(0.0)
}

fn grown_radius(radius: f64, by: f64) -> f64 {
    if radius <= 0.0 {
        return 0.0;
    }
    if by < 0.0 {
        return (radius + by).max(0.0);
    }
    if radius >= by {
        return radius + by;
    }
    let short = 1.0 - radius / by;
    radius + by * (1.0 - short * short * short)
}

/// Get the start angle of the arc based on the border width and the radii
fn start_angle(top_width: f64, right_width: f64, radii: Vec2) -> f64 {
    use std::f64::consts::SQRT_2;

    // slope of the border intersection split
    let slope = top_width / right_width;
    let ratio = radii.y / (slope * radii.x);

    /*
    Any point on an ellipse is given by:
    x = a cos(t)
    y = b sin(t)

    The equation of the border intersect is:
    y = w (x - a) + b

    where w is the ratio of the width to the height of the border
    and b is the y intercept of the border
    and x is the x intercept of the border

    This formula is the result of solving the system of equations:
    x = a cos(t)
    y = b sin(t)
    y = w (x - a) + b

    b/(w*a) = (cos(t) - 1)/(sin(t) - 1)

    Substituting s = tan(t/2) turns this into the quadratic

        (k - 2) s² - 2k s + k = 0     where k = b/(w*a) = x

    whose relevant root can be written (after rationalising to remove the
    catastrophic cancellation / removable singularity the naive quadratic
    formula has at k == 2) as:

        s = √k / (√k + √2)

    This form is well behaved for all k >= 0 (in particular around k == 2,
    which occurs for perfectly ordinary elliptical corners, e.g. a 80px/30px
    radius with 40px/10px border widths), always yielding t in [0, π/2).
    */

    let sqrt_ratio = ratio.sqrt();
    let half_tan = sqrt_ratio / (sqrt_ratio + SQRT_2);
    half_tan.atan() * 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `start_angle` must return the angle `t` at which the border colour split
    /// line crosses the corner ellipse, i.e. the solution of
    /// `(cos t - 1) / (sin t - 1) == k` where `k = radii.y / (w * radii.x)`.
    fn assert_solves(bt: f64, br: f64, radii: Vec2) {
        let angle = start_angle(bt, br, radii);
        assert!(
            angle.is_finite(),
            "start_angle returned {angle} for {radii:?}"
        );
        assert!(
            (0.0..=std::f64::consts::FRAC_PI_2).contains(&angle),
            "t={angle} out of range"
        );
        let slope = bt / br;
        let ratio = radii.y / (slope * radii.x);
        let lhs = (angle.cos() - 1.0) / (angle.sin() - 1.0);
        assert!(
            (lhs - ratio).abs() < 1e-9,
            "t={angle} does not solve k={ratio} (got {lhs})"
        );
    }

    /// Regression test for elliptical corners where the vertical radius exceeds
    /// the horizontal one (`ry > rx`). `kurbo::Ellipse::radii()` canonicalises
    /// such an ellipse by swapping its axes and adding a `π/2` rotation; when
    /// that rotation was dropped the corner arcs were drawn transposed, skewing
    /// the whole box. The straight portions of each edge must stay axis aligned:
    /// the top/bottom edges horizontal and the left/right edges vertical.
    #[test]
    fn edges_stay_axis_aligned_for_tall_corners() {
        let css_box = CssBox::new(
            Rect::new(0.0, 0.0, 400.0, 200.0),
            Insets::uniform(10.0),
            Insets::ZERO,
            0.0,
            NonUniformRoundedRectRadii {
                top_left: Vec2::new(60.0, 20.0),
                top_right: Vec2::new(20.0, 50.0), // ry > rx
                bottom_right: Vec2::new(50.0, 10.0),
                bottom_left: Vec2::new(30.0, 40.0), // ry > rx
            },
        );

        // The outer border box corner y (top) / x (right) etc. that the straight
        // part of each edge should run along.
        let checks = [
            (Edge::Top, 0.0),      // outer top edge at y == 0
            (Edge::Bottom, 200.0), // outer bottom edge at y == 200
            (Edge::Left, 0.0),     // outer left edge at x == 0
            (Edge::Right, 400.0),  // outer right edge at x == 400
        ];
        // Collect every point (endpoints and Bézier control points) of a path.
        // A cubic Bézier lies within the convex hull of its control points, so
        // checking these is enough to prove the whole path stays in the box.
        let points = |path: &BezPath| -> Vec<Point> {
            path.elements()
                .iter()
                .flat_map(|el| match *el {
                    PathEl::MoveTo(pt) | PathEl::LineTo(pt) => vec![pt],
                    PathEl::QuadTo(ctrl, pt) => vec![ctrl, pt],
                    PathEl::CurveTo(ctrl1, ctrl2, pt) => vec![ctrl1, ctrl2, pt],
                    PathEl::ClosePath => vec![],
                })
                .collect()
        };

        for (edge, expected) in checks {
            let path = css_box.border_edge_shape(edge);
            let pts = points(&path);
            // The transposed-axis bug pushed points well outside the border box.
            for pt in &pts {
                assert!(
                    (-0.01..=400.01).contains(&pt.x) && (-0.01..=200.01).contains(&pt.y),
                    "{edge:?}: point {pt:?} escaped the border box"
                );
            }
            // And the outer straight run must actually reach the box edge.
            let reaches = pts.iter().any(|pt| match edge {
                Edge::Top | Edge::Bottom => (pt.y - expected).abs() < 0.01,
                Edge::Left | Edge::Right => (pt.x - expected).abs() < 0.01,
            });
            assert!(
                reaches,
                "{edge:?}: no point reached the outer edge {expected}"
            );
        }
    }

    #[test]
    fn should_solve_properly() {
        // 0.643501
        assert!((start_angle(4.0, 1.0, Vec2 { x: 1.0, y: 2.0 }) - 0.643_501).abs() < 1e-5);
    }

    /// Regression test: when `k == radii.y / (w * radii.x)` is exactly 2 the
    /// old closed form evaluated `0 / 0` and produced `NaN`, corrupting the
    /// corner arc. This happens for ordinary elliptical corners such as an
    /// 80px/30px radius with 40px/10px border widths (inner/padding ellipse
    /// radii 40/20, widths 30/0 ... => k == 2).
    #[test]
    fn handles_k_equal_two() {
        // k = radii.y / (w * radii.x) = 40 / ((10/40) * 80) = 2.0
        assert_solves(10.0, 40.0, Vec2 { x: 80.0, y: 40.0 });
    }

    #[test]
    fn solves_a_range_of_elliptical_corners() {
        for &(bt, br) in &[(1.0, 1.0), (1.0, 4.0), (4.0, 1.0), (3.0, 7.0)] {
            for &(rx, ry) in &[(80.0, 30.0), (30.0, 80.0), (60.0, 60.0), (120.0, 20.0)] {
                assert_solves(bt, br, Vec2 { x: rx, y: ry });
            }
        }
    }
}

#[test]
fn detects_elliptical_border() {
    let corners = |rx: f64, ry: f64| NonUniformRoundedRectRadii {
        top_left: Vec2::new(rx, ry),
        top_right: Vec2::new(rx, ry),
        bottom_right: Vec2::new(rx, ry),
        bottom_left: Vec2::new(rx, ry),
    };
    let css_box = |width: f64, height: f64, radii: NonUniformRoundedRectRadii| {
        CssBox::new(
            Rect::new(0.0, 0.0, width, height),
            Insets::uniform(1.0),
            Insets::ZERO,
            0.0,
            radii,
        )
    };

    // Circle: square box, every radius == half the side.
    assert!(css_box(44.0, 44.0, corners(22.0, 22.0)).is_elliptical_border());
    // Ellipse: non-square box, radii == half each axis.
    assert!(css_box(120.0, 64.0, corners(60.0, 32.0)).is_elliptical_border());
    // Rounded rectangle: radius smaller than half → has straight edges.
    assert!(!css_box(44.0, 44.0, corners(10.0, 10.0)).is_elliptical_border());
    // Sharp rectangle: no rounding.
    assert!(!css_box(44.0, 44.0, corners(0.0, 0.0)).is_elliptical_border());
}

#[test]
fn detects_uniform_corner_border() {
    let corners = |rx: f64, ry: f64| NonUniformRoundedRectRadii {
        top_left: Vec2::new(rx, ry),
        top_right: Vec2::new(rx, ry),
        bottom_right: Vec2::new(rx, ry),
        bottom_left: Vec2::new(rx, ry),
    };
    let css_box = |width: f64, height: f64, radii: NonUniformRoundedRectRadii| {
        CssBox::new(
            Rect::new(0.0, 0.0, width, height),
            Insets::uniform(1.0),
            Insets::ZERO,
            0.0,
            radii,
        )
    };

    // Sharp rectangle: no rounding, still trivially "uniform" (0 == 0).
    assert!(css_box(44.0, 44.0, corners(0.0, 0.0)).is_uniform_corner_border());
    // Ordinary rounded rectangle: each corner is a circular arc.
    assert!(css_box(44.0, 44.0, corners(10.0, 10.0)).is_uniform_corner_border());
    // Circle: square box, every radius == half the side.
    assert!(css_box(44.0, 44.0, corners(22.0, 22.0)).is_uniform_corner_border());
    // Ellipse: non-square box, radii == half each axis → corners aren't circular.
    assert!(!css_box(120.0, 64.0, corners(60.0, 32.0)).is_uniform_corner_border());
    // Per-corner elliptical radius (rx != ry) anywhere disqualifies the box, even
    // if it isn't a full border-radius: 50% ellipse.
    let mixed = NonUniformRoundedRectRadii {
        top_left: Vec2::new(10.0, 5.0),
        ..corners(10.0, 10.0)
    };
    assert!(!css_box(44.0, 44.0, mixed).is_uniform_corner_border());

    // Corners may differ in radius from each other, as long as each is circular.
    let differing = NonUniformRoundedRectRadii {
        top_left: Vec2::new(10.0, 10.0),
        top_right: Vec2::new(5.0, 5.0),
        bottom_right: Vec2::new(8.0, 8.0),
        bottom_left: Vec2::new(2.0, 2.0),
    };
    assert!(css_box(44.0, 44.0, differing).is_uniform_corner_border());
}
