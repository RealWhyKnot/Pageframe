use std::collections::{HashMap, HashSet};

use markup5ever::ns;
use pageframe_traits::node_id::NodeId;

use crate::document::BaseDocument;
use crate::layout::damage::CONSTRUCT_BOX;
use crate::node::CurrentColor;

const REFERENCE_STARTS: [&str; 4] = ["href=\"#", "url(#", "url(&quot;#", "url('#"];
const REFERENCE_ENDS: [char; 4] = ['"', ')', '&', '\''];

#[derive(Default)]
struct Borrowed {
    ids: HashSet<String>,
    lenders: HashSet<NodeId>,
}

#[derive(Default)]
pub(crate) struct SvgReferences {
    borrowed: HashMap<NodeId, Borrowed>,
    borrowers_by_id: HashMap<String, HashSet<NodeId>>,
    borrowers_by_lender: HashMap<NodeId, HashSet<NodeId>>,
}

impl SvgReferences {
    fn record(&mut self, borrower: NodeId, loan: Borrowed) {
        self.forget(borrower);
        if loan.ids.is_empty() {
            return;
        }
        for id in &loan.ids {
            self.borrowers_by_id
                .entry(id.clone())
                .or_default()
                .insert(borrower);
        }
        for &lender in &loan.lenders {
            self.borrowers_by_lender
                .entry(lender)
                .or_default()
                .insert(borrower);
        }
        self.borrowed.insert(borrower, loan);
    }

    pub(crate) fn forget(&mut self, borrower: NodeId) {
        let Some(loan) = self.borrowed.remove(&borrower) else {
            return;
        };
        for id in &loan.ids {
            if let Some(borrowers) = self.borrowers_by_id.get_mut(id) {
                borrowers.remove(&borrower);
                if borrowers.is_empty() {
                    self.borrowers_by_id.remove(id);
                }
            }
        }
        for lender in &loan.lenders {
            if let Some(borrowers) = self.borrowers_by_lender.get_mut(lender) {
                borrowers.remove(&borrower);
                if borrowers.is_empty() {
                    self.borrowers_by_lender.remove(lender);
                }
            }
        }
    }
}

impl BaseDocument {
    #[must_use]
    pub fn borrowing_svg_count(&self) -> usize {
        self.inline_svgs.references.borrowed.len()
    }

    pub(crate) fn inline_svg_source(&mut self, root_id: NodeId) -> String {
        let mut source = self.nodes[root_id].svg_source(false);
        let mut borrowed = Borrowed::default();
        let mut definitions = String::new();
        let mut wants_color = false;
        let mut waiting: Vec<String> = referenced_ids(&source).map(str::to_owned).collect();
        while let Some(id) = waiting.pop() {
            if borrowed.ids.contains(&id) || defines(&source, &id) || defines(&definitions, &id) {
                continue;
            }
            if let Some((node_id, lender)) = self.lent_svg_element(&id, root_id) {
                let node = &self.nodes[node_id];
                let is_drawn_by_borrower = node.element_data().is_some_and(|element| {
                    !matches!(
                        &*element.name.local,
                        "linearGradient"
                            | "radialGradient"
                            | "pattern"
                            | "clipPath"
                            | "mask"
                            | "filter"
                    )
                });
                let fragment = node.svg_fragment(if is_drawn_by_borrower {
                    CurrentColor::Keep
                } else {
                    CurrentColor::Resolve
                });
                wants_color |=
                    is_drawn_by_borrower && fragment.to_ascii_lowercase().contains("currentcolor");
                waiting.extend(referenced_ids(&fragment).map(str::to_owned));
                definitions.push_str(&fragment);
                borrowed.lenders.insert(lender);
            }
            borrowed.ids.insert(id);
        }
        self.inline_svgs.references.record(root_id, borrowed);
        if definitions.is_empty() {
            return source;
        }
        if wants_color {
            source = self.nodes[root_id].svg_source(true);
        }
        if let Some(body) = source.strip_suffix("</svg>") {
            source = format!("{body}<defs>{definitions}</defs></svg>");
        }
        source
    }

    fn lent_svg_element(&self, id: &str, borrower: NodeId) -> Option<(NodeId, NodeId)> {
        let node_id = self.get_element_by_id(id)?;
        let is_svg = self.nodes[node_id]
            .element_data()
            .is_some_and(|element| element.name.ns == ns!(svg));
        let lender = self.outermost_svg_root(node_id)?;
        let mut above = Some(borrower);
        while let Some(ancestor) = above {
            if ancestor == node_id {
                return None;
            }
            above = self.nodes[ancestor].parent;
        }
        is_svg.then_some((node_id, lender))
    }

    pub(crate) fn rebuild_svgs_using_id(&mut self, id: &str) {
        if let Some(borrowers) = self.inline_svgs.references.borrowers_by_id.get(id) {
            let borrowers: Vec<NodeId> = borrowers.iter().copied().collect();
            self.rebuild_borrowing_svgs(borrowers);
        }
    }

    pub(crate) fn rebuild_svgs_with_changed_lenders(&mut self) {
        let mut stale = HashSet::new();
        for (&lender, borrowers) in &self.inline_svgs.references.borrowers_by_lender {
            let changed = self.nodes.get(lender).is_some_and(|node| {
                node.has_damaged_descendants()
                    || node.damage().is_some_and(|damage| !damage.is_empty())
            });
            if changed {
                stale.extend(borrowers.iter().copied());
            }
        }
        if !stale.is_empty() {
            self.rebuild_borrowing_svgs(stale);
        }
    }

    fn rebuild_borrowing_svgs(&mut self, borrowers: impl IntoIterator<Item = NodeId>) {
        for borrower in borrowers {
            let Some(node) = self.nodes.get_mut(borrower) else {
                self.inline_svgs.references.forget(borrower);
                continue;
            };
            if !node.flags.is_in_document() {
                continue;
            }
            node.insert_damage(CONSTRUCT_BOX);
            node.mark_ancestors_dirty();
            self.invalidate_paint_epochs_for_node(borrower);
        }
    }
}

fn referenced_ids(source: &str) -> impl Iterator<Item = &str> {
    REFERENCE_STARTS.into_iter().flat_map(move |start| {
        source.match_indices(start).filter_map(move |(at, _)| {
            let rest = &source[at + start.len()..];
            rest.find(REFERENCE_ENDS)
                .map(|end| &rest[..end])
                .filter(|id| !id.is_empty())
        })
    })
}

fn defines(source: &str, id: &str) -> bool {
    source.match_indices(" id=\"").any(|(at, start)| {
        source[at + start.len()..]
            .strip_prefix(id)
            .is_some_and(|rest| rest.starts_with('"'))
    })
}
