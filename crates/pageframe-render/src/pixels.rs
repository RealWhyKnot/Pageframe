#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ChannelOrder {
    Rgba,
    Bgra,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Alpha {
    Premultiplied,
    Straight,
}

fn unpremultiply(channel: u8, alpha: u8) -> u8 {
    let alpha = u32::from(alpha);
    let value = (u32::from(channel) * 255 + alpha / 2) / alpha;
    u8::try_from(value.min(255)).unwrap_or(u8::MAX)
}

pub fn convert_pixels(source: &[u8], target: &mut Vec<u8>, order: ChannelOrder, alpha: Alpha) {
    target.resize(source.len(), 0);
    let (from, _) = source.as_chunks::<4>();
    let (to, _) = target.as_chunks_mut::<4>();
    for (&[red, green, blue, opacity], pixel) in from.iter().zip(to.iter_mut()) {
        let [red, green, blue] = match (alpha, opacity) {
            (Alpha::Straight, 0) => [0, 0, 0],
            (Alpha::Straight, 1..=254) => [
                unpremultiply(red, opacity),
                unpremultiply(green, opacity),
                unpremultiply(blue, opacity),
            ],
            (Alpha::Premultiplied | Alpha::Straight, _) => [red, green, blue],
        };
        *pixel = match order {
            ChannelOrder::Rgba => [red, green, blue, opacity],
            ChannelOrder::Bgra => [blue, green, red, opacity],
        };
    }
}

#[cfg(test)]
mod tests {
    use super::{Alpha, ChannelOrder, convert_pixels};

    #[test]
    fn swaps_channels_and_unpremultiplies_partial_alpha() {
        let source = [10, 20, 30, 255, 64, 32, 0, 128, 9, 9, 9, 0];
        let mut out = Vec::new();
        convert_pixels(&source, &mut out, ChannelOrder::Bgra, Alpha::Premultiplied);
        assert_eq!(out, [30, 20, 10, 255, 0, 32, 64, 128, 9, 9, 9, 0]);
        convert_pixels(&source, &mut out, ChannelOrder::Rgba, Alpha::Straight);
        assert_eq!(out, [10, 20, 30, 255, 128, 64, 0, 128, 0, 0, 0, 0]);
    }
}
