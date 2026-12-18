use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::{Context, JsString, JsSymbol, JsValue, NativeFunction, js_string};

use super::lazy::LazyCleanup;
use super::lazy_tables::{
    DOCUMENT_METHODS, DOCUMENT_RO_GETTERS, ELEMENT_METHODS, ELEMENT_RW_ACCESSORS,
};
use crate::dom::dom_ctx;
use crate::runtime::bootstrap::{MOD_LOCATION, MOD_NETWORK, MOD_WEB_APIS, ensure_lazy_module};
use crate::state::DomCtx;

#[derive(Clone, Copy)]
enum ProtoAccess {
    ReadOnly,
    ReadWrite,
}

fn mark_trap(func: &JsObject, trap_symbol: &JsSymbol, trap_id: u32, context: &mut Context) {
    func.define_property_or_throw(
        PropertyKey::from(trap_symbol.clone()),
        PropertyDescriptor::builder()
            .value(JsValue::from(trap_id))
            .writable(true)
            .enumerable(true)
            .configurable(true)
            .build(),
        context,
    )
    .expect("fresh lazy trap function allows marking with trap symbol");
}

fn has_trap_id(obj: &JsObject, trap_key: &PropertyKey, expected_id: u32) -> bool {
    let expected = JsValue::from(expected_id);
    obj.borrow()
        .properties()
        .get(trap_key)
        .and_then(|desc| desc.value().cloned())
        .is_some_and(|val| val.strict_equals(&expected))
}

fn build_lazy_proto_getter(
    proto: &JsObject,
    prop_js: JsString,
    module_bit: u16,
    trap_symbol: &JsSymbol,
    getter_id: u32,
    context: &mut Context,
) -> JsObject {
    let getter: JsObject = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |this, _, (owner, prop_name, bit, sym, id), context| {
                let ctx = dom_ctx(context)?;
                ensure_lazy_module(&ctx, *bit, context)?;
                let lookup_key = PropertyKey::from(prop_name.clone());
                let trap_key = PropertyKey::from(sym.clone());
                let still_trap = owner
                    .borrow()
                    .properties()
                    .get(&lookup_key)
                    .and_then(|desc| desc.get().and_then(JsValue::as_object))
                    .is_some_and(|current_get| has_trap_id(&current_get, &trap_key, *id));
                if still_trap {
                    return Ok(JsValue::undefined());
                }
                this.to_object(context)?.get(prop_name.clone(), context)
            },
            (
                proto.clone(),
                prop_js,
                module_bit,
                trap_symbol.clone(),
                getter_id,
            ),
        ),
    )
    .length(0)
    .build()
    .into();
    mark_trap(&getter, trap_symbol, getter_id, context);
    getter
}

fn build_lazy_proto_setter(
    proto: &JsObject,
    prop_js: JsString,
    module_bit: u16,
    trap_symbol: &JsSymbol,
    setter_id: u32,
    context: &mut Context,
) -> JsObject {
    let setter: JsObject = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |this, args, (owner, prop_name, bit, sym, id), context| {
                let ctx = dom_ctx(context)?;
                ensure_lazy_module(&ctx, *bit, context)?;
                let lookup_key = PropertyKey::from(prop_name.clone());
                let trap_key = PropertyKey::from(sym.clone());
                let still_trap = owner
                    .borrow()
                    .properties()
                    .get(&lookup_key)
                    .and_then(|desc| desc.set().and_then(JsValue::as_object))
                    .is_some_and(|current_set| has_trap_id(&current_set, &trap_key, *id));
                if still_trap {
                    return Ok(JsValue::undefined());
                }
                let value = args.first().cloned().unwrap_or_default();
                this.to_object(context)?
                    .set(prop_name.clone(), value, false, context)?;
                Ok(JsValue::undefined())
            },
            (
                proto.clone(),
                prop_js,
                module_bit,
                trap_symbol.clone(),
                setter_id,
            ),
        ),
    )
    .length(1)
    .build()
    .into();
    mark_trap(&setter, trap_symbol, setter_id, context);
    setter
}

fn define_lazy_proto_accessor(
    ctx: &DomCtx,
    proto: &JsObject,
    prop: &str,
    module_bit: u16,
    access: ProtoAccess,
    context: &mut Context,
) {
    let prop_js = JsString::from(prop);
    let key = PropertyKey::from(prop_js.clone());
    let previous = proto.borrow().properties().get(&key);
    let (trap_symbol, getter_id) = {
        let mut state = ctx.state.borrow_mut();
        (state.lazy.trap_symbol(), state.lazy.next_trap_id())
    };

    let getter = build_lazy_proto_getter(
        proto,
        prop_js.clone(),
        module_bit,
        &trap_symbol,
        getter_id,
        context,
    );
    let mut desc_builder = PropertyDescriptor::builder()
        .get(getter.clone())
        .enumerable(true)
        .configurable(true);

    if matches!(access, ProtoAccess::ReadWrite) {
        let setter_id = ctx.state.borrow_mut().lazy.next_trap_id();
        let setter =
            build_lazy_proto_setter(proto, prop_js, module_bit, &trap_symbol, setter_id, context);
        desc_builder = desc_builder.set(setter);
    }

    proto
        .define_property_or_throw(key.clone(), desc_builder.build(), context)
        .expect("prototype allows defining lazy accessor property");

    if let Some(previous) = previous {
        ctx.state.borrow_mut().lazy.push_cleanup(
            module_bit,
            LazyCleanup::RestoreProtoAccessor {
                proto: proto.clone(),
                key,
                expected_getter: getter,
                previous,
            },
        );
    }
}

fn define_lazy_proto_method(
    ctx: &DomCtx,
    proto: &JsObject,
    prop: &str,
    module_bit: u16,
    context: &mut Context,
) {
    let prop_js = JsString::from(prop);
    let key = PropertyKey::from(prop_js.clone());
    let previous = proto.borrow().properties().get(&key);
    let (trap_symbol, trap_id) = {
        let mut state = ctx.state.borrow_mut();
        (state.lazy.trap_symbol(), state.lazy.next_trap_id())
    };

    let trampoline: JsObject = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |this, args, (owner, prop_name, bit, sym, id), context| {
                let ctx = dom_ctx(context)?;
                ensure_lazy_module(&ctx, *bit, context)?;
                let method = owner.get(prop_name.clone(), context)?;
                let trap_key = PropertyKey::from(sym.clone());
                let Some(method_obj) = method.as_object() else {
                    return Ok(JsValue::undefined());
                };
                if has_trap_id(&method_obj, &trap_key, *id) {
                    return Ok(JsValue::undefined());
                }
                method_obj.call(this, args, context)
            },
            (
                proto.clone(),
                prop_js.clone(),
                module_bit,
                trap_symbol.clone(),
                trap_id,
            ),
        ),
    )
    .name(prop_js)
    .length(0)
    .build()
    .into();
    mark_trap(&trampoline, &trap_symbol, trap_id, context);

    proto
        .define_property_or_throw(
            key.clone(),
            PropertyDescriptor::builder()
                .value(trampoline.clone())
                .writable(true)
                .enumerable(false)
                .configurable(true)
                .build(),
            context,
        )
        .expect("prototype allows defining lazy method trampoline");

    if let Some(previous) = previous {
        ctx.state.borrow_mut().lazy.push_cleanup(
            module_bit,
            LazyCleanup::RestoreProtoMethod {
                proto: proto.clone(),
                key,
                expected_value: trampoline,
                previous,
            },
        );
    }
}

pub(super) fn install_proto_traps(
    ctx: &DomCtx,
    element_proto: &JsObject,
    document_proto: &JsObject,
    context: &mut Context,
) {
    for &(module_bit, methods) in ELEMENT_METHODS {
        for &method in methods {
            define_lazy_proto_method(ctx, element_proto, method, module_bit, context);
        }
    }
    for &(module_bit, prop) in ELEMENT_RW_ACCESSORS {
        define_lazy_proto_accessor(
            ctx,
            element_proto,
            prop,
            module_bit,
            ProtoAccess::ReadWrite,
            context,
        );
    }
    for &(module_bit, methods) in DOCUMENT_METHODS {
        for &method in methods {
            define_lazy_proto_method(ctx, document_proto, method, module_bit, context);
        }
    }
    define_lazy_proto_accessor(
        ctx,
        document_proto,
        "location",
        MOD_LOCATION,
        ProtoAccess::ReadWrite,
        context,
    );
    for &(module_bit, prop) in DOCUMENT_RO_GETTERS {
        define_lazy_proto_accessor(
            ctx,
            document_proto,
            prop,
            module_bit,
            ProtoAccess::ReadOnly,
            context,
        );
    }

    let global = context.global_object();
    if let Ok(url_ctor) = global.get(js_string!("URL"), context)
        && let Some(url_ctor_obj) = url_ctor.as_object().filter(JsObject::is_callable)
        && let Ok(url_proto) = url_ctor_obj.get(js_string!("prototype"), context)
        && let Some(url_proto_obj) = url_proto.as_object()
    {
        define_lazy_proto_accessor(
            ctx,
            &url_proto_obj,
            "searchParams",
            MOD_NETWORK,
            ProtoAccess::ReadOnly,
            context,
        );
    }

    if let Ok(navigator) = global.get(js_string!("navigator"), context)
        && let Some(navigator_obj) = navigator.as_object()
    {
        for prop in ["clipboard", "windowControlsOverlay"] {
            define_lazy_proto_accessor(
                ctx,
                &navigator_obj,
                prop,
                MOD_WEB_APIS,
                ProtoAccess::ReadOnly,
                context,
            );
        }
    }
}
