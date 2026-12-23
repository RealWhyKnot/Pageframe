//! The `Document` prototype: node creation and lookup.

use boa_engine::object::JsObject;
use boa_engine::object::builtins::JsArray;
use boa_engine::value::JsValue;
use boa_engine::{Context, JsResult};
use pageframe_dom::{NodeId, QuirksMode};

use super::{
    define_accessor, define_method, dom_ctx, node_or_null, node_wrapper, qual_name, qual_name_ns,
    this_node_id, to_rust_string,
};
use crate::convert::to_f32;

/// `document.styleSheets`: the `StyleSheetList` (built by the JS bootstrap)
/// of the document's author stylesheets
fn style_sheets(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    load_stylesheets(this, context)?;
    super::call_js_helper("__pageframe_style_sheets", &[], context)
}

fn load_stylesheets(this: &JsValue, context: &mut Context) -> JsResult<()> {
    let ctx = dom_ctx(context)?;
    this_node_id(this)?;
    crate::runtime::bootstrap::ensure_lazy_module(
        &ctx,
        crate::runtime::bootstrap::MOD_STYLESHEETS,
        context,
    )
}

fn adopted_style_sheets(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    load_stylesheets(this, context)?;
    super::call_js_helper("__pageframe_adopted_style_sheets", &[], context)
}

fn set_adopted_style_sheets(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    load_stylesheets(this, context)?;
    let sheets = args.first().cloned().unwrap_or_default();
    super::call_js_helper("__pageframe_set_adopted_style_sheets", &[sheets], context)
}

pub(crate) fn init_document_proto(proto: &JsObject, context: &mut Context) {
    define_accessor(
        proto,
        "documentElement",
        Some(document_element),
        None,
        context,
    );
    define_accessor(proto, "body", Some(body), None, context);
    define_accessor(
        proto,
        "scrollingElement",
        Some(scrolling_element),
        None,
        context,
    );
    define_accessor(proto, "compatMode", Some(compat_mode), None, context);
    define_accessor(proto, "head", Some(head), None, context);
    define_accessor(proto, "activeElement", Some(active_element), None, context);
    define_accessor(proto, "defaultView", Some(default_view), None, context);
    define_accessor(proto, "title", Some(title), Some(set_title), context);
    define_accessor(proto, "readyState", Some(ready_state), None, context);
    define_accessor(proto, "styleSheets", Some(style_sheets), None, context);
    define_accessor(
        proto,
        "adoptedStyleSheets",
        Some(adopted_style_sheets),
        Some(set_adopted_style_sheets),
        context,
    );
    define_accessor(
        proto,
        "children",
        Some(super::element::children),
        None,
        context,
    );
    define_accessor(
        proto,
        "childElementCount",
        Some(super::element::child_element_count),
        None,
        context,
    );
    define_accessor(
        proto,
        "firstElementChild",
        Some(super::element::first_element_child),
        None,
        context,
    );
    define_accessor(
        proto,
        "lastElementChild",
        Some(super::element::last_element_child),
        None,
        context,
    );

    init_document_methods(proto, context);
}

fn init_document_methods(proto: &JsObject, context: &mut Context) {
    define_method(proto, "createElement", 1, create_element, context);
    define_method(proto, "createElementNS", 2, create_element_ns, context);
    define_method(proto, "createTextNode", 1, create_text_node, context);
    define_method(
        proto,
        "getSelection",
        0,
        super::selection::get_selection,
        context,
    );
    define_method(proto, "createComment", 1, create_comment, context);
    define_method(proto, "createRange", 0, super::range::create_range, context);
    define_method(
        proto,
        "createDocumentFragment",
        0,
        create_document_fragment,
        context,
    );
    define_method(proto, "getElementById", 1, get_element_by_id, context);
    define_method(
        proto,
        "getElementsByTagName",
        1,
        get_elements_by_tag_name,
        context,
    );
    define_method(
        proto,
        "getElementsByClassName",
        1,
        get_elements_by_class_name,
        context,
    );
    define_method(proto, "querySelector", 1, query_selector, context);
    define_method(proto, "querySelectorAll", 1, query_selector_all, context);
    define_method(proto, "elementFromPoint", 2, element_from_point, context);
    define_method(proto, "elementsFromPoint", 2, elements_from_point, context);

    define_method(proto, "append", 1, super::node::append, context);
    define_method(proto, "prepend", 1, super::node::prepend, context);
    define_method(
        proto,
        "replaceChildren",
        1,
        super::node::replace_children,
        context,
    );
}

fn document_element(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let root_id = ctx.doc.borrow().try_root_element().map(|root| root.id);
    Ok(node_or_null(&ctx, root_id, context))
}

fn scrolling_element(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let scrolling_id = {
        let mut doc = ctx.doc.borrow_mut();
        if doc.quirks_mode() == QuirksMode::Quirks {
            doc.resolve(0.0);
        }
        doc.scrolling_element_id()
    };
    Ok(node_or_null(&ctx, scrolling_id, context))
}

fn compat_mode(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let mode = match ctx.doc.borrow().quirks_mode() {
        QuirksMode::Quirks => "BackCompat",
        QuirksMode::LimitedQuirks | QuirksMode::NoQuirks => "CSS1Compat",
    };
    Ok(super::js_str(mode))
}

fn body(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let body_id = ctx.doc.borrow().find_body_node().map(|node| node.id);
    Ok(node_or_null(&ctx, body_id, context))
}

fn head(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let head_id = ctx.doc.borrow().find_head_node().map(|node| node.id);
    Ok(node_or_null(&ctx, head_id, context))
}

fn active_element(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let focus_id = {
        let doc = ctx.doc.borrow();
        doc.focused_node_id()
            .or_else(|| doc.find_body_node().map(|node| node.id))
            .or_else(|| doc.get_focussed_node_id())
    };
    Ok(node_or_null(&ctx, focus_id, context))
}

fn default_view(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let _ = this_node_id(this)?;
    Ok(context.global_object().into())
}

fn title(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let title = ctx
        .doc
        .borrow()
        .find_title_node()
        .map_or_default(pageframe_dom::Node::text_content);
    Ok(super::js_str(&title))
}

fn set_title(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let existing = ctx.doc.borrow().find_title_node().map(|node| node.id);
    let title_id = if let Some(id) = existing {
        id
    } else {
        let head_id = ctx.doc.borrow().find_head_node().map(|node| node.id);
        let Some(head_id) = head_id else {
            return Ok(JsValue::undefined());
        };
        let mut doc = ctx.doc.borrow_mut();
        let mut mutator = doc.mutate();
        let id = mutator.create_element(qual_name("title"), Vec::new());
        mutator.append_children(head_id, &[id]);
        id
    };
    let wrapper: JsValue = node_wrapper(&ctx, title_id, context).into();
    super::node::set_text_content(&wrapper, args, context)
}

fn ready_state(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let ready_state = ctx.state.borrow().ready_state;
    Ok(super::js_str(ready_state.as_str()))
}

// === Node creation ===

fn create_element(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let tag = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?
        .to_ascii_lowercase();
    let node_id = {
        let mut doc = ctx.doc.borrow_mut();
        doc.mutate().create_element(qual_name(&tag), Vec::new())
    };
    Ok(node_wrapper(&ctx, node_id, context).into())
}

fn create_element_ns(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let ns = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let tag = to_rust_string(args.get(1).unwrap_or(&JsValue::undefined()), context)?;
    let node_id = {
        let mut doc = ctx.doc.borrow_mut();
        doc.mutate()
            .create_element(qual_name_ns(&tag, &ns), Vec::new())
    };
    Ok(node_wrapper(&ctx, node_id, context).into())
}

fn create_text_node(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let text = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let node_id = {
        let mut doc = ctx.doc.borrow_mut();
        doc.mutate().create_text_node(&text)
    };
    Ok(node_wrapper(&ctx, node_id, context).into())
}

fn create_comment(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let text = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let node_id = {
        let mut doc = ctx.doc.borrow_mut();
        doc.mutate().create_comment_node(&text)
    };
    Ok(node_wrapper(&ctx, node_id, context).into())
}

fn create_document_fragment(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let node_id = {
        let mut doc = ctx.doc.borrow_mut();
        doc.mutate()
            .create_element(qual_name("#document-fragment"), Vec::new())
    };
    Ok(node_wrapper(&ctx, node_id, context).into())
}

// === Lookup ===

fn get_element_by_id(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let id = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let node_id = ctx.doc.borrow().get_element_by_id(&id);
    Ok(node_or_null(&ctx, node_id, context))
}

fn get_elements_by_tag_name(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let tag = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?
        .to_ascii_lowercase();
    let match_all = tag == "*";

    let root_id = ctx.doc.borrow().root_node().id;
    let matches = super::collect_matching_descendants(&ctx.doc.borrow(), root_id, |element| {
        match_all || &*element.name.local == tag.as_str()
    });

    let wrappers: Vec<JsValue> = matches
        .into_iter()
        .map(|match_id| node_wrapper(&ctx, match_id, context).into())
        .collect();
    Ok(JsArray::from_iter(wrappers, context).into())
}

fn get_elements_by_class_name(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let class_arg = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let class_atoms: Vec<style::Atom> = class_arg
        .split_ascii_whitespace()
        .map(style::Atom::from)
        .collect();

    let matches = if class_atoms.is_empty() {
        Vec::new()
    } else {
        let root_id = ctx.doc.borrow().root_node().id;
        super::collect_matching_descendants(&ctx.doc.borrow(), root_id, |element| {
            super::matches_class_names(element, &class_atoms)
        })
    };

    let wrappers: Vec<JsValue> = matches
        .into_iter()
        .map(|match_id| node_wrapper(&ctx, match_id, context).into())
        .collect();
    Ok(JsArray::from_iter(wrappers, context).into())
}

// === Hit testing ===

fn point_args(args: &[JsValue], context: &mut Context) -> JsResult<(f32, f32)> {
    let px = args
        .first()
        .unwrap_or(&JsValue::undefined())
        .to_number(context)?;
    let py = args
        .get(1)
        .unwrap_or(&JsValue::undefined())
        .to_number(context)?;
    Ok((to_f32(px), to_f32(py)))
}

fn element_from_point(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let (px, py) = point_args(args, context)?;

    let element_id = {
        let mut doc = ctx.doc.borrow_mut();
        // Hit testing consults layout, so make sure it is up to date
        doc.resolve(0.0);
        doc.element_from_point(px, py)
    };
    Ok(node_or_null(&ctx, element_id, context))
}

fn elements_from_point(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let (px, py) = point_args(args, context)?;

    let element_ids: Vec<NodeId> = {
        let mut doc = ctx.doc.borrow_mut();
        doc.resolve(0.0);
        doc.elements_from_point(px, py)
    };

    let wrappers: Vec<JsValue> = element_ids
        .into_iter()
        .map(|node_id| node_wrapper(&ctx, node_id, context).into())
        .collect();
    Ok(JsArray::from_iter(wrappers, context).into())
}

/// A `DOMException` for an unparseable selector, per the spec for
/// `querySelector` and friends
fn invalid_selector_error(context: &mut Context, selector: &str) -> boa_engine::JsError {
    super::dom_exception(
        context,
        "SyntaxError",
        &format!("{selector:?} is not a valid selector"),
    )
}

fn query_selector(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let selector = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let Ok(node_id) = ctx.doc.borrow().query_selector(&selector) else {
        return Err(invalid_selector_error(context, &selector));
    };
    Ok(node_or_null(&ctx, node_id, context))
}

fn query_selector_all(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let _ = this_node_id(this)?;
    let selector = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let Ok(matches) = ctx.doc.borrow().query_selector_all(&selector) else {
        return Err(invalid_selector_error(context, &selector));
    };
    let wrappers: Vec<JsValue> = matches
        .into_iter()
        .map(|match_id| node_wrapper(&ctx, match_id, context).into())
        .collect();
    Ok(JsArray::from_iter(wrappers, context).into())
}
