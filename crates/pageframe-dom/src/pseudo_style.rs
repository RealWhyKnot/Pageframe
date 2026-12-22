use pageframe_traits::node_id::NodeId;
use selectors::matching::{
    MatchingContext, MatchingForInvalidation, MatchingMode, NeedsSelectorFlags, SelectorCaches,
};
use style::applicable_declarations::ApplicableDeclarationList;
use style::context::CascadeInputs;
use style::properties::{AnimationDeclarations, ComputedValues, PropertyDeclarationId, PropertyId};
use style::selector_parser::{NonTSPseudoClass, PseudoElement, SelectorImpl};
use style::servo_arc::Arc as ServoArc;
use style::shared_lock::StylesheetGuards;
use style::stylist::RuleInclusion;

use crate::node::StyloData;
use crate::resolved_style::{format_px, line_width_px, serialize_computed};
use crate::{BaseDocument, Node};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StylePseudo {
    Before,
    After,
    Marker,
    FirstLine,
    FirstLetter,
    Placeholder,
    Selection,
    Backdrop,
}

impl StylePseudo {
    #[must_use]
    pub fn parse(selector: &str) -> Option<Self> {
        let lower = selector.to_ascii_lowercase();
        let (name, legacy) = match lower.strip_prefix("::") {
            Some(name) => (name, false),
            None => (lower.strip_prefix(':')?, true),
        };
        let pseudo = match name {
            "before" => Self::Before,
            "after" => Self::After,
            "marker" => Self::Marker,
            "first-line" => Self::FirstLine,
            "first-letter" => Self::FirstLetter,
            "placeholder" => Self::Placeholder,
            "selection" => Self::Selection,
            "backdrop" => Self::Backdrop,
            _ => return None,
        };
        (!legacy || pseudo.has_legacy_syntax()).then_some(pseudo)
    }

    const fn has_legacy_syntax(self) -> bool {
        matches!(
            self,
            Self::Before | Self::After | Self::FirstLine | Self::FirstLetter
        )
    }

    const fn stylo(self) -> PseudoElement {
        match self {
            Self::Before => PseudoElement::Before,
            Self::After => PseudoElement::After,
            Self::Marker => PseudoElement::Marker,
            Self::FirstLine => PseudoElement::FirstLine,
            Self::FirstLetter => PseudoElement::FirstLetter,
            Self::Placeholder => PseudoElement::Placeholder,
            Self::Selection => PseudoElement::Selection,
            Self::Backdrop => PseudoElement::Backdrop,
        }
    }
}

impl BaseDocument {
    #[must_use]
    pub fn resolved_pseudo_style_value(
        &self,
        node_id: NodeId,
        pseudo: StylePseudo,
        property_name: &str,
    ) -> String {
        let Some(node) = self.get_node(node_id) else {
            return String::new();
        };
        let generated = match pseudo {
            StylePseudo::Before => node.before(),
            StylePseudo::After => node.after(),
            _ => None,
        };
        if let Some(generated) = generated {
            return self.resolved_style_value(generated, property_name);
        }
        self.pseudo_computed_style(node, pseudo)
            .map_or_else(String::new, |styles| {
                computed_style_value(&styles, property_name, self.nodes.device_scale())
            })
    }

    fn pseudo_computed_style(
        &self,
        node: &Node,
        pseudo: StylePseudo,
    ) -> Option<ServoArc<ComputedValues>> {
        if !node.flags.is_in_document() {
            return None;
        }
        let originating_styles = node.primary_styles()?;
        let originating: &ComputedValues = &originating_styles;
        let stylo_pseudo = pseudo.stylo();
        if stylo_pseudo.is_eager() {
            let eager = node
                .try_stylo_element_data()
                .and_then(StyloData::get)
                .and_then(|data| data.styles.pseudos.get(&stylo_pseudo).cloned());
            if eager.is_some() {
                return eager;
            }
        }
        let read_guard = self.guard.read();
        let guards = StylesheetGuards::same(&read_guard);
        let inputs = self.matched_pseudo_inputs(node, stylo_pseudo, originating, &[], &guards);
        Some(self.stylist.compute_pseudo_element_style_with_inputs(
            inputs,
            &stylo_pseudo,
            &guards,
            Some(originating),
            Some(node),
        ))
    }

    pub(crate) fn matched_pseudo_inputs(
        &self,
        node: &Node,
        pseudo: PseudoElement,
        originating: &ComputedValues,
        states: &[NonTSPseudoClass],
        guards: &StylesheetGuards,
    ) -> CascadeInputs {
        let mut selector_caches = SelectorCaches::default();
        let holds = |state: &NonTSPseudoClass| states.contains(state);
        let mut context = MatchingContext::<SelectorImpl>::new(
            MatchingMode::ForStatelessPseudoElement,
            None,
            &mut selector_caches,
            self.stylist.quirks_mode(),
            NeedsSelectorFlags::No,
            MatchingForInvalidation::No,
        );
        context.extra_data.originating_element_style = Some(originating);
        context.pseudo_element_state_fn = Some(&holds);
        let mut declarations = ApplicableDeclarationList::new();
        self.stylist.push_applicable_declarations(
            node,
            Some(&pseudo),
            None,
            None,
            AnimationDeclarations::default(),
            RuleInclusion::All,
            &mut declarations,
            &mut context,
        );
        CascadeInputs {
            rules: Some(
                self.stylist
                    .rule_tree()
                    .compute_rule_node(&mut declarations, guards),
            ),
            flags: context.extra_data.cascade_input_flags,
            ..CascadeInputs::default()
        }
    }
}

fn computed_style_value(styles: &ComputedValues, property_name: &str, scale: f32) -> String {
    let Ok(property_id) = PropertyId::parse_enabled_for_all_content(property_name) else {
        return String::new();
    };
    let longhand = match property_id.as_shorthand() {
        Err(PropertyDeclarationId::Longhand(longhand)) => {
            Some(longhand.to_physical(styles.writing_mode))
        }
        _ => None,
    };
    if let Some(px) = longhand.and_then(|physical| line_width_px(styles, physical, scale)) {
        return format_px(px);
    }
    let physical_name = longhand.map_or(property_name, |physical| physical.name());
    serialize_computed(styles, &property_id, physical_name, scale)
}
