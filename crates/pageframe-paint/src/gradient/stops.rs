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
    let offsets = placed_offsets(items, |position| item_resolver(gradient_length, position));

    for (idx, (item, offset)) in items.iter().zip(offsets).enumerate() {
        let color = match item {
            GenericGradientItem::SimpleColorStop(color)
            | GenericGradientItem::ComplexColorStop { color, .. } => {
                stop_color(&color.resolve_to_absolute(current_color))
            }
            GenericGradientItem::InterpolationHint(_) => {
                hint = Some(offset);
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

fn placed_offsets<T>(items: &[GradientItem<T>], resolve: impl Fn(&T) -> Option<f32>) -> Vec<f32> {
    let mut placed: Vec<Option<f32>> = items
        .iter()
        .map(|item| match item {
            GenericGradientItem::SimpleColorStop(_) => None,
            GenericGradientItem::ComplexColorStop { position, .. }
            | GenericGradientItem::InterpolationHint(position) => resolve(position),
        })
        .collect();
    if let Some(first) = placed.first_mut() {
        first.get_or_insert(0.0);
    }
    if let Some(last) = placed.last_mut() {
        last.get_or_insert(1.0);
    }
    let mut furthest = f32::MIN;
    for offset in placed.iter_mut().flatten() {
        furthest = furthest.max(*offset);
        *offset = furthest;
    }
    let mut offsets: Vec<f32> = Vec::with_capacity(placed.len());
    for (idx, offset) in placed.iter().enumerate() {
        let from = offsets.last().copied().unwrap_or(0.0);
        offsets.push(offset.unwrap_or_else(|| {
            let (ahead, to) = placed[idx..]
                .iter()
                .enumerate()
                .find_map(|(ahead, offset)| offset.map(|offset| (ahead, offset)))
                .unwrap_or((0, from));
            from + (to - from) / (usize_to_f32(ahead) + 1.0)
        }));
    }
    offsets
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
