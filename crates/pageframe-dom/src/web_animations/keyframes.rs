use num_traits::ToPrimitive as _;
use style::context::{QuirksMode, TreeCountingCaches};
use style::dom::DummyElementContext;
use style::properties::animated_properties::AnimationValue;
use style::properties::declaration_block::{Importance, parse_style_attribute};
use style::properties::{
    ComputedValues, LonghandId, PropertyDeclarationBlock, PropertyDeclarationId, StyleBuilder,
};
use style::rule_cache::RuleCacheConditions;
use style::rule_tree::RuleCascadeFlags;
use style::stylesheets::container_rule::ContainerSizeQuery;
use style::stylesheets::{CssRuleType, UrlExtraData};
use style::stylist::Stylist;
use style::values::animated::{Animate as _, Procedure};
use style::values::computed::Context;

use super::timing::Easing;

const KEYFRAME_EASING_EPSILON: f64 = 1e-7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompositeMode {
    Replace,
    Add,
    Accumulate,
}

#[derive(Clone, Debug, Default)]
pub struct KeyframeInput {
    pub offset: Option<f64>,
    pub easing: String,
    pub declarations: String,
}

pub(crate) struct Keyframe {
    offset: f64,
    easing: Easing,
    block: PropertyDeclarationBlock,
}

fn compute_offsets(raw: &[Option<f64>]) -> Result<Vec<f64>, &'static str> {
    let mut previous = 0.0_f64;
    for offset in raw.iter().flatten() {
        if !(0.0..=1.0).contains(offset) {
            return Err("Offsets must be null or numbers in the range [0, 1]");
        }
        if *offset < previous {
            return Err("Offsets must be monotonically non-decreasing");
        }
        previous = *offset;
    }
    let mut known = raw.to_vec();
    if let Some(last) = known.last_mut()
        && last.is_none()
    {
        *last = Some(1.0);
    }
    if known.len() > 1
        && let Some(first) = known.first_mut()
        && first.is_none()
    {
        *first = Some(0.0);
    }
    let mut computed = Vec::with_capacity(known.len());
    let mut anchor: Option<(usize, f64)> = None;
    for (index, offset) in known.iter().enumerate() {
        let Some(value) = *offset else {
            continue;
        };
        if let Some((from_index, from_value)) = anchor {
            let gap = index - from_index;
            let span = gap.to_f64().unwrap_or(1.0);
            for step in 1..gap {
                let fraction = step.to_f64().unwrap_or_default() / span;
                computed.push(from_value + (value - from_value) * fraction);
            }
        }
        computed.push(value);
        anchor = Some((index, value));
    }
    Ok(computed)
}

impl Keyframe {
    pub(crate) fn offset(&self) -> f64 {
        self.offset
    }

    pub(crate) fn parse_all(
        inputs: &[KeyframeInput],
        url_data: &UrlExtraData,
    ) -> Result<Vec<Self>, &'static str> {
        let raw: Vec<Option<f64>> = inputs.iter().map(|input| input.offset).collect();
        let offsets = compute_offsets(&raw)?;
        inputs
            .iter()
            .zip(offsets)
            .map(|(input, offset)| {
                let easing = Easing::parse(&input.easing, url_data).ok_or("Invalid easing")?;
                let block = parse_style_attribute(
                    &input.declarations,
                    url_data,
                    None,
                    QuirksMode::NoQuirks,
                    CssRuleType::Keyframe,
                );
                Ok(Self {
                    offset,
                    easing,
                    block,
                })
            })
            .collect()
    }
}

struct Stop {
    offset: f64,
    easing: Option<usize>,
    value: AnimationValue,
}

struct Track {
    stops: Vec<Stop>,
    underlying: Option<AnimationValue>,
}

impl Track {
    fn animates_same_property(&self, value: &AnimationValue) -> bool {
        self.stops
            .first()
            .is_some_and(|first| first.value.id() == value.id())
    }

    fn complete(&mut self, style: &ComputedValues) {
        let Some(first) = self.stops.first() else {
            return;
        };
        self.underlying = AnimationValue::from_computed_values(first.value.id(), style);
        let Some(underlying) = &self.underlying else {
            return;
        };
        if self.stops.first().is_some_and(|stop| stop.offset > 0.0) {
            self.stops.insert(
                0,
                Stop {
                    offset: 0.0,
                    easing: None,
                    value: underlying.clone(),
                },
            );
        }
        if self.stops.last().is_some_and(|stop| stop.offset < 1.0) {
            self.stops.push(Stop {
                offset: 1.0,
                easing: None,
                value: underlying.clone(),
            });
        }
    }

    fn interval(&self, progress: f64) -> (usize, usize) {
        let last = self.stops.len().saturating_sub(1);
        let start = if progress < 0.0 {
            0
        } else if progress >= 1.0 {
            last.saturating_sub(1)
        } else {
            self.stops
                .iter()
                .rposition(|stop| stop.offset <= progress && stop.offset < 1.0)
                .unwrap_or(0)
        };
        (start, (start + 1).min(last))
    }

    fn sample(&self, keyframes: &[Keyframe], progress: f64) -> Option<AnimationValue> {
        let first = self.stops.first()?;
        let last = self.stops.last()?;
        let stacked_at =
            |edge: fn(&Stop) -> bool| self.stops.iter().filter(|stop| edge(stop)).count() > 1;
        if self.stops.len() == 1 || (progress < 0.0 && stacked_at(|stop| stop.offset <= 0.0)) {
            return Some(first.value.clone());
        }
        if progress >= 1.0 && stacked_at(|stop| stop.offset >= 1.0) {
            return Some(last.value.clone());
        }
        let (start, end) = self.interval(progress);
        let from = self.stops.get(start)?;
        let to = self.stops.get(end)?;
        let span = to.offset - from.offset;
        let local = if span > 0.0 {
            (progress - from.offset) / span
        } else {
            1.0
        };
        let eased = from
            .easing
            .and_then(|index| keyframes.get(index))
            .map_or(local, |frame| {
                frame.easing.apply(local, false, KEYFRAME_EASING_EPSILON)
            });
        Some(
            from.value
                .animate(&to.value, Procedure::Interpolate { progress: eased })
                .unwrap_or_else(|()| {
                    if eased < 0.5 {
                        from.value.clone()
                    } else {
                        to.value.clone()
                    }
                }),
        )
    }

    fn composite(&self, value: AnimationValue, mode: CompositeMode) -> AnimationValue {
        let procedure = match mode {
            CompositeMode::Replace => return value,
            CompositeMode::Add => Procedure::Add,
            CompositeMode::Accumulate => Procedure::Accumulate { count: 1 },
        };
        self.underlying
            .as_ref()
            .and_then(|base| base.animate(&value, procedure).ok())
            .unwrap_or(value)
    }
}

pub(crate) struct ResolvedEffect {
    tracks: Vec<Track>,
}

impl ResolvedEffect {
    pub(crate) fn resolve(
        keyframes: &[Keyframe],
        stylist: &Stylist,
        style: &ComputedValues,
    ) -> Self {
        let mut conditions = RuleCacheConditions::default();
        let mut caches = TreeCountingCaches::default();
        let builder =
            StyleBuilder::for_inheritance(stylist.device(), Some(stylist), Some(style), None);
        let mut context = Context::new(
            builder,
            stylist.quirks_mode(),
            &mut conditions,
            ContainerSizeQuery::none(),
            RuleCascadeFlags::empty(),
            &DummyElementContext,
            &mut caches,
        );
        context.builder.substitution_functions.custom_properties =
            style.custom_properties().clone();
        let defaults = stylist.device().default_computed_values();
        let mut tracks: Vec<Track> = Vec::new();
        for (index, keyframe) in keyframes.iter().enumerate() {
            for value in keyframe
                .block
                .to_animation_value_iter(&mut context, style, defaults)
            {
                let stop = Stop {
                    offset: keyframe.offset,
                    easing: Some(index),
                    value,
                };
                match tracks
                    .iter_mut()
                    .find(|track| track.animates_same_property(&stop.value))
                {
                    Some(track) => track.stops.push(stop),
                    None => tracks.push(Track {
                        stops: vec![stop],
                        underlying: None,
                    }),
                }
            }
        }
        for track in &mut tracks {
            track.complete(style);
        }
        Self { tracks }
    }

    pub(crate) fn sample_into(
        &self,
        keyframes: &[Keyframe],
        progress: f64,
        mode: CompositeMode,
        out: &mut PropertyDeclarationBlock,
    ) {
        for track in &self.tracks {
            if let Some(value) = track.sample(keyframes, progress) {
                let value = track.composite(value, mode);
                out.push(value.uncompute(), Importance::Normal);
            }
        }
    }

    pub(crate) fn animates(&self, id: LonghandId) -> bool {
        self.tracks.iter().any(|track| {
            track
                .stops
                .first()
                .is_some_and(|stop| stop.value.id() == PropertyDeclarationId::Longhand(id))
        })
    }

    pub(crate) fn covers(&self, other: &Self) -> bool {
        other.tracks.iter().all(|theirs| {
            theirs.stops.first().is_none_or(|stop| {
                self.tracks
                    .iter()
                    .any(|mine| mine.animates_same_property(&stop.value))
            })
        })
    }
}
