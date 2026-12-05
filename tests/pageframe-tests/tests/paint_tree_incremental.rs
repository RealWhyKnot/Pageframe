//! The paint tree (`paint_children` / `stacking_context`) is built once per
//! frame after layout, only for damaged subtrees, and holds topology only:
//! hoisted boxes' offsets from their stacking-context root are derived from
//! the current layout (and scroll offsets) at use time.

use pageframe_dom::{DocumentConfig, hoisted_child_position};
use pageframe_html::{HtmlDocument, HtmlProvider};
use pageframe_traits::node_id::NodeId;
use pageframe_traits::shell::{ColorScheme, Viewport};
use std::sync::Arc;

fn make_doc(html: &str, incremental: bool) -> HtmlDocument {
    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider)),
            incremental: Some(incremental),
            ..Default::default()
        },
    );
    doc.resolve(0.0);
    doc
}

fn id(doc: &HtmlDocument, selector: &str) -> NodeId {
    doc.query_selector(selector)
        .unwrap()
        .unwrap_or_else(|| panic!("no node matches {selector}"))
}

fn f64_to_f32(val: f64) -> f32 {
    format!("{val}").parse().unwrap()
}

/// Absolute (document) position of the node's border box, from layout.
fn abs_pos(doc: &HtmlDocument, node_id: NodeId) -> (f32, f32) {
    let node = doc.get_node(node_id).unwrap();
    let mut pos_x = node.final_layout().location.x;
    let mut pos_y = node.final_layout().location.y;
    let mut current = node.containing_block();
    while let Some(parent_id) = current {
        let parent = doc.get_node(parent_id).unwrap();
        pos_x += parent.final_layout().location.x - f64_to_f32(parent.scroll_offset().x);
        pos_y += parent.final_layout().location.y - f64_to_f32(parent.scroll_offset().y);
        current = parent.containing_block();
    }
    (pos_x, pos_y)
}

fn center(doc: &HtmlDocument, selector: &str) -> (f32, f32) {
    let node_id = id(doc, selector);
    let (pos_x, pos_y) = abs_pos(doc, node_id);
    let size = doc.get_node(node_id).unwrap().final_layout().size;
    (pos_x + size.width / 2.0, pos_y + size.height / 2.0)
}

fn hit(doc: &HtmlDocument, pos_x: f32, pos_y: f32) -> NodeId {
    doc.hit(pos_x, pos_y)
        .unwrap_or_else(|| panic!("nothing hit at ({pos_x}, {pos_y})"))
        .node_id
}

/// `(z_index, offset of the hoisted child's border box from the SC root)` for
/// `child` in `sc_root`'s stacking context.
fn hoisted_entry(doc: &HtmlDocument, sc_root: NodeId, child: NodeId) -> Option<(i32, (f32, f32))> {
    let root = doc.get_node(sc_root).unwrap();
    let sc = root.stacking_context()?;
    let entry = sc.children.iter().find(|item| item.node_id == child)?;
    let offset = entry.position(doc.tree(), sc_root);
    let location = doc.get_node(child).unwrap().final_layout().location;
    Some((
        entry.z_index,
        (offset.x + location.x, offset.y + location.y),
    ))
}

fn hover(doc: &mut HtmlDocument, selector: &str) {
    let (pos_x, pos_y) = center(doc, selector);
    assert!(doc.set_hover_to(pos_x, pos_y), "hover {selector}");
    doc.resolve(0.0);
}

fn unhover(doc: &mut HtmlDocument) {
    assert!(doc.set_hover_to(399.0, 399.0));
    doc.resolve(0.0);
}

const STALE_POSITION: &str = r#"<html><head><style>
    body { margin: 0; }
    #a { height: 20px; background: green; }
    #a:hover { height: 60px; }
    #b { position: relative; z-index: 1; height: 20px; width: 100px; background: red; }
</style></head><body>
    <div id="a"></div>
    <div id="b"></div>
</body></html>"#;

/// A hover on A grows it, moving the z-indexed (hoisted) sibling B down. In
/// the same frame, hit-testing and the render-side offset must see B at its
/// new location (the paint tree used to be built before layout, so hoisted
/// offsets lagged a frame behind).
#[test]
fn hoisted_position_follows_layout_in_same_frame() {
    for incremental in [true, false] {
        let mut doc = make_doc(STALE_POSITION, incremental);
        let node_a = id(&doc, "#a");
        let node_b = id(&doc, "#b");
        let root = doc.root_element().id;

        assert_eq!(hit(&doc, 50.0, 30.0), node_b);
        assert_eq!(hoisted_entry(&doc, root, node_b), Some((1, (0.0, 20.0))));

        // Hover A (single resolve): A is 60px tall, B starts at y=60.
        assert!(doc.set_hover_to(50.0, 10.0));
        doc.resolve(0.0);
        assert_eq!(
            doc.get_node(node_a).unwrap().final_layout().size.height,
            60.0
        );
        assert_eq!(abs_pos(&doc, node_b), (0.0, 60.0));

        assert_eq!(hit(&doc, 50.0, 70.0), node_b, "incremental={incremental}");
        assert_ne!(hit(&doc, 50.0, 30.0), node_b, "incremental={incremental}");
        assert_eq!(
            hoisted_entry(&doc, root, node_b),
            Some((1, (0.0, 60.0))),
            "incremental={incremental}"
        );
        assert_eq!(
            hoisted_child_position(doc.tree(), root, node_b),
            taffy::Point { x: 0.0, y: 0.0 }
        );
    }
}

const REPLAY: &str = r#"<html><head><style>
    body { margin: 0; }
    #r { opacity: 0.5; }
    #s1, #s2 { padding: 5px; }
    #z { position: relative; z-index: 1; height: 10px; width: 10px; background: red; }
    #z:hover { z-index: 3; }
    #w { height: 10px; width: 100px; background: blue; }
    #w:hover { width: 50px; }
    #c { height: 10px; width: 100px; background: green; }
    #c:hover { background: yellow; }
</style></head><body>
    <div id="r">
        <div id="s1"><div id="s1-inner"><div id="z"></div></div></div>
        <div id="s2"><div id="w"></div><div id="c"></div></div>
    </div>
</body></html>"#;

/// The stacking-context root R is rebuilt when layout damage inside S2 reaches
/// it, but S1 is clean and skipped: its hoisted entry in R must be replayed.
/// Changing `z-index` inside S1 damages S1, so the entry is rebuilt.
#[test]
fn clean_subtree_entries_are_replayed() {
    for incremental in [true, false] {
        let mut doc = make_doc(REPLAY, incremental);
        let root_r = id(&doc, "#r");
        let node_z = id(&doc, "#z");
        let s1 = id(&doc, "#s1");

        assert!(doc.get_node(root_r).unwrap().stacking_context().is_some());
        assert_eq!(hoisted_entry(&doc, root_r, node_z), Some((1, (5.0, 5.0))));
        let s1_cache_len = doc.get_node(s1).unwrap().sc_contribution_cache().len();
        assert_eq!(s1_cache_len, 1, "S1 caches the entry it contributed to R");

        hover(&mut doc, "#w");
        assert_eq!(
            doc.get_node(id(&doc, "#w"))
                .unwrap()
                .final_layout()
                .size
                .width,
            50.0
        );
        assert_eq!(
            hoisted_entry(&doc, root_r, node_z),
            Some((1, (5.0, 5.0))),
            "incremental={incremental}: S1's entry is still present in R"
        );
        assert_eq!(
            doc.get_node(root_r)
                .unwrap()
                .stacking_context()
                .unwrap()
                .children
                .len(),
            1
        );

        unhover(&mut doc);
        hover(&mut doc, "#c");
        assert_eq!(hoisted_entry(&doc, root_r, node_z), Some((1, (5.0, 5.0))));

        unhover(&mut doc);
        hover(&mut doc, "#z");
        assert_eq!(
            hoisted_entry(&doc, root_r, node_z),
            Some((3, (5.0, 5.0))),
            "incremental={incremental}: z-index change rebuilds the entry"
        );
        unhover(&mut doc);
        assert_eq!(hoisted_entry(&doc, root_r, node_z), Some((1, (5.0, 5.0))));
    }
}

const PERCENT: &str = r#"<html><head><style>
    body { margin: 0; }
    #b { position: relative; z-index: 1; margin-left: 50%; width: 20px; height: 20px; background: red; }
</style></head><body>
    <div id="b"></div>
</body></html>"#;

/// A viewport resize relays out from the root without any damage bits when
/// only percentages are involved, so no paint list is rebuilt. Hoisted
/// offsets are derived from the current layout, so they follow anyway.
#[test]
fn viewport_resize_moves_hoisted_box_without_rebuild() {
    for incremental in [true, false] {
        let mut doc = make_doc(PERCENT, incremental);
        let node_b = id(&doc, "#b");
        let root = doc.root_element().id;
        assert_eq!(abs_pos(&doc, node_b), (200.0, 0.0));
        assert_eq!(hit(&doc, 210.0, 10.0), node_b);

        doc.set_viewport(Viewport::new(200, 400, 1.0, ColorScheme::Light));
        doc.resolve(0.0);
        assert_eq!(abs_pos(&doc, node_b), (100.0, 0.0));
        assert_eq!(hit(&doc, 110.0, 10.0), node_b, "incremental={incremental}");
        assert_ne!(hit(&doc, 90.0, 10.0), node_b, "incremental={incremental}");
        assert_eq!(hoisted_entry(&doc, root, node_b), Some((1, (100.0, 0.0))));
    }
}

const SCROLL: &str = r#"<html><head><style>
    body { margin: 0; }
    #s { position: relative; overflow: auto; height: 50px; width: 200px; }
    #spacer { height: 100px; }
    #b { position: relative; z-index: 1; height: 20px; width: 100px; background: red; }
    #tail { height: 200px; }
</style></head><body>
    <div id="s"><div id="spacer"></div><div id="b"></div><div id="tail"></div></div>
</body></html>"#;

/// Scrolling changes `scroll_offset` without a `resolve()`; hit-testing must
/// see the scrolled position of hoisted children immediately.
#[test]
fn scroll_moves_hoisted_box_without_resolve() {
    for incremental in [true, false] {
        let mut doc = make_doc(SCROLL, incremental);
        let scroller = id(&doc, "#s");
        let node_b = id(&doc, "#b");
        let root = doc.root_element().id;

        // B is at y=100 inside a 50px scroller: not visible.
        assert_ne!(hit(&doc, 50.0, 20.0), node_b);
        assert_eq!(hoisted_entry(&doc, root, node_b), Some((1, (0.0, 100.0))));

        let generation = doc.tree().geometry_generation();
        doc.scroll_node_by(scroller, 0.0, -90.0, |_| {});
        assert_eq!(doc.get_node(scroller).unwrap().scroll_offset().y, 90.0);
        assert_ne!(doc.tree().geometry_generation(), generation);

        // No resolve: B now spans y=10..30 in the viewport.
        assert_eq!(hit(&doc, 50.0, 20.0), node_b, "incremental={incremental}");
        assert_eq!(hoisted_entry(&doc, root, node_b), Some((1, (0.0, 10.0))));

        doc.resolve(0.0);
        assert_eq!(hit(&doc, 50.0, 20.0), node_b);
    }
}

/// Hoisted offsets are computed at most once per geometry generation.
#[test]
fn hoisted_position_is_memoised_per_generation() {
    let mut doc = make_doc(SCROLL, true);
    let scroller = id(&doc, "#s");
    let node_b = id(&doc, "#b");
    let root = doc.root_element().id;

    let entry = |doc: &HtmlDocument| {
        doc.get_node(root)
            .unwrap()
            .stacking_context()
            .unwrap()
            .children
            .iter()
            .find(|item| item.node_id == node_b)
            .unwrap()
            .position_is_cached(doc.tree())
    };

    // Freshly built: nothing computed yet.
    assert!(!entry(&doc));
    let _ = doc.hit(50.0, 20.0);
    assert!(entry(&doc), "first use computes and caches the offset");
    let generation = doc.tree().geometry_generation();
    let _ = doc.hit(50.0, 20.0);
    assert_eq!(doc.tree().geometry_generation(), generation);
    assert!(entry(&doc));

    // Clean idle resolve skips layout: the memoised offset stays valid.
    doc.resolve(0.0);
    assert!(entry(&doc));

    // Layout ran (viewport resize without paint rebuild): the cache is stale until next use.
    doc.set_viewport(Viewport::new(400, 401, 1.0, ColorScheme::Light));
    doc.resolve(0.0);
    assert!(!entry(&doc));
    let _ = doc.hit(50.0, 20.0);
    assert!(entry(&doc));

    // Scrolled: likewise.
    doc.scroll_node_by(scroller, 0.0, -90.0, |_| {});
    assert!(!entry(&doc));
    assert_eq!(hit(&doc, 50.0, 20.0), node_b);
    assert!(entry(&doc));
}

const FLEX_ITEM_ROLE: &str = r#"<html><head><style>
    body { margin: 0; }
    #c { display: flex; width: 100px; height: 100px; }
    #c:hover { display: block; }
    #item { z-index: 3; width: 100px; height: 100px; }
    #inner { position: relative; z-index: 3; width: 100px; height: 100px; background: red; }
    #ext { position: absolute; left: 0; top: 0; z-index: 2; width: 100px; height: 100px; background: blue; }
</style></head><body>
    <div id="c"><div id="item"><div id="inner"></div></div></div>
    <div id="ext"></div>
</body></html>"#;

/// Whether a static z-indexed child is a stacking-context root depends on
/// its parent being a flex/grid container. Toggling the parent's `display`
/// damages only the parent, so the child's role must be re-derived even
/// though its own damage says it is clean.
#[test]
fn flex_item_role_change_rebuilds_child() {
    for incremental in [false, true] {
        let mut doc = make_doc(FLEX_ITEM_ROLE, incremental);
        let item = id(&doc, "#item");
        let inner = id(&doc, "#inner");

        // Flex: `#item` is an SC root (z-index 3 flex item) above `#ext` (2).
        assert!(doc.get_node(item).unwrap().stacking_context().is_some());
        assert!(hoisted_entry(&doc, item, inner).is_some());
        assert_eq!(hit(&doc, 50.0, 50.0), inner);

        // Block: `#item` is a plain static block; `#inner` (z-index 3) is
        // hoisted to the root stacking context, still above `#ext`.
        hover(&mut doc, "#inner");
        assert!(
            doc.get_node(item).unwrap().stacking_context().is_none(),
            "incremental={incremental}"
        );
        assert!(hoisted_entry(&doc, item, inner).is_none());
        assert_eq!(hit(&doc, 50.0, 50.0), inner, "incremental={incremental}");

        // Back to flex: `#item` becomes an SC root again and `#inner` must
        // leave the root stacking context (otherwise it would paint twice /
        // at the wrong level) and be owned by `#item`.
        unhover(&mut doc);
        assert!(
            doc.get_node(item).unwrap().stacking_context().is_some(),
            "incremental={incremental}"
        );
        assert!(hoisted_entry(&doc, item, inner).is_some());
        let html = doc.root_element().id;
        assert!(hoisted_entry(&doc, html, inner).is_none());
        assert_eq!(hit(&doc, 50.0, 50.0), inner, "incremental={incremental}");
    }
}

const REPARENT_ROLE: &str = r#"<html><head><style>
    body { margin: 0; }
    #flex { display: flex; width: 100px; height: 100px; }
    #block { position: absolute; left: 0; top: 0; width: 100px; height: 100px; }
    #item { z-index: 3; width: 100px; height: 100px; }
    #inner { position: relative; z-index: 3; width: 100px; height: 100px; background: red; }
    #ext { position: absolute; left: 0; top: 0; z-index: 2; width: 100px; height: 100px; background: blue; }
</style></head><body>
    <div id="flex"><div id="item"><div id="inner"></div></div></div>
    <div id="block"></div>
    <div id="ext"></div>
</body></html>"#;

/// Moving a clean subtree from a flex container into a block container
/// changes the moved node's stacking-context role without a style change on
/// the node itself.
#[test]
fn reparent_from_flex_to_block_rebuilds_child() {
    for incremental in [false, true] {
        let mut doc = make_doc(REPARENT_ROLE, incremental);
        let item = id(&doc, "#item");
        let inner = id(&doc, "#inner");
        let block = id(&doc, "#block");
        assert!(doc.get_node(item).unwrap().stacking_context().is_some());
        assert_eq!(hit(&doc, 50.0, 50.0), inner);

        doc.mutate().append_children(block, &[item]);
        doc.resolve(0.0);

        assert!(
            doc.get_node(item).unwrap().stacking_context().is_none(),
            "incremental={incremental}"
        );
        assert_eq!(hit(&doc, 50.0, 50.0), inner, "incremental={incremental}");
    }
}

const HOISTED_OVERFLOW: &str = r#"<html><head><style>
    body { margin: 0; }
    #r { position: relative; z-index: 0; width: 100px; height: 100px; }
    #b { position: relative; z-index: 1; width: 10px; height: 10px; }
    #c { position: absolute; left: 150px; top: 150px; width: 20px; height: 20px; }
    #t { position: relative; z-index: 1; width: 10px; height: 10px; transform: translate(150px, 250px); }
</style></head><body>
    <div id="r">
        <div id="b"><div id="c"></div></div>
        <div id="t"></div>
    </div>
</body></html>"#;

/// A hoisted entry's descendants (and its transform) can extend past its
/// border box; the stacking-context root's hoisted bounding box must cover
/// them or the entry is never hit-tested there.
#[test]
fn hoisted_bbox_covers_overflow_and_transform() {
    let doc = make_doc(HOISTED_OVERFLOW, true);
    assert_eq!(hit(&doc, 160.0, 160.0), id(&doc, "#c"));
    assert_eq!(hit(&doc, 155.0, 265.0), id(&doc, "#t"));
}

const SCROLLED_SC_ROOT: &str = r#"<html><head><style>
    body { margin: 0; }
    #s { overflow: auto; height: 50px; width: 200px; transform: translateX(0px); }
    #spacer { height: 100px; }
    #b { position: relative; z-index: 1; height: 20px; width: 100px; }
    #tail { height: 200px; }
</style></head><body>
    <div id="s"><div id="spacer"></div><div id="b"></div><div id="tail"></div></div>
</body></html>"#;

/// The hoisted-content bbox is in the stacking-context root's unscrolled
/// content coordinates, so it must be compared against the point *after* the
/// root's scroll offset is applied: hoisted children of a scrolled root must
/// stay hit-testable.
#[test]
fn hoisted_children_of_scrolled_sc_root_are_hit() {
    for incremental in [true, false] {
        let mut doc = make_doc(SCROLLED_SC_ROOT, incremental);
        let scroller = id(&doc, "#s");
        let node_b = id(&doc, "#b");
        assert_eq!(
            hoisted_entry(&doc, scroller, node_b),
            Some((1, (0.0, 100.0)))
        );
        assert_ne!(hit(&doc, 50.0, 20.0), node_b);

        doc.scroll_node_by(scroller, 0.0, -90.0, |_| {});
        assert_eq!(doc.get_node(scroller).unwrap().scroll_offset().y, 90.0);
        // B now spans y=10..30 within the 50px scroller.
        assert_eq!(hit(&doc, 50.0, 20.0), node_b, "incremental={incremental}");

        doc.resolve(0.0);
        assert_eq!(hit(&doc, 50.0, 20.0), node_b, "incremental={incremental}");
    }
}

fn paint_children(doc: &HtmlDocument, node_id: NodeId) -> Vec<NodeId> {
    doc.get_node(node_id)
        .unwrap()
        .paint_children()
        .into_iter()
        .flatten()
        .copied()
        .collect()
}

const OOF_OWNERSHIP: &str = r#"<html><head><style>
    body { margin: 0; }
    #cb { position: relative; margin: 50px; width: 300px; height: 300px; }
    #anc { padding: 20px; }
    #anc:hover { transform: translateX(0px); }
    #spacer { height: 30px; }
    #spacer:hover { height: 90px; }
    #fixed { position: fixed; top: 10px; left: 10px; width: 20px; height: 20px; }
    #abs { position: absolute; width: 20px; height: 20px; }
    #sib { position: relative; height: 10px; }
</style></head><body>
    <div id="cb"><div id="anc"><div id="spacer"></div><div id="abs"></div><div id="fixed"></div></div><div id="sib"></div></div>
</body></html>"#;

/// An out-of-flow box is painted (and hit-tested) by its containing block,
/// not its DOM parent; when a hover makes the parent the containing block the
/// box moves between the two paint lists in the same frame.
#[test]
fn oof_box_is_owned_by_containing_block() {
    for incremental in [true, false] {
        let mut doc = make_doc(OOF_OWNERSHIP, incremental);
        let cb = id(&doc, "#cb");
        let anc = id(&doc, "#anc");
        let abs = id(&doc, "#abs");
        let fixed = id(&doc, "#fixed");
        let sib = id(&doc, "#sib");
        let root = doc.get_node(fixed).unwrap().containing_block().unwrap();
        assert_ne!(root, anc);

        let msg = format!("incremental={incremental}");
        assert!(!paint_children(&doc, anc).contains(&abs), "{msg}");
        assert!(!paint_children(&doc, anc).contains(&fixed), "{msg}");
        let cb_paint = paint_children(&doc, cb);
        assert!(cb_paint.contains(&abs), "{msg}: abs owned by #cb");
        assert!(
            cb_paint.iter().position(|&node| node == abs)
                < cb_paint.iter().position(|&node| node == sib),
            "{msg}: tree order among positioned boxes: {cb_paint:?}"
        );
        assert!(
            paint_children(&doc, root).contains(&fixed),
            "{msg}: fixed owned by root"
        );
        assert_eq!(abs_pos(&doc, fixed), (10.0, 10.0), "{msg}");
        assert_eq!(hit(&doc, 20.0, 20.0), fixed, "{msg}");
        let (ax, ay) = center(&doc, "#abs");
        assert_eq!(hit(&doc, ax, ay), abs, "{msg}");

        hover(&mut doc, "#anc");
        assert_eq!(
            doc.get_node(fixed).unwrap().containing_block(),
            Some(anc),
            "{msg}"
        );
        assert!(
            paint_children(&doc, anc).contains(&fixed),
            "{msg}: fixed moved to #anc"
        );
        assert!(
            !paint_children(&doc, root).contains(&fixed),
            "{msg}: removed from root"
        );
        assert!(
            paint_children(&doc, anc).contains(&abs),
            "{msg}: abs moved to #anc"
        );
        assert!(
            !paint_children(&doc, cb).contains(&abs),
            "{msg}: removed from #cb"
        );
        assert_eq!(abs_pos(&doc, fixed), (60.0, 60.0), "{msg}");
        assert_eq!(hit(&doc, 70.0, 70.0), fixed, "{msg}");

        unhover(&mut doc);
        assert!(!paint_children(&doc, anc).contains(&fixed), "{msg}");
        assert!(paint_children(&doc, root).contains(&fixed), "{msg}");
        assert!(paint_children(&doc, cb).contains(&abs), "{msg}");
        assert_eq!(hit(&doc, 20.0, 20.0), fixed, "{msg}");
    }
}

const OOF_Z_INDEX: &str = r#"<html><head><style>
    body { margin: 0; }
    #cb { position: relative; z-index: 0; margin: 50px; width: 300px; height: 300px; }
    #spacer { height: 30px; }
    #spacer:hover { height: 90px; }
    #abs { position: absolute; z-index: 1; width: 20px; height: 20px; }
</style></head><body>
    <div id="cb"><div id="anc"><div id="spacer"></div><div id="abs"></div></div></div>
</body></html>"#;

/// A z-indexed out-of-flow box at its static position is hoisted to the
/// stacking context enclosing its containing block, and its derived offset
/// follows the static position when in-flow content above it grows.
#[test]
fn z_indexed_oof_box_position_follows_static_position() {
    for incremental in [true, false] {
        let mut doc = make_doc(OOF_Z_INDEX, incremental);
        let cb = id(&doc, "#cb");
        let abs = id(&doc, "#abs");
        let msg = format!("incremental={incremental}");

        assert!(
            doc.get_node(cb).unwrap().stacking_context().is_some(),
            "{msg}"
        );
        assert_eq!(
            hoisted_entry(&doc, cb, abs),
            Some((1, (0.0, 30.0))),
            "{msg}"
        );
        assert_eq!(abs_pos(&doc, abs), (50.0, 80.0), "{msg}");
        assert_eq!(hit(&doc, 60.0, 90.0), abs, "{msg}");

        hover(&mut doc, "#spacer");
        assert_eq!(abs_pos(&doc, abs), (50.0, 140.0), "{msg}");
        assert_eq!(
            hoisted_entry(&doc, cb, abs),
            Some((1, (0.0, 90.0))),
            "{msg}"
        );
        assert_eq!(hit(&doc, 60.0, 150.0), abs, "{msg}");
    }
}
const FIXED_SCROLL: &str = r#"<html><head><style>
    body { margin: 0; height: 2000px; }
    #s { overflow: scroll; width: 200px; height: 100px; transform: translateX(0px); }
    #tall { height: 1000px; }
    #f0 { position: fixed; left: 10px; top: 10px; width: 20px; height: 20px; }
    #f1 { position: fixed; left: 50px; top: 10px; width: 20px; height: 20px; z-index: 1; }
    #g0 { position: fixed; left: 10px; top: 50px; width: 20px; height: 20px; }
    #g1 { position: fixed; left: 50px; top: 50px; width: 20px; height: 20px; z-index: 1; }
</style></head><body>
    <div id="s"><div id="tall"></div><div id="f0"></div><div id="f1"></div></div>
    <div id="g0"></div><div id="g1"></div>
</body></html>"#;

/// Fixed boxes contained by the viewport (`#g*`) stay put when it scrolls,
/// while fixed boxes contained by a transformed scroller (`#f*`) scroll with
/// it, whether they are placed in `paint_children` (z-auto) or hoisted into
/// the stacking context (z≠0).
#[test]
fn fixed_boxes_scroll_only_with_a_non_viewport_containing_block() {
    for incremental in [false, true] {
        let mut doc = make_doc(FIXED_SCROLL, incremental);
        let scroller = id(&doc, "#s");
        let (f0, f1, g0, g1) = (
            id(&doc, "#f0"),
            id(&doc, "#f1"),
            id(&doc, "#g0"),
            id(&doc, "#g1"),
        );
        assert_eq!(hit(&doc, 20.0, 20.0), f0);
        assert_eq!(hit(&doc, 60.0, 20.0), f1);
        assert_eq!(hit(&doc, 20.0, 60.0), g0);
        assert_eq!(hit(&doc, 60.0, 60.0), g1);

        doc.scroll_node_by(scroller, 0.0, -20.0, |_| {});
        assert_eq!(doc.get_node(scroller).unwrap().scroll_offset().y, 20.0);
        let tall = id(&doc, "#tall");
        assert_eq!(
            hit(&doc, 20.0, 20.0),
            tall,
            "z-auto fixed scrolled away with its CB ({incremental})"
        );
        assert_eq!(
            hit(&doc, 60.0, 20.0),
            tall,
            "z-index fixed scrolled away with its CB ({incremental})"
        );
        assert_eq!(
            hit(&doc, 20.0, 5.0),
            f0,
            "z-auto fixed scrolled with its CB ({incremental})"
        );
        assert_eq!(
            hit(&doc, 60.0, 5.0),
            f1,
            "z-index fixed scrolled with its CB ({incremental})"
        );

        doc.set_viewport_scroll(pageframe_dom::Point { x: 0.0, y: 30.0 });
        assert_eq!(
            hit(&doc, 20.0, 60.0),
            g0,
            "z-auto fixed under viewport scroll ({incremental})"
        );
        assert_eq!(
            hit(&doc, 60.0, 60.0),
            g1,
            "z-index fixed under viewport scroll ({incremental})"
        );
    }
}

const LIFTED_POSITIONED: &str = r#"<html><head><style>
    body { margin: 0; }
    #item { position: relative; display: flex; margin: 20px; padding: 10px 0; }
    #item::before { content: ""; position: absolute; top: 0; bottom: 0; left: 0; width: 4px; }
    #body { flex: auto; padding-left: 5px; }
    #comment { position: relative; margin-left: -10px; height: 40px; }
</style></head><body>
    <div id="item"><div id="body"><div id="comment"></div></div></div>
</body></html>"#;

/// A positioned box inside a static box is painted (and hit-tested) by its
/// nearest positioned ancestor, after that ancestor's earlier positioned
/// children in tree order (CSS 2.1 Appendix E step 8), not by its static
/// parent before them.
#[test]
fn positioned_descendant_of_static_box_paints_above_earlier_positioned_sibling() {
    for incremental in [false, true] {
        let doc = make_doc(LIFTED_POSITIONED, incremental);
        let item = id(&doc, "#item");
        let body = id(&doc, "#body");
        let comment = id(&doc, "#comment");
        let before = doc.get_node(item).unwrap().before().unwrap();

        assert!(!paint_children(&doc, body).contains(&comment));
        let item_paint = paint_children(&doc, item);
        let pos = |node| item_paint.iter().position(|&child| child == node);
        assert!(pos(body) < pos(before), "{item_paint:?}");
        assert!(pos(before) < pos(comment), "{item_paint:?}");

        assert_eq!(hit(&doc, 22.0, 50.0), comment, "{incremental}");
        assert_eq!(hit(&doc, 22.0, 25.0), before, "{incremental}");
    }
}

fn render_rgba(doc: &mut HtmlDocument, scale: f64, width: u32, height: u32) -> Vec<u8> {
    pageframe_render::render_to_buffer::<pageframe_render::VelloCpuImageRenderer, _>(
        |scene| pageframe_paint::paint_scene(scene, doc.as_mut(), scale, width, height, 0, 0),
        width,
        height,
    )
}

fn pixel_rgb(buffer: &[u8], width: usize, pos_x: usize, pos_y: usize) -> [u8; 3] {
    let offset = (pos_y * width + pos_x) * 4;
    [buffer[offset], buffer[offset + 1], buffer[offset + 2]]
}

fn style_qname() -> markup5ever::QualName {
    markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("style"))
}

fn sc_paint_epoch(doc: &HtmlDocument, selector: &str) -> u64 {
    let node_id = id(doc, selector);
    doc.get_node(node_id)
        .expect("node exists")
        .stacking_context()
        .expect("stacking context exists")
        .paint_epoch
}

const RETAINED_CARD: &str = r#"<html><head><style>
    body { margin: 0; height: 800px; background: white; }
    #card {
        position: relative;
        z-index: 1;
        margin-top: 20px;
        margin-left: 16px;
        width: 160px;
        height: 120px;
        background: rgb(240, 240, 240);
        border: 2px solid rgb(30, 30, 30);
    }
    #bar1 { height: 20px; background: rgb(200, 40, 40); }
    #bar2 { height: 20px; background: rgb(40, 140, 220); }
    #bar3 { height: 20px; background: rgb(60, 180, 90); }
    #label { font-size: 14px; color: rgb(20, 20, 20); }
</style></head><body>
    <div id="card">
        <div id="bar1"></div>
        <div id="bar2"></div>
        <div id="bar3"></div>
        <div id="label">Hello</div>
    </div>
</body></html>"#;

#[test]
fn retained_sc_hits_cache_with_bit_identical_pixels_across_frames_and_viewport_scroll() {
    let mut doc = make_doc(RETAINED_CARD, true);
    let frame1 = render_rgba(&mut doc, 1.0, 240, 200);
    let stats1 = pageframe_paint::retained_scene_cache_stats(doc.as_ref());
    assert_eq!(stats1.hits, 0);
    assert!(stats1.misses >= 1);
    assert!(stats1.entries >= 1);

    let frame2 = render_rgba(&mut doc, 1.0, 240, 200);
    let stats2 = pageframe_paint::retained_scene_cache_stats(doc.as_ref());
    assert_eq!(stats2.hits, 1);
    assert_eq!(stats2.misses, stats1.misses);
    assert_eq!(frame1, frame2, "cached replay must be bit-identical");

    doc.set_viewport_scroll(pageframe_dom::Point { x: 0.0, y: 12.0 });
    let frame_scrolled_cached = render_rgba(&mut doc, 1.0, 240, 200);
    let stats3 = pageframe_paint::retained_scene_cache_stats(doc.as_ref());
    assert_eq!(
        stats3.hits, 2,
        "integer viewport scroll should reuse cached SC fragment"
    );
    assert_eq!(stats3.misses, stats2.misses);

    doc.clear_retained_scene_cache();
    let frame_scrolled_fresh = render_rgba(&mut doc, 1.0, 240, 200);
    assert_eq!(
        frame_scrolled_cached, frame_scrolled_fresh,
        "scrolled cached replay must match fresh paint bit-for-bit"
    );
}

#[test]
fn retained_sc_invalidates_on_descendant_style_and_text_change() {
    let mut doc = make_doc(RETAINED_CARD, true);
    let _ = render_rgba(&mut doc, 1.0, 240, 200);
    let frame_red = render_rgba(&mut doc, 1.0, 240, 200);
    assert_eq!(pixel_rgb(&frame_red, 240, 30, 30), [200, 40, 40]);
    let epoch_before = sc_paint_epoch(&doc, "#card");

    let bar1 = id(&doc, "#bar1");
    doc.mutate().set_attribute(
        bar1,
        style_qname(),
        "height: 20px; background: rgb(10, 200, 50);",
    );
    doc.resolve(0.0);
    let epoch_after_style = sc_paint_epoch(&doc, "#card");
    assert_ne!(epoch_before, epoch_after_style);

    let misses_before = pageframe_paint::retained_scene_cache_stats(doc.as_ref()).misses;
    let frame_green = render_rgba(&mut doc, 1.0, 240, 200);
    let stats_after_style = pageframe_paint::retained_scene_cache_stats(doc.as_ref());
    assert_eq!(stats_after_style.misses, misses_before + 1);
    assert_eq!(pixel_rgb(&frame_green, 240, 30, 30), [10, 200, 50]);

    let label = id(&doc, "#label");
    let text_node = doc
        .get_node(label)
        .expect("#label exists")
        .children
        .first()
        .copied()
        .expect("label text node");
    doc.mutate().set_node_text(text_node, "Updated text!");
    doc.resolve(0.0);
    let epoch_after_text = sc_paint_epoch(&doc, "#card");
    assert_ne!(epoch_after_style, epoch_after_text);

    let frame_text = render_rgba(&mut doc, 1.0, 240, 200);
    assert_ne!(
        frame_green, frame_text,
        "text mutation must invalidate retained SC fragment"
    );
    let hits_before = pageframe_paint::retained_scene_cache_stats(doc.as_ref()).hits;
    let frame_text_cached = render_rgba(&mut doc, 1.0, 240, 200);
    assert_eq!(
        pageframe_paint::retained_scene_cache_stats(doc.as_ref()).hits,
        hits_before + 1
    );
    assert_eq!(frame_text, frame_text_cached);
}

const RETAINED_INNER_SCROLL: &str = r#"<html><head><style>
    body { margin: 0; background: white; }
    #card {
        position: relative;
        z-index: 1;
        width: 120px;
        height: 120px;
        background: rgb(230, 230, 230);
        border: 2px solid black;
    }
    #scroller { overflow: auto; width: 100px; height: 40px; }
    #top-band { height: 40px; background: rgb(220, 30, 30); }
    #bot-band { height: 40px; background: rgb(30, 60, 220); }
    #foot1 { height: 10px; background: rgb(100, 100, 100); }
    #foot2 { height: 10px; background: rgb(150, 150, 150); }
</style></head><body>
    <div id="card">
        <div id="scroller">
            <div id="top-band"></div>
            <div id="bot-band"></div>
        </div>
        <div id="foot1"></div>
        <div id="foot2"></div>
    </div>
</body></html>"#;

#[test]
fn retained_sc_invalidates_on_element_scroll_inside_sc() {
    let mut doc = make_doc(RETAINED_INNER_SCROLL, true);
    let _ = render_rgba(&mut doc, 1.0, 160, 160);
    let frame_top = render_rgba(&mut doc, 1.0, 160, 160);
    assert_eq!(pixel_rgb(&frame_top, 160, 20, 20), [220, 30, 30]);
    let epoch_before = sc_paint_epoch(&doc, "#card");

    let scroller = id(&doc, "#scroller");
    doc.scroll_node_by(scroller, 0.0, -40.0, |_| {});
    assert_ne!(
        epoch_before,
        sc_paint_epoch(&doc, "#card"),
        "element scroll must bump enclosing SC paint_epoch immediately"
    );

    let frame_scrolled = render_rgba(&mut doc, 1.0, 160, 160);
    assert_eq!(pixel_rgb(&frame_scrolled, 160, 20, 20), [30, 60, 220]);
}

const RETAINED_IMG_AND_CANVAS: &str = r#"<html><head><style>
    body { margin: 0; background: white; }
    #img-card {
        position: relative;
        z-index: 1;
        width: 100px;
        height: 100px;
        background: rgb(240, 240, 240);
        border: 1px solid black;
    }
    #img-bar1 { height: 10px; background: rgb(100, 50, 50); }
    #img-bar2 { height: 10px; background: rgb(50, 100, 50); }
    #img-bar3 { height: 10px; background: rgb(50, 50, 100); }
    #pic { display: block; width: 40px; height: 40px; }
    #canvas-card {
        position: relative;
        z-index: 2;
        width: 100px;
        height: 80px;
        background: rgb(220, 220, 220);
        border: 1px solid black;
    }
    #cnv-bar1 { height: 10px; background: rgb(80, 80, 80); }
    #cnv-bar2 { height: 10px; background: rgb(120, 120, 120); }
    #cnv { display: block; width: 40px; height: 40px; }
</style></head><body>
    <div id="img-card">
        <div id="img-bar1"></div>
        <div id="img-bar2"></div>
        <div id="img-bar3"></div>
        <img id="pic" src="https://example.com/pic.png">
    </div>
    <div id="canvas-card">
        <div id="cnv-bar1"></div>
        <div id="cnv-bar2"></div>
        <canvas id="cnv" width="40" height="40"></canvas>
    </div>
</body></html>"#;

#[test]
fn retained_sc_invalidates_on_canvas_present_and_async_img_load() {
    let mut doc = make_doc(RETAINED_IMG_AND_CANVAS, true);
    let _ = render_rgba(&mut doc, 1.0, 140, 220);
    let _ = render_rgba(&mut doc, 1.0, 140, 220);
    assert!(
        pageframe_paint::retained_scene_cache_stats(doc.as_ref()).hits >= 1,
        "img-card should hit cache before image loads"
    );

    let img_epoch_before = sc_paint_epoch(&doc, "#img-card");
    let green_rgba: Vec<u8> = std::iter::repeat_n([20u8, 210, 40, 255], 40 * 40)
        .flatten()
        .collect();
    doc.load_resource(pageframe_dom::net::ResourceLoadResponse {
        request_id: 0,
        node_id: None,
        resolved_url: Some("https://example.com/pic.png".to_string()),
        result: Ok(pageframe_dom::net::Resource::Image(
            pageframe_dom::util::ImageType::Image,
            40,
            40,
            Arc::new(green_rgba),
        )),
    });
    doc.resolve(0.0);
    assert_ne!(img_epoch_before, sc_paint_epoch(&doc, "#img-card"));

    let frame_img = render_rgba(&mut doc, 1.0, 140, 220);
    assert_eq!(pixel_rgb(&frame_img, 140, 20, 50), [20, 210, 40]);

    let canvas_id = id(&doc, "#cnv");
    let canvas_epoch_0 = sc_paint_epoch(&doc, "#canvas-card");
    let mut canvas = pageframe_dom::canvas::Canvas2D::new(40, 40);
    canvas.state_mut().fill = pageframe_dom::canvas::Paint::Color(pageframe_dom::canvas::Rgba {
        r: 1.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    });
    canvas.fill_rect(0.0, 0.0, 40.0, 40.0);
    pageframe_dom::canvas::present(doc.as_mut(), canvas_id, &canvas);
    let canvas_epoch_1 = sc_paint_epoch(&doc, "#canvas-card");
    assert_ne!(canvas_epoch_0, canvas_epoch_1);
    let frame_red = render_rgba(&mut doc, 1.0, 140, 220);
    assert_eq!(pixel_rgb(&frame_red, 140, 20, 145), [255, 0, 0]);

    canvas.state_mut().fill = pageframe_dom::canvas::Paint::Color(pageframe_dom::canvas::Rgba {
        r: 0.0,
        g: 0.0,
        b: 1.0,
        a: 1.0,
    });
    canvas.fill_rect(0.0, 0.0, 40.0, 40.0);
    pageframe_dom::canvas::present(doc.as_mut(), canvas_id, &canvas);
    assert_ne!(canvas_epoch_1, sc_paint_epoch(&doc, "#canvas-card"));
    let frame_blue = render_rgba(&mut doc, 1.0, 140, 220);
    assert_eq!(pixel_rgb(&frame_blue, 140, 20, 145), [0, 0, 255]);
}

#[test]
fn retained_sc_invalidates_on_scale_and_subpixel_phase_change() {
    let mut doc = make_doc(RETAINED_CARD, true);
    let _ = render_rgba(&mut doc, 1.0, 240, 200);
    let _ = render_rgba(&mut doc, 1.0, 240, 200);
    let stats_scale1 = pageframe_paint::retained_scene_cache_stats(doc.as_ref());
    assert_eq!(stats_scale1.hits, 1);

    let _ = render_rgba(&mut doc, 2.0, 480, 400);
    let stats_scale2_miss = pageframe_paint::retained_scene_cache_stats(doc.as_ref());
    assert_eq!(stats_scale2_miss.misses, stats_scale1.misses + 1);
    let _ = render_rgba(&mut doc, 2.0, 480, 400);
    let stats_scale2_hit = pageframe_paint::retained_scene_cache_stats(doc.as_ref());
    assert_eq!(stats_scale2_hit.hits, stats_scale2_miss.hits + 1);

    let _ = render_rgba(&mut doc, 1.0, 240, 200);
    let misses_at_zero = pageframe_paint::retained_scene_cache_stats(doc.as_ref()).misses;
    doc.set_viewport_scroll(pageframe_dom::Point { x: 0.0, y: 0.5 });
    let _ = render_rgba(&mut doc, 1.0, 240, 200);
    let stats_half = pageframe_paint::retained_scene_cache_stats(doc.as_ref());
    assert_eq!(
        stats_half.misses,
        misses_at_zero + 1,
        "subpixel phase shift 0.0 -> 0.5 must miss cache"
    );

    doc.set_viewport_scroll(pageframe_dom::Point { x: 0.0, y: 1.5 });
    let _ = render_rgba(&mut doc, 1.0, 240, 200);
    let stats_one_half = pageframe_paint::retained_scene_cache_stats(doc.as_ref());
    assert_eq!(
        stats_one_half.hits,
        stats_half.hits + 1,
        "same 0.5 fractional phase after integer scroll must hit cache"
    );
}

const RETAINED_BYPASS_CASES: &str = r#"<html><head><style>
    body { margin: 0; background: rgb(250, 250, 250); }
    #backdrop-card {
        position: relative;
        z-index: 1;
        width: 100px;
        height: 60px;
        backdrop-filter: blur(2px);
        background: rgba(255, 255, 255, 0.5);
    }
    #fixed-card {
        position: relative;
        z-index: 2;
        width: 100px;
        height: 60px;
        background-color: rgb(220, 220, 220);
        background-attachment: fixed;
    }
    .bar { height: 10px; background: rgb(40, 90, 180); }
</style></head><body>
    <div id="backdrop-card">
        <div class="bar"></div>
        <div class="bar"></div>
        <div class="bar"></div>
        <div class="bar"></div>
    </div>
    <div id="fixed-card">
        <div class="bar"></div>
        <div class="bar"></div>
        <div class="bar"></div>
        <div class="bar"></div>
    </div>
</body></html>"#;

#[test]
fn retained_sc_bypasses_backdrop_filter_fixed_bg_and_active_selection() {
    let mut bypass_doc = make_doc(RETAINED_BYPASS_CASES, true);
    let _ = render_rgba(&mut bypass_doc, 1.0, 160, 160);
    let _ = render_rgba(&mut bypass_doc, 1.0, 160, 160);
    let bypass_stats = pageframe_paint::retained_scene_cache_stats(bypass_doc.as_ref());
    assert_eq!(
        bypass_stats.hits, 0,
        "backdrop-filter and background-attachment: fixed must never hit retained cache"
    );
    assert!(bypass_stats.bypasses >= 2);

    let mut sel_doc = make_doc(RETAINED_CARD, true);
    let _ = render_rgba(&mut sel_doc, 1.0, 240, 200);
    let _ = render_rgba(&mut sel_doc, 1.0, 240, 200);
    let before_sel = pageframe_paint::retained_scene_cache_stats(sel_doc.as_ref());
    assert_eq!(before_sel.hits, 1);

    let label = id(&sel_doc, "#label");
    sel_doc.set_text_selection(label, 0, label, 5);
    let _ = render_rgba(&mut sel_doc, 1.0, 240, 200);
    let during_sel = pageframe_paint::retained_scene_cache_stats(sel_doc.as_ref());
    assert_eq!(
        during_sel.hits, before_sel.hits,
        "active text selection must bypass retained SC cache"
    );
    assert!(during_sel.bypasses > before_sel.bypasses);

    sel_doc.clear_text_selection();
    let _ = render_rgba(&mut sel_doc, 1.0, 240, 200);
    let _ = render_rgba(&mut sel_doc, 1.0, 240, 200);
    let after_sel = pageframe_paint::retained_scene_cache_stats(sel_doc.as_ref());
    assert_eq!(
        after_sel.hits,
        during_sel.hits + 1,
        "clearing selection should resume retained SC caching"
    );
}

const RETAINED_FORM_CONTROLS: &str = r#"<html><head><style>
    body { margin: 0; background: white; }
    #form-card {
        position: relative;
        z-index: 1;
        width: 200px;
        height: 120px;
        padding: 8px;
        background: rgb(240, 240, 240);
        border: 2px solid rgb(40, 40, 40);
    }
    .bar { height: 8px; margin-bottom: 4px; background: rgb(60, 120, 200); }
    #cb { width: 20px; height: 20px; }
    #txt { width: 140px; height: 24px; }
</style></head><body>
    <div id="form-card">
        <div class="bar"></div>
        <div class="bar"></div>
        <input id="cb" type="checkbox">
        <input id="txt" type="text" value="AAA">
    </div>
</body></html>"#;

#[test]
fn retained_sc_invalidates_on_form_control_state_mutations_without_css_rules() {
    let mut doc = make_doc(RETAINED_FORM_CONTROLS, true);
    let _ = render_rgba(&mut doc, 1.0, 220, 140);
    let frame_initial = render_rgba(&mut doc, 1.0, 220, 140);
    assert!(
        pageframe_paint::retained_scene_cache_stats(doc.as_ref()).hits >= 1,
        "form-card should hit retained SC cache before mutations"
    );

    let checkbox = id(&doc, "#cb");
    let text_input = id(&doc, "#txt");
    let checked_attr = markup5ever::QualName::new(
        None,
        markup5ever::ns!(),
        markup5ever::local_name!("checked"),
    );
    let value_attr =
        markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("value"));

    let epoch_initial = sc_paint_epoch(&doc, "#form-card");
    doc.mutate()
        .set_attribute(checkbox, checked_attr.clone(), "true");
    doc.resolve(0.0);
    let epoch_checked = sc_paint_epoch(&doc, "#form-card");
    assert_ne!(
        epoch_initial, epoch_checked,
        "checking a checkbox must invalidate ancestor SC paint_epoch"
    );
    let frame_checked = render_rgba(&mut doc, 1.0, 220, 140);
    assert_ne!(
        frame_initial, frame_checked,
        "rendered pixels must reflect checked checkbox inside cached SC"
    );

    doc.mutate().clear_attribute(checkbox, checked_attr);
    doc.resolve(0.0);
    let epoch_unchecked = sc_paint_epoch(&doc, "#form-card");
    assert_ne!(
        epoch_checked, epoch_unchecked,
        "clearing checked attribute must invalidate ancestor SC paint_epoch"
    );
    let frame_unchecked = render_rgba(&mut doc, 1.0, 220, 140);
    assert_ne!(
        frame_checked, frame_unchecked,
        "rendered pixels must reflect unchecked checkbox inside cached SC"
    );

    doc.mutate().set_attribute(text_input, value_attr, "ZZZZZZ");
    doc.resolve(0.0);
    let epoch_value = sc_paint_epoch(&doc, "#form-card");
    assert_ne!(
        epoch_unchecked, epoch_value,
        "updating unfocused input value must invalidate ancestor SC paint_epoch"
    );
    let frame_value = render_rgba(&mut doc, 1.0, 220, 140);
    assert_ne!(
        frame_unchecked, frame_value,
        "rendered pixels must reflect updated unfocused input value inside cached SC"
    );
}
