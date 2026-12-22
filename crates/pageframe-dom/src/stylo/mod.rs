//! Enable the dom to participate in styling by servo

mod lang;
mod table_border;

use num_traits::ToPrimitive as _;
use pageframe_traits::node_id::NodeId;
use std::num::NonZeroUsize;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::StyleThreading;
use crate::layout::damage::{GENERATED_TEXT, compute_layout_damage, compute_repaint_damage};
use crate::node::{ElementData, Node, NodeData};
use markup5ever::{LocalName, LocalNameStaticSet, Namespace, NamespaceStaticSet, local_name, ns};
use selectors::bloom::BLOOM_HASH_MASK;
use selectors::{
    Element, OpaqueElement,
    attr::{AttrSelectorOperation, NamespaceConstraint},
    matching::{ElementSelectorFlags, MatchingContext, VisitedHandlingMode},
    sink::Push,
};
use style::CaseSensitivityExt;
use style::animation::{AnimationSetKey, AnimationState, ElementAnimationSet};
use style::applicable_declarations::ApplicableDeclarationBlock;
use style::bloom::each_relevant_element_hash;
use style::color::AbsoluteColor;
use style::computed_values::direction::T as StyloDirection;
use style::data::{ElementDataMut, ElementDataRef};
use style::global_style_data::STYLE_THREAD_POOL;
use style::invalidation::element::restyle_hints::RestyleHint;
use style::properties::ComputedValues;
use style::properties::{Importance, PropertyDeclaration};
use style::rule_tree::CascadeLevel;
use style::rule_tree::CascadeOrigin;
use style::selector_parser::PseudoElement;
use style::selector_parser::RestyleDamage;
use style::stylesheets::layer_rule::LayerOrder;
use style::stylesheets::scope_rule::ImplicitScopeRoot;
use style::traversal::recalc_style_at;
use style::values::AtomString;
use style::values::computed::text::TextAlign as StyloTextAlign;
use style::values::specified::{NoCalcPercentage, XLang};
use style::{
    Atom,
    context::{
        QuirksMode, RegisteredSpeculativePainter, RegisteredSpeculativePainters,
        SharedStyleContext, StyleContext, ThreadLocalStyleContext,
    },
    dom::{LayoutIterator, NodeInfo, OpaqueNode, TDocument, TElement, TNode, TShadowRoot},
    global_style_data::GLOBAL_STYLE_DATA,
    properties::PropertyDeclarationBlock,
    selector_parser::{HorizontalDirection, NonTSPseudoClass, SelectorImpl},
    servo_arc::{Arc, ArcBorrow},
    shared_lock::{Locked, SharedRwLock, StylesheetGuards},
    stylist::RuleInclusion,
    thread_state::ThreadState,
    traversal::{DomTraversal, resolve_style},
    traversal_flags::TraversalFlags,
    values::{AtomIdent, GenericAtomIdent},
};
use style_dom::ElementState;

/// Serialises `Parallel` style traversals across documents. Stylo's per-worker
/// caches (`StyleSharingCache`, `StyleBloom`) live in native thread-locals that
/// a traversal borrows mutably for its whole duration, so two traversals in
/// flight on the shared pool at once panic with `already mutably borrowed`.
static PARALLEL_TRAVERSAL_LOCK: Mutex<()> = Mutex::new(());

const SVG_PAINT_ATTRIBUTES: &[&str] = &[
    "fill",
    "fill-opacity",
    "fill-rule",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
    "stroke",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
];

fn opaque_node_id(opaque: OpaqueNode) -> NodeId {
    NodeId::from_u64(u64::try_from(opaque.id()).expect("pointer width fits in u64"))
}

fn node_id_to_usize(id: NodeId) -> usize {
    usize::try_from(id.as_u64()).expect("node id fits in usize")
}

impl crate::document::BaseDocument {
    fn advance_animations_before_restyle(&mut self, now: f64) {
        let mut sets = self.animations.sets.write();
        for (key, set) in sets.iter_mut() {
            let node_id = opaque_node_id(key.node);

            // Drop animations belonging to nodes that are no longer in the
            // document. A removed element is never restyled, so it would never
            // get a chance to cancel its own animations; an infinite animation
            // would then keep `has_active_animations` set forever and force a
            // redraw every frame. Emptying the set here lets the `retain` below
            // discard it so the flag can clear on this same pass.
            let in_document = self
                .nodes
                .get(node_id)
                .is_some_and(|node| node.flags.is_in_document());
            if !in_document {
                set.animations.clear();
                set.transitions.clear();
                continue;
            }

            self.nodes[node_id].set_restyle_hint(RestyleHint::RESTYLE_SELF);

            for animation in &mut set.animations {
                if animation.state == AnimationState::Pending && animation.started_at <= now {
                    animation.state = AnimationState::Running;
                }
                animation.iterate_if_necessary(now);

                if animation.state == AnimationState::Running && animation.has_ended(now) {
                    animation.state = AnimationState::Finished;
                }
            }

            for transition in &mut set.transitions {
                if transition.state == AnimationState::Pending && transition.start_time <= now {
                    transition.state = AnimationState::Running;
                }
                if transition.state == AnimationState::Running && transition.has_ended(now) {
                    transition.state = AnimationState::Finished;
                }
            }
        }
    }

    fn cleanup_animations_after_restyle(&mut self) {
        let mut sets = self.animations.sets.write();
        for set in sets.values_mut() {
            set.clear_canceled_animations();
            for animation in &mut set.animations {
                animation.is_new = false;
            }
            for transition in &mut set.transitions {
                transition.is_new = false;
            }
        }
        let mut finished = Vec::new();
        sets.retain(|key, state| {
            let keep = !state.is_empty();
            if !keep {
                finished.push(key.node);
            }
            keep
        });
        // Clear `may_have_animations` on elements whose last set (including
        // their pseudo-elements' sets) was just removed.
        for node in finished {
            if sets.keys().any(|key| key.node == node) {
                continue;
            }
            let node_id = opaque_node_id(node);
            if self.nodes.has_web_animation_rule(node_id) {
                continue;
            }
            if let Some(data) = self.nodes.get(node_id).and_then(|node| node.element_data()) {
                data.may_have_animations.store(false, Ordering::Relaxed);
            }
        }
        self.has_active_animations = sets
            .values()
            .any(ElementAnimationSet::needs_animation_ticks)
            || self.web_animations_ticking();
    }

    pub fn resolve_stylist(&mut self, now: f64) {
        self.tick_web_animations();
        self.restyle_pass(now);
        self.queue_stale_web_animation_effects();
        if self.web_animations.is_awaiting_style() && self.retry_web_animations_awaiting_style() {
            self.restyle_pass(now);
        }
    }

    fn clear_snapshots(&mut self) {
        for opaque in self.snapshots.keys() {
            let id = opaque_node_id(*opaque);
            if let Some(node) = self.nodes.get_mut(id) {
                node.set_has_snapshot(false);
            }
        }
        self.snapshots.clear();
    }

    fn restyle_pass(&mut self, now: f64) {
        style::thread_state::enter(ThreadState::LAYOUT);

        let Some(root_id) = TDocument::as_node(&&self.nodes[self.root_node_id])
            .first_element_child()
            .and_then(|node| node.as_element())
            .map(|el| el.id)
        else {
            style::thread_state::exit(ThreadState::LAYOUT);
            return;
        };

        // Mark actively animating nodes as dirty
        self.advance_animations_before_restyle(now);

        let inserted_subtrees = std::mem::take(&mut self.inserted_subtrees);

        let (
            nodes_needing_style_image_flush,
            pseudo_hosts,
            container_nodes,
            generated_text_changed,
        ) = {
            let guard = self.guard.read();
            let guards = StylesheetGuards {
                author: &guard,
                ua_or_user: &guard,
            };

            let root = &self.nodes[root_id];
            self.stylist
                .flush(&guards)
                .process_style(root, Some(&self.snapshots));
            self.invalidate_relative_selectors_for_snapshots();
            self.invalidate_relative_selectors_for_insertions(&inserted_subtrees);

            // Build the style context used by the style traversal
            let context = SharedStyleContext {
                traversal_flags: TraversalFlags::empty(),
                stylist: &self.stylist,
                options: GLOBAL_STYLE_DATA.options.clone(),
                guards,
                visited_styles_enabled: false,
                animations: self.animations.clone(),
                current_time_for_animations: now,
                snapshot_map: &self.snapshots,
                registered_speculative_painters: &RegisteredPaintersImpl,
            };

            // components/layout_2020/lib.rs:983
            let root = self.root_element();
            let token = RecalcStyle::pre_traverse(root, &context);

            let mut nodes_needing_style_image_flush = Vec::new();
            let mut pseudo_hosts = Vec::new();
            let mut container_nodes = Vec::new();
            let mut generated_text_changed = false;
            if token.should_traverse() {
                // Style the elements, resolving their data
                let mut style_traverser = RecalcStyle::new(context);
                // `Sequential` bypasses Stylo's global pool. See `StyleThreading`.
                let parallel = matches!(self.style_threading, StyleThreading::Parallel);
                {
                    let _traversal_lock = parallel.then(|| {
                        PARALLEL_TRAVERSAL_LOCK
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                    });
                    let pool_guard = parallel.then(|| STYLE_THREAD_POOL.pool());
                    style::driver::traverse_dom(
                        &style_traverser,
                        token,
                        pool_guard.as_ref().and_then(|guard| guard.as_ref()),
                    );
                }
                nodes_needing_style_image_flush = std::mem::take(
                    style_traverser
                        .nodes_needing_style_image_flush
                        .get_mut()
                        .unwrap_or_else(PoisonError::into_inner),
                );
                pseudo_hosts = std::mem::take(
                    style_traverser
                        .pseudo_hosts
                        .get_mut()
                        .unwrap_or_else(PoisonError::into_inner),
                );
                container_nodes = std::mem::take(
                    style_traverser
                        .container_nodes
                        .get_mut()
                        .unwrap_or_else(PoisonError::into_inner),
                );
                generated_text_changed = style_traverser.generated_text_changed.into_inner();
            }
            (
                nodes_needing_style_image_flush,
                pseudo_hosts,
                container_nodes,
                generated_text_changed,
            )
        };
        self.generated_content_dirty |= generated_text_changed;
        self.pending_pseudo_hosts.extend(pseudo_hosts);
        self.pending_style_image_nodes
            .extend(nodes_needing_style_image_flush);
        self.container_nodes.extend(container_nodes);

        self.clear_snapshots();

        self.cleanup_animations_after_restyle();

        // Maybe run garbage collection. Stylo has internal to determine whether to run or not.
        self.stylist.rule_tree().maybe_gc();

        style::thread_state::exit(ThreadState::LAYOUT);
    }

    /// Compute the style of an element which the regular style traversal
    /// skipped because it lives inside a `display: none` subtree.
    ///
    /// The style traversal culls `display: none` subtrees, so such elements
    /// never have styles stored on them, but `getComputedStyle()` must still
    /// return their computed values. This resolves the style on demand
    /// (styling any unstyled ancestors along the way) without storing it on the
    /// node. Returns `None` for non-elements and elements outside the document.
    pub fn resolve_undisplayed_style(&self, node_id: NodeId) -> Option<Arc<ComputedValues>> {
        let node = self.nodes.get(node_id)?;
        if !node.is_element() || !node.flags.is_in_document() {
            return None;
        }

        style::thread_state::enter(ThreadState::LAYOUT);

        let guard = &self.guard;
        let guards = StylesheetGuards {
            author: &guard.read(),
            ua_or_user: &guard.read(),
        };
        let shared = SharedStyleContext {
            traversal_flags: TraversalFlags::empty(),
            stylist: &self.stylist,
            options: GLOBAL_STYLE_DATA.options.clone(),
            guards,
            visited_styles_enabled: false,
            animations: self.animations.clone(),
            current_time_for_animations: 0.0,
            snapshot_map: &self.snapshots,
            registered_speculative_painters: &RegisteredPaintersImpl,
        };
        // The thread-local context's sequential task list asserts the LAYOUT state when dropped
        let styles = {
            let mut thread_local = ThreadLocalStyleContext::new();
            let mut context = StyleContext {
                shared: &shared,
                thread_local: &mut thread_local,
            };
            resolve_style(&mut context, node, RuleInclusion::All, None, None)
        };

        style::thread_state::exit(ThreadState::LAYOUT);

        Some(styles.primary().clone())
    }
}

/// A handle to a node that Servo's style traits are implemented against
///
/// Since `PageframeNodes` are not persistent (IE we don't keep the pointers around between frames), we choose to just implement
/// the tree structure in the nodes themselves, and temporarily give out pointers during the layout phase.
pub(crate) type PageframeNode<'a> = &'a Node;

impl<'a> TDocument for PageframeNode<'a> {
    type ConcreteNode = PageframeNode<'a>;

    fn as_node(&self) -> Self::ConcreteNode {
        self
    }

    fn is_html_document(&self) -> bool {
        true
    }

    fn quirks_mode(&self) -> QuirksMode {
        self.tree().quirks_mode()
    }

    fn shared_lock(&self) -> &SharedRwLock {
        self.guard()
    }
}

impl NodeInfo for PageframeNode<'_> {
    fn is_element(&self) -> bool {
        Node::is_element(self)
    }

    fn is_text_node(&self) -> bool {
        Node::is_text_node(self)
    }
}

impl<'a> TShadowRoot for PageframeNode<'a> {
    type ConcreteNode = PageframeNode<'a>;

    fn as_node(&self) -> Self::ConcreteNode {
        self
    }

    fn host(&self) -> <Self::ConcreteNode as TNode>::ConcreteElement {
        unreachable!("Shadow roots are not implemented")
    }

    fn style_data<'b>(&self) -> Option<&'b style::stylist::CascadeData>
    where
        Self: 'b,
    {
        unreachable!("Shadow roots are not implemented")
    }
}

// components/styleaapper.rs:
impl<'a> TNode for PageframeNode<'a> {
    type ConcreteElement = PageframeNode<'a>;
    type ConcreteDocument = PageframeNode<'a>;
    type ConcreteShadowRoot = PageframeNode<'a>;

    fn parent_node(&self) -> Option<Self> {
        self.parent.map(|id| self.with(id))
    }

    fn first_child(&self) -> Option<Self> {
        self.children.first().map(|id| self.with(*id))
    }

    fn last_child(&self) -> Option<Self> {
        self.children.last().map(|id| self.with(*id))
    }

    fn prev_sibling(&self) -> Option<Self> {
        self.backward(1)
    }

    fn next_sibling(&self) -> Option<Self> {
        self.forward(1)
    }

    fn owner_doc(&self) -> Self::ConcreteDocument {
        // Walk up the (layout-)parent chain to the root Document node.
        let mut node = *self;
        while let Some(parent_id) = node.parent {
            node = node.with(parent_id);
        }
        node
    }

    fn is_in_document(&self) -> bool {
        true
    }

    // I think this is the same as parent_node only in the cases when the direct parent is not a real element, forcing us
    // to travel upwards
    //
    // For the sake of this demo, we're just going to return the parent node ann
    fn traversal_parent(&self) -> Option<Self::ConcreteElement> {
        self.parent_node().and_then(|node| node.as_element())
    }

    fn opaque(&self) -> OpaqueNode {
        OpaqueNode(node_id_to_usize(self.id))
    }

    fn debug_id(self) -> usize {
        node_id_to_usize(self.id)
    }

    fn as_element(&self) -> Option<Self::ConcreteElement> {
        match self.data {
            NodeData::Element { .. } => Some(self),
            _ => None,
        }
    }

    fn as_document(&self) -> Option<Self::ConcreteDocument> {
        match self.data {
            NodeData::Document(_) => Some(self),
            _ => None,
        }
    }

    fn as_shadow_root(&self) -> Option<Self::ConcreteShadowRoot> {
        // TODO: implement shadow DOM
        None
    }
}

impl selectors::Element for PageframeNode<'_> {
    type Impl = SelectorImpl;

    fn opaque(&self) -> selectors::OpaqueElement {
        // This correctly uses a unique id for the OpaqueElement (unlike using a pointer to the "slot")
        // However, it makes it impossible for us to "rehydrate" the OpaqueElement back into an actual Element
        // which is required to implement the `implicit_scope_for_sheet_in_shadow_root` method below
        //
        // We should see if selectors will accept a PR that allows us to use 128bits for the OpaqueElement. Or
        // find some other solution that will enable "rehydration". This is required to enable and use the
        // Shadow DOM functionality in Stylo.
        let non_null = NonNull::without_provenance(
            NonZeroUsize::new(node_id_to_usize(self.id).wrapping_add(1))
                .expect("non-zero opaque element id"),
        );
        OpaqueElement::from_ptr(non_null)
    }

    fn parent_element(&self) -> Option<Self> {
        TElement::traversal_parent(self)
    }

    fn parent_node_is_shadow_root(&self) -> bool {
        false
    }

    fn containing_shadow_host(&self) -> Option<Self> {
        None
    }

    fn is_pseudo_element(&self) -> bool {
        matches!(self.data, NodeData::AnonymousBlock(_))
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        let parent = &self.tree()[self.parent?];
        let idx = self.child_index()?;
        parent.children[..idx]
            .iter()
            .rev()
            .map(|&id| self.with(id))
            .find(NodeInfo::is_element)
    }

    fn next_sibling_element(&self) -> Option<Self> {
        let parent = &self.tree()[self.parent?];
        let idx = self.child_index()?;
        parent
            .children
            .get(idx + 1..)?
            .iter()
            .map(|&id| self.with(id))
            .find(NodeInfo::is_element)
    }

    fn first_element_child(&self) -> Option<Self> {
        let mut children = self.dom_children();
        children.find(NodeInfo::is_element)
    }

    fn is_html_element_in_html_document(&self) -> bool {
        true // self.has_namespace(ns!(html))
    }

    fn has_local_name(&self, local_name: &LocalName) -> bool {
        self.data.is_element_with_tag_name(local_name)
    }

    fn has_namespace(&self, ns: &Namespace) -> bool {
        self.element_data().expect("Not an element").name.ns == *ns
    }

    fn is_same_type(&self, other: &Self) -> bool {
        self.local_name() == other.local_name() && self.namespace() == other.namespace()
    }

    fn attr_matches(
        &self,
        ns: &NamespaceConstraint<&GenericAtomIdent<NamespaceStaticSet>>,
        local_name: &GenericAtomIdent<LocalNameStaticSet>,
        operation: &AttrSelectorOperation<&AtomString>,
    ) -> bool {
        let Some(attrs) = self.data.attrs() else {
            return false;
        };
        attrs.iter().any(|attr| {
            attr.name.local == local_name.0
                && match ns {
                    NamespaceConstraint::Any => true,
                    NamespaceConstraint::Specific(ns) => attr.name.ns == ns.0,
                }
                && operation.eval_str(&attr.value)
        })
    }

    fn match_non_ts_pseudo_class(
        &self,
        pseudo_class: &<Self::Impl as selectors::SelectorImpl>::NonTSPseudoClass,
        _context: &mut MatchingContext<Self::Impl>,
    ) -> bool {
        match *pseudo_class {
            NonTSPseudoClass::Active => self.element_state().contains(ElementState::ACTIVE),
            NonTSPseudoClass::AnyLink => self
                .element_state()
                .intersects(ElementState::VISITED_OR_UNVISITED),
            NonTSPseudoClass::Checked => self.element_state().contains(ElementState::CHECKED),
            NonTSPseudoClass::Disabled => self.element_state().contains(ElementState::DISABLED),
            NonTSPseudoClass::Enabled => self.element_state().contains(ElementState::ENABLED),
            NonTSPseudoClass::Focus => self.element_state().contains(ElementState::FOCUS),
            NonTSPseudoClass::FocusWithin => {
                self.element_state().contains(ElementState::FOCUS_WITHIN)
            }
            NonTSPseudoClass::Hover => self.element_state().contains(ElementState::HOVER),
            NonTSPseudoClass::Link => self.element_state().contains(ElementState::UNVISITED),
            NonTSPseudoClass::Modal => self.element_state().contains(ElementState::MODAL),
            NonTSPseudoClass::MozInert => self.element_state().contains(ElementState::INERT),
            NonTSPseudoClass::Open => self.element_state().contains(ElementState::OPEN),
            NonTSPseudoClass::PopoverOpen => {
                self.element_state().contains(ElementState::POPOVER_OPEN)
            }
            NonTSPseudoClass::FocusVisible
            | NonTSPseudoClass::PlaceholderShown
            | NonTSPseudoClass::ReadWrite
            | NonTSPseudoClass::ReadOnly
            | NonTSPseudoClass::Required
            | NonTSPseudoClass::Optional
            | NonTSPseudoClass::Valid
            | NonTSPseudoClass::Invalid
            | NonTSPseudoClass::Target => self.element_state().contains(pseudo_class.state_flag()),
            NonTSPseudoClass::Indeterminate => {
                self.element_state().contains(ElementState::INDETERMINATE)
                    && self.element_data().is_some_and(|element| {
                        element.name.local == local_name!("progress")
                            || element.input_type().as_deref() == Some("checkbox")
                    })
            }
            NonTSPseudoClass::Dir(ref dir) => dir.as_horizontal_direction().is_some_and(|wanted| {
                (wanted == HorizontalDirection::Rtl)
                    == (crate::dir_auto::directionality(self) == StyloDirection::Rtl)
            }),
            NonTSPseudoClass::Lang(ref lang) => self.match_element_lang(None, lang),
            NonTSPseudoClass::Defined
            | NonTSPseudoClass::Fullscreen
            | NonTSPseudoClass::CustomState(_)
            | NonTSPseudoClass::Scrollbar(_)
            | NonTSPseudoClass::ServoNonZeroBorder
            | NonTSPseudoClass::Visited
            | NonTSPseudoClass::Autofill
            | NonTSPseudoClass::Default
            | NonTSPseudoClass::InRange
            | NonTSPseudoClass::OutOfRange
            | NonTSPseudoClass::UserInvalid
            | NonTSPseudoClass::UserValid
            | NonTSPseudoClass::MozMeterOptimum
            | NonTSPseudoClass::MozMeterSubOptimum
            | NonTSPseudoClass::MozMeterSubSubOptimum => false,
        }
    }

    fn match_pseudo_element(
        &self,
        pe: &PseudoElement,
        _context: &mut MatchingContext<Self::Impl>,
    ) -> bool {
        if pe.is_scrollbar_part() {
            return false;
        }
        let pseudo = match self
            .try_stylo_element_data()
            .and_then(crate::node::StyloData::get)
        {
            Some(el) => el
                .styles
                .get_primary()
                .and_then(|primary| primary.pseudo())
                .or(match &self.data {
                    NodeData::AnonymousBlock(_) => Some(PseudoElement::ServoAnonymousBox),
                    _ => None,
                }),
            None => None,
        };

        pseudo.is_some_and(|psuedo| psuedo == *pe)
    }

    fn apply_selector_flags(&self, flags: ElementSelectorFlags) {
        // Handle flags that apply to the element.
        let self_flags = flags.for_self();
        if !self_flags.is_empty() {
            self.selector_flags()
                .set(self.selector_flags().get() | self_flags);
        }

        // Handle flags that apply to the parent.
        let parent_flags = flags.for_parent();
        if !parent_flags.is_empty()
            && let Some(parent) = self.parent_node()
        {
            parent
                .selector_flags()
                .set(parent.selector_flags().get() | parent_flags);
        }
    }

    fn is_link(&self) -> bool {
        self.data.is_element_with_tag_name(&local_name!("a"))
    }

    fn is_html_slot_element(&self) -> bool {
        false
    }

    fn has_id(
        &self,
        id: &<Self::Impl as selectors::SelectorImpl>::Identifier,
        case_sensitivity: selectors::attr::CaseSensitivity,
    ) -> bool {
        self.element_data()
            .and_then(|data| data.id.as_ref())
            .is_some_and(|id_attr| case_sensitivity.eq_atom(id_attr, id))
    }

    fn has_class(
        &self,
        search_name: &<Self::Impl as selectors::SelectorImpl>::Identifier,
        case_sensitivity: selectors::attr::CaseSensitivity,
    ) -> bool {
        self.element_data().is_some_and(|data| {
            data.classes
                .iter()
                .any(|class| case_sensitivity.eq_atom(class, search_name))
        })
    }

    fn imported_part(
        &self,
        _name: &<Self::Impl as selectors::SelectorImpl>::Identifier,
    ) -> Option<<Self::Impl as selectors::SelectorImpl>::Identifier> {
        None
    }

    fn is_part(&self, _name: &<Self::Impl as selectors::SelectorImpl>::Identifier) -> bool {
        false
    }

    fn is_empty(&self) -> bool {
        self.children.iter().all(|id| match &self.with(*id).data {
            NodeData::Text(text) => text.content.is_empty(),
            NodeData::Comment { .. } => true,
            _ => false,
        })
    }

    fn is_root(&self) -> bool {
        self.parent_node()
            .and_then(|parent| parent.parent_node())
            .is_none()
    }

    fn has_custom_state(
        &self,
        _name: &<Self::Impl as selectors::SelectorImpl>::Identifier,
    ) -> bool {
        false
    }

    fn add_element_unique_hashes(&self, filter: &mut selectors::bloom::BloomFilter) -> bool {
        each_relevant_element_hash(*self, |hash| filter.insert_hash(hash & BLOOM_HASH_MASK));
        true
    }
}

fn parse_color_attr(value: &str) -> Option<(u8, u8, u8, f32)> {
    if !value.starts_with('#') {
        return None;
    }

    let value = &value[1..];
    if value.len() == 3 {
        let red = u8::from_str_radix(&value[0..1], 16).ok()?;
        let green = u8::from_str_radix(&value[1..2], 16).ok()?;
        let blue = u8::from_str_radix(&value[2..3], 16).ok()?;
        return Some((red, green, blue, 1.0));
    }

    if value.len() == 6 {
        let red = u8::from_str_radix(&value[0..2], 16).ok()?;
        let green = u8::from_str_radix(&value[2..4], 16).ok()?;
        let blue = u8::from_str_radix(&value[4..6], 16).ok()?;
        return Some((red, green, blue, 1.0));
    }

    None
}

/// The HTML "rules for parsing dimension values" -- Stylo's
/// implementation of them -- packaged as a specified
/// `<length-percentage>`. `ignoring_zero` selects the spec's separate
/// "maps to the dimension property (ignoring zero)" mapping, where a
/// zero value is dropped rather than honoured.
///
/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-dimension-values>
fn parse_size_attr(
    value: &str,
    ignoring_zero: bool,
) -> Option<style::values::specified::LengthPercentage> {
    use style::servo::attr::{LengthOrPercentageOrAuto, parse_length, parse_nonzero_length};
    use style::values::specified::{LengthPercentage, NoCalcLength};
    let parsed = if ignoring_zero {
        parse_nonzero_length(value)
    } else {
        parse_length(value)
    };
    match parsed {
        LengthOrPercentageOrAuto::Length(length) => Some(LengthPercentage::Length(
            NoCalcLength::from_px(length.to_f32_px()),
        )),
        LengthOrPercentageOrAuto::Percentage(fraction) => Some(LengthPercentage::Percentage(
            NoCalcPercentage::new(fraction),
        )),
        LengthOrPercentageOrAuto::Auto => None,
    }
}

/// Parse the value of an SVG `width`/`height` presentation attribute.
/// Unlike the legacy HTML dimension attributes, these accept any CSS
/// `<length-percentage>` (e.g. `1em`), and a unitless number means user
/// units, which map to CSS px.
fn parse_svg_size_attr(value: &str) -> Option<style::values::specified::LengthPercentage> {
    use style::values::specified::{LengthPercentage, NoCalcLength};
    use style_traits::ParsingMode;

    let value = value.trim();
    if let Some(number) = value.strip_suffix('%') {
        let val: f32 = number.trim().parse().ok()?;
        return (val >= 0.0)
            .then(|| LengthPercentage::Percentage(NoCalcPercentage::new(val / 100.0)));
    }

    // Split into number and unit: the unit is the trailing run of
    // ASCII alphabetic characters (this never eats into a scientific
    // exponent such as `1e3`, which ends in a digit).
    let number_len = value
        .trim_end_matches(|ch: char| ch.is_ascii_alphabetic())
        .len();
    let (number, unit) = value.split_at(number_len);
    let val: f32 = number.trim().parse().ok().filter(|val| *val >= 0.0)?;
    let length = if unit.is_empty() {
        NoCalcLength::from_px(val)
    } else {
        NoCalcLength::parse_dimension_with_flags(ParsingMode::DEFAULT, false, val, unit).ok()?
    };
    Some(LengthPercentage::Length(length))
}

fn push_svg_paint_hints(elem: &ElementData, push_style: &mut impl FnMut(PropertyDeclaration)) {
    use style::properties::{PropertyId, SourcePropertyDeclaration, parse_one_declaration_into};
    use style::stylesheets::{CssRuleType, Origin};
    use style_traits::ParsingMode;

    let mut url_data = None;
    for attr in elem.attrs() {
        if attr.name.ns != ns!() || !SVG_PAINT_ATTRIBUTES.contains(&attr.name.local.as_ref()) {
            continue;
        }
        let Ok(property_id) = PropertyId::parse_enabled_for_all_content(&attr.name.local) else {
            continue;
        };
        let url_data =
            url_data.get_or_insert_with(|| crate::url::DocumentUrl::default().url_extra_data());
        let mut source = SourcePropertyDeclaration::default();
        if parse_one_declaration_into(
            &mut source,
            property_id,
            &attr.value,
            Origin::Author,
            url_data,
            None,
            ParsingMode::ALLOW_UNITLESS_LENGTH,
            QuirksMode::NoQuirks,
            CssRuleType::Style,
        )
        .is_ok()
        {
            for decl in source.drain().declarations {
                push_style(decl);
            }
        }
    }
}

fn push_align_hints(
    tag: &LocalName,
    value: &str,
    is_image_input: bool,
    push_style: &mut impl FnMut(PropertyDeclaration),
) {
    let aligns_as_embedded = is_image_input
        || *tag == local_name!("img")
        || *tag == local_name!("iframe")
        || *tag == local_name!("embed")
        || *tag == local_name!("object");
    if aligns_as_embedded {
        use style::values::generics::box_::BaselineShiftKeyword;
        use style::values::specified::{AlignmentBaseline, BaselineShift, Float};
        let keyword = value.to_ascii_lowercase();
        let float = match keyword.as_str() {
            "left" => Some(Float::Left),
            "right" => Some(Float::Right),
            _ => None,
        };
        let shift = match keyword.as_str() {
            "left" | "right" | "top" => Some(BaselineShiftKeyword::Top),
            "absbottom" => Some(BaselineShiftKeyword::Bottom),
            _ => None,
        };
        let baseline = match keyword.as_str() {
            "absmiddle" | "abscenter" => Some(AlignmentBaseline::Middle),
            "texttop" => Some(AlignmentBaseline::TextTop),
            _ => None,
        };
        if let Some(float) = float {
            push_style(PropertyDeclaration::Float(float));
        }
        if let Some(shift) = shift {
            push_style(PropertyDeclaration::BaselineShift(BaselineShift::Keyword(
                shift,
            )));
        }
        if let Some(baseline) = baseline {
            push_style(PropertyDeclaration::AlignmentBaseline(baseline));
        }
    } else if *tag != local_name!("table") {
        use style::values::specified::TextAlign;
        let keyword = match value.to_ascii_lowercase().as_str() {
            "left" => Some(StyloTextAlign::MozLeft),
            "right" => Some(StyloTextAlign::MozRight),
            "center" | "middle" => Some(StyloTextAlign::MozCenter),
            "justify" => Some(StyloTextAlign::Justify),
            _ => None,
        };
        if let Some(keyword) = keyword {
            push_style(PropertyDeclaration::TextAlign(TextAlign::Keyword(keyword)));
        }
    }
}

fn push_dimension_and_spacing_hints(
    tag: &LocalName,
    name: &LocalName,
    value: &str,
    is_image_input: bool,
    push_style: &mut impl FnMut(PropertyDeclaration),
) {
    // The width/height attributes on these elements map to the
    // corresponding dimension properties (percentages allowed):
    // https://html.spec.whatwg.org/multipage/rendering.html#dimRendering
    // https://html.spec.whatwg.org/multipage/rendering.html#attributes-for-embedded-content-and-images
    // The elements whose width/height attributes map to the dimension
    // properties. `input` only joins them as type=image, which is the
    // one replaced input type.
    let is_width = *name == local_name!("width");
    let is_height = *name == local_name!("height");
    let is_embedded = *tag == local_name!("iframe")
        || *tag == local_name!("embed")
        || *tag == local_name!("video")
        || *tag == local_name!("object")
        || *tag == local_name!("img")
        || *tag == local_name!("marquee")
        || is_image_input;
    let maps_to_dimension = if is_width {
        is_embedded
            || *tag == local_name!("table")
            || *tag == local_name!("col")
            || *tag == local_name!("colgroup")
            || *tag == local_name!("tr")
            || *tag == local_name!("td")
            || *tag == local_name!("th")
            || *tag == local_name!("hr")
    } else if is_height {
        is_embedded
            || *tag == local_name!("table")
            || *tag == local_name!("thead")
            || *tag == local_name!("tbody")
            || *tag == local_name!("tfoot")
            || *tag == local_name!("tr")
            || *tag == local_name!("td")
            || *tag == local_name!("th")
    } else {
        false
    };
    if maps_to_dimension {
        // Three of these use the "(ignoring zero)" variant of the
        // mapping, where a zero is dropped instead of honoured:
        // `table width`, and `td`/`th` in both axes.
        let is_cell = *tag == local_name!("td") || *tag == local_name!("th");
        let ignoring_zero = is_cell || (is_width && *tag == local_name!("table"));
        if let Some(size) = parse_size_attr(value, ignoring_zero) {
            use style::values::generics::{NonNegative, length::Size};
            let size = Size::LengthPercentage(NonNegative(size));
            push_style(if is_width {
                PropertyDeclaration::Width(size)
            } else {
                PropertyDeclaration::Height(size)
            });
        }
    }

    // hspace/vspace map to the horizontal and vertical margins as
    // dimension properties. This is a *smaller* set than the one that
    // takes width/height: `iframe` and `video` take width and height
    // but not hspace/vspace, and html/rendering/unmapped-attributes
    // checks exactly that -- browsers have got it wrong before.
    let takes_spacing = *tag == local_name!("embed")
        || *tag == local_name!("img")
        || *tag == local_name!("object")
        || *tag == local_name!("marquee")
        || is_image_input;
    if takes_spacing {
        let is_horizontal_spacing = *name == local_name!("hspace");
        let is_vertical_spacing = *name == local_name!("vspace");
        if (is_horizontal_spacing || is_vertical_spacing)
            && let Some(size) = parse_size_attr(value, false)
        {
            use style::values::generics::length::GenericMargin;
            let margin = GenericMargin::LengthPercentage(size);
            if is_horizontal_spacing {
                push_style(PropertyDeclaration::MarginLeft(margin.clone()));
                push_style(PropertyDeclaration::MarginRight(margin));
            } else {
                push_style(PropertyDeclaration::MarginTop(margin.clone()));
                push_style(PropertyDeclaration::MarginBottom(margin));
            }
        }
    }

    // https://svgwg.org/svg2-draft/geometry.html#Sizing
    // The `width` and `height` attributes on an `<svg>` element are
    // presentation attributes that map to the CSS `width`/`height`
    // properties, so e.g. `width="1em"` must resolve against the
    // element's font-size like any other CSS length.
    if *tag == local_name!("svg")
        && (*name == local_name!("width") || *name == local_name!("height"))
        && let Some(size) = parse_svg_size_attr(value)
    {
        use style::values::generics::{NonNegative, length::Size};
        let size = Size::LengthPercentage(NonNegative(size));
        push_style(if *name == local_name!("width") {
            PropertyDeclaration::Width(size)
        } else {
            PropertyDeclaration::Height(size)
        });
    }
}

fn push_legacy_attr_hints(
    tag: &LocalName,
    name: &LocalName,
    value: &str,
    is_image_input: bool,
    push_style: &mut impl FnMut(PropertyDeclaration),
) {
    if *tag == local_name!("br") && &**name == "clear" {
        use style::values::specified::Clear;
        let clear = match value.to_ascii_lowercase().as_str() {
            "left" => Some(Clear::Left),
            "right" => Some(Clear::Right),
            "all" | "both" => Some(Clear::Both),
            _ => None,
        };
        if let Some(clear) = clear {
            push_style(PropertyDeclaration::Clear(clear));
        }
    }
    // The `border` attribute maps to the four border widths as a
    // pixel length, plus the four border styles as `solid` -- width
    // alone would compute back to zero against the default
    // border-style of `none`. It is only these three elements:
    // `embed`, `iframe`, `marquee` and non-image `input` all have a
    // `border` attribute that must stay unmapped.
    if *name == local_name!("border")
        && (*tag == local_name!("img") || *tag == local_name!("object") || is_image_input)
        && let Ok(px) = style::servo::attr::parse_unsigned_integer(value.chars())
    {
        use style::values::specified::{BorderSideWidth, BorderStyle};
        let width = BorderSideWidth::from_px(px.to_f32().unwrap_or(f32::MAX));
        push_style(PropertyDeclaration::BorderTopWidth(width.clone()));
        push_style(PropertyDeclaration::BorderRightWidth(width.clone()));
        push_style(PropertyDeclaration::BorderBottomWidth(width.clone()));
        push_style(PropertyDeclaration::BorderLeftWidth(width));
        push_style(PropertyDeclaration::BorderTopStyle(BorderStyle::Solid));
        push_style(PropertyDeclaration::BorderRightStyle(BorderStyle::Solid));
        push_style(PropertyDeclaration::BorderBottomStyle(BorderStyle::Solid));
        push_style(PropertyDeclaration::BorderLeftStyle(BorderStyle::Solid));
    }

    // `body` carries four legacy margin attributes, as pixel lengths:
    // marginwidth and marginheight set both sides of an axis, and
    // leftmargin and topmargin set one side each.
    //
    // There is deliberately no `rightmargin` or `bottommargin`. They
    // look like the obvious counterparts to the two that exist, but
    // the spec does not define them and browsers ignore them in both
    // standards and quirks mode -- body-margin-3a/3b assert exactly
    // that.
    if *tag == local_name!("body") {
        // Matched as strings: these are not in the static atom set,
        // so `local_name!` will not compile for them.
        let sides: &[u8] = match &**name {
            "marginwidth" => b"lr",
            "marginheight" => b"tb",
            "leftmargin" => b"l",
            "topmargin" => b"t",
            _ => b"",
        };
        if !sides.is_empty()
            && let Ok(px) = style::servo::attr::parse_unsigned_integer(value.chars())
        {
            use style::values::generics::length::GenericMargin;
            use style::values::specified::{LengthPercentage, NoCalcLength};
            let margin = GenericMargin::LengthPercentage(LengthPercentage::Length(
                NoCalcLength::from_px(px.to_f32().unwrap_or(f32::MAX)),
            ));
            for side in sides {
                push_style(match side {
                    b'l' => PropertyDeclaration::MarginLeft(margin.clone()),
                    b'r' => PropertyDeclaration::MarginRight(margin.clone()),
                    b't' => PropertyDeclaration::MarginTop(margin.clone()),
                    b'b' => PropertyDeclaration::MarginBottom(margin.clone()),
                    _ => unreachable!("side table above only yields lrtb"),
                });
            }
        }
    }

    // https://html.spec.whatwg.org/multipage/rendering.html#tables-2
    if *name == local_name!("cellspacing")
        && *tag == local_name!("table")
        && let Ok(px) = style::servo::attr::parse_unsigned_integer(value.chars())
    {
        use style::values::specified::{BorderSpacing, NonNegativeLength};
        let spacing = NonNegativeLength::from_px(px.to_f32().unwrap_or(f32::MAX));
        push_style(PropertyDeclaration::BorderSpacing(BorderSpacing::new(
            spacing.clone(),
            spacing,
        )));
    }

    if *name == local_name!("bgcolor") {
        use style::values::specified::Color;
        if let Some((red, green, blue, alpha)) = parse_color_attr(value) {
            push_style(PropertyDeclaration::BackgroundColor(
                Color::from_absolute_color(AbsoluteColor::srgb_legacy(red, green, blue, alpha)),
            ));
        }
    }

    if *name == local_name!("hidden") {
        use style::values::specified::Display;
        push_style(PropertyDeclaration::Display(Display::None));
    }
}

// A table's `cellpadding` attribute maps to the padding of its cells (not
// those of nested tables), as a pixel length. The table is the first
// ancestor that isn't a row or row group.
// https://html.spec.whatwg.org/multipage/rendering.html#tables-2
fn push_table_cellpadding_hints(
    node: PageframeNode<'_>,
    push_style: &mut impl FnMut(PropertyDeclaration),
) {
    let mut ancestor = node.parent_node();
    let mut cellpadding = None;
    while let Some(parent) = ancestor {
        let Some(elem) = parent.data.downcast_element() else {
            break;
        };
        let name = &elem.name.local;
        let is_table_internal = *name == local_name!("tr")
            || *name == local_name!("tbody")
            || *name == local_name!("thead")
            || *name == local_name!("tfoot");
        if !is_table_internal {
            if *name == local_name!("table") {
                cellpadding = elem.attr(local_name!("cellpadding")).and_then(|value| {
                    style::servo::attr::parse_unsigned_integer(value.chars()).ok()
                });
            }
            break;
        }
        ancestor = parent.parent_node();
    }
    if let Some(px) = cellpadding {
        use style::values::generics::NonNegative;
        use style::values::specified::{LengthPercentage, NoCalcLength};
        let padding = NonNegative(LengthPercentage::Length(NoCalcLength::from_px(
            px.to_f32().unwrap_or(f32::MAX),
        )));
        push_style(PropertyDeclaration::PaddingTop(padding.clone()));
        push_style(PropertyDeclaration::PaddingRight(padding.clone()));
        push_style(PropertyDeclaration::PaddingBottom(padding.clone()));
        push_style(PropertyDeclaration::PaddingLeft(padding));
    }
}

impl<'a> TElement for PageframeNode<'a> {
    type ConcreteNode = PageframeNode<'a>;

    type TraversalChildrenIterator = Traverser<'a>;

    fn as_node(&self) -> Self::ConcreteNode {
        self
    }

    fn implicit_scope_for_sheet_in_shadow_root(
        _opaque_host: OpaqueElement,
        _sheet_index: usize,
    ) -> Option<ImplicitScopeRoot> {
        // We cannot currently implement this as we are using the NodeId as the OpaqueElement,
        // and need a reference to the Slab to convert it back into an Element.
        //
        // Luckily it is only needed for shadow dom.
        None
    }

    fn traversal_children(&self) -> style::dom::LayoutIterator<Self::TraversalChildrenIterator> {
        LayoutIterator(Traverser {
            parent: self,
            child_index: 0,
        })
    }

    fn is_html_element(&self) -> bool {
        self.is_element()
    }

    // not implemented.....
    fn is_mathml_element(&self) -> bool {
        false
    }

    // need to check the namespace
    fn is_svg_element(&self) -> bool {
        false
    }

    fn style_attribute(&self) -> Option<ArcBorrow<'_, Locked<PropertyDeclarationBlock>>> {
        self.element_data()
            .expect("Not an element")
            .style_attribute
            .as_ref()
            .map(|attr| attr.borrow_arc())
    }

    fn state(&self) -> ElementState {
        *self.element_state()
    }

    fn has_part_attr(&self) -> bool {
        false
    }

    fn exports_any_part(&self) -> bool {
        false
    }

    fn id(&self) -> Option<&style::Atom> {
        self.element_data().and_then(|data| data.id.as_ref())
    }

    fn each_class<F>(&self, mut callback: F)
    where
        F: FnMut(&style::values::AtomIdent),
    {
        if let Some(data) = self.element_data() {
            for class in &data.classes {
                callback(AtomIdent::cast(class));
            }
        }
    }

    fn each_attr_name<F>(&self, mut callback: F)
    where
        F: FnMut(&style::LocalName),
    {
        if let Some(attrs) = self.data.attrs() {
            for attr in attrs {
                callback(GenericAtomIdent::cast(&attr.name.local));
            }
        }
    }

    fn has_dirty_descendants(&self) -> bool {
        Node::has_dirty_descendants(self)
    }

    fn has_snapshot(&self) -> bool {
        Node::has_snapshot(self)
    }

    fn handled_snapshot(&self) -> bool {
        self.snapshot_handled().load(Ordering::SeqCst)
    }

    unsafe fn set_handled_snapshot(&self) {
        self.snapshot_handled().store(true, Ordering::SeqCst);
    }

    // Stylo calls this on elements it is already traversing (or has already
    // reached via invalidation), so the ancestor chain must not be re-marked:
    // ancestors visited earlier in the preorder traversal have had their bits
    // cleared, and re-flagging them leaves stale `dirty_descendants` bits that
    // break the early-out invariant of `Node::mark_ancestors_dirty` (a set bit
    // implies all ancestors are set).
    unsafe fn set_dirty_descendants(&self) {
        Node::set_dirty_descendants(self);
    }

    unsafe fn unset_dirty_descendants(&self) {
        Node::unset_dirty_descendants(self);
    }

    fn store_children_to_process(&self, _n: isize) {
        unreachable!("parallel work-stealing child count not used")
    }

    fn did_process_child(&self) -> isize {
        unreachable!("parallel work-stealing child count not used")
    }

    unsafe fn ensure_data(&self) -> ElementDataMut<'_> {
        // SAFETY: stylo traversal has exclusive access to nodes
        unsafe { self.stylo_element_data().ensure_init() }
    }

    unsafe fn clear_data(&self) {
        // SAFETY: stylo traversal has exclusive access to nodes
        unsafe { self.stylo_element_data().clear() }
    }

    fn has_data(&self) -> bool {
        self.try_stylo_element_data()
            .is_some_and(crate::node::StyloData::has_data)
    }

    fn borrow_data(&self) -> Option<ElementDataRef<'_>> {
        // Stylo reads the existence of element data as "has been styled" (its invalidator
        // unwraps the primary style of every element with data it descends into), but an
        // element here can carry data before it has styles.
        self.try_stylo_element_data()
            .and_then(crate::node::StyloData::get)
            .filter(|data| data.styles.primary.is_some())
    }

    fn mutate_data(&self) -> Option<ElementDataMut<'_>> {
        // SAFETY: stylo traversal has exclusive access to element data
        unsafe { self.stylo_element_data().unsafe_stylo_only_mut() }
    }

    fn skip_item_display_fixup(&self) -> bool {
        false
    }

    fn may_have_animations(&self) -> bool {
        self.element_data()
            .is_some_and(|data| data.may_have_animations.load(Ordering::Relaxed))
    }

    fn set_may_have_animations(&self) {
        if let Some(data) = self.element_data() {
            data.may_have_animations.store(true, Ordering::Relaxed);
        }
    }

    fn has_animations(&self, context: &SharedStyleContext) -> bool {
        if !self.may_have_animations() {
            return false;
        }
        if self.tree().has_web_animation_rule(self.id) {
            return true;
        }
        let key = AnimationSetKey::new_for_non_pseudo(TNode::opaque(&TElement::as_node(self)));
        context
            .animations
            .has_active_animations_or_transitions(&key)
    }

    fn has_css_animations(
        &self,
        context: &SharedStyleContext,
        pseudo_element: Option<PseudoElement>,
    ) -> bool {
        if !self.may_have_animations() {
            return false;
        }
        let key = AnimationSetKey::new(TNode::opaque(&TElement::as_node(self)), pseudo_element);
        context.animations.has_active_animations(&key)
    }

    fn has_css_transitions(
        &self,
        context: &SharedStyleContext,
        pseudo_element: Option<PseudoElement>,
    ) -> bool {
        if !self.may_have_animations() {
            return false;
        }
        let key = AnimationSetKey::new(TNode::opaque(&TElement::as_node(self)), pseudo_element);
        context.animations.has_active_transitions(&key)
    }

    fn animation_rule(
        &self,
        context: &SharedStyleContext,
    ) -> Option<Arc<Locked<PropertyDeclarationBlock>>> {
        let opaque = TNode::opaque(&TElement::as_node(self));
        let css = context.animations.get_animation_declarations(
            &AnimationSetKey::new_for_non_pseudo(opaque),
            context.current_time_for_animations,
            self.guard(),
        );
        match self.tree().web_animation_rule(self.id) {
            Some(web) => Some(crate::web_animations::merge_animation_rules(
                css,
                web,
                self.guard(),
            )),
            None => css,
        }
    }

    fn transition_rule(
        &self,
        context: &SharedStyleContext,
    ) -> Option<Arc<Locked<PropertyDeclarationBlock>>> {
        let opaque = TNode::opaque(&TElement::as_node(self));
        context.animations.get_transition_declarations(
            &AnimationSetKey::new_for_non_pseudo(opaque),
            context.current_time_for_animations,
            self.guard(),
        )
    }

    fn shadow_root(&self) -> Option<<Self::ConcreteNode as TNode>::ConcreteShadowRoot> {
        None
    }

    fn containing_shadow(&self) -> Option<<Self::ConcreteNode as TNode>::ConcreteShadowRoot> {
        None
    }

    fn get_attr(&self, attr: &style::LocalName, ns: &style::Namespace) -> Option<String> {
        // TODO: case-insensitive matching for HTML-ns attrs
        self.attrs()?
            .iter()
            .find(|entry| entry.name.local == attr.0 && entry.name.ns == ns.0)
            .map(|entry| entry.value.clone())
    }

    fn lang_attr(&self) -> Option<style::selector_parser::AttrValue> {
        self.element_data()
            .and_then(lang::lang_attr)
            .map(AtomString::from)
    }

    fn match_element_lang(
        &self,
        override_lang: Option<Option<style::selector_parser::AttrValue>>,
        value: &style::selector_parser::Lang,
    ) -> bool {
        match override_lang {
            Some(lang) => lang::matches_range(lang.as_ref().map(AsRef::<str>::as_ref), value),
            None => lang::matches_range(lang::inherited_lang(self), value),
        }
    }

    fn is_html_document_body_element(&self) -> bool {
        // Check node is a <body> element; if it isn't then return early.
        if !self.data.is_element_with_tag_name(&local_name!("body")) {
            return false;
        }

        // If it is then check if it is a child of the root (<html>) element.
        let root_node = TNode::owner_doc(self);
        TDocument::as_node(&root_node)
            .first_element_child()
            .is_some_and(|root_element| root_element.children.contains(&self.id))
    }

    fn synthesize_presentational_hints_for_legacy_attributes<V>(
        &self,
        _visited_handling: VisitedHandlingMode,
        hints: &mut V,
    ) where
        V: Push<style::applicable_declarations::ApplicableDeclarationBlock>,
    {
        let Some(elem) = self.data.downcast_element() else {
            return;
        };

        let tag = &elem.name.local;

        if let Some(rows) = crate::select_list_rows(elem) {
            let css = format!("height: calc({rows} * (1.2em + 1px))");
            let url_data = crate::url::DocumentUrl::default().url_extra_data();
            let block = style::properties::parse_style_attribute(
                &css,
                &url_data,
                None,
                style::context::QuirksMode::NoQuirks,
                style::stylesheets::CssRuleType::Style,
            );
            hints.push(ApplicableDeclarationBlock::from_declarations(
                Arc::new(self.guard().wrap(block)),
                CascadeLevel::new(CascadeOrigin::PresHints),
                LayerOrder::root(),
            ));
        }

        let mut block: Option<PropertyDeclarationBlock> = None;
        let mut push_style = |decl: PropertyDeclaration| {
            block
                .get_or_insert_with(PropertyDeclarationBlock::new)
                .push(decl, Importance::Normal);
        };

        if crate::dir_auto::has_auto_direction(elem) {
            push_style(PropertyDeclaration::Direction(
                crate::dir_auto::auto_direction(self),
            ));
        }
        table_border::declarations(self, tag)
            .into_iter()
            .for_each(&mut push_style);

        // `<input type=image>` is the only input type that is replaced
        // content, and it is the only one that takes the embedded-content
        // presentational attributes. The type attribute is matched ASCII
        // case-insensitively, as attribute keywords always are.
        let is_image_input = *tag == local_name!("input")
            && elem.attrs().iter().any(|attr| {
                attr.name.local == local_name!("type") && attr.value.eq_ignore_ascii_case("image")
            });

        if elem.name.ns == ns!(svg) {
            push_svg_paint_hints(elem, &mut push_style);
        }

        // https://html.spec.whatwg.org/multipage/#the-lang-and-xml:lang-attributes
        let accepts_lang = elem.name.ns == ns!(html) || elem.name.ns == ns!(svg);
        let mut lang = None;

        for attr in elem.attrs() {
            let name = &attr.name.local;
            let value = attr.value.as_str();

            if *name == local_name!("lang") {
                if attr.name.ns == ns!(xml) {
                    lang = Some(value);
                } else if attr.name.ns == ns!() && accepts_lang {
                    lang = lang.or(Some(value));
                }
            }
            if *name == local_name!("align") {
                push_align_hints(tag, value, is_image_input, &mut push_style);
            }
            push_dimension_and_spacing_hints(tag, name, value, is_image_input, &mut push_style);
            push_legacy_attr_hints(tag, name, value, is_image_input, &mut push_style);
        }

        if *tag == local_name!("td") || *tag == local_name!("th") {
            push_table_cellpadding_hints(self, &mut push_style);
        }

        if let Some(lang) = lang {
            push_style(PropertyDeclaration::XLang(XLang(Atom::from(lang))));
        }

        if let Some(block) = block {
            hints.push(ApplicableDeclarationBlock::from_declarations(
                Arc::new(self.guard().wrap(block)),
                CascadeLevel::new(CascadeOrigin::PresHints),
                LayerOrder::root(),
            ));
        }
    }

    fn local_name(&self) -> &LocalName {
        &self.element_data().expect("Not an element").name.local
    }

    fn namespace(&self) -> &Namespace {
        &self.element_data().expect("Not an element").name.ns
    }

    fn query_container_size(
        &self,
        display: &style::values::specified::Display,
    ) -> euclid::default::Size2D<Option<app_units::Au>> {
        if display.is_none() || display.is_contents() || display.is_inline_flow() {
            return euclid::default::Size2D::default();
        }
        self.element_data()
            .and_then(crate::ElementData::container_size)
            .map_or_else(euclid::default::Size2D::default, |size| {
                euclid::default::Size2D::new(
                    Some(app_units::Au::from_f32_px(size.width)),
                    Some(app_units::Au::from_f32_px(size.height)),
                )
            })
    }

    fn each_custom_state<F>(&self, _callback: F)
    where
        F: FnMut(&AtomIdent),
    {
    }

    fn has_selector_flags(&self, flags: ElementSelectorFlags) -> bool {
        self.selector_flags().get().contains(flags)
    }

    fn relative_selector_search_direction(&self) -> ElementSelectorFlags {
        let flags = self.selector_flags().get();
        if flags.contains(ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR_SIBLING)
        {
            ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR_SIBLING
        } else if flags.contains(ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR)
        {
            ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR
        } else if flags.contains(ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_SIBLING) {
            ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_SIBLING
        } else {
            ElementSelectorFlags::empty()
        }
    }

    fn compute_layout_damage(old: &ComputedValues, new: &ComputedValues) -> RestyleDamage {
        compute_layout_damage(old, new)
    }

    fn compute_repaint_damage(old: &ComputedValues, new: &ComputedValues) -> RestyleDamage {
        compute_repaint_damage(old, new)
    }
}

pub struct Traverser<'a> {
    parent: PageframeNode<'a>,
    child_index: usize,
}

impl<'a> Iterator for Traverser<'a> {
    type Item = PageframeNode<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let node_id = self.parent.children.get(self.child_index)?;
        let node = self.parent.with(*node_id);

        self.child_index += 1;

        Some(node)
    }
}

impl std::hash::Hash for PageframeNode<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_u64(self.id.as_u64());
    }
}

/// Handle custom painters like images for layouting
pub(crate) struct RegisteredPaintersImpl;
impl RegisteredSpeculativePainters for RegisteredPaintersImpl {
    fn get(&self, _name: &Atom) -> Option<&dyn RegisteredSpeculativePainter> {
        None
    }
}

pub(crate) struct RecalcStyle<'a> {
    context: SharedStyleContext<'a>,
    /// Nodes whose `background-image`/`mask-image`/`border-image-source` layers need flushing to
    /// dedicated storage on the node (see `flush_image_layers_from_style`)
    /// because their style changed during this traversal.
    nodes_needing_style_image_flush: Mutex<Vec<NodeId>>,
    pseudo_hosts: Mutex<Vec<NodeId>>,
    container_nodes: Mutex<Vec<NodeId>>,
    generated_text_changed: AtomicBool,
}

impl<'a> RecalcStyle<'a> {
    pub(crate) fn new(context: SharedStyleContext<'a>) -> Self {
        RecalcStyle {
            context,
            nodes_needing_style_image_flush: Mutex::new(Vec::new()),
            pseudo_hosts: Mutex::new(Vec::new()),
            container_nodes: Mutex::new(Vec::new()),
            generated_text_changed: AtomicBool::new(false),
        }
    }
}

impl<'dom> DomTraversal<PageframeNode<'dom>> for RecalcStyle<'_> {
    fn process_preorder<F: FnMut(PageframeNode<'dom>)>(
        &self,
        context: &mut StyleContext<PageframeNode<'dom>>,
        node: PageframeNode<'dom>,
        note_child: F,
    ) {
        if let Some(el) = node.as_element() {
            // SAFETY: stylo traversal has exclusive access to this element's style data
            let mut data = unsafe { el.ensure_data() };
            recalc_style_at(self, context, el, &mut data, note_child);

            sync_pseudo_element_styles(el, &data, &self.nodes_needing_style_image_flush);
            let has_placeholder = el
                .element_data()
                .and_then(|element| element.text_input_data())
                .is_some_and(|input| input.placeholder.is_some());
            if has_placeholder
                || data
                    .styles
                    .get_primary()
                    .is_some_and(|style| crate::custom_scrollbar::may_style_scrollbars(el, style))
            {
                self.pseudo_hosts
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(el.id);
            }
            if let Some(style) = data.styles.get_primary() {
                el.record_positioning(style);
                if !style.get_box().container_type.is_normal()
                    || el
                        .element_data()
                        .is_some_and(|element| element.container_size().is_some())
                {
                    self.container_nodes
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(el.id);
                }
            }

            if !data.damage.is_empty() {
                // Mark the ancestor chain so that the damage propagation pass
                // visits this element.
                el.mark_damaged();
                if data.damage.contains(GENERATED_TEXT) {
                    self.generated_text_changed.store(true, Ordering::Relaxed);
                }

                if data
                    .styles
                    .get_primary()
                    .is_some_and(|style| needs_style_image_flush(el, style))
                {
                    self.nodes_needing_style_image_flush
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(el.id);
                }
            }

            // Gets set later on
            el.unset_dirty_descendants();
        }
    }

    #[inline]
    fn needs_postorder_traversal() -> bool {
        false
    }

    fn process_postorder(
        &self,
        _style_context: &mut StyleContext<PageframeNode<'dom>>,
        _node: PageframeNode<'dom>,
    ) {
        panic!("this should never be called")
    }

    #[inline]
    fn shared_context(&self) -> &SharedStyleContext<'_> {
        &self.context
    }
}

/// Flush updated pseudo-element (`::before`/`::after`) styles from the owning
/// element's freshly-computed stylo data to the pseudo-element's anonymous node.
///
/// Pseudo-element styles are normally flushed to the pseudo-element's node
/// during box construction (see `flush_pseudo_elements`), but in incremental
/// mode box construction only runs for nodes with construction damage.
/// Pseudo-element style changes which don't require reconstruction (e.g.
/// animations/transitions of repaint- or relayout-only properties) must still
/// be flushed to the pseudo-element's node - along with the damage they imply -
/// so that layout and paint see the new style.
///
/// This runs during the style traversal, immediately after the owning element
/// has been restyled, because that is where the old and new pseudo styles can
/// be diffed precisely (the pseudo node's stored primary style is the "old"
/// style; the owner's just-computed pseudo styles are the "new" ones).
fn sync_pseudo_element_styles(
    el: &Node,
    data: &style::data::ElementData,
    nodes_needing_style_image_flush: &Mutex<Vec<NodeId>>,
) {
    let before_node_id = el.before();
    let after_node_id = el.after();
    if before_node_id.is_none() && after_node_id.is_none() {
        return;
    }

    // Note: yes these are kinda backwards (see `flush_pseudo_elements`)
    let pseudos = data.styles.pseudos.as_array();
    let before_style = pseudos[1].clone();
    let after_style = pseudos[0].clone();

    // Creation and removal of pseudo-elements is handled during box construction
    // (Stylo generates construction damage for those cases), so only the case
    // where the pseudo-element both was and remains present is handled here.
    for (pe_node_id, pe_style) in [(before_node_id, before_style), (after_node_id, after_style)] {
        let (Some(pe_node_id), Some(pe_style)) = (pe_node_id, pe_style) else {
            continue;
        };
        let pe_node = el.with(pe_node_id);
        let Some(stylo_data) = pe_node.try_stylo_element_data() else {
            continue;
        };
        // SAFETY: the style traversal has exclusive access to the tree, and each
        // pseudo-element node is only ever accessed from its owning element's
        // `process_preorder` (pseudo nodes are not part of the DOM child list and are
        // not themselves visited by the traversal), so mutating the pseudo node's
        // stylo data here cannot race with any other traversal thread.
        let Some(mut pe_data) = (unsafe { stylo_data.unsafe_stylo_only_mut() }) else {
            continue;
        };
        let Some(old_style) = pe_data.styles.primary.clone() else {
            continue;
        };
        if std::ptr::eq(&raw const *old_style, &raw const *pe_style) {
            continue;
        }

        let diff = RestyleDamage::compute_style_difference::<&Node>(&old_style, &pe_style);
        if !diff.damage.is_empty() {
            pe_data.damage.insert(diff.damage);
            pe_node.mark_damaged();

            if needs_style_image_flush(pe_node, &pe_style) {
                nodes_needing_style_image_flush
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(pe_node_id);
            }
        }
        pe_node.record_positioning(&pe_style);
        pe_data.styles.primary = Some(pe_style);
        pe_data.set_restyled();
    }
}

/// Whether a node's `background-image`/`mask-image`/`border-image-source` layers need flushing to
/// dedicated storage on the node: the URLs referenced by the new style differ
/// from the image data currently stored on the node.
fn needs_style_image_flush(node: &Node, style: &ComputedValues) -> bool {
    use crate::node::ImageResourceData;
    use style::url::ComputedUrl;
    use style::values::computed::image::Image;

    fn out_of_sync(style_images: &[Image], stored: &[Option<ImageResourceData>]) -> bool {
        if style_images.len() != stored.len() {
            // Differing lengths only matter if either side references an image
            // (a style list of `none` layers and empty storage are in sync).
            return style_images
                .iter()
                .any(|image| matches!(image, Image::Url(_)))
                || stored.iter().any(Option::is_some);
        }
        std::iter::zip(style_images, stored).any(|(style_image, stored)| {
            match (style_image, stored) {
                (Image::Url(ComputedUrl::Valid(url)), Some(data)) => **url != *data.url,
                (Image::Url(ComputedUrl::Valid(_)), None) | (_, Some(_)) => true,
                (_, None) => false,
            }
        })
    }

    node.data.downcast_element().is_some_and(|el| {
        out_of_sync(
            &style.get_background().background_image.0,
            el.background_images(),
        ) || out_of_sync(&style.get_svg().mask_image.0, el.mask_images())
            || out_of_sync(
                std::slice::from_ref(&style.get_border().border_image_source),
                el.border_images(),
            )
    })
}

#[test]
fn parse_inline() {
    // let attrs = style::attr::AttrValue::from_serialized_tokenlist(
    //     r#"visibility: hidden; left: 1306.5px; top: 50px; display: none;"#.to_string(),
    // );

    // let val = CSSInlineStyleDeclaration();
}
