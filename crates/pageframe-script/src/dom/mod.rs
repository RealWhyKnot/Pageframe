//! JavaScript DOM API bindings backed by `pageframe-dom`.
//!
//! The bindings are implemented as prototype objects built with Boa's native object
//! APIs. Each DOM node is represented by a single cached JS wrapper object (see
//! [`node_wrapper`]) whose native data is a [`NodeRef`] holding the `pageframe-dom`
//! node id. Native functions look the document up via the [`DomCtx`] stored as
//! host-defined data on the Boa [`Context`].

pub(crate) mod animations;
pub(crate) mod dispatch;
pub(crate) mod document;
pub(crate) mod drag;
pub(crate) mod element;
pub(crate) mod event;
pub(crate) mod event_fields;
pub(crate) mod files;
mod fragment;
pub(crate) mod hyperlink;
pub(crate) mod image;
pub(crate) mod listeners;
pub(crate) mod mutations;
pub(crate) mod node;
mod node_relations;
pub(crate) mod parser;
pub(crate) mod range;
pub(crate) mod selection;
mod selection_ranges;
pub(crate) mod style;
pub(crate) mod stylesheet;

use std::collections::{HashMap, HashSet};

use ::style::Atom;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::value::JsValue;
use boa_engine::{
    Context, Finalize, JsData, JsNativeError, JsResult, JsString, NativeFunction, Trace,
};
use pageframe_dom::node::NodeData;
use pageframe_dom::{BaseDocument, LocalName, Namespace, NodeId, QualName};

use crate::state::{DomCtx, DomProtos};

/// Native data attached to DOM node wrapper objects
#[derive(Trace, Finalize, JsData)]
pub(crate) struct NodeRef {
    #[unsafe_ignore_trace]
    pub node_id: NodeId,
    pub style: Option<JsValue>,
    pub class_list: Option<JsObject>,
    pub dataset: Option<JsObject>,
}

impl NodeRef {
    pub(crate) const fn new(node_id: NodeId) -> Self {
        Self {
            node_id,
            style: None,
            class_list: None,
            dataset: None,
        }
    }
}

/// Fetch the [`DomCtx`] from the Boa context's host-defined data
pub(crate) fn dom_ctx(context: &mut Context) -> JsResult<DomCtx> {
    context.get_data::<DomCtx>().cloned().ok_or_else(|| {
        JsNativeError::typ()
            .with_message("DOM context missing")
            .into()
    })
}

/// Extract the node id from a JS DOM node wrapper
pub(crate) fn node_id_of_value(value: &JsValue) -> Option<NodeId> {
    value.as_object().and_then(|obj| {
        obj.downcast_ref::<NodeRef>()
            .map(|node_ref| node_ref.node_id)
    })
}

/// Extract the node id from the `this` value of a native function
pub(crate) fn this_node_id(this: &JsValue) -> JsResult<NodeId> {
    node_id_of_value(this).ok_or_else(|| {
        JsNativeError::typ()
            .with_message("`this` is not a DOM node")
            .into()
    })
}

/// Get (or create) the unique JS wrapper object for a DOM node.
///
/// Wrappers are cached in [`RuntimeState::node_wrappers`](crate::state::RuntimeState::node_wrappers)
/// so that object identity (`===`) and expando properties behave as scripts expect.
pub(crate) fn node_wrapper(ctx: &DomCtx, node_id: NodeId, context: &mut Context) -> JsObject {
    if let Some(wrapper) = ctx.state.borrow().node_wrappers.get(&node_id) {
        return wrapper.clone();
    }

    let (proto, is_body, is_media) = {
        let doc = ctx.doc.borrow();
        let state = ctx.state.borrow();
        let protos = state.protos();
        let node_data = doc.get_node(node_id).map(|node| &node.data);
        let proto = match node_data {
            Some(NodeData::Document(_)) => protos.document.clone(),
            Some(NodeData::Element(_)) if node::is_fragment(&doc, node_id) => {
                protos.document_fragment.clone()
            }
            Some(NodeData::Element(element))
                if element.name.local == pageframe_dom::local_name!("form")
                    && element.name.ns == markup5ever::ns!(html) =>
            {
                protos.form.clone()
            }
            Some(NodeData::Element(_) | NodeData::AnonymousBlock(_)) => protos.element.clone(),
            Some(NodeData::Text(_)) => protos.text.clone(),
            Some(NodeData::Comment { .. }) => protos.comment.clone(),
            None => protos.node.clone(),
        };
        let is_body = matches!(
            node_data,
            Some(NodeData::Element(element))
                if element.name.local == pageframe_dom::local_name!("body")
                    || element.name.local == pageframe_dom::local_name!("frameset")
        );
        let is_media = matches!(
            node_data,
            Some(NodeData::Element(element))
                if element.name.local == pageframe_dom::local_name!("audio")
                    || element.name.local == pageframe_dom::local_name!("video")
        );
        (proto, is_body, is_media)
    };

    if is_media {
        let _ = crate::runtime::bootstrap::ensure_lazy_module(
            ctx,
            crate::runtime::bootstrap::MOD_MEDIA,
            context,
        );
        if let Some(wrapper) = ctx.state.borrow().node_wrappers.get(&node_id) {
            return wrapper.clone();
        }
    }

    let wrapper = JsObject::from_proto_and_data(Some(proto), NodeRef::new(node_id));
    if is_body {
        define_window_forwarding_handlers(&wrapper, context);
    }
    ctx.state
        .borrow_mut()
        .node_wrappers
        .insert(node_id, wrapper.clone());
    wrapper
}

/// Define `on<event>` accessors on a `<body>` / `<frameset>` wrapper that
/// forward gets and sets to the window's corresponding handler.
fn define_window_forwarding_handlers(wrapper: &JsObject, context: &mut Context) {
    for spec in listeners::WINDOW_REFLECTING_BODY_SPECS {
        let prop = spec.prop;
        let getter = FunctionObjectBuilder::new(
            context.realm(),
            NativeFunction::from_copy_closure(move |_this, _args, context| {
                context.global_object().get(JsString::from(prop), context)
            }),
        )
        .name(JsString::from(spec.getter_name))
        .length(0)
        .build();
        let setter = FunctionObjectBuilder::new(
            context.realm(),
            NativeFunction::from_copy_closure(move |_this, args, context| {
                let value = args.first().cloned().unwrap_or_default();
                context
                    .global_object()
                    .set(JsString::from(prop), value, false, context)?;
                Ok(JsValue::undefined())
            }),
        )
        .name(JsString::from(spec.setter_name))
        .length(1)
        .build();
        wrapper
            .define_property_or_throw(
                PropertyKey::from(JsString::from(prop)),
                PropertyDescriptor::builder()
                    .get(getter)
                    .set(setter)
                    .enumerable(false)
                    .configurable(true)
                    .build(),
                context,
            )
            .expect("failed to define body event handler accessor");
    }
}

/// Convert an optional node id to a JS value (wrapper object or `null`)
pub(crate) fn node_or_null(
    ctx: &DomCtx,
    node_id: Option<NodeId>,
    context: &mut Context,
) -> JsValue {
    match node_id {
        Some(node_id) => node_wrapper(ctx, node_id, context).into(),
        None => JsValue::null(),
    }
}

/// Construct an HTML `QualName` from a string
pub(crate) fn qual_name(local: &str) -> QualName {
    QualName::new(None, markup5ever::ns!(html), LocalName::from(local))
}

/// Construct a `QualName` in the given namespace from a string
pub(crate) fn qual_name_ns(local: &str, ns: &str) -> QualName {
    QualName::new(None, Namespace::from(ns), LocalName::from(local))
}

pub(crate) fn js_str(text: &str) -> JsValue {
    JsString::from(text).into()
}

/// Convert a JS value to a Rust `String` (via ECMAScript `ToString`)
pub(crate) fn to_rust_string(value: &JsValue, context: &mut Context) -> JsResult<String> {
    Ok(value.to_string(context)?.to_std_string_lossy())
}

pub(crate) type NativeFnPtr = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

/// Define a method on a prototype object
pub(crate) fn define_method(
    obj: &JsObject,
    name: &str,
    length: usize,
    body: NativeFnPtr,
    context: &mut Context,
) {
    let function = FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(body))
        .name(JsString::from(name))
        .length(length)
        .build();
    obj.define_property_or_throw(
        PropertyKey::from(JsString::from(name)),
        PropertyDescriptor::builder()
            .value(function)
            .writable(true)
            .enumerable(false)
            .configurable(true)
            .build(),
        context,
    )
    .expect("failed to define DOM method");
}

/// Define an accessor (getter/setter pair) on a prototype object
pub(crate) fn define_accessor(
    obj: &JsObject,
    name: &str,
    getter: Option<NativeFnPtr>,
    setter: Option<NativeFnPtr>,
    context: &mut Context,
) {
    let getter = getter.map(|getter_fn| {
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(getter_fn))
            .name(JsString::from(format!("get {name}")))
            .length(0)
            .build()
    });
    let setter = setter.map(|setter_fn| {
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(setter_fn))
            .name(JsString::from(format!("set {name}")))
            .length(1)
            .build()
    });
    let mut builder = PropertyDescriptor::builder()
        .enumerable(false)
        .configurable(true);
    if let Some(getter) = getter {
        builder = builder.get(getter);
    }
    if let Some(setter) = setter {
        builder = builder.set(setter);
    }
    obj.define_property_or_throw(
        PropertyKey::from(JsString::from(name)),
        builder.build(),
        context,
    )
    .expect("failed to define DOM accessor");
}

/// Define a plain data property
pub(crate) fn define_value(obj: &JsObject, name: &str, value: JsValue, context: &mut Context) {
    obj.define_property_or_throw(
        PropertyKey::from(JsString::from(name)),
        PropertyDescriptor::builder()
            .value(value)
            .writable(true)
            .enumerable(false)
            .configurable(true)
            .build(),
        context,
    )
    .expect("failed to define DOM property");
}

/// Initialise the DOM prototype objects and store them in the runtime state
pub(crate) fn init_protos(ctx: &DomCtx, context: &mut Context) {
    let node_proto = JsObject::with_object_proto(context.intrinsics());
    node::init_node_proto(&node_proto, context);
    node_relations::init_node_relations(&node_proto, context);

    let element_proto = JsObject::with_object_proto(context.intrinsics());
    element_proto.set_prototype(Some(node_proto.clone()));
    element::init_element_proto(&element_proto, context);
    hyperlink::init_hyperlink_accessors(&element_proto, context);
    image::init_image_accessors(&element_proto, context);
    crate::canvas::register_element_hook(&element_proto, context);
    define_method(
        &node_proto,
        "dispatchEvent",
        1,
        dispatch::node_dispatch_event,
        context,
    );

    let form_proto = JsObject::with_object_proto(context.intrinsics());
    form_proto.set_prototype(Some(element_proto.clone()));
    element::init_form_proto(&form_proto, context);

    let character_data_proto = JsObject::with_object_proto(context.intrinsics());
    character_data_proto.set_prototype(Some(node_proto.clone()));
    node::init_character_data_proto(&character_data_proto, context);

    let text_proto = JsObject::with_object_proto(context.intrinsics());
    text_proto.set_prototype(Some(character_data_proto.clone()));

    let comment_proto = JsObject::with_object_proto(context.intrinsics());
    comment_proto.set_prototype(Some(character_data_proto.clone()));

    let document_fragment_proto = JsObject::with_object_proto(context.intrinsics());
    document_fragment_proto.set_prototype(Some(node_proto.clone()));
    fragment::init_document_fragment_proto(&document_fragment_proto, context);

    let document_proto = JsObject::with_object_proto(context.intrinsics());
    document_proto.set_prototype(Some(node_proto.clone()));
    document::init_document_proto(&document_proto, context);

    let event_proto = JsObject::with_object_proto(context.intrinsics());
    event::init_event_proto(&event_proto, context);

    let style_proto = JsObject::with_object_proto(context.intrinsics());
    style::init_style_proto(&style_proto, context);

    let computed_style_proto = JsObject::with_object_proto(context.intrinsics());
    style::init_computed_style_proto(&computed_style_proto, context);

    ctx.state.borrow_mut().protos = Some(DomProtos {
        node: node_proto,
        element: element_proto,
        character_data: character_data_proto,
        text: text_proto,
        comment: comment_proto,
        document_fragment: document_fragment_proto,
        form: form_proto,
        document: document_proto,
        event: event_proto,
        style: style_proto,
        computed_style: computed_style_proto,
    });
}

pub(crate) fn subtree_has_wrapper(
    doc: &BaseDocument,
    root_id: NodeId,
    wrappers: &HashMap<NodeId, JsObject>,
) -> bool {
    if wrappers.is_empty() {
        return false;
    }
    let mut stack = vec![root_id];
    while let Some(node_id) = stack.pop() {
        if wrappers.contains_key(&node_id) {
            return true;
        }
        if let Some(node) = doc.get_node(node_id) {
            stack.extend(node.children.iter().copied());
        }
    }
    false
}

pub(crate) fn cleanup_dropped_nodes(ctx: &DomCtx, dropped: &[NodeId]) {
    if dropped.is_empty() {
        return;
    }
    {
        let mut state = ctx.state.borrow_mut();
        for &node_id in dropped {
            state.node_listeners.remove(&node_id);
            state.cleared_inline_handlers.remove(&node_id);
            state.detached_nodes.remove(&node_id);
            state.canvas.remove_node(node_id);
        }
        if !state.watched_images.is_empty() {
            if dropped.len() > 16 {
                let dropped_set: HashSet<NodeId> = dropped.iter().copied().collect();
                state
                    .watched_images
                    .retain(|node_id| !dropped_set.contains(node_id));
            } else {
                state
                    .watched_images
                    .retain(|node_id| !dropped.contains(node_id));
            }
        }
    }
    for &node_id in dropped {
        crate::media::remove_node(ctx, node_id);
    }
}

pub(crate) fn prune_detached_nodes(ctx: &DomCtx) {
    if mutations::is_observing(ctx) {
        return;
    }
    let candidates: Vec<NodeId> = {
        let state = ctx.state.borrow();
        if state.detached_nodes.is_empty() || !state.mutations.is_empty() {
            return;
        }
        state.detached_nodes.iter().copied().collect()
    };
    let mut dropped = Vec::new();
    let mut forget = Vec::new();
    {
        let mut doc = ctx.doc.borrow_mut();
        let mut mutr = doc.mutate();
        let state = ctx.state.borrow();
        for node_id in candidates {
            let Some(node) = mutr.doc.get_node(node_id) else {
                forget.push(node_id);
                continue;
            };
            if node.flags.is_in_document() || node.parent.is_some() {
                forget.push(node_id);
                continue;
            }
            if !subtree_has_wrapper(mutr.doc, node_id, &state.node_wrappers) {
                let _ = mutr.remove_and_drop_node_with(node_id, &mut |dropped_id| {
                    dropped.push(dropped_id);
                });
                forget.push(node_id);
            }
        }
        drop(state);
    }
    if !forget.is_empty() {
        let mut state = ctx.state.borrow_mut();
        for node_id in forget {
            state.detached_nodes.remove(&node_id);
        }
    }
    cleanup_dropped_nodes(ctx, &dropped);
}

/// Collect the descendants of `root_id` (excluding `root_id` itself, in document
/// order) whose element data matches `filter`.
pub(crate) fn collect_matching_descendants(
    doc: &BaseDocument,
    root_id: NodeId,
    filter: impl Fn(&pageframe_dom::ElementData) -> bool,
) -> Vec<NodeId> {
    let mut matches = Vec::new();
    let mut stack: Vec<NodeId> = doc
        .get_node(root_id)
        .map_or_default(|root| root.children.iter().rev().copied().collect());
    while let Some(node_id) = stack.pop() {
        let Some(node) = doc.get_node(node_id) else {
            continue;
        };
        if let Some(element) = node.element_data()
            && filter(element)
        {
            matches.push(node_id);
        }
        stack.extend(node.children.iter().rev().copied());
    }
    matches
}

pub(crate) fn matches_class_names(
    element: &pageframe_dom::ElementData,
    class_atoms: &[Atom],
) -> bool {
    if element.classes.is_empty() {
        return false;
    }
    class_atoms
        .iter()
        .all(|wanted| element.classes.iter().any(|present| present == wanted))
}

/// Construct a `DOMException` error (e.g. name = `"SyntaxError"`) as an instance
/// of the global `DOMException` interface defined in the runtime bootstrap, so
/// that `instanceof`/`constructor` checks (as performed by testharness.js'
/// `assert_throws_dom`) pass. Falls back to a native `TypeError` if the global
/// is missing.
pub(crate) fn dom_exception(
    context: &mut Context,
    name: &str,
    message: &str,
) -> boa_engine::JsError {
    let constructor = context
        .global_object()
        .get(boa_engine::js_string!("DOMException"), context)
        .ok()
        .and_then(|value| value.as_object())
        .filter(JsObject::is_constructor)
        .or_else(|| {
            dom_ctx(context)
                .ok()
                .and_then(|ctx| ctx.state.borrow().dom_exception_ctor.clone())
        });
    if let Some(constructor) = constructor
        && let Ok(exception) =
            constructor.construct(&[js_str(message), js_str(name)], None, context)
    {
        return boa_engine::JsError::from_opaque(exception.into());
    }
    JsNativeError::typ()
        .with_message(format!("{name}: {message}"))
        .into()
}

/// Call a global JS helper function (defined by the runtime bootstrap script)
/// with `this` set to `undefined`. Returns `undefined` if the helper is missing.
pub(crate) fn call_js_helper(
    name: &str,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let helper = context.global_object().get(JsString::from(name), context)?;
    match helper.as_object().filter(JsObject::is_callable) {
        Some(helper) => helper.call(&JsValue::undefined(), args, context),
        None => Ok(JsValue::undefined()),
    }
}

/// Wrap a native `CSSStyleDeclaration` object in the JS `Proxy` (defined by the
/// runtime bootstrap script) which maps camelCase property access
/// (e.g. `style.gridTemplateColumns`) to `getPropertyValue`/`setProperty` calls.
pub(crate) fn wrap_style_object(obj: JsObject, context: &mut Context) -> JsValue {
    if let Ok(ctx) = dom_ctx(context) {
        let _ = crate::runtime::bootstrap::ensure_lazy_module(
            &ctx,
            crate::runtime::bootstrap::MOD_STYLE,
            context,
        );
    }
    let wrapper = context
        .global_object()
        .get(boa_engine::js_string!("__pageframe_wrap_style"), context)
        .ok()
        .and_then(|value| value.as_object())
        .filter(JsObject::is_callable);
    if let Some(wrapper) = wrapper
        && let Ok(wrapped) = wrapper.call(&JsValue::undefined(), &[obj.clone().into()], context)
    {
        return wrapped;
    }
    obj.into()
}
