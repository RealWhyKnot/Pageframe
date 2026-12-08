use style::context::QuirksMode;
use style::properties::{
    PropertyDeclaration, PropertyId, SourcePropertyDeclaration, parse_one_declaration_into,
};
use style::stylesheets::{CssRuleType, Origin, UrlExtraData};
use style::values::computed::easing::ComputedTimingFunction;
use style::values::generics::easing::{BeforeFlag, TimingKeyword};
use style_traits::ParsingMode;

const TIME_EPSILON: f64 = 1e-9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillMode {
    None,
    Forwards,
    Backwards,
    Both,
}

impl FillMode {
    const fn fills_backwards(self) -> bool {
        matches!(self, Self::Backwards | Self::Both)
    }

    const fn fills_forwards(self) -> bool {
        matches!(self, Self::Forwards | Self::Both)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackDirection {
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Before,
    Active,
    After,
}

#[derive(Clone, Debug)]
pub struct Easing(ComputedTimingFunction);

impl Default for Easing {
    fn default() -> Self {
        Self(ComputedTimingFunction::Keyword(TimingKeyword::Linear))
    }
}

impl Easing {
    pub(crate) fn parse(text: &str, url_data: &UrlExtraData) -> Option<Self> {
        let property =
            PropertyId::parse_enabled_for_all_content("animation-timing-function").ok()?;
        let mut source = SourcePropertyDeclaration::default();
        parse_one_declaration_into(
            &mut source,
            property,
            text,
            Origin::Author,
            url_data,
            None,
            ParsingMode::DEFAULT,
            QuirksMode::NoQuirks,
            CssRuleType::Style,
        )
        .ok()?;
        let declaration = source.drain().declarations.next()?;
        let PropertyDeclaration::AnimationTimingFunction(list) = declaration else {
            return None;
        };
        match &*list.0 {
            [single] => Some(Self(single.to_computed_value_without_context())),
            _ => None,
        }
    }

    pub(crate) fn apply(&self, progress: f64, before: bool, epsilon: f64) -> f64 {
        let flag = if before {
            BeforeFlag::Set
        } else {
            BeforeFlag::Unset
        };
        self.0.calculate_output(progress, flag, epsilon)
    }
}

#[derive(Clone, Debug)]
pub struct EffectTiming {
    pub delay: f64,
    pub end_delay: f64,
    pub fill: FillMode,
    pub iteration_start: f64,
    pub iterations: f64,
    pub duration: f64,
    pub direction: PlaybackDirection,
    pub easing: Easing,
}

impl Default for EffectTiming {
    fn default() -> Self {
        Self {
            delay: 0.0,
            end_delay: 0.0,
            fill: FillMode::None,
            iteration_start: 0.0,
            iterations: 1.0,
            duration: 0.0,
            direction: PlaybackDirection::Normal,
            easing: Easing::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ComputedTiming {
    pub end_time: f64,
    pub active_duration: f64,
    pub local_time: Option<f64>,
    pub progress: Option<f64>,
    pub current_iteration: Option<f64>,
}

pub(crate) fn same_time(left: f64, right: f64) -> bool {
    left.total_cmp(&right).is_eq() || (left - right).abs() <= TIME_EPSILON
}

impl EffectTiming {
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        if !self.delay.is_finite() || !self.end_delay.is_finite() {
            return Err("delay and endDelay must be finite numbers");
        }
        if !self.iteration_start.is_finite() || self.iteration_start < 0.0 {
            return Err("iterationStart must be a finite non-negative number");
        }
        if self.iterations.is_nan() || self.iterations < 0.0 {
            return Err("iterations must be a non-negative number");
        }
        if self.duration.is_nan() || self.duration < 0.0 {
            return Err("duration must be a non-negative number");
        }
        Ok(())
    }

    pub(crate) fn active_duration(&self) -> f64 {
        if self.duration == 0.0 || self.iterations == 0.0 {
            0.0
        } else {
            self.duration * self.iterations
        }
    }

    pub(crate) fn end_time(&self) -> f64 {
        (self.delay + self.active_duration() + self.end_delay).max(0.0)
    }

    fn phase(&self, local: f64, backwards: bool) -> Phase {
        let end = self.end_time();
        let before_boundary = self.delay.min(end).max(0.0);
        let after_boundary = (self.delay + self.active_duration()).min(end).max(0.0);
        if local < before_boundary || (backwards && same_time(local, before_boundary)) {
            Phase::Before
        } else if local > after_boundary || (!backwards && same_time(local, after_boundary)) {
            Phase::After
        } else {
            Phase::Active
        }
    }

    fn active_time(&self, local: f64, phase: Phase) -> Option<f64> {
        match phase {
            Phase::Before => self
                .fill
                .fills_backwards()
                .then(|| (local - self.delay).max(0.0)),
            Phase::Active => Some(local - self.delay),
            Phase::After => self
                .fill
                .fills_forwards()
                .then(|| (local - self.delay).min(self.active_duration()).max(0.0)),
        }
    }

    fn plays_forwards(&self, iteration: f64) -> bool {
        let even = !iteration.is_finite() || iteration % 2.0 == 0.0;
        match self.direction {
            PlaybackDirection::Normal => true,
            PlaybackDirection::Reverse => false,
            PlaybackDirection::Alternate => even,
            PlaybackDirection::AlternateReverse => !iteration.is_finite() || !even,
        }
    }

    fn easing_epsilon(&self) -> f64 {
        if self.duration > 0.0 && self.duration.is_finite() {
            1.0 / (200.0 * self.duration / 1000.0)
        } else {
            1e-7
        }
    }

    #[must_use]
    pub fn compute(&self, local: Option<f64>, backwards: bool) -> ComputedTiming {
        let active_duration = self.active_duration();
        let mut computed = ComputedTiming {
            end_time: self.end_time(),
            active_duration,
            local_time: local,
            progress: None,
            current_iteration: None,
        };
        let Some(local) = local else {
            return computed;
        };
        let phase = self.phase(local, backwards);
        let Some(active_time) = self.active_time(local, phase) else {
            return computed;
        };
        let overall = if self.duration == 0.0 {
            if phase == Phase::Before {
                0.0
            } else {
                self.iterations
            }
        } else {
            active_time / self.duration
        } + self.iteration_start;
        let raw = if overall.is_infinite() {
            self.iteration_start % 1.0
        } else {
            overall % 1.0
        };
        let wraps = raw == 0.0
            && phase != Phase::Before
            && same_time(active_time, active_duration)
            && self.iterations != 0.0;
        let simple = if wraps { 1.0 } else { raw };
        let iteration = if phase == Phase::After && self.iterations.is_infinite() {
            f64::INFINITY
        } else if wraps {
            overall.floor() - 1.0
        } else {
            overall.floor()
        };
        let forwards = self.plays_forwards(iteration);
        let directed = if forwards { simple } else { 1.0 - simple };
        let before = (phase == Phase::Before && forwards) || (phase == Phase::After && !forwards);
        computed.progress = Some(self.easing.apply(directed, before, self.easing_epsilon()));
        computed.current_iteration = Some(iteration);
        computed
    }
}
