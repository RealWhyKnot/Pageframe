use crate::layout::LayoutPassState;
use crate::node::SpecialElementData;
use crate::{Attribute, BaseDocument, DocumentConfig, NodeId};
use markup5ever::{LocalName, QualName, ns};
use pageframe_traits::shell::{ColorScheme, Viewport};
use taffy::{
    AvailableSpace, LayoutInput, LayoutPartialTree as _, Line, RequestedAxis, RunMode, Size,
    SizingMode,
};

const SETTINGS_CSS: &str = "
html, body { height: 100%; }
body { margin: 0; font: 13px sans-serif; }
.settings { height: 100%; display: grid; grid-template-columns: 216px minmax(0, 1fr); min-height: 0; }
.set-nav { padding: 24px 16px; display: flex; flex-direction: column; gap: 4px; overflow-y: auto; }
.set-nav a { display: flex; align-items: center; gap: 8px; height: 32px; flex: none; padding: 0 12px; white-space: nowrap; }
.set-main { display: flex; flex-direction: column; min-height: 0; min-width: 0; }
.set-scroll { position: relative; flex: 1; overflow-y: auto; min-height: 0; padding: 32px 32px 48px; scrollbar-gutter: stable; }
.set-col { max-width: 760px; min-width: 0; }
.set-head { margin: 0 0 24px 17px; }
.set-group + .set-group { margin-top: 24px; }
.set-card { border: 1px solid gray; border-radius: 8px; container-type: inline-size; }
.field {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  gap: 12px 24px;
  align-items: center;
  min-height: 56px;
  padding: 12px 16px;
}
.field .text { display: flex; flex-direction: column; gap: 4px; min-width: 0; }
.field .text > label { line-height: calc(20 / 13); }
.field .help { font-size: 0.75rem; line-height: calc(16 / 12); }
.field .msg { font-size: 0.75rem; line-height: calc(16 / 12); }
.field .help:empty, .field .msg:empty { display: none; }
.field .control {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 8px;
  min-width: 0;
  max-width: 360px;
}
@container (max-width: 520px) {
  .field { grid-template-columns: minmax(0, 1fr); }
  .field .control { justify-content: flex-start; max-width: none; }
}
";

const LABEL: &str = "Save clips to this folder";
const HELP: &str = "Clips and screenshots go here. Pick a drive with plenty of free space.";

enum Tree {
    Element {
        tag: &'static str,
        attrs: Vec<(&'static str, &'static str)>,
        children: Vec<Tree>,
    },
    Text(&'static str),
}

fn el(tag: &'static str, attrs: &[(&'static str, &'static str)], children: Vec<Tree>) -> Tree {
    Tree::Element {
        tag,
        attrs: attrs.to_vec(),
        children,
    }
}

fn text(value: &'static str) -> Tree {
    Tree::Text(value)
}

fn build(doc: &mut BaseDocument, tree: &Tree) -> NodeId {
    match tree {
        Tree::Text(value) => doc.mutate().create_text_node(value),
        Tree::Element {
            tag,
            attrs,
            children,
        } => {
            let attributes = attrs
                .iter()
                .map(|(name, value)| Attribute {
                    name: QualName::new(None, ns!(), LocalName::from(*name)),
                    value: (*value).to_owned(),
                })
                .collect();
            let node = doc.mutate().create_element(
                QualName::new(None, ns!(html), LocalName::from(*tag)),
                attributes,
            );
            let child_ids: Vec<NodeId> = children.iter().map(|child| build(doc, child)).collect();
            doc.mutate().append_children(node, &child_ids);
            node
        }
    }
}

fn make_doc(css: &'static str, body: Vec<Tree>, incremental: bool) -> BaseDocument {
    let mut doc = BaseDocument::new(DocumentConfig {
        viewport: Some(Viewport::new(900, 500, 1.0, ColorScheme::Light)),
        incremental: Some(incremental),
        ..Default::default()
    });
    let tree = el(
        "html",
        &[],
        vec![
            el("head", &[], vec![el("style", &[], vec![text(css)])]),
            el("body", &[], body),
        ],
    );
    let html = build(&mut doc, &tree);
    let root = doc.root_node().id;
    doc.mutate().append_children(root, &[html]);
    doc.resolve(0.0);
    doc
}

#[derive(Debug, PartialEq)]
struct LineShape {
    text: std::ops::Range<usize>,
    advance: f32,
    offset: f32,
    baseline: f32,
    block: (f32, f32),
}

#[derive(Debug, PartialEq)]
struct NodeShape {
    path: String,
    final_rect: (f32, f32, f32, f32),
    unrounded_rect: (f32, f32, f32, f32),
    lines: Option<Vec<LineShape>>,
    block_offset: Option<f32>,
}

fn line_shapes(layout: &crate::node::TextLayout) -> Vec<LineShape> {
    layout
        .layout
        .lines()
        .map(|line| {
            let metrics = line.metrics();
            LineShape {
                text: line.text_range(),
                advance: metrics.advance,
                offset: metrics.offset,
                baseline: metrics.baseline,
                block: (metrics.block_min_coord, metrics.block_max_coord),
            }
        })
        .collect()
}

fn shapes(doc: &BaseDocument) -> Vec<NodeShape> {
    let mut out = Vec::new();
    let mut pending = vec![(doc.root_node().id, String::new())];
    while let Some((node_id, path)) = pending.pop() {
        let node = &doc.nodes[node_id];
        if let Some(element) = node.element_data() {
            let inline = element.inline_layout_data.as_deref();
            let fallback = match &element.special_data {
                SpecialElementData::ImageFallback(fallback) => Some(&fallback.layout),
                _ => None,
            };
            let final_layout = node.final_layout();
            let unrounded = node.unrounded_layout();
            out.push(NodeShape {
                path: format!("{path}/{}", element.name.local),
                final_rect: (
                    final_layout.location.x,
                    final_layout.location.y,
                    final_layout.size.width,
                    final_layout.size.height,
                ),
                unrounded_rect: (
                    unrounded.location.x,
                    unrounded.location.y,
                    unrounded.size.width,
                    unrounded.size.height,
                ),
                lines: inline.or(fallback).map(line_shapes),
                block_offset: inline.map(|layout| layout.block_offset),
            });
        }
        for (index, child) in node.children.iter().enumerate().rev() {
            pending.push((*child, format!("{path}/{index}")));
        }
    }
    out
}

struct Oracle {
    incremental: BaseDocument,
    fresh: BaseDocument,
}

impl Oracle {
    fn new(css: &'static str, body: impl Fn() -> Vec<Tree>) -> Self {
        let oracle = Self {
            incremental: make_doc(css, body(), true),
            fresh: make_doc(css, body(), false),
        };
        oracle.check("initial");
        oracle
    }

    fn check(&self, step: &str) {
        let incremental = shapes(&self.incremental);
        let fresh = shapes(&self.fresh);
        assert_eq!(incremental.len(), fresh.len(), "[{step}] node count");
        for (inc, non) in incremental.iter().zip(&fresh) {
            assert_eq!(
                inc, non,
                "[{step}] incremental layout differs from a fresh one"
            );
        }
    }

    fn step(&mut self, step: &str, mutation: impl Fn(&mut BaseDocument)) {
        for doc in [&mut self.incremental, &mut self.fresh] {
            mutation(doc);
            doc.resolve(0.0);
        }
        self.check(step);
    }

    fn select(&self, selector: &str) -> NodeId {
        self.incremental
            .query_selector(selector)
            .unwrap()
            .unwrap_or_else(|| panic!("no node matches {selector}"))
    }

    fn speculate_then_relayout(&mut self, targets: &[&str], keeps_committed: bool) {
        let committed = shapes(&self.incremental);
        for target in targets {
            for (axis, width) in PROBES {
                speculate(&mut self.incremental, target, axis, width);
            }
        }
        if keeps_committed {
            let after = shapes(&self.incremental);
            assert_eq!(committed.len(), after.len(), "speculation changed the tree");
            for (before, speculated) in committed.iter().zip(&after) {
                assert_eq!(before, speculated, "a size probe changed committed layout");
            }
        }
        self.step("relayout after size probes", nudge_nav);
    }

    fn line_count(&self, selector: &str) -> usize {
        let node_id = self.select(selector);
        self.incremental.nodes[node_id]
            .element_data()
            .and_then(|element| element.inline_layout_data.as_deref())
            .map_or(0, |layout| layout.layout.len())
    }
}

fn settings_field(control: Tree) -> Tree {
    el(
        "div",
        &[("class", "field")],
        vec![
            el(
                "div",
                &[("class", "text")],
                vec![
                    el("label", &[], vec![text(LABEL)]),
                    el("div", &[("class", "help")], vec![text(HELP)]),
                    el("div", &[("class", "msg")], vec![]),
                ],
            ),
            el("div", &[("class", "control")], vec![control]),
        ],
    )
}

fn settings_page(card: Tree) -> Vec<Tree> {
    vec![el(
        "div",
        &[("class", "settings")],
        vec![
            el(
                "nav",
                &[("class", "set-nav")],
                vec![
                    el("a", &[], vec![text("Capture")]),
                    el("a", &[], vec![text("Storage")]),
                ],
            ),
            el(
                "div",
                &[("class", "set-main")],
                vec![el(
                    "div",
                    &[("class", "set-scroll")],
                    vec![el(
                        "div",
                        &[("class", "set-col")],
                        vec![el(
                            "section",
                            &[("class", "set-section")],
                            vec![
                                el(
                                    "div",
                                    &[("class", "set-head")],
                                    vec![el("h2", &[], vec![text("Storage")])],
                                ),
                                el("div", &[("class", "set-group")], vec![card]),
                            ],
                        )],
                    )],
                )],
            ),
        ],
    )]
}

fn settings_body() -> Vec<Tree> {
    settings_page(el(
        "div",
        &[("class", "set-card")],
        vec![
            settings_field(el("button", &[], vec![text("Browse")])),
            settings_field(el("input", &[("type", "checkbox")], vec![])),
        ],
    ))
}

fn set_text(doc: &mut BaseDocument, selector: &str, value: &'static str) {
    let node_id = doc.query_selector(selector).unwrap().unwrap();
    doc.mutate().remove_and_drop_all_children(node_id);
    if !value.is_empty() {
        let text_id = doc.mutate().create_text_node(value);
        doc.mutate().append_children(node_id, &[text_id]);
    }
}

const PROBES: [(RequestedAxis, AvailableSpace); 4] = [
    (RequestedAxis::Horizontal, AvailableSpace::MinContent),
    (RequestedAxis::Horizontal, AvailableSpace::MaxContent),
    (RequestedAxis::Both, AvailableSpace::Definite(60.0)),
    (RequestedAxis::Vertical, AvailableSpace::Definite(37.0)),
];

fn speculate(doc: &mut BaseDocument, selector: &str, axis: RequestedAxis, width: AvailableSpace) {
    let node_id = doc
        .query_selector(selector)
        .unwrap()
        .unwrap_or_else(|| panic!("no node matches {selector}"));
    let mut state = LayoutPassState::new(doc);
    state.compute_child_layout(crate::taffy_node_id(node_id), probe_input(axis, width));
}

fn probe_input(axis: RequestedAxis, width: AvailableSpace) -> LayoutInput {
    LayoutInput {
        run_mode: RunMode::ComputeSize,
        sizing_mode: SizingMode::InherentSize,
        axis,
        known_dimensions: Size::NONE,
        known_dimensions_are_definite: Size {
            width: true,
            height: true,
        },
        parent_size: Size::NONE,
        available_space: Size {
            width,
            height: AvailableSpace::MaxContent,
        },
        vertical_margins_are_collapsible: Line::FALSE,
    }
}

fn has_final_layout(doc: &BaseDocument, node_id: NodeId) -> bool {
    doc.nodes[node_id].layout_data().cache.has_final_entry()
}

fn nudge_nav(doc: &mut BaseDocument) {
    let link = doc.query_selector(".set-nav a").unwrap().unwrap();
    doc.mutate().set_attribute(
        link,
        QualName::new(None, ns!(), LocalName::from("style")),
        "height: 40px",
    );
}

fn card(fields: Vec<Tree>) -> impl Fn() -> Vec<Tree> {
    move || settings_page(el("div", &[("class", "set-card")], clone_trees(&fields)))
}

fn clone_trees(trees: &[Tree]) -> Vec<Tree> {
    trees
        .iter()
        .map(|tree| match tree {
            Tree::Text(value) => Tree::Text(value),
            Tree::Element {
                tag,
                attrs,
                children,
            } => Tree::Element {
                tag,
                attrs: attrs.clone(),
                children: clone_trees(children),
            },
        })
        .collect()
}

fn text_field(label: Vec<Tree>) -> Tree {
    el(
        "div",
        &[("class", "field")],
        vec![
            el(
                "div",
                &[("class", "text")],
                vec![
                    el("label", &[], label),
                    el("div", &[("class", "msg")], vec![]),
                ],
            ),
            el("div", &[("class", "control")], vec![text("On")]),
        ],
    )
}

#[test]
fn settings_save_keeps_sibling_lines() {
    let mut oracle = Oracle::new(SETTINGS_CSS, settings_body);
    assert_eq!(oracle.line_count(".field label"), 1);
    oracle.step("show message", |doc| set_text(doc, ".field .msg", "Saved."));
    oracle.step("clear message", |doc| set_text(doc, ".field .msg", ""));
    oracle.step("touch empty message", |doc| {
        let msg = doc.query_selector(".field .msg").unwrap().unwrap();
        doc.mutate().set_attribute(
            msg,
            QualName::new(None, ns!(), LocalName::from("data-state")),
            "saved",
        );
    });
    assert_eq!(oracle.line_count(".field label"), 1);
}

#[test]
fn label_size_probe_keeps_committed_lines() {
    let mut oracle = Oracle::new(SETTINGS_CSS, settings_body);
    oracle.speculate_then_relayout(&[".field label", ".field .help"], true);
    assert_eq!(oracle.line_count(".field label"), 1);
    oracle.step("show message", |doc| set_text(doc, ".field .msg", "Saved."));
    assert_eq!(oracle.line_count(".field label"), 1);
}

#[test]
fn ancestor_size_probe_keeps_descendant_lines() {
    let mut oracle = Oracle::new(SETTINGS_CSS, settings_body);
    oracle.speculate_then_relayout(&[".field .text", ".field", ".set-card"], true);
    assert_eq!(oracle.line_count(".field label"), 1);
}

#[test]
fn inline_block_size_probe_relayouts_cleanly() {
    let body = card(vec![text_field(vec![
        text("Device "),
        el(
            "span",
            &[("style", "display: inline-block")],
            vec![text(HELP)],
        ),
    ])]);
    let mut oracle = Oracle::new(SETTINGS_CSS, body);
    oracle.speculate_then_relayout(&[".field label"], false);
}

#[test]
fn image_fallback_size_probe_keeps_alt_lines() {
    let body = card(vec![text_field(vec![el(
        "img",
        &[("alt", HELP), ("style", "display: block")],
        vec![],
    )])]);
    let mut oracle = Oracle::new(SETTINGS_CSS, body);
    oracle.speculate_then_relayout(&[".field img"], true);
}

fn collapsed_table_body() -> impl Fn() -> Vec<Tree> {
    let row = |style: &'static str| {
        el(
            "tr",
            &[("style", style)],
            vec![
                el("td", &[], vec![text(HELP)]),
                el("td", &[], vec![text(LABEL)]),
            ],
        )
    };
    card(vec![el(
        "table",
        &[],
        vec![el(
            "tbody",
            &[],
            vec![row(""), row("visibility: collapse"), row("")],
        )],
    )])
}

#[test]
fn collapsed_table_size_probe_relayouts_cleanly() {
    let mut oracle = Oracle::new(SETTINGS_CSS, collapsed_table_body());
    oracle.speculate_then_relayout(&["table"], false);
}

#[cfg(feature = "floats")]
#[test]
fn float_size_probe_keeps_committed_position() {
    let body = card(vec![text_field(vec![
        el(
            "span",
            &[("style", "float: right; width: 40px")],
            vec![text("x")],
        ),
        text(HELP),
    ])]);
    let mut oracle = Oracle::new(SETTINGS_CSS, body);
    oracle.speculate_then_relayout(&[".field label"], true);
}

#[test]
fn size_probe_releases_every_ancestor_of_a_released_node() {
    let mut doc = make_doc(SETTINGS_CSS, collapsed_table_body()(), true);
    let table = doc.query_selector("table").unwrap().unwrap();
    let committed: Vec<NodeId> = doc
        .nodes
        .iter()
        .filter(|(_, node)| node.is_element() && node.layout_data().cache.has_final_entry())
        .map(|(id, _)| id)
        .collect();
    let mut state = LayoutPassState::new(&mut doc);
    state.compute_child_layout(
        crate::taffy_node_id(table),
        probe_input(RequestedAxis::Both, AvailableSpace::Definite(60.0)),
    );
    assert!(state.probe_released.is_empty());
    drop(state);
    assert!(committed.contains(&table));
    assert!(!has_final_layout(&doc, table));
    let released = committed
        .into_iter()
        .filter(|&id| !has_final_layout(&doc, id));
    for id in released {
        let mut current = doc.nodes[id].layout_parent.get().or(doc.nodes[id].parent);
        while let Some(ancestor) = current {
            let node = &doc.nodes[ancestor];
            assert!(
                !node.is_element() || !has_final_layout(&doc, ancestor),
                "{ancestor} kept its final layout above released {id}"
            );
            current = node.layout_parent.get().or(node.parent);
        }
    }
}

#[test]
fn size_probe_clears_ancestor_regained_mid_probe() {
    use taffy::{CacheTree as _, LayoutOutput, SizingMode};

    let mut doc = make_doc(SETTINGS_CSS, settings_body(), true);
    let field = doc.query_selector(".field").unwrap().unwrap();
    let text_box = doc.query_selector(".text").unwrap().unwrap();
    let label = doc.query_selector(".field label").unwrap().unwrap();
    let base = probe_input(RequestedAxis::Both, AvailableSpace::MaxContent);
    let perform = LayoutInput {
        run_mode: RunMode::PerformLayout,
        ..base
    };
    let content = LayoutInput {
        sizing_mode: SizingMode::ContentSize,
        ..base
    };
    let out = LayoutOutput::from_outer_size(Size::ZERO);
    let mut state = LayoutPassState::new(&mut doc);
    state.guard_size_probe(crate::taffy_node_id(field), RunMode::ComputeSize, |state| {
        state.release_final_layouts(text_box);
        state.cache_store(crate::taffy_node_id(field), &perform, out.clone());
        state.cache_store(crate::taffy_node_id(text_box), &perform, out.clone());
        state.cache_store(crate::taffy_node_id(text_box), &content, out.clone());
        assert!(!state.nodes[text_box].layout_data().cache.has_final_entry());
        assert!(state.nodes[field].layout_data().cache.has_final_entry());
        state.guard_size_probe(crate::taffy_node_id(label), RunMode::PerformLayout, |_| {
            out.clone()
        })
    });
    drop(state);
    assert!(!has_final_layout(&doc, field));
}
