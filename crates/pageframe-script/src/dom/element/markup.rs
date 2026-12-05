//! Element text, HTML serialization, template content, and style access.

use boa_engine::object::JsObject;
use boa_engine::{Context, JsNativeError, JsResult, JsValue};

use crate::dom::{NodeRef, dom_ctx, js_str, node_wrapper, this_node_id, to_rust_string};

pub(super) fn get_inner_text(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let mut doc = ctx.doc.borrow_mut();
    doc.resolve(0.0);
    let text = doc
        .get_node(node_id)
        .map_or_default(crate::inner_text::inner_text);
    Ok(js_str(&text))
}

// === Style ===

pub(super) fn get_style(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some(object) = this.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("`this` is not a DOM node")
            .into());
    };
    let node_id = {
        let Some(node_ref) = object.downcast_ref::<NodeRef>() else {
            return Err(JsNativeError::typ()
                .with_message("`this` is not a DOM node")
                .into());
        };
        if let Some(cached) = &node_ref.style {
            return Ok(cached.clone());
        }
        node_ref.node_id
    };
    let proto = ctx.state.borrow().protos().style.clone();
    let obj = JsObject::from_proto_and_data(Some(proto), NodeRef::new(node_id));
    let wrapped = crate::dom::wrap_style_object(obj, context);
    if let Some(mut node_ref) = object.downcast_mut::<NodeRef>() {
        node_ref.style = Some(wrapped.clone());
    }
    Ok(wrapped)
}

/// `HTMLStyleElement.sheet` / `HTMLLinkElement.sheet`: the `CSSStyleSheet`
/// object (built by the JS bootstrap) for the element's stylesheet, or `null`
pub(super) fn get_sheet(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    this_node_id(this)?;
    crate::runtime::bootstrap::ensure_lazy_module(
        &ctx,
        crate::runtime::bootstrap::MOD_STYLESHEETS,
        context,
    )?;
    let sheet = crate::dom::call_js_helper(
        "__pageframe_sheet_for_node",
        std::slice::from_ref(this),
        context,
    )?;
    Ok(if sheet.is_undefined() {
        JsValue::null()
    } else {
        sheet
    })
}

// === innerHTML / outerHTML ===

pub(super) fn get_inner_html(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let doc = ctx.doc.borrow();
    let mut html = String::new();
    if let Some(node) = doc.get_node(node_id) {
        for child_id in &node.children {
            if let Some(child) = doc.get_node(*child_id) {
                child.write_outer_html(&mut html);
            }
        }
    }
    Ok(js_str(&html))
}

pub(super) fn set_inner_html(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let html = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;

    let observing = crate::dom::mutations::is_observing(&ctx);
    let mut dropped = Vec::new();
    let mut detached = Vec::new();
    {
        let mut doc = ctx.doc.borrow_mut();
        let mut mutr = doc.mutate();
        let existing = mutr.child_ids(node_id);
        {
            let state = ctx.state.borrow();
            for child_id in existing {
                if !observing
                    && !crate::dom::subtree_has_wrapper(mutr.doc, child_id, &state.node_wrappers)
                {
                    let _ = mutr.remove_and_drop_node_with(child_id, &mut |dropped_id| {
                        dropped.push(dropped_id);
                    });
                } else {
                    mutr.remove_node(child_id);
                    detached.push(child_id);
                }
            }
        }
        mutr.set_inner_html(node_id, &html);
    }
    if !detached.is_empty() {
        let mut state = ctx.state.borrow_mut();
        for child_id in detached {
            state.detached_nodes.insert(child_id);
        }
    }
    crate::dom::cleanup_dropped_nodes(&ctx, &dropped);
    crate::dom::prune_detached_nodes(&ctx);
    crate::state::account_external_bytes(&ctx, html.len());
    Ok(JsValue::undefined())
}

/// `HTMLTemplateElement.content`: the template's inert contents fragment.
/// Returns `undefined` for non-template elements.
pub(super) fn get_content(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;

    let is_template = ctx
        .doc
        .borrow()
        .get_node(node_id)
        .and_then(|node| node.element_data())
        .is_some_and(|element| element.name.local == pageframe_dom::local_name!("template"));
    if !is_template {
        return Ok(JsValue::undefined());
    }

    // Lazily create the contents fragment for templates created by script
    let contents_id = ctx.doc.borrow_mut().mutate().template_contents(node_id);
    Ok(node_wrapper(&ctx, contents_id, context).into())
}

pub(super) fn get_outer_html(
    this: &JsValue,
    _: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let doc = ctx.doc.borrow();
    let html = doc
        .get_node(node_id)
        .map_or_default(pageframe_dom::Node::outer_html);
    Ok(js_str(&html))
}
