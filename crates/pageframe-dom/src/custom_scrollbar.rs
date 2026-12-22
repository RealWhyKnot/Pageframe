use bitflags::bitflags;
use markup5ever::local_name;
use num_traits::ToPrimitive as _;
use pageframe_traits::node_id::NodeId;
use smallvec::SmallVec;
use std::cell::Cell;
use style::context::CascadeInputs;
use style::properties::ComputedValues;
use style::rule_tree::StrongRuleNode;
use style::selector_parser::{NonTSPseudoClass, PseudoElement, ScrollbarState};
use style::servo_arc::Arc as ServoArc;
use style::shared_lock::StylesheetGuards;
use style::url::ComputedUrl;
use style::values::computed::{
    CSSPixelLength, Display, Image, Margin, MaxSize, Overflow, ScrollbarColor, Size,
};
use stylo_taffy::CopyStyleGetters as _;
use stylo_taffy::gutter::BarSizes;
use taffy::AbsoluteAxis;
use url::Url;

use crate::layout::damage::ALL_DAMAGE;
use crate::node::{ImageData, ImageResourceData, ScrollbarPart, ScrollbarWidth, Status};
use crate::util::ImageType;
use crate::{BaseDocument, Node};

const DEFAULT_THICKNESS: f32 = 15.0;
const MIN_THUMB_LENGTH: f32 = 17.0;

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct BarFacts: u16 {
        const HOVERED = 1;
        const PRESSED = 1 << 1;
        const HORIZONTAL = 1 << 2;
        const VERTICAL = 1 << 3;
        const DECREMENT = 1 << 4;
        const INCREMENT = 1 << 5;
        const START = 1 << 6;
        const END = 1 << 7;
        const SINGLE_BUTTON = 1 << 8;
        const CORNER_PRESENT = 1 << 9;
        const ENABLED = 1 << 10;
        const DISABLED = 1 << 11;
    }
}

impl BarFacts {
    fn named_by(state: &NonTSPseudoClass) -> Self {
        match *state {
            NonTSPseudoClass::Hover => Self::HOVERED,
            NonTSPseudoClass::Active => Self::PRESSED,
            NonTSPseudoClass::Enabled => Self::ENABLED,
            NonTSPseudoClass::Disabled => Self::DISABLED,
            NonTSPseudoClass::Scrollbar(state) => match state {
                ScrollbarState::Horizontal => Self::HORIZONTAL,
                ScrollbarState::Vertical => Self::VERTICAL,
                ScrollbarState::Decrement => Self::DECREMENT,
                ScrollbarState::Increment => Self::INCREMENT,
                ScrollbarState::Start => Self::START,
                ScrollbarState::End => Self::END,
                ScrollbarState::SingleButton => Self::SINGLE_BUTTON,
                ScrollbarState::CornerPresent => Self::CORNER_PRESENT,
                ScrollbarState::DoubleButton
                | ScrollbarState::NoButton
                | ScrollbarState::WindowInactive => Self::empty(),
            },
            _ => Self::empty(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarPiece {
    Bar,
    Track,
    Part(ScrollbarPart),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarMoment {
    pub axis: AbsoluteAxis,
    pub hovered: Option<ScrollbarPart>,
    pub pressed: Option<ScrollbarPart>,
    pub is_enabled: bool,
    pub has_corner: bool,
}

impl BarMoment {
    fn facts(self, piece: BarPiece) -> BarFacts {
        let covers = |part: Option<ScrollbarPart>| match piece {
            BarPiece::Bar => part.is_some(),
            BarPiece::Track => matches!(
                part,
                Some(
                    ScrollbarPart::Thumb
                        | ScrollbarPart::TrackBeforeThumb
                        | ScrollbarPart::TrackAfterThumb
                )
            ),
            BarPiece::Part(own) => part == Some(own),
        };
        let place = match piece {
            BarPiece::Part(ScrollbarPart::StartButton | ScrollbarPart::TrackBeforeThumb) => {
                BarFacts::START | BarFacts::DECREMENT | BarFacts::SINGLE_BUTTON
            }
            BarPiece::Part(ScrollbarPart::EndButton | ScrollbarPart::TrackAfterThumb) => {
                BarFacts::END | BarFacts::INCREMENT | BarFacts::SINGLE_BUTTON
            }
            BarPiece::Part(ScrollbarPart::StartForwardButton) => {
                BarFacts::START | BarFacts::INCREMENT
            }
            BarPiece::Part(ScrollbarPart::EndBackButton) => BarFacts::END | BarFacts::DECREMENT,
            _ => BarFacts::empty(),
        };
        let mut facts = place;
        facts.set(BarFacts::HOVERED, covers(self.hovered));
        facts.set(BarFacts::PRESSED, covers(self.pressed));
        facts.set(BarFacts::HORIZONTAL, self.axis == AbsoluteAxis::Horizontal);
        facts.set(BarFacts::VERTICAL, self.axis == AbsoluteAxis::Vertical);
        facts.set(BarFacts::CORNER_PRESENT, self.has_corner);
        facts.set(BarFacts::ENABLED, self.is_enabled);
        facts.set(BarFacts::DISABLED, !self.is_enabled);
        facts
    }

    fn all(piece: BarPiece) -> impl Iterator<Item = Self> {
        let own = match piece {
            BarPiece::Bar | BarPiece::Track => ScrollbarPart::Thumb,
            BarPiece::Part(part) => part,
        };
        let pointers = [(None, None), (Some(own), None), (Some(own), Some(own))];
        (0..24_usize).map(move |index| {
            let (hovered, pressed) = pointers[index / 8];
            Self {
                axis: if index & 1 == 0 {
                    AbsoluteAxis::Vertical
                } else {
                    AbsoluteAxis::Horizontal
                },
                hovered,
                pressed,
                is_enabled: index & 2 == 0,
                has_corner: index & 4 != 0,
            }
        })
    }
}

#[derive(Clone)]
pub struct BarLook {
    pub style: ServoArc<ComputedValues>,
    pub background_images: Vec<Option<ImageResourceData>>,
}

impl BarLook {
    fn new(style: ServoArc<ComputedValues>) -> Self {
        Self {
            style,
            background_images: Vec::new(),
        }
    }

    fn image_urls(&self) -> impl Iterator<Item = Option<&ServoArc<Url>>> {
        let images = &self.style.get_background().background_image.0;
        images.iter().map(|image| match image {
            Image::Url(ComputedUrl::Valid(url)) => Some(url),
            _ => None,
        })
    }

    fn length(&self, axis: AbsoluteAxis, bar_length: f64, automatic: f32) -> f64 {
        let position = self.style.get_position();
        let basis = CSSPixelLength::new(bar_length.to_f32().unwrap_or(0.0));
        let (size, shortest, longest) = match axis {
            AbsoluteAxis::Horizontal => (&position.width, &position.min_width, &position.max_width),
            AbsoluteAxis::Vertical => {
                (&position.height, &position.min_height, &position.max_height)
            }
        };
        let resolved = |size: &Size| match size {
            Size::LengthPercentage(value) => Some(value.0.resolve(basis).px()),
            _ => None,
        };
        let longest = match longest {
            MaxSize::LengthPercentage(value) => value.0.resolve(basis).px(),
            _ => f32::INFINITY,
        };
        let length = resolved(size)
            .unwrap_or(automatic)
            .min(longest)
            .max(resolved(shortest).unwrap_or(0.0));
        f64::from(length.max(0.0))
    }
}

#[derive(Clone, Default)]
struct PartLooks {
    asked: BarFacts,
    looks: SmallVec<[(BarFacts, Option<BarLook>); 1]>,
}

impl PartLooks {
    fn at(&self, facts: BarFacts) -> Option<&BarLook> {
        let facts = facts & self.asked;
        self.looks
            .iter()
            .find(|(own, _)| *own == facts)
            .and_then(|(_, look)| look.as_ref())
    }
}

#[derive(Clone)]
pub struct CustomScrollbar {
    bar: PartLooks,
    button: PartLooks,
    track: PartLooks,
    track_piece: PartLooks,
    thumb: PartLooks,
    corner: PartLooks,
    pub(crate) sizes: BarSizes,
}

impl CustomScrollbar {
    #[must_use]
    pub fn look(&self, piece: BarPiece, moment: BarMoment) -> Option<&BarLook> {
        let looks = match piece {
            BarPiece::Bar => &self.bar,
            BarPiece::Track => &self.track,
            BarPiece::Part(ScrollbarPart::Bar) => return None,
            BarPiece::Part(ScrollbarPart::Thumb) => &self.thumb,
            BarPiece::Part(ScrollbarPart::TrackBeforeThumb | ScrollbarPart::TrackAfterThumb) => {
                &self.track_piece
            }
            BarPiece::Part(
                ScrollbarPart::StartButton
                | ScrollbarPart::EndButton
                | ScrollbarPart::StartForwardButton
                | ScrollbarPart::EndBackButton,
            ) => &self.button,
        };
        let look = looks.at(moment.facts(piece))?;
        let display = look.style.clone_display();
        let is_second_button = matches!(
            piece,
            BarPiece::Part(ScrollbarPart::StartForwardButton | ScrollbarPart::EndBackButton)
        );
        let is_shown = if is_second_button {
            display == Display::Block
        } else {
            !display.is_none()
        };
        is_shown.then_some(look)
    }

    #[must_use]
    pub fn corner(&self) -> Option<&BarLook> {
        self.corner
            .at(BarFacts::empty())
            .filter(|look| !look.style.clone_display().is_none())
    }

    pub(crate) fn thickness(&self, axis: AbsoluteAxis) -> f64 {
        f64::from(match axis {
            AbsoluteAxis::Vertical => self.sizes.width(),
            AbsoluteAxis::Horizontal => self.sizes.height(),
        })
    }

    pub(crate) fn min_thumb_length(&self, moment: BarMoment, bar_length: f64) -> f64 {
        self.look(BarPiece::Part(ScrollbarPart::Thumb), moment)
            .map_or(f64::from(MIN_THUMB_LENGTH), |thumb| {
                thumb.length(moment.axis, bar_length, MIN_THUMB_LENGTH)
            })
    }

    pub(crate) fn button_length(
        &self,
        part: ScrollbarPart,
        moment: BarMoment,
        bar_length: f64,
    ) -> f64 {
        self.look(BarPiece::Part(part), moment)
            .map_or(0.0, |button| {
                button
                    .length(moment.axis, bar_length, DEFAULT_THICKNESS)
                    .floor()
            })
    }

    pub(crate) fn track_margins(&self, moment: BarMoment, bar_length: f64) -> (f64, f64) {
        let Some(track) = self.look(BarPiece::Track, moment) else {
            return (0.0, 0.0);
        };
        let margins = track.style.get_margin();
        let (before, after) = match moment.axis {
            AbsoluteAxis::Horizontal => (&margins.margin_left, &margins.margin_right),
            AbsoluteAxis::Vertical => (&margins.margin_top, &margins.margin_bottom),
        };
        let basis = CSSPixelLength::new(bar_length.to_f32().unwrap_or(0.0));
        let resolved = |margin: &Margin| match margin {
            Margin::LengthPercentage(value) => f64::from(value.resolve(basis).px()).round(),
            _ => 0.0,
        };
        (resolved(before), resolved(after))
    }

    fn images(&self) -> Vec<ImageResourceData> {
        [&self.bar, &self.button, &self.track]
            .into_iter()
            .chain([&self.track_piece, &self.thumb, &self.corner])
            .flat_map(|part| &part.looks)
            .filter_map(|(_, look)| look.as_ref())
            .flat_map(|look| look.background_images.iter().flatten())
            .cloned()
            .collect()
    }

    fn all_looks_mut(&mut self) -> impl Iterator<Item = &mut BarLook> {
        [
            &mut self.bar,
            &mut self.button,
            &mut self.track,
            &mut self.track_piece,
            &mut self.thumb,
            &mut self.corner,
        ]
        .into_iter()
        .flat_map(|part| part.looks.iter_mut())
        .filter_map(|(_, look)| look.as_mut())
    }

    pub(crate) fn fill_image(&mut self, url: &str, image: &ImageData) {
        for look in self.all_looks_mut() {
            for waiting in look.background_images.iter_mut().flatten() {
                if waiting.url.as_str() == url {
                    waiting.status = Status::Ok;
                    waiting.image = image.clone();
                }
            }
        }
    }
}

pub(crate) fn may_style_scrollbars(node: &Node, style: &ComputedValues) -> bool {
    let scrolls = |overflow| matches!(overflow, Overflow::Scroll | Overflow::Auto);
    let is_viewport_source = node.element_data().is_some_and(|element| {
        matches!(
            element.name.local,
            local_name!("html") | local_name!("body")
        )
    });
    node.has_custom_scrollbar()
        || is_viewport_source
        || scrolls(style.clone_overflow_x())
        || scrolls(style.clone_overflow_y())
}

struct PartMatcher<'doc> {
    doc: &'doc BaseDocument,
    node: &'doc Node,
    styles: &'doc ComputedValues,
    guards: &'doc StylesheetGuards<'doc>,
}

impl PartMatcher<'_> {
    fn inputs(
        &self,
        pseudo: PseudoElement,
        holds: &dyn Fn(&NonTSPseudoClass) -> bool,
    ) -> CascadeInputs {
        self.doc
            .matched_pseudo_inputs(self.node, pseudo, self.styles, holds, self.guards)
    }

    fn look(&self, pseudo: PseudoElement, inputs: CascadeInputs) -> Option<BarLook> {
        if inputs.rules.as_ref().is_none_or(is_root) {
            return None;
        }
        let style = self.doc.stylist.compute_pseudo_element_style_with_inputs(
            inputs,
            &pseudo,
            self.guards,
            Some(self.styles),
            Some(self.node),
        );
        Some(BarLook::new(style))
    }

    fn looks(&self, pseudo: PseudoElement, pieces: &[BarPiece]) -> PartLooks {
        let asked = Cell::new(BarFacts::empty());
        let note = |state: &NonTSPseudoClass| {
            asked.set(asked.get() | BarFacts::named_by(state));
            false
        };
        let stateless = self.inputs(pseudo, &note);
        let asked = asked.get();
        let mut looks = SmallVec::new();
        if asked.is_empty() {
            looks.push((asked, self.look(pseudo, stateless)));
            return PartLooks { asked, looks };
        }
        let mut seen: Vec<(Option<StrongRuleNode>, Option<BarLook>)> = Vec::new();
        let facts = pieces
            .iter()
            .flat_map(|&piece| BarMoment::all(piece).map(move |moment| moment.facts(piece)));
        for facts in facts {
            let facts = facts & asked;
            if looks.iter().any(|(own, _)| *own == facts) {
                continue;
            }
            let holds = |state: &NonTSPseudoClass| facts.intersects(BarFacts::named_by(state));
            let inputs = self.inputs(pseudo, &holds);
            let known = seen.iter().find(|(rules, _)| *rules == inputs.rules);
            let look = if let Some((_, look)) = known {
                look.clone()
            } else {
                let rules = inputs.rules.clone();
                let look = self.look(pseudo, inputs);
                seen.push((rules, look.clone()));
                look
            };
            looks.push((facts, look));
        }
        PartLooks { asked, looks }
    }
}

fn is_root(rules: &StrongRuleNode) -> bool {
    rules.parent().is_none()
}

impl BaseDocument {
    pub(crate) fn refresh_custom_scrollbar(&mut self, node_id: NodeId) {
        if !self.nodes.contains_key(node_id) {
            return;
        }
        let mut current = self.matched_scrollbar(node_id);
        let stored = self.nodes.custom_scrollbar(node_id);
        let has_same_size = match (&current, stored) {
            (None, None) => return,
            (Some(current), Some(stored)) => current.sizes == stored.sizes,
            _ => false,
        };
        if let Some(current) = &mut current {
            let known = stored.map_or_else(Vec::new, CustomScrollbar::images);
            for look in current.all_looks_mut() {
                let urls: SmallVec<[_; 1]> = look.image_urls().map(Option::<&_>::cloned).collect();
                if urls.iter().any(Option::is_some) {
                    look.background_images = urls
                        .into_iter()
                        .map(|url| {
                            let url = url?;
                            let kept = known.iter().find(|image| image.url == url).cloned();
                            Some(kept.unwrap_or_else(|| {
                                self.style_image(node_id, url, ImageType::ScrollbarPart)
                            }))
                        })
                        .collect();
                }
            }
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
        let matcher = PartMatcher {
            doc: self,
            node,
            styles: &styles,
            guards: &guards,
        };
        let stateless = matcher.inputs(PseudoElement::WebkitScrollbar, &|_| false);
        if stateless.rules.as_ref().is_none_or(is_root) {
            return None;
        }
        let part = |part| BarPiece::Part(part);
        let mut custom = CustomScrollbar {
            bar: matcher.looks(PseudoElement::WebkitScrollbar, &[BarPiece::Bar]),
            button: matcher.looks(
                PseudoElement::WebkitScrollbarButton,
                &[
                    part(ScrollbarPart::StartButton),
                    part(ScrollbarPart::EndButton),
                    part(ScrollbarPart::StartForwardButton),
                    part(ScrollbarPart::EndBackButton),
                ],
            ),
            track: matcher.looks(PseudoElement::WebkitScrollbarTrack, &[BarPiece::Track]),
            track_piece: matcher.looks(
                PseudoElement::WebkitScrollbarTrackPiece,
                &[
                    part(ScrollbarPart::TrackBeforeThumb),
                    part(ScrollbarPart::TrackAfterThumb),
                ],
            ),
            thumb: matcher.looks(
                PseudoElement::WebkitScrollbarThumb,
                &[part(ScrollbarPart::Thumb)],
            ),
            corner: matcher.looks(PseudoElement::WebkitScrollbarCorner, &[]),
            sizes: BarSizes::new(0.0, 0.0),
        };
        let thickness = |axis| {
            let moment = BarMoment {
                axis,
                hovered: None,
                pressed: None,
                is_enabled: true,
                has_corner: false,
            };
            custom.look(BarPiece::Bar, moment).map_or(0.0, |bar| {
                let position = bar.style.get_position();
                length_px(match axis {
                    AbsoluteAxis::Vertical => &position.width,
                    AbsoluteAxis::Horizontal => &position.height,
                })
                .unwrap_or(DEFAULT_THICKNESS)
            })
        };
        custom.sizes = BarSizes::new(
            thickness(AbsoluteAxis::Vertical),
            thickness(AbsoluteAxis::Horizontal),
        );
        Some(custom)
    }
}

fn length_px(size: &Size) -> Option<f32> {
    match size {
        Size::LengthPercentage(value) => value.0.to_length().map(CSSPixelLength::px),
        _ => None,
    }
}
