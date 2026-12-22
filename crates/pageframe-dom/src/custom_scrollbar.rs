use pageframe_traits::node_id::NodeId;
use style::context::CascadeInputs;
use style::properties::ComputedValues;
use style::rule_tree::StrongRuleNode;
use style::selector_parser::{NonTSPseudoClass, PseudoElement};
use style::servo_arc::Arc as ServoArc;
use style::shared_lock::StylesheetGuards;
use style::stylist::RuleInclusion;
use style::values::computed::{CSSPixelLength, Overflow, ScrollbarColor, Size};
use stylo_taffy::CopyStyleGetters as _;
use stylo_taffy::gutter::BarSizes;
use taffy::AbsoluteAxis;

use crate::layout::damage::ALL_DAMAGE;
use crate::node::ScrollbarWidth;
use crate::{BaseDocument, Node};

const DEFAULT_THICKNESS: f32 = 15.0;
const MIN_THUMB_LENGTH: f32 = 17.0;

#[derive(Clone)]
pub struct CustomScrollbar {
    pub bar: ServoArc<ComputedValues>,
    pub track: Option<ServoArc<ComputedValues>>,
    pub thumb: Option<ServoArc<ComputedValues>>,
    hovered_thumb: Option<ServoArc<ComputedValues>>,
    pressed_thumb: Option<ServoArc<ComputedValues>>,
    pub corner: Option<ServoArc<ComputedValues>>,
    pub(crate) sizes: BarSizes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThumbState {
    Idle,
    Hovered,
    Pressed,
}

impl CustomScrollbar {
    #[must_use]
    pub fn thumb_style(&self, state: ThumbState) -> Option<&ServoArc<ComputedValues>> {
        let hovered = self.hovered_thumb.as_ref();
        match state {
            ThumbState::Idle => None,
            ThumbState::Hovered => hovered,
            ThumbState::Pressed => self.pressed_thumb.as_ref().or(hovered),
        }
        .or(self.thumb.as_ref())
    }

    pub(crate) fn thickness(&self, axis: AbsoluteAxis) -> f64 {
        f64::from(match axis {
            AbsoluteAxis::Vertical => self.sizes.width(),
            AbsoluteAxis::Horizontal => self.sizes.height(),
        })
    }

    pub(crate) fn min_thumb_length(&self, axis: AbsoluteAxis) -> f64 {
        let own = self.thumb.as_ref().and_then(|thumb| {
            let position = thumb.get_position();
            length_px(match axis {
                AbsoluteAxis::Vertical => &position.min_height,
                AbsoluteAxis::Horizontal => &position.min_width,
            })
        });
        f64::from(own.unwrap_or(MIN_THUMB_LENGTH))
    }

    fn looks_like(&self, other: &Self) -> bool {
        let same =
            |first: &Option<ServoArc<ComputedValues>>, second: &Option<_>| match (first, second) {
                (Some(first), Some(second)) => ServoArc::ptr_eq(first, second),
                (None, None) => true,
                _ => false,
            };
        ServoArc::ptr_eq(&self.bar, &other.bar)
            && same(&self.track, &other.track)
            && same(&self.thumb, &other.thumb)
            && same(&self.hovered_thumb, &other.hovered_thumb)
            && same(&self.pressed_thumb, &other.pressed_thumb)
            && same(&self.corner, &other.corner)
    }
}

pub(crate) fn may_style_scrollbars(node: &Node, style: &ComputedValues) -> bool {
    let scrolls = |overflow| matches!(overflow, Overflow::Scroll | Overflow::Auto);
    node.has_custom_scrollbar()
        || scrolls(style.clone_overflow_x())
        || scrolls(style.clone_overflow_y())
}

impl BaseDocument {
    pub(crate) fn refresh_custom_scrollbar(&mut self, node_id: NodeId) {
        if !self.nodes.contains_key(node_id) {
            return;
        }
        let current = self.matched_scrollbar(node_id);
        let stored = self.nodes.custom_scrollbar(node_id);
        let has_same_size = match (&current, stored) {
            (None, None) => return,
            (Some(current), Some(stored)) => current.sizes == stored.sizes,
            _ => false,
        };
        let is_unchanged = current
            .as_ref()
            .zip(stored)
            .is_some_and(|(current, stored)| current.looks_like(stored));
        if is_unchanged {
            return;
        }
        self.nodes[node_id].note_custom_scrollbar(current.is_some());
        self.nodes.set_custom_scrollbar(node_id, current);
        if has_same_size {
            self.invalidate_paint_epochs_for_node(node_id);
        } else {
            let node = &mut self.nodes[node_id];
            node.insert_damage(ALL_DAMAGE);
            node.mark_damaged();
        }
    }

    fn matched_scrollbar(&self, node_id: NodeId) -> Option<CustomScrollbar> {
        let node = &self.nodes[node_id];
        let styles = node.primary_styles()?;
        if styles.clone_scrollbar_width() != ScrollbarWidth::Auto
            || !matches!(styles.get_scrollbar_color(), ScrollbarColor::Auto)
        {
            return None;
        }
        let read_guard = self.guard.read();
        let guards = StylesheetGuards::same(&read_guard);
        let matched = |pseudo: PseudoElement| {
            self.stylist.lazily_compute_pseudo_element_style(
                &guards,
                node,
                &pseudo,
                RuleInclusion::All,
                &styles,
                true,
                None,
            )
        };
        let bar = matched(PseudoElement::WebkitScrollbar)?;
        let sizes = if bar.clone_display().is_none() {
            BarSizes::new(0.0, 0.0)
        } else {
            let position = bar.get_position();
            let side = |size: &Size| length_px(size).unwrap_or(DEFAULT_THICKNESS);
            BarSizes::new(side(&position.width), side(&position.height))
        };
        let thumb_rules = |states: &[NonTSPseudoClass]| {
            self.matched_pseudo_inputs(
                node,
                PseudoElement::WebkitScrollbarThumb,
                &styles,
                states,
                &guards,
            )
        };
        let idle = thumb_rules(&[]);
        let hovered = thumb_rules(&[NonTSPseudoClass::Hover]);
        let pressed = thumb_rules(&[NonTSPseudoClass::Hover, NonTSPseudoClass::Active]);
        let restyled = |inputs: CascadeInputs, base: &Option<StrongRuleNode>| {
            (inputs.rules != *base).then(|| {
                self.stylist.compute_pseudo_element_style_with_inputs(
                    inputs,
                    &PseudoElement::WebkitScrollbarThumb,
                    &guards,
                    Some(&styles),
                    Some(node),
                )
            })
        };
        let hovered_rules = hovered.rules.clone();
        Some(CustomScrollbar {
            hovered_thumb: restyled(hovered, &idle.rules),
            pressed_thumb: restyled(pressed, &hovered_rules),
            track: matched(PseudoElement::WebkitScrollbarTrack),
            thumb: matched(PseudoElement::WebkitScrollbarThumb),
            corner: matched(PseudoElement::WebkitScrollbarCorner),
            bar,
            sizes,
        })
    }
}

fn length_px(size: &Size) -> Option<f32> {
    match size {
        Size::LengthPercentage(value) => value.0.to_length().map(CSSPixelLength::px),
        _ => None,
    }
}
