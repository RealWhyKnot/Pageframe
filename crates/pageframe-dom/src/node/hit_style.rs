use bitflags::bitflags;
use style::computed_values::direction::T as Direction;
use style::computed_values::pointer_events::T as PointerEvents;
use style::computed_values::visibility::T as Visibility;
use style::properties::generated::longhands::position::computed_value::T as Position;
use style::values::computed::basic_shape::ClipPath;
use stylo_taffy::CopyStyleGetters as _;

use super::Node;

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) struct HitStyle: u8 {
        const HIDDEN = 0b0000_0001;
        const POINTER_EVENTS_NONE = 0b0000_0010;
        const RTL = 0b0000_0100;
        const STICKY = 0b0000_1000;
        const CLIP_PATH = 0b0001_0000;
    }
}

impl Node {
    pub(super) fn hit_style(&self) -> HitStyle {
        self.primary_styles().map_or(HitStyle::empty(), |style| {
            let mut flags = HitStyle::empty();
            flags.set(
                HitStyle::HIDDEN,
                matches!(
                    style.clone_visibility(),
                    Visibility::Hidden | Visibility::Collapse
                ),
            );
            flags.set(
                HitStyle::POINTER_EVENTS_NONE,
                style.clone_pointer_events() == PointerEvents::None,
            );
            flags.set(HitStyle::RTL, style.clone_direction() == Direction::Rtl);
            flags.set(HitStyle::STICKY, style.clone_position() == Position::Sticky);
            flags.set(
                HitStyle::CLIP_PATH,
                !matches!(style.get_clip_path(), ClipPath::None),
            );
            flags
        })
    }

    pub(super) fn hit_origin(&self, style: HitStyle) -> taffy::Point<f32> {
        let location = self.final_layout().location;
        if style.contains(HitStyle::STICKY) {
            location + self.sticky_offset()
        } else {
            location
        }
    }

    pub(super) fn hit_clip_path_excludes(
        &self,
        style: HitStyle,
        local_x: f32,
        local_y: f32,
    ) -> bool {
        style.contains(HitStyle::CLIP_PATH)
            && self.clip_path().is_some_and(|clip| {
                !clip.contains(kurbo::Point::new(f64::from(local_x), f64::from(local_y)))
            })
    }
}
