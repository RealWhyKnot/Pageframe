/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use crate::FxHashMap;
use crate::context::{MatchingContext, QuirksMode};
use crate::matching::SelectorMatchingResult;
use crate::parser::{Combinator, Component, NonTSPseudoClass, SelectorImpl, SelectorIter};
use crate::tree::OpaqueElement;

/// Identifies the part of a selector to the left of a `~` combinator, for matches whose result
/// depends only on the tree and on element state.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(crate) struct LaterSiblingKey {
    selector: usize,
    sets_selector_flags: bool,
}

impl LaterSiblingKey {
    /// Returns the key for the rest of `selector_iter`, or `None` when its result can differ
    /// between two matches against the same element.
    pub(crate) fn new<Impl: SelectorImpl>(
        selector_iter: &SelectorIter<Impl>,
        context: &MatchingContext<Impl>,
    ) -> Option<Self> {
        if context.matching_for_invalidation() {
            return None;
        }
        let components = selector_iter.remaining_components();
        let in_quirks_mode = context.quirks_mode() == QuirksMode::Quirks;
        components
            .iter()
            .all(|component| depends_only_on_the_element(component, in_quirks_mode))
            .then(|| Self {
                selector: components.as_ptr().addr(),
                sets_selector_flags: context.needs_selector_flags(),
            })
    }
}

fn depends_only_on_the_element<Impl: SelectorImpl>(
    component: &Component<Impl>,
    in_quirks_mode: bool,
) -> bool {
    match component {
        Component::LocalName(..)
        | Component::ID(..)
        | Component::Class(..)
        | Component::AttributeInNoNamespaceExists { .. }
        | Component::AttributeInNoNamespace { .. }
        | Component::AttributeOther(..)
        | Component::ExplicitUniversalType
        | Component::ExplicitAnyNamespace
        | Component::ExplicitNoNamespace
        | Component::DefaultNamespace(..)
        | Component::Namespace(..)
        | Component::Root
        | Component::Empty
        | Component::Nth(..) => true,
        Component::NonTSPseudoClass(pseudo_class) => {
            !(in_quirks_mode && pseudo_class.is_active_or_hover())
        },
        Component::Combinator(combinator) => matches!(
            combinator,
            Combinator::Child
                | Combinator::Descendant
                | Combinator::NextSibling
                | Combinator::LaterSibling
        ),
        Component::Negation(list) | Component::Where(list) | Component::Is(list) => {
            list.slice().iter().all(|selector| {
                selector
                    .iter_raw_match_order()
                    .all(|component| depends_only_on_the_element(component, in_quirks_mode))
            })
        },
        Component::Scope
        | Component::ImplicitScope
        | Component::ParentSelector
        | Component::NthOf(..)
        | Component::Slotted(..)
        | Component::Part(..)
        | Component::Host(..)
        | Component::Has(..)
        | Component::Invalid(..)
        | Component::PseudoElement(..)
        | Component::RelativeSelectorAnchor => false,
    }
}

/// Remembers, per element, how the walk over its previous siblings ended for the selector part
/// to the left of a `~` combinator, so a long run of siblings is walked once instead of once per
/// sibling.
#[derive(Default)]
pub struct LaterSiblingCache {
    results: FxHashMap<(LaterSiblingKey, OpaqueElement), SelectorMatchingResult>,
}

impl LaterSiblingCache {
    pub(crate) fn lookup(
        &self,
        key: LaterSiblingKey,
        element: OpaqueElement,
    ) -> Option<SelectorMatchingResult> {
        self.results.get(&(key, element)).copied()
    }

    pub(crate) fn insert(
        &mut self,
        key: LaterSiblingKey,
        element: OpaqueElement,
        result: SelectorMatchingResult,
    ) {
        self.results.insert((key, element), result);
    }
}
