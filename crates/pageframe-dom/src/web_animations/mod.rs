mod basis;
mod keyframes;
mod playback;
mod timing;

use std::sync::atomic::Ordering;

use pageframe_traits::node_id::NodeId;
use style::invalidation::element::restyle_hints::RestyleHint;
use style::properties::PropertyDeclarationBlock;
use style::servo_arc::Arc as ServoArc;
use style::shared_lock::{Locked, SharedRwLock};
use web_time::Instant;

use crate::BaseDocument;
use basis::CachedEffect;
use keyframes::{Keyframe, ResolvedEffect};
use playback::Playback;

pub use keyframes::{CompositeMode, KeyframeInput};
pub use playback::{PlayState, PlaybackCommand};
pub use timing::{ComputedTiming, Easing, EffectTiming, FillMode, PlaybackDirection};

pub(crate) type AnimationRule = ServoArc<Locked<PropertyDeclarationBlock>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebAnimationError {
    InvalidState(&'static str),
    Type(&'static str),
}

#[derive(Clone, Debug)]
pub struct WebAnimationSpec {
    pub target: Option<NodeId>,
    pub keyframes: Vec<KeyframeInput>,
    pub timing: EffectTiming,
    pub composite: CompositeMode,
    pub start_time: Option<f64>,
    pub hold_time: Option<f64>,
    pub playback_rate: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct WebAnimationState {
    pub play_state: PlayState,
    pub current_time: Option<f64>,
    pub start_time: Option<f64>,
    pub playback_rate: f64,
    pub persisted: bool,
    pub timing: ComputedTiming,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Applied {
    Stale,
    NoEffect,
    Progress(u64),
}

struct WebAnimation {
    id: u64,
    target: Option<NodeId>,
    keyframes: Vec<Keyframe>,
    timing: EffectTiming,
    composite: CompositeMode,
    playback: Playback,
    persisted: bool,
    resolved: Option<CachedEffect>,
    applied: Applied,
}

impl WebAnimation {
    fn end(&self) -> f64 {
        self.timing.end_time()
    }

    fn play_state(&self, now: f64) -> PlayState {
        self.playback.play_state(now, self.end())
    }

    fn computed(&self, now: f64) -> ComputedTiming {
        let local = self.playback.current_time(now, self.end());
        self.timing.compute(local, self.playback.rate < 0.0)
    }

    fn progress(&self, now: f64) -> Option<f64> {
        self.computed(now).progress
    }

    fn desired(&self, now: f64) -> Applied {
        self.progress(now).map_or(Applied::NoEffect, |progress| {
            Applied::Progress(progress.to_bits())
        })
    }

    fn is_relevant(&self, now: f64) -> bool {
        matches!(self.play_state(now), PlayState::Running | PlayState::Paused)
            || self.progress(now).is_some()
    }

    fn is_filling_finished(&self, now: f64) -> bool {
        self.play_state(now) == PlayState::Finished && self.progress(now).is_some()
    }

    fn state(&self, now: f64) -> WebAnimationState {
        let end = self.end();
        WebAnimationState {
            play_state: self.playback.play_state(now, end),
            current_time: self.playback.current_time(now, end),
            start_time: self.playback.start_time,
            playback_rate: self.playback.rate,
            persisted: self.persisted,
            timing: self.computed(now),
        }
    }
}

#[derive(Default)]
struct TimelineSample {
    time_ms: f64,
    at: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct WebAnimationSet {
    animations: Vec<WebAnimation>,
    next_id: u64,
    timeline: TimelineSample,
    dropped: Vec<u64>,
    awaiting_style: Vec<NodeId>,
}

impl WebAnimationSet {
    fn now(&self) -> f64 {
        let elapsed = self
            .timeline
            .at
            .map_or(0.0, |at| at.elapsed().as_secs_f64() * 1000.0);
        self.timeline.time_ms + elapsed
    }

    fn find(&self, id: u64) -> Option<&WebAnimation> {
        let index = self.index_of(id)?;
        self.animations.get(index)
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.animations
            .binary_search_by_key(&id, |animation| animation.id)
            .ok()
    }

    fn any_live(
        &self,
        is_live: impl Fn(NodeId) -> bool,
        check: impl Fn(&WebAnimation, f64) -> bool,
    ) -> bool {
        if self.animations.is_empty() {
            return false;
        }
        let now = self.now();
        self.animations
            .iter()
            .any(|animation| animation.target.is_some_and(&is_live) && check(animation, now))
    }

    pub(crate) fn is_awaiting_style(&self) -> bool {
        !self.awaiting_style.is_empty()
    }

    fn await_style(&mut self, target: NodeId) {
        if !self.awaiting_style.contains(&target) {
            self.awaiting_style.push(target);
        }
    }

    fn targets(&self, target: NodeId) -> bool {
        self.animations
            .iter()
            .any(|animation| animation.target == Some(target))
    }

    fn is_spent(&self, index: usize, now: f64) -> bool {
        let Some(animation) = self.animations.get(index) else {
            return false;
        };
        if animation.persisted || animation.play_state(now) != PlayState::Finished {
            return false;
        }
        if animation.target.is_none() || animation.progress(now).is_none() {
            return true;
        }
        let Some(mine) = &animation.resolved else {
            return false;
        };
        self.animations.iter().skip(index + 1).any(|later| {
            later.target == animation.target
                && later.is_filling_finished(now)
                && later
                    .resolved
                    .as_ref()
                    .is_some_and(|theirs| theirs.effect.covers(&mine.effect))
        })
    }
}

pub(crate) fn merge_animation_rules(
    css: Option<AnimationRule>,
    web: &AnimationRule,
    lock: &SharedRwLock,
) -> AnimationRule {
    let Some(css) = css else {
        return ServoArc::clone(web);
    };
    let block = {
        let guard = lock.read();
        let mut block = css.read_with(&guard).clone();
        for (declaration, importance) in web.read_with(&guard).declaration_importance_iter() {
            block.push(declaration.clone(), importance);
        }
        block
    };
    ServoArc::new(lock.wrap(block))
}

impl BaseDocument {
    pub fn set_animation_timeline(&mut self, time_ms: f64, advancing: bool) {
        self.web_animations.timeline = TimelineSample {
            time_ms,
            at: advancing.then(Instant::now),
        };
    }

    #[must_use]
    pub fn animation_timeline_time(&self) -> f64 {
        self.web_animations.now()
    }

    #[must_use]
    pub fn has_web_animations(&self) -> bool {
        !self.web_animations.animations.is_empty()
    }

    #[must_use]
    pub fn parse_animation_easing(&self, text: &str) -> Option<Easing> {
        Easing::parse(text, &self.url.url_extra_data())
    }

    pub fn check_keyframes(
        &self,
        keyframes: &[KeyframeInput],
    ) -> Result<Vec<f64>, WebAnimationError> {
        let parsed = Keyframe::parse_all(keyframes, &self.url.url_extra_data())
            .map_err(WebAnimationError::Type)?;
        Ok(parsed.iter().map(Keyframe::offset).collect())
    }

    pub fn create_web_animation(
        &mut self,
        spec: WebAnimationSpec,
    ) -> Result<u64, WebAnimationError> {
        spec.timing.validate().map_err(WebAnimationError::Type)?;
        let keyframes = Keyframe::parse_all(&spec.keyframes, &self.url.url_extra_data())
            .map_err(WebAnimationError::Type)?;
        let set = &mut self.web_animations;
        set.next_id += 1;
        let id = set.next_id;
        set.animations.push(WebAnimation {
            id,
            target: spec.target,
            keyframes,
            timing: spec.timing,
            composite: spec.composite,
            playback: Playback {
                start_time: spec.start_time,
                hold_time: spec.hold_time,
                rate: spec.playback_rate,
            },
            persisted: false,
            resolved: None,
            applied: Applied::Stale,
        });
        self.shell_provider.request_redraw();
        Ok(id)
    }

    pub fn web_animation_command(
        &mut self,
        id: u64,
        command: PlaybackCommand,
    ) -> Result<(), WebAnimationError> {
        let now = self.web_animations.now();
        let Some(index) = self.web_animations.index_of(id) else {
            return Ok(());
        };
        let Some(animation) = self.web_animations.animations.get_mut(index) else {
            return Ok(());
        };
        if matches!(command, PlaybackCommand::Persist) {
            animation.persisted = true;
            return Ok(());
        }
        let end = animation.end();
        let result = animation
            .playback
            .apply(command, now, end)
            .map_err(WebAnimationError::InvalidState);
        if result.is_ok() {
            self.shell_provider.request_redraw();
        }
        result
    }

    #[must_use]
    pub fn web_animation_state(&self, id: u64) -> Option<WebAnimationState> {
        let now = self.web_animations.now();
        self.web_animations
            .find(id)
            .map(|animation| animation.state(now))
    }

    pub fn cancel_web_animation(&mut self, id: u64) {
        let Some(index) = self.web_animations.index_of(id) else {
            return;
        };
        let animation = self.web_animations.animations.remove(index);
        if let Some(target) = animation.target {
            self.refresh_web_animation_rule(target);
        }
        self.shell_provider.request_redraw();
    }

    #[must_use]
    pub fn web_animation_ids(&self, scope: Option<NodeId>, subtree: bool) -> Vec<u64> {
        let now = self.web_animations.now();
        self.web_animations
            .animations
            .iter()
            .filter(|animation| animation.is_relevant(now))
            .filter(|animation| {
                animation.target.is_some_and(|target| match scope {
                    None => self.is_live_animation_target(target),
                    Some(root) => {
                        target == root || (subtree && self.is_inclusive_ancestor(root, target))
                    }
                })
            })
            .map(|animation| animation.id)
            .collect()
    }

    pub fn take_dropped_web_animations(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.web_animations.dropped)
    }

    fn is_live_animation_target(&self, target: NodeId) -> bool {
        self.nodes
            .get(target)
            .is_some_and(|node| node.flags.is_in_document())
    }

    pub(crate) fn web_animations_need_restyle(&self) -> bool {
        self.web_animations.any_live(
            |target| {
                self.is_live_animation_target(target)
                    && !self.web_animations.awaiting_style.contains(&target)
            },
            |animation, now| animation.applied != animation.desired(now),
        )
    }

    pub(crate) fn web_animations_ticking(&self) -> bool {
        self.web_animations.any_live(
            |target| self.is_live_animation_target(target),
            |animation, now| animation.play_state(now) == PlayState::Running,
        )
    }

    pub(crate) fn tick_web_animations(&mut self) {
        if self.web_animations.animations.is_empty() {
            return;
        }
        self.drop_orphaned_web_animations();
        let now = self.web_animations.now();
        let mut changed: Vec<NodeId> = Vec::new();
        for animation in &self.web_animations.animations {
            if let Some(target) = animation.target
                && animation.applied != animation.desired(now)
                && !changed.contains(&target)
                && self.is_live_animation_target(target)
            {
                changed.push(target);
            }
        }
        for target in changed {
            self.refresh_web_animation_rule(target);
        }
        self.remove_spent_web_animations(now);
    }

    pub(crate) fn queue_stale_web_animation_effects(&mut self) {
        if self.web_animations.animations.is_empty() {
            return;
        }
        let tree = self.stylist.rule_tree();
        let mut stale: Vec<NodeId> = Vec::new();
        for animation in &self.web_animations.animations {
            let (Some(target), Some(cached)) = (animation.target, &animation.resolved) else {
                continue;
            };
            if stale.contains(&target) || !self.is_live_animation_target(target) {
                continue;
            }
            let inputs = self.effect_inputs(target);
            let outdated = self.nodes.get(target).is_some_and(|node| {
                node.primary_styles()
                    .is_some_and(|style| !cached.is_current(&style, &inputs, tree))
            });
            if outdated {
                stale.push(target);
            }
        }
        for target in stale {
            self.web_animations.await_style(target);
        }
    }

    pub(crate) fn retry_web_animations_awaiting_style(&mut self) -> bool {
        let awaiting = std::mem::take(&mut self.web_animations.awaiting_style);
        let mut refreshed = false;
        for target in awaiting {
            let Some(node) = self.nodes.get(target) else {
                continue;
            };
            let styled = node.primary_styles().is_some();
            if !self.web_animations.targets(target) {
                continue;
            }
            if styled {
                self.refresh_web_animation_rule(target);
                refreshed = true;
            } else {
                self.web_animations.awaiting_style.push(target);
            }
        }
        refreshed
    }

    fn drop_orphaned_web_animations(&mut self) {
        let nodes = &self.nodes;
        let dropped = &mut self.web_animations.dropped;
        self.web_animations.animations.retain(|animation| {
            let alive = animation
                .target
                .is_none_or(|target| nodes.get(target).is_some());
            if !alive {
                dropped.push(animation.id);
            }
            alive
        });
    }

    fn remove_spent_web_animations(&mut self, now: f64) {
        let mut touched: Vec<NodeId> = Vec::new();
        let mut index = 0;
        while index < self.web_animations.animations.len() {
            if !self.web_animations.is_spent(index, now) {
                index += 1;
                continue;
            }
            let animation = self.web_animations.animations.remove(index);
            self.web_animations.dropped.push(animation.id);
            if let Some(target) = animation.target
                && !touched.contains(&target)
            {
                touched.push(target);
            }
        }
        for target in touched {
            self.refresh_web_animation_rule(target);
        }
    }

    fn refresh_web_animation_rule(&mut self, target: NodeId) {
        let now = self.web_animations.now();
        let Some(node) = self.nodes.get(target) else {
            return;
        };
        let Some(style) = node.primary_styles().map(|style| ServoArc::clone(&style)) else {
            self.web_animations.await_style(target);
            return;
        };
        let tree = self.stylist.rule_tree();
        let inputs = self.effect_inputs(target);
        let needs_resolve = self.web_animations.animations.iter().any(|animation| {
            animation.target == Some(target)
                && animation
                    .resolved
                    .as_ref()
                    .is_none_or(|cached| !cached.is_current(&style, &inputs, tree))
        });
        let underlying = if needs_resolve && self.nodes.has_web_animation_rule(target) {
            self.unanimated_style(target, &style)
        } else {
            ServoArc::clone(&style)
        };
        let mut block = PropertyDeclarationBlock::new();
        for animation in &mut self.web_animations.animations {
            if animation.target != Some(target) {
                continue;
            }
            animation.applied = animation.desired(now);
            let Some(progress) = animation.progress(now) else {
                continue;
            };
            if animation
                .resolved
                .as_ref()
                .is_none_or(|cached| !cached.is_current(&style, &inputs, tree))
            {
                let effect =
                    ResolvedEffect::resolve(&animation.keyframes, &self.stylist, &underlying);
                animation.resolved = Some(CachedEffect::new(
                    effect,
                    ServoArc::clone(&style),
                    inputs.clone(),
                    tree,
                ));
            }
            if let Some(cached) = &animation.resolved {
                cached.effect.sample_into(
                    &animation.keyframes,
                    progress,
                    animation.composite,
                    &mut block,
                );
            }
        }
        let rule = (!block.is_empty()).then(|| ServoArc::new(self.guard.wrap(block)));
        self.nodes.set_web_animation_rule(target, rule);
        let node = &mut self.nodes[target];
        if let Some(data) = node.element_data() {
            data.may_have_animations.store(true, Ordering::Relaxed);
        }
        node.set_restyle_hint(RestyleHint::RESTYLE_SELF);
    }
}
