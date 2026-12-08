use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsResult, JsString, JsValue, NativeFunction};
use pageframe_dom::node::NodeData;
use pageframe_dom::{BaseDocument, DocumentConfig, DocumentMutator, NodeId};
use pageframe_html::HtmlDocument;

use super::{dom_ctx, js_str, node_id_of_value, node_wrapper, qual_name, to_rust_string};

pub(crate) fn register_parser(context: &mut Context) {
    register_native(context, "__pageframe_parse_document", parse_document);
}

pub(crate) fn register_forms(context: &mut Context) {
    register_native(context, "__pageframe_form_entries", form_entries);
}

fn register_native(context: &mut Context, name: &str, body: super::NativeFnPtr) {
    context
        .register_global_callable(JsString::from(name), 2, NativeFunction::from_fn_ptr(body))
        .expect("failed to register parser function");
}
fn copy_children(
    source: &BaseDocument,
    source_id: NodeId,
    mutr: &mut DocumentMutator<'_>,
    target_id: NodeId,
) {
    let Some(source_node) = source.get_node(source_id) else {
        return;
    };
    for &child_id in &source_node.children {
        let Some(child) = source.get_node(child_id) else {
            continue;
        };
        let copy_id = match &child.data {
            NodeData::Element(element) => {
                let copy_id = mutr.create_element(element.name.clone(), element.attrs().to_vec());
                copy_children(source, child_id, mutr, copy_id);
                copy_id
            }
            NodeData::Text(text) => mutr.create_text_node(&text.content),
            NodeData::Comment { contents } => mutr.create_comment_node(contents),
            NodeData::Document(_) | NodeData::AnonymousBlock(_) => continue,
        };
        mutr.append_children(target_id, &[copy_id]);
    }
}

fn parse_document(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let markup = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    let mime = to_rust_string(args.get(1).unwrap_or(&JsValue::undefined()), context)?;
    let parsed = if mime == "text/html" {
        HtmlDocument::from_html(&markup, DocumentConfig::default())
    } else {
        HtmlDocument::from_xml(&markup, DocumentConfig::default())
    };
    let holder_id = {
        let mut doc = ctx.doc.borrow_mut();
        let mut mutr = doc.mutate();
        let holder_id = mutr.create_element(qual_name("#document-fragment"), Vec::new());
        copy_children(&parsed, parsed.root_node().id, &mut mutr, holder_id);
        holder_id
    };
    ctx.state.borrow_mut().detached_nodes.insert(holder_id);
    crate::state::account_external_bytes(&ctx, markup.len());
    Ok(node_wrapper(&ctx, holder_id, context).into())
}

fn form_entries(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some(form_id) = args.first().and_then(node_id_of_value) else {
        return Ok(JsArray::new(context)?.into());
    };
    let submitter_id = args.get(1).and_then(node_id_of_value).unwrap_or(form_id);
    let entries = ctx.doc.borrow().form_entries(form_id, submitter_id);
    let pairs: Vec<JsValue> = entries
        .iter()
        .map(|(name, value)| JsArray::from_iter([js_str(name), js_str(value)], context).into())
        .collect();
    Ok(JsArray::from_iter(pairs, context).into())
}
