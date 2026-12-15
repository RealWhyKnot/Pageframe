use boa_engine::object::JsObject;
use boa_engine::{Context, JsValue};
use pageframe_traits::events::PageframeDragEvent;

use super::define_value;
use crate::state::DomCtx;

pub(crate) fn add_drag_fields(
    ctx: &DomCtx,
    event: &JsObject,
    drag: &PageframeDragEvent,
    context: &mut Context,
) {
    let coords = drag.coords;
    let fields = [
        ("clientX", coords.client_x),
        ("clientY", coords.client_y),
        ("x", coords.client_x),
        ("y", coords.client_y),
        ("pageX", coords.page_x),
        ("pageY", coords.page_y),
        ("screenX", coords.screen_x),
        ("screenY", coords.screen_y),
        ("offsetX", drag.element.x),
        ("offsetY", drag.element.y),
    ];
    for (name, value) in fields {
        define_value(event, name, JsValue::from(f64::from(value)), context);
    }
    super::event::add_modifiers(event, drag.mods, context);
    let files = super::files::descriptors(ctx, &drag.files, context);
    let transfer = super::files::call_factory(ctx, "__pageframe_data_transfer", files, context)
        .unwrap_or_else(|_| JsValue::null());
    define_value(event, "dataTransfer", transfer, context);
}
