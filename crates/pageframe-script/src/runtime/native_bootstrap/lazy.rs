use std::collections::HashMap;

use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::{Context, JsResult, JsString, JsSymbol, JsValue, NativeFunction, js_string};

use super::lazy_proto::install_proto_traps;
use super::lazy_tables::GLOBAL_GROUPS;
use crate::dom::dom_ctx;
use crate::runtime::bootstrap::{MOD_LOCATION, ensure_lazy_module};
use crate::state::DomCtx;

pub(super) enum LazyCleanup {
    DeleteGlobal {
        host: JsObject,
        key: PropertyKey,
        expected_getter: JsObject,
    },
    RestoreProtoAccessor {
        proto: JsObject,
        key: PropertyKey,
        expected_getter: JsObject,
        previous: PropertyDescriptor,
    },
    RestoreProtoMethod {
        proto: JsObject,
        key: PropertyKey,
        expected_value: JsObject,
        previous: PropertyDescriptor,
    },
}

#[derive(Clone, Copy)]
enum GlobalTrapKind {
    Data,
    Accessor,
}

#[derive(Default)]
pub(crate) struct LazyState {
    cleanups: HashMap<u16, Vec<LazyCleanup>>,
    restored_previous: Vec<(JsObject, PropertyKey)>,
    trap_symbol: Option<JsSymbol>,
    next_trap_id: u32,
}

impl LazyState {
    pub(super) fn next_trap_id(&mut self) -> u32 {
        self.next_trap_id = self.next_trap_id.wrapping_add(1).max(1);
        self.next_trap_id
    }

    pub(super) fn trap_symbol(&self) -> JsSymbol {
        self.trap_symbol
            .clone()
            .expect("lazy trap symbol is initialized during native bootstrap")
    }

    pub(super) fn push_cleanup(&mut self, module_bit: u16, cleanup: LazyCleanup) {
        self.cleanups.entry(module_bit).or_default().push(cleanup);
    }

    fn mark_restored(&mut self, target: JsObject, key: PropertyKey) {
        if !self.is_restored(&target, &key) {
            self.restored_previous.push((target, key));
        }
    }

    fn is_restored(&self, target: &JsObject, key: &PropertyKey) -> bool {
        self.restored_previous
            .iter()
            .any(|(obj, prop)| JsObject::equals(obj, target) && prop == key)
    }
}

fn has_trap_symbol(obj: &JsObject, trap_key: &PropertyKey) -> bool {
    obj.borrow()
        .properties()
        .get(trap_key)
        .and_then(|desc| desc.value().map(JsValue::to_boolean))
        .unwrap_or(false)
}

fn can_install_proto(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some(target) = args.first().and_then(JsValue::as_object) else {
        return Ok(JsValue::from(true));
    };
    let key = args
        .get(1)
        .unwrap_or(&JsValue::undefined())
        .to_property_key(context)?;
    let desc = target.borrow().properties().get(&key);
    let Some(desc) = desc else {
        return Ok(JsValue::from(true));
    };
    let ctx = dom_ctx(context)?;
    let allowed = {
        let state = ctx.state.borrow();
        let is_trap = state.lazy.trap_symbol.as_ref().is_some_and(|trap_symbol| {
            let trap_key = PropertyKey::from(trap_symbol.clone());
            let getter_is_trap = desc
                .get()
                .and_then(JsValue::as_object)
                .is_some_and(|getter| has_trap_symbol(&getter, &trap_key));
            let value_is_trap = desc
                .value()
                .and_then(JsValue::as_object)
                .is_some_and(|value| has_trap_symbol(&value, &trap_key));
            getter_is_trap || value_is_trap
        });
        is_trap || state.lazy.is_restored(&target, &key)
    };
    Ok(JsValue::from(allowed))
}

fn build_lazy_global_setter(
    name_js: JsString,
    module_bit: u16,
    kind: GlobalTrapKind,
    context: &mut Context,
) -> JsObject {
    match kind {
        GlobalTrapKind::Data => FunctionObjectBuilder::new(
            context.realm(),
            NativeFunction::from_copy_closure_with_captures(
                |_, args, prop, context| {
                    let value = args.first().cloned().unwrap_or_default();
                    context.global_object().define_property_or_throw(
                        PropertyKey::from(prop.clone()),
                        PropertyDescriptor::builder()
                            .value(value)
                            .writable(true)
                            .enumerable(true)
                            .configurable(true)
                            .build(),
                        context,
                    )?;
                    Ok(JsValue::undefined())
                },
                name_js,
            ),
        )
        .length(1)
        .build()
        .into(),
        GlobalTrapKind::Accessor => FunctionObjectBuilder::new(
            context.realm(),
            NativeFunction::from_copy_closure_with_captures(
                |_, args, (bit, prop), context| {
                    let ctx = dom_ctx(context)?;
                    ensure_lazy_module(&ctx, *bit, context)?;
                    let value = args.first().cloned().unwrap_or_default();
                    context
                        .global_object()
                        .set(prop.clone(), value, false, context)?;
                    Ok(JsValue::undefined())
                },
                (module_bit, name_js),
            ),
        )
        .length(1)
        .build()
        .into(),
    }
}

fn define_lazy_global(
    ctx: &DomCtx,
    host: &JsObject,
    name: &str,
    module_bit: u16,
    kind: GlobalTrapKind,
    context: &mut Context,
) {
    let name_js = JsString::from(name);
    let key = PropertyKey::from(name_js.clone());
    let global = context.global_object();
    if global
        .has_own_property(key.clone(), context)
        .unwrap_or(false)
        || host.has_own_property(key.clone(), context).unwrap_or(false)
    {
        return;
    }

    let getter: JsObject = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |_, _, (bit, prop), context| {
                let ctx = dom_ctx(context)?;
                ensure_lazy_module(&ctx, *bit, context)?;
                context.global_object().get(prop.clone(), context)
            },
            (module_bit, name_js.clone()),
        ),
    )
    .length(0)
    .build()
    .into();

    let setter = build_lazy_global_setter(name_js, module_bit, kind, context);

    host.define_property_or_throw(
        key.clone(),
        PropertyDescriptor::builder()
            .get(getter.clone())
            .set(setter)
            .enumerable(false)
            .configurable(true)
            .build(),
        context,
    )
    .expect("lazy global host prototype allows defining lazy accessor");

    ctx.state.borrow_mut().lazy.push_cleanup(
        module_bit,
        LazyCleanup::DeleteGlobal {
            host: host.clone(),
            key,
            expected_getter: getter,
        },
    );
}

pub(crate) fn run_cleanup(ctx: &DomCtx, module_bit: u16, context: &mut Context) {
    let entries = ctx.state.borrow_mut().lazy.cleanups.remove(&module_bit);
    let Some(entries) = entries else {
        return;
    };
    for entry in entries {
        match entry {
            LazyCleanup::DeleteGlobal {
                host,
                key,
                expected_getter,
            } => {
                let matches = host
                    .borrow()
                    .properties()
                    .get(&key)
                    .and_then(|desc| desc.get().and_then(JsValue::as_object))
                    .is_some_and(|getter| JsObject::equals(&getter, &expected_getter));
                if matches {
                    let _ = host.delete_property_or_throw(key, context);
                }
            }
            LazyCleanup::RestoreProtoAccessor {
                proto,
                key,
                expected_getter,
                previous,
            } => {
                let matches = proto
                    .borrow()
                    .properties()
                    .get(&key)
                    .and_then(|desc| desc.get().and_then(JsValue::as_object))
                    .is_some_and(|getter| JsObject::equals(&getter, &expected_getter));
                if matches {
                    let _ = proto.define_property_or_throw(key.clone(), previous, context);
                    ctx.state.borrow_mut().lazy.mark_restored(proto, key);
                }
            }
            LazyCleanup::RestoreProtoMethod {
                proto,
                key,
                expected_value,
                previous,
            } => {
                let matches = proto
                    .borrow()
                    .properties()
                    .get(&key)
                    .and_then(|desc| desc.value().and_then(JsValue::as_object))
                    .is_some_and(|val| JsObject::equals(&val, &expected_value));
                if matches {
                    let _ = proto.define_property_or_throw(key.clone(), previous, context);
                    ctx.state.borrow_mut().lazy.mark_restored(proto, key);
                }
            }
        }
    }
}

pub(super) fn install(ctx: &DomCtx, context: &mut Context) {
    let trap_symbol = JsSymbol::new(Some(js_string!("pageframe.lazyTrap")))
        .expect("creating a unique lazy trap symbol always succeeds");
    let (element_proto, document_proto) = {
        let mut state = ctx.state.borrow_mut();
        state.lazy.trap_symbol = Some(trap_symbol);
        let protos = state.protos();
        (protos.element.clone(), protos.document.clone())
    };

    let global = context.global_object();
    let lazy_global_host = if let Some(window_proto) = global.prototype() {
        let lazy_globals_proto = JsObject::with_null_proto();
        lazy_globals_proto.set_prototype(window_proto.prototype());
        window_proto.set_prototype(Some(lazy_globals_proto.clone()));
        lazy_globals_proto
    } else {
        global.clone()
    };

    let can_install_fn = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(can_install_proto),
    )
    .name(js_string!("__pageframe_can_install_proto"))
    .length(2)
    .build();
    global
        .define_property_or_throw(
            PropertyKey::from(js_string!("__pageframe_can_install_proto")),
            PropertyDescriptor::builder()
                .value(can_install_fn)
                .writable(false)
                .enumerable(false)
                .configurable(true)
                .build(),
            context,
        )
        .expect("global object allows defining __pageframe_can_install_proto");

    define_lazy_global(
        ctx,
        &lazy_global_host,
        "location",
        MOD_LOCATION,
        GlobalTrapKind::Accessor,
        context,
    );
    for &(module_bit, names) in GLOBAL_GROUPS {
        for &name in names {
            define_lazy_global(
                ctx,
                &lazy_global_host,
                name,
                module_bit,
                GlobalTrapKind::Data,
                context,
            );
        }
    }
    install_proto_traps(ctx, &element_proto, &document_proto, context);
}
