use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::{Context, JsSymbol, JsValue, NativeFunction, js_string};

use super::{is_prototype_of, make_illegal_constructor, register_global};
use crate::dom::{NodeRef, dom_ctx};
use crate::state::DomCtx;

const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";
const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";

const HTML_ELEMENT_INTERFACES: &[(&str, &[&str])] = &[
    ("HTMLAnchorElement", &["a"]),
    ("HTMLAreaElement", &["area"]),
    ("HTMLBRElement", &["br"]),
    ("HTMLBodyElement", &["body"]),
    ("HTMLButtonElement", &["button"]),
    ("HTMLCanvasElement", &["canvas"]),
    ("HTMLDListElement", &["dl"]),
    ("HTMLDataListElement", &["datalist"]),
    ("HTMLDetailsElement", &["details"]),
    ("HTMLDialogElement", &["dialog"]),
    ("HTMLDivElement", &["div"]),
    ("HTMLEmbedElement", &["embed"]),
    ("HTMLFieldSetElement", &["fieldset"]),
    ("HTMLFormElement", &["form"]),
    ("HTMLHRElement", &["hr"]),
    ("HTMLHeadElement", &["head"]),
    ("HTMLHeadingElement", &["h1", "h2", "h3", "h4", "h5", "h6"]),
    ("HTMLHtmlElement", &["html"]),
    ("HTMLIFrameElement", &["iframe"]),
    ("HTMLImageElement", &["img"]),
    ("HTMLInputElement", &["input"]),
    ("HTMLLIElement", &["li"]),
    ("HTMLLabelElement", &["label"]),
    ("HTMLLegendElement", &["legend"]),
    ("HTMLLinkElement", &["link"]),
    ("HTMLMetaElement", &["meta"]),
    ("HTMLMeterElement", &["meter"]),
    ("HTMLOListElement", &["ol"]),
    ("HTMLObjectElement", &["object"]),
    ("HTMLOptGroupElement", &["optgroup"]),
    ("HTMLOptionElement", &["option"]),
    ("HTMLOutputElement", &["output"]),
    ("HTMLParagraphElement", &["p"]),
    ("HTMLPictureElement", &["picture"]),
    ("HTMLPreElement", &["pre", "listing", "xmp"]),
    ("HTMLProgressElement", &["progress"]),
    ("HTMLQuoteElement", &["blockquote", "q"]),
    ("HTMLScriptElement", &["script"]),
    ("HTMLSelectElement", &["select"]),
    ("HTMLSlotElement", &["slot"]),
    ("HTMLSourceElement", &["source"]),
    ("HTMLSpanElement", &["span"]),
    ("HTMLStyleElement", &["style"]),
    ("HTMLTableCaptionElement", &["caption"]),
    ("HTMLTableCellElement", &["td", "th"]),
    ("HTMLTableColElement", &["col", "colgroup"]),
    ("HTMLTableElement", &["table"]),
    ("HTMLTableRowElement", &["tr"]),
    ("HTMLTableSectionElement", &["thead", "tbody", "tfoot"]),
    ("HTMLTemplateElement", &["template"]),
    ("HTMLTextAreaElement", &["textarea"]),
    ("HTMLTimeElement", &["time"]),
    ("HTMLTitleElement", &["title"]),
    ("HTMLTrackElement", &["track"]),
    ("HTMLUListElement", &["ul"]),
];

fn matches_node_element(
    node_id: pageframe_dom::NodeId,
    local_names: Option<&'static [&'static str]>,
    context: &mut Context,
) -> bool {
    let Ok(ctx) = dom_ctx(context) else {
        return false;
    };
    let doc = ctx.doc.borrow();
    let Some(element) = doc.get_node(node_id).and_then(|node| node.element_data()) else {
        return false;
    };
    match local_names {
        None => element.name.ns == markup5ever::ns!(svg),
        Some(tags) => {
            let local: &str = &element.name.local;
            element.name.ns == markup5ever::ns!(html) && tags.contains(&local)
        }
    }
}

fn matches_synthetic_element(
    obj: &JsObject,
    local_names: Option<&'static [&'static str]>,
    context: &mut Context,
) -> bool {
    let Ok(ns_val) = obj.get(js_string!("namespaceURI"), context) else {
        return false;
    };
    match local_names {
        None => ns_val
            .as_string()
            .is_some_and(|ns| ns.to_std_string_lossy() == SVG_NAMESPACE),
        Some(tags) => {
            let in_html = ns_val.is_null_or_undefined()
                || ns_val
                    .as_string()
                    .is_some_and(|ns| ns.to_std_string_lossy() == HTML_NAMESPACE);
            if !in_html {
                return false;
            }
            let Ok(local_val) = obj.get(js_string!("localName"), context) else {
                return false;
            };
            local_val
                .as_string()
                .is_some_and(|local| tags.contains(&local.to_std_string_lossy().as_str()))
        }
    }
}

fn define_element_interface(
    name: &str,
    element_proto: &JsObject,
    iface_proto: JsObject,
    local_names: Option<&'static [&'static str]>,
    context: &mut Context,
) {
    let iface = make_illegal_constructor(name, &iface_proto, context);

    let has_instance = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |_, args, (proto, elem_proto, tags), context| {
                let Some(obj) = args.first().and_then(JsValue::as_object) else {
                    return Ok(JsValue::from(false));
                };
                if is_prototype_of(proto, &obj) {
                    return Ok(JsValue::from(true));
                }
                if !is_prototype_of(elem_proto, &obj) {
                    return Ok(JsValue::from(false));
                }
                let node_id = obj
                    .downcast_ref::<NodeRef>()
                    .map(|node_ref| node_ref.node_id);
                let matched = match node_id {
                    Some(id) => matches_node_element(id, *tags, context),
                    None => matches_synthetic_element(&obj, *tags, context),
                };
                Ok(JsValue::from(matched))
            },
            (iface_proto, element_proto.clone(), local_names),
        ),
    )
    .name(js_string!("[Symbol.hasInstance]"))
    .length(1)
    .build();

    iface
        .define_property_or_throw(
            PropertyKey::from(JsSymbol::has_instance()),
            PropertyDescriptor::builder()
                .value(has_instance)
                .writable(false)
                .enumerable(false)
                .configurable(true)
                .build(),
            context,
        )
        .expect("element interface constructor allows defining hasInstance symbol");

    register_global(context, name, iface.into());
}

pub(super) fn install(ctx: &DomCtx, context: &mut Context) {
    let (element_proto, form_proto) = {
        let state = ctx.state.borrow();
        let protos = state.protos();
        (protos.element.clone(), protos.form.clone())
    };
    let fresh_proto = || {
        let iface_proto = JsObject::with_null_proto();
        iface_proto.set_prototype(Some(element_proto.clone()));
        iface_proto
    };
    define_element_interface("SVGElement", &element_proto, fresh_proto(), None, context);
    for &(name, tags) in HTML_ELEMENT_INTERFACES {
        let iface_proto = if name == "HTMLFormElement" {
            form_proto.clone()
        } else {
            fresh_proto()
        };
        define_element_interface(name, &element_proto, iface_proto, Some(tags), context);
    }
}
