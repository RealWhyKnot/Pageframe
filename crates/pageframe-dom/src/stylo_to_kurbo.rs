use euclid::default::{Rect, Transform3D};
use kurbo::Affine;
use style::{
    properties::generated::style_structs::Box as BoxStyleStruct,
    values::{
        computed::{CSSPixelLength, Rotate, transform::TransformOperation},
        generics::transform::{Scale, Transform, Translate},
    },
};

// 6. Current Transformation Matrix
//
// The transformation matrix is computed from the transform, transform-origin, translate, rotate, scale, and offset properties as follows:
//
//   - Start with the identity matrix.
//   - Translate by the computed X, Y, and Z values of transform-origin.
//   - Translate by the computed X, Y, and Z values of translate.
//   - Rotate by the computed <angle> about the specified axis of rotate.
//   - Scale by the computed X, Y, and Z values of scale.
//   - Translate and rotate by the transform specified by offset.
//   - Multiply by each of the transform functions in transform from left to right.
//   - Translate by the negated computed X, Y and Z values of transform-origin.
//
// <https://drafts.csswg.org/css-transforms-2/#ctm>
//
// The whole matrix is built in 3D and flattened once at the end: flattening each
// step on its own goes wrong as soon as one rotation tips the plane and a later
// one brings its depth back into view.
#[must_use]
pub fn resolve_2d_transform(
    box_styles: &BoxStyleStruct,
    reference_box: Rect<CSSPixelLength>,
) -> Option<Affine> {
    let matrix = resolve_3d_transform(box_styles, reference_box)?;
    let resolved = flatten(&matrix, to_kurbo_rect(reference_box))?;
    if resolved == Affine::IDENTITY {
        None
    } else {
        Some(resolved)
    }
}

/// The full matrix of a transform that has perspective, in CSS pixels, for painting
/// the element as the projection that `resolve_2d_transform` only approximates.
/// Returns `None` when the transform is affine on the element's plane.
#[must_use]
pub fn resolve_projective_transform(
    box_styles: &BoxStyleStruct,
    reference_box: Rect<CSSPixelLength>,
) -> Option<Transform3D<f64>> {
    let matrix = resolve_3d_transform(box_styles, reference_box)?;
    has_perspective(&matrix).then_some(matrix)
}

#[must_use]
pub fn transform_goes_beyond_a_shift(
    box_styles: &BoxStyleStruct,
    reference_box: Rect<CSSPixelLength>,
) -> bool {
    resolve_3d_transform(box_styles, reference_box).is_some_and(|matrix| {
        matrix != Transform3D::translation(matrix.m41, matrix.m42, matrix.m43)
    })
}

fn has_perspective(matrix: &Transform3D<f64>) -> bool {
    matrix.m14 != 0.0 || matrix.m24 != 0.0
}

fn to_kurbo_rect(rect: Rect<CSSPixelLength>) -> kurbo::Rect {
    kurbo::Rect::new(
        f64::from(rect.min_x().px()),
        f64::from(rect.min_y().px()),
        f64::from(rect.max_x().px()),
        f64::from(rect.max_y().px()),
    )
}

pub(crate) fn resolve_3d_transform(
    box_styles: &BoxStyleStruct,
    reference_box: Rect<CSSPixelLength>,
) -> Option<Transform3D<f64>> {
    let mut operations = Vec::new();

    if let Translate::Translate(tx, ty, tz) = &box_styles.translate {
        operations.push(TransformOperation::Translate3D(tx.clone(), ty.clone(), *tz));
    }

    match &box_styles.rotate {
        Rotate::None => {}
        Rotate::Rotate(angle) => operations.push(TransformOperation::Rotate(*angle)),
        Rotate::Rotate3D(ax, ay, az, angle) => {
            operations.push(TransformOperation::Rotate3D(*ax, *ay, *az, *angle));
        }
    }

    if let Scale::Scale(sx, sy, sz) = &box_styles.scale {
        operations.push(TransformOperation::Scale3D(*sx, *sy, *sz));
    }

    // TODO: support the "offset" property
    // <https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/offset>

    operations.extend(box_styles.transform.0.iter().cloned());
    if operations.is_empty() {
        return None;
    }

    let (matrix, _has_3d) = Transform(operations.into())
        .to_transform_3d_matrix_f64(Some(&reference_box))
        .ok()?;

    // Apply the transform origin by:
    //   - Translating by the origin offset
    //   - Applying our transform
    //   - Translating by the inverse of the origin offset
    let transform_origin = &box_styles.transform_origin;
    let origin_x = f64::from(
        transform_origin
            .horizontal
            .resolve(reference_box.width())
            .px(),
    );
    let origin_y = f64::from(
        transform_origin
            .vertical
            .resolve(reference_box.height())
            .px(),
    );
    let origin_z = f64::from(transform_origin.depth.px());
    Some(
        Transform3D::translation(-origin_x, -origin_y, -origin_z)
            .then(&matrix)
            .then(&Transform3D::translation(origin_x, origin_y, origin_z)),
    )
}

/// Project a 3D transform onto the plane of the screen, as painting a flat element
/// with it does outside a 3D rendering context.
///
/// The element lies in the z = 0 plane, so only the x, y and w rows of the matrix
/// act on it. Without perspective w stays constant and the result is exactly
/// affine. With perspective the true result is a projective map, which an affine
/// transform can't express, so the affine transform that best fits (in the
/// least-squares sense) where the corners of `bounds` are projected to is used
/// instead. The painter draws the real projection (see `resolve_projective_transform`);
/// this approximation is what hit testing and scroll overflow see. When part of the
/// element is behind the viewer the perspective is dropped from the approximation.
///
/// See: <https://drafts.csswg.org/css-transforms-2/#3d-transform-rendering>
fn flatten(matrix: &Transform3D<f64>, bounds: kurbo::Rect) -> Option<Affine> {
    let affine_part = || {
        if matrix.m44 == 0.0 || !matrix.m44.is_finite() {
            return None;
        }
        let affine = Affine::new(
            [
                matrix.m11, matrix.m12, matrix.m21, matrix.m22, matrix.m41, matrix.m42,
            ]
            .map(|val| val / matrix.m44),
        );
        affine.is_finite().then_some(affine)
    };
    if !has_perspective(matrix) {
        return affine_part();
    }

    // A box with no width or height still places its overflowing descendants.
    let bounds = kurbo::Rect::new(
        bounds.x0,
        bounds.y0,
        bounds.x0 + bounds.width().max(1.0),
        bounds.y0 + bounds.height().max(1.0),
    );
    let project = |px: f64, py: f64| {
        matrix
            .transform_point2d(euclid::default::Point2D::new(px, py))
            .map(|point| kurbo::Vec2::new(point.x, point.y))
    };
    let corners = (
        project(bounds.x0, bounds.y0),
        project(bounds.x1, bounds.y0),
        project(bounds.x1, bounds.y1),
        project(bounds.x0, bounds.y1),
    );
    let (Some(top_left), Some(top_right), Some(bottom_right), Some(bottom_left)) = corners else {
        return affine_part();
    };

    // For the four corners of a rectangle the least-squares fit has a closed form:
    // the centre maps to the mean of the projected corners, and each axis to the
    // difference between the means of the opposite edges.
    let x_axis = ((top_right + bottom_right) - (top_left + bottom_left)) / (2.0 * bounds.width());
    let y_axis = ((bottom_left + bottom_right) - (top_left + top_right)) / (2.0 * bounds.height());
    let centre = (top_left + top_right + bottom_right + bottom_left) / 4.0;
    let local_centre = bounds.center().to_vec2();
    let offset = centre - x_axis * local_centre.x - y_axis * local_centre.y;
    let affine = Affine::new([x_axis.x, x_axis.y, y_axis.x, y_axis.y, offset.x, offset.y]);
    affine.is_finite().then_some(affine)
}
