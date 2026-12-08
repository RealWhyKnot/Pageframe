use app_units::Au;
use euclid::default::Size2D;
use pageframe_traits::node_id::NodeId;
use style::context::{CascadeInputs, TreeCountingCaches};
use style::properties::{ComputedValues, FirstLineReparenting, LonghandId};
use style::rule_cache::RuleCacheConditions;
use style::rule_tree::{RuleTree, StrongRuleNode};
use style::servo_arc::Arc as ServoArc;
use style::shared_lock::StylesheetGuards;
use style::values::computed::Length;
use style::values::specified::position::PositionTryFallbacksTryTactic;

use super::keyframes::ResolvedEffect;
use crate::{BaseDocument, Node};

#[derive(Clone)]
pub(crate) struct EffectInputs {
    parent: Option<ServoArc<ComputedValues>>,
    root_font_size: Option<Length>,
    viewport: Size2D<Au>,
}

impl EffectInputs {
    fn matches(&self, other: &Self, tree: &RuleTree) -> bool {
        self.root_font_size == other.root_font_size
            && self.viewport == other.viewport
            && match (&self.parent, &other.parent) {
                (None, None) => true,
                (Some(cached), Some(current)) => {
                    ServoArc::ptr_eq(cached, current) || same_inherited(cached, current, tree)
                }
                _ => false,
            }
    }
}

pub(crate) struct CachedEffect {
    pub(crate) effect: ResolvedEffect,
    style: ServoArc<ComputedValues>,
    base_rules: Option<StrongRuleNode>,
    inputs: EffectInputs,
}

impl CachedEffect {
    pub(crate) fn new(
        effect: ResolvedEffect,
        style: ServoArc<ComputedValues>,
        inputs: EffectInputs,
        tree: &RuleTree,
    ) -> Self {
        let base_rules = base_rules(&style, tree);
        Self {
            effect,
            style,
            base_rules,
            inputs,
        }
    }

    pub(crate) fn is_current(
        &self,
        current: &ServoArc<ComputedValues>,
        inputs: &EffectInputs,
        tree: &RuleTree,
    ) -> bool {
        if !self.inputs.matches(inputs, tree) {
            return false;
        }
        if ServoArc::ptr_eq(&self.style, current) {
            return true;
        }
        if base_rules(current, tree) != self.base_rules {
            return false;
        }
        let cached = &*self.style;
        let kept = |id: LonghandId, same: bool| self.effect.animates(id) || same;
        let cached_font = cached.get_font();
        let current_font = current.get_font();
        kept(
            LonghandId::FontSize,
            cached_font.font_size.computed_size() == current_font.font_size.computed_size(),
        ) && kept(
            LonghandId::LineHeight,
            cached_font.line_height == current_font.line_height,
        ) && kept(
            LonghandId::FontFamily,
            cached_font.font_family == current_font.font_family,
        ) && kept(
            LonghandId::Color,
            cached.get_inherited_text().color == current.get_inherited_text().color,
        ) && cached.writing_mode == current.writing_mode
            && cached.custom_properties() == current.custom_properties()
    }
}

fn same_inherited(cached: &ComputedValues, current: &ComputedValues, tree: &RuleTree) -> bool {
    base_rules(cached, tree) == base_rules(current, tree)
        && cached.get_font() == current.get_font()
        && cached.get_inherited_text() == current.get_inherited_text()
        && cached.writing_mode == current.writing_mode
        && cached.custom_properties() == current.custom_properties()
}

fn base_rules(style: &ComputedValues, tree: &RuleTree) -> Option<StrongRuleNode> {
    style
        .rules
        .as_ref()
        .map(|rules| tree.remove_animation_rules(rules))
}

fn parent_style(doc: &BaseDocument, target: NodeId) -> Option<ServoArc<ComputedValues>> {
    let parent_id = doc.nodes.get(target)?.parent?;
    doc.nodes
        .get(parent_id)?
        .primary_styles()
        .map(|style| ServoArc::clone(&style))
}

impl BaseDocument {
    pub(super) fn effect_inputs(&self, target: NodeId) -> EffectInputs {
        let root_font_size = self
            .try_root_element()
            .and_then(Node::primary_styles)
            .map(|style| style.get_font().font_size.computed_size());
        EffectInputs {
            parent: parent_style(self, target),
            root_font_size,
            viewport: self.stylist.device().au_viewport_size(),
        }
    }

    pub(super) fn unanimated_style(
        &self,
        target: NodeId,
        style: &ServoArc<ComputedValues>,
    ) -> ServoArc<ComputedValues> {
        let Some(rules) = base_rules(style, self.stylist.rule_tree()) else {
            return ServoArc::clone(style);
        };
        let Some(node) = self.nodes.get(target) else {
            return ServoArc::clone(style);
        };
        let mut inputs = CascadeInputs::new_from_style(style);
        inputs.rules = Some(rules);
        inputs.visited_rules = None;
        let parent = parent_style(self, target);
        let read_guard = self.guard.read();
        let guards = StylesheetGuards::same(&read_guard);
        self.stylist.cascade_style_and_visited(
            Some(node),
            None,
            &inputs,
            &guards,
            parent.as_deref(),
            parent.as_deref(),
            FirstLineReparenting::No,
            &PositionTryFallbacksTryTactic::default(),
            None,
            &mut RuleCacheConditions::default(),
            &mut TreeCountingCaches::default(),
        )
    }
}
