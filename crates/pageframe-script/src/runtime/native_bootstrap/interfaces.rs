use boa_engine::object::JsObject;
use boa_engine::{Context, JsValue};

use super::{define_enumerable_data, make_illegal_constructor, register_global};
use crate::state::DomCtx;

const NODE_CONSTANTS: [(&str, i32); 18] = [
    ("ELEMENT_NODE", 1),
    ("ATTRIBUTE_NODE", 2),
    ("TEXT_NODE", 3),
    ("CDATA_SECTION_NODE", 4),
    ("ENTITY_REFERENCE_NODE", 5),
    ("ENTITY_NODE", 6),
    ("PROCESSING_INSTRUCTION_NODE", 7),
    ("COMMENT_NODE", 8),
    ("DOCUMENT_NODE", 9),
    ("DOCUMENT_TYPE_NODE", 10),
    ("DOCUMENT_FRAGMENT_NODE", 11),
    ("NOTATION_NODE", 12),
    ("DOCUMENT_POSITION_DISCONNECTED", 0x01),
    ("DOCUMENT_POSITION_PRECEDING", 0x02),
    ("DOCUMENT_POSITION_FOLLOWING", 0x04),
    ("DOCUMENT_POSITION_CONTAINS", 0x08),
    ("DOCUMENT_POSITION_CONTAINED_BY", 0x10),
    ("DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", 0x20),
];

pub(super) fn install(ctx: &DomCtx, context: &mut Context) {
    let (node_proto, document_proto, character_data_proto, element_proto, node_kinds) = {
        let state = ctx.state.borrow();
        let protos = state.protos();
        (
            protos.node.clone(),
            protos.document.clone(),
            protos.character_data.clone(),
            protos.element.clone(),
            [
                ("Text", protos.text.clone()),
                ("Comment", protos.comment.clone()),
                ("DocumentFragment", protos.document_fragment.clone()),
            ],
        )
    };

    let node_ctor = make_illegal_constructor("Node", &node_proto, context);
    for (const_name, value) in NODE_CONSTANTS {
        define_enumerable_data(&node_ctor, const_name, JsValue::from(value), context);
        define_enumerable_data(&node_proto, const_name, JsValue::from(value), context);
    }
    register_global(context, "Node", node_ctor.into());

    let document_ctor = make_illegal_constructor("Document", &document_proto, context);
    register_global(context, "Document", document_ctor.clone().into());
    register_global(context, "HTMLDocument", document_ctor.into());

    let global = context.global_object();
    let window_proto = JsObject::with_null_proto();
    window_proto.set_prototype(global.prototype());
    global.set_prototype(Some(window_proto.clone()));
    let window_ctor = make_illegal_constructor("Window", &window_proto, context);
    register_global(context, "Window", window_ctor.into());

    let char_data_ctor = make_illegal_constructor("CharacterData", &character_data_proto, context);
    register_global(context, "CharacterData", char_data_ctor.into());

    for (kind_name, kind_proto) in node_kinds {
        let kind_ctor = make_illegal_constructor(kind_name, &kind_proto, context);
        register_global(context, kind_name, kind_ctor.into());
    }

    let element_ctor = make_illegal_constructor("Element", &element_proto, context);
    register_global(context, "Element", element_ctor.clone().into());
    register_global(context, "HTMLElement", element_ctor.into());
}
