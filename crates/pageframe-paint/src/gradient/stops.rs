use color::{ColorSpaceTag, DynamicColor};
use peniko::{ColorStop, Gradient};
use style::color::AbsoluteColor;
use style::values::computed::{AngleOrPercentage, CSSPixelLength, LengthPercentage};
use style::values::generics::image::GenericGradientItem;
use style::values::specified::percentage::ToPercentage as _;

use super::GradientItem;
use super::stop_colors::{blink_resolved_hue, stop_color};

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "gradient stop index/count fits in f32 mantissa"
)]
#[inline]
fn usize_to_f32(value: usize) -> f32 {
    value as f32
}

#[inline]
pub(super) fn resolve_length_color_stops(
    current_color: &AbsoluteColor,
    items: &[GradientItem<LengthPercentage>],
    gradient_length: CSSPixelLength,
    gradient: &mut Gradient,
    repeating: bool,
) -> (f32, f32) {
    resolve_color_stops(
        current_color,
        items,
        gradient_length,
        gradient,
        repeating,
        |gradient_length: CSSPixelLength, position: &LengthPercentage| -> Option<f32> {
            position
                .to_percentage_of(gradient_length)
                .map(|percentage| percentage.to_percentage().unwrap_or(0.0))
        },
    )
}

#[inline]
pub(super) fn resolve_color_stops<T>(
    current_color: &AbsoluteColor,
    items: &[GradientItem<T>],
    gradient_length: CSSPixelLength,
    gradient: &mut Gradient,
    repeating: bool,
    item_resolver: impl Fn(CSSPixelLength, &T) -> Option<f32>,
) -> (f32, f32) {
    let mut hint: Option<f32> = None;

    for (idx, item) in items.iter().enumerate() {
        let (color, offset) = match item {
            GenericGradientItem::SimpleColorStop(color) => {
                let step = 1.0 / (usize_to_f32(items.len()) - 1.0);
                (
                    stop_color(&color.resolve_to_absolute(current_color)),
                    step * usize_to_f32(idx),
                )
            }
            GenericGradientItem::ComplexColorStop { color, position } => {
                let offset = item_resolver(gradient_length, position);
                if let Some(offset) = offset {
                    (
                        stop_color(&color.resolve_to_absolute(current_color)),
                        offset,
                    )
                } else {
                    continue;
                }
            }
            GenericGradientItem::InterpolationHint(position) => {
                hint = item_resolver(gradient_length, position);
                continue;
            }
        };

        if idx == 0 && !repeating && offset != 0.0 {
            gradient.stops.push(ColorStop { color, offset: 0.0 });
        }

        match hint {
            None => gradient.stops.push(ColorStop { color, offset }),
            Some(hint) => push_hinted_stop(gradient, color, offset, hint),
        }
    }

    finalize_stops(gradient, repeating)
}

fn push_hinted_stop(gradient: &mut Gradient, color: DynamicColor, offset: f32, hint: f32) {
    let Some(&last_stop) = gradient.stops.last() else {
        gradient.stops.push(ColorStop { color, offset });
        return;
    };

    if hint <= last_stop.offset {
        // Upstream code has a bug here, so we're going to do something different
        match gradient.stops.len() {
            0 => (),
            1 => {
                gradient.stops.pop();
            }
            _ => {
                let prev_stop = gradient.stops[gradient.stops.len() - 2];
                if (prev_stop.offset - hint).abs() < f32::EPSILON {
                    gradient.stops.pop();
                }
            }
        }
        gradient.stops.push(ColorStop {
            color,
            offset: hint,
        });
    } else if hint >= offset {
        gradient.stops.push(ColorStop {
            color: last_stop.color,
            offset: hint,
        });
        gradient.stops.push(ColorStop {
            color,
            offset: last_stop.offset,
        });
    } else if (hint - f32::midpoint(last_stop.offset, offset)).abs() < f32::EPSILON {
        gradient.stops.push(ColorStop { color, offset });
    } else {
        let mid_point = (hint - last_stop.offset) / (offset - last_stop.offset);
        let (from, to) = if gradient.interpolation_cs == ColorSpaceTag::Oklch {
            (
                blink_resolved_hue(last_stop.color, color),
                blink_resolved_hue(color, last_stop.color),
            )
        } else {
            (last_stop.color, color)
        };
        let ramp = from.interpolate(to, gradient.interpolation_cs, gradient.hue_direction);
        let mut interpolate_stop = |cur_offset: f32| {
            let relative_offset = (cur_offset - last_stop.offset) / (offset - last_stop.offset);
            let multiplier = relative_offset.powf(0.5f32.log(mid_point));
            gradient.stops.push(ColorStop {
                color: ramp.eval(multiplier),
                offset: cur_offset,
            });
        };
        if mid_point > 0.5 {
            for step in 0_u8..7 {
                interpolate_stop(
                    last_stop.offset + (hint - last_stop.offset) * (7.0 + f32::from(step)) / 13.0,
                );
            }
            interpolate_stop(hint + (offset - hint) / 3.0);
            interpolate_stop(hint + (offset - hint) * 2.0 / 3.0);
        } else {
            interpolate_stop(last_stop.offset + (hint - last_stop.offset) / 3.0);
            interpolate_stop(last_stop.offset + (hint - last_stop.offset) * 2.0 / 3.0);
            for step in 0_u8..7 {
                interpolate_stop(hint + (offset - hint) * f32::from(step) / 13.0);
            }
        }
        gradient.stops.push(ColorStop { color, offset });
    }
}

fn finalize_stops(gradient: &mut Gradient, repeating: bool) -> (f32, f32) {
    // Post-process the stops for repeating gradients
    if repeating
        && gradient.stops.len() > 1
        && let (Some(first), Some(last)) = (gradient.stops.first(), gradient.stops.last())
    {
        let first_offset = first.offset;
        let last_offset = last.offset;
        if first_offset != 0.0 || (last_offset - 1.0).abs() >= f32::EPSILON {
            let scale_inv = 1e-7_f32.max(1.0 / (last_offset - first_offset));
            for stop in &mut *gradient.stops {
                stop.offset = (stop.offset - first_offset) * scale_inv;
            }
        }
        (first_offset, last_offset)
    } else {
        // Ensure that the gradient ends at offset 1.0
        if gradient.stops.len() > 1
            && let Some(&last_stop) = gradient.stops.last()
            && last_stop.offset < 1.0
        {
            let last_stop = ColorStop {
                offset: 1.0,
                ..last_stop
            };
            gradient.stops.push(last_stop);
        }
        (0.0, 1.0)
    }
}

#[inline]
pub(super) fn resolve_angle_color_stops(
    current_color: &AbsoluteColor,
    items: &[GradientItem<AngleOrPercentage>],
    gradient_length: CSSPixelLength,
    gradient: &mut Gradient,
    repeating: bool,
) -> (f32, f32) {
    resolve_color_stops(
        current_color,
        items,
        gradient_length,
        gradient,
        repeating,
        |_gradient_length: CSSPixelLength, position: &AngleOrPercentage| -> Option<f32> {
            match position {
                AngleOrPercentage::Angle(angle) => Some(angle.radians() / std::f32::consts::TAU),
                AngleOrPercentage::Percentage(percentage) => {
                    Some(percentage.to_percentage().unwrap_or(0.0))
                }
            }
        },
    )
}
