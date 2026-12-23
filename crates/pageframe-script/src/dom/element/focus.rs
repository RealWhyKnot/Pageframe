use boa_engine::{Context, JsResult, JsValue, js_string};
use pageframe_dom::{NodeId, ScrollBehavior, ScrollLogicalPosition};
use pageframe_traits::events::{
    DomEventData, EventState, PageframeFocusEvent, PageframeInputEvent,
};

use crate::dom::dispatch::{EventPath, event_path};
use crate::dom::event::{EventInit, create_event_for_dom_event};
use crate::dom::{dom_ctx, this_node_id};
use crate::runtime::events::dispatch_along;
use crate::state::DomCtx;

fn report(ctx: &DomCtx, context: &mut Context, target: NodeId, data: &DomEventData) {
    let bubbles = !matches!(data, DomEventData::Focus(_) | DomEventData::Blur(_));
    let is_captured = ctx.state.borrow().captured_events.contains(data.name());
    let path = if bubbles || is_captured {
        event_path(ctx, target).0
    } else {
        EventPath::from_slice(&[target])
    };
    dispatch_along(
        ctx,
        context,
        &path,
        data.name(),
        bubbles,
        |ctx, target, context| {
            let init = EventInit {
                bubbles,
                cancelable: false,
            };
            create_event_for_dom_event(ctx, data, init, target, context)
        },
        &mut EventState::default(),
    );
}

fn leave(ctx: &DomCtx, context: &mut Context, left: NodeId, next: Option<NodeId>) {
    let edited = {
        let mut doc = ctx.doc.borrow_mut();
        doc.clear_focus();
        doc.take_edited_text(left)
    };
    if let Some(value) = edited {
        let change = DomEventData::Change(PageframeInputEvent { value });
        report(ctx, context, left, &change);
    }
    let blur = PageframeFocusEvent {
        related_target: next,
    };
    report(ctx, context, left, &DomEventData::Blur(blur));
    let has_moved_on = ctx.doc.borrow().focused_node_id().is_some();
    let focus_out = PageframeFocusEvent {
        related_target: next.filter(|_| !has_moved_on),
    };
    report(ctx, context, left, &DomEventData::FocusOut(focus_out));
}

pub(super) fn focus(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let prevents_scroll = match args.first().and_then(JsValue::as_object) {
        Some(options) => options
            .get(js_string!("preventScroll"), context)?
            .to_boolean(),
        None => false,
    };
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    let previous = {
        let mut doc = ctx.doc.borrow_mut();
        doc.resolve(0.0);
        if !doc.takes_script_focus(node_id) {
            return Ok(JsValue::undefined());
        }
        doc.focused_node_id()
    };
    let has_moved = previous != Some(node_id);
    if has_moved && let Some(previous) = previous {
        leave(&ctx, context, previous, Some(node_id));
        if ctx.doc.borrow().focused_node_id().is_some() {
            return Ok(JsValue::undefined());
        }
    }
    {
        let mut doc = ctx.doc.borrow_mut();
        doc.set_focus_to(node_id);
        if doc.focused_node_id() != Some(node_id) {
            return Ok(JsValue::undefined());
        }
        if !prevents_scroll {
            doc.resolve(0.0);
            doc.scroll_into_view(
                node_id,
                ScrollBehavior::Auto,
                ScrollLogicalPosition::CenterIfHidden,
                ScrollLogicalPosition::CenterIfHidden,
            );
        }
    }
    if !has_moved {
        return Ok(JsValue::undefined());
    }
    let event = PageframeFocusEvent {
        related_target: previous,
    };
    report(&ctx, context, node_id, &DomEventData::Focus(event.clone()));
    if ctx.doc.borrow().focused_node_id() == Some(node_id) {
        report(&ctx, context, node_id, &DomEventData::FocusIn(event));
    }
    Ok(JsValue::undefined())
}

pub(super) fn blur(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let node_id = this_node_id(this)?;
    if ctx.doc.borrow().focused_node_id() == Some(node_id) {
        leave(&ctx, context, node_id, None);
    }
    Ok(JsValue::undefined())
}
