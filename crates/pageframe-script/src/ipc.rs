use std::sync::atomic::{AtomicU64, Ordering};

use boa_engine::{JsString, JsValue};

use crate::dom::dispatch::{node_dispatch_event, window_dispatch_event};
use crate::dom::node_wrapper;
use crate::runtime::ScriptRuntime;
use crate::runtime::events::report_js_error;
use crate::runtime::native_bootstrap::events::{EventFlags, construct_event_object};
use crate::runtime::native_bootstrap::ipc::{emit_ipc, settle_ipc};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IpcMessage {
    Invoke {
        id: u64,
        channel: String,
        payload: String,
    },
    Post(String),
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_invoke_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn call_hook(runtime: &mut ScriptRuntime, name: &str, args: &[JsValue]) {
    let context = &mut runtime.context;
    let result = context
        .global_object()
        .get(JsString::from(name), context)
        .and_then(|hook| match hook.as_object() {
            Some(hook) if hook.is_callable() => hook.call(&JsValue::undefined(), args, context),
            _ => Ok(JsValue::undefined()),
        });
    if let Err(error) = result {
        report_js_error(&runtime.ctx, &mut runtime.context, name, &error);
    }
    runtime.run_jobs(name);
}

pub(crate) fn settle(runtime: &mut ScriptRuntime, id: u64, result: Result<&str, &str>) {
    if let Err(error) = settle_ipc(&runtime.ctx, id, result, &mut runtime.context) {
        report_js_error(
            &runtime.ctx,
            &mut runtime.context,
            "__pageframe_ipc_settle",
            &error,
        );
    }
    runtime.run_jobs("__pageframe_ipc_settle");
}

pub(crate) fn emit(runtime: &mut ScriptRuntime, channel: &str, json: &str) {
    if let Err(error) = emit_ipc(&runtime.ctx, channel, json, &mut runtime.context) {
        report_js_error(
            &runtime.ctx,
            &mut runtime.context,
            "__pageframe_ipc_emit",
            &error,
        );
    }
    runtime.run_jobs("__pageframe_ipc_emit");
}

pub(crate) fn dispatch_document_event(runtime: &mut ScriptRuntime, name: &str) {
    let root_id = runtime.ctx.doc.borrow().root_node().id;
    let doc_value: JsValue = node_wrapper(&runtime.ctx, root_id, &mut runtime.context).into();
    let event = construct_event_object(
        &runtime.ctx,
        name,
        EventFlags {
            bubbles: true,
            cancelable: false,
            composed: false,
        },
        &mut runtime.context,
    );
    if let Err(error) = node_dispatch_event(&doc_value, &[event.into()], &mut runtime.context) {
        report_js_error(
            &runtime.ctx,
            &mut runtime.context,
            "__pageframe_document_event",
            &error,
        );
    }
    runtime.run_jobs("__pageframe_document_event");
}

pub(crate) fn dispatch_window_event(runtime: &mut ScriptRuntime, name: &str) {
    let event = construct_event_object(
        &runtime.ctx,
        name,
        EventFlags::default(),
        &mut runtime.context,
    );
    if let Err(error) =
        window_dispatch_event(&JsValue::undefined(), &[event.into()], &mut runtime.context)
    {
        report_js_error(
            &runtime.ctx,
            &mut runtime.context,
            "__pageframe_window_event",
            &error,
        );
    }
    runtime.run_jobs("__pageframe_window_event");
}
