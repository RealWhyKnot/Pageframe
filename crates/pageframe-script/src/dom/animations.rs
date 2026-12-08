use boa_engine::object::builtins::JsArray;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue, NativeFunction};
use pageframe_dom::{
    CompositeMode, ComputedTiming, EffectTiming, FillMode, KeyframeInput, PlayState,
    PlaybackCommand, PlaybackDirection, WebAnimationError, WebAnimationSpec, WebAnimationState,
};

use super::{NativeFnPtr, dom_ctx, dom_exception, js_str, node_id_of_value, to_rust_string};
use crate::convert::{saturate, to_f64};
use crate::state::DomCtx;

const NATIVES: &[(&str, usize, NativeFnPtr)] = &[
    ("__pageframe_anim_now", 0, timeline_now),
    ("__pageframe_anim_easing", 1, check_easing),
    ("__pageframe_anim_keyframes", 1, check_keyframes),
    ("__pageframe_anim_compute", 3, compute_timing),
    ("__pageframe_anim_create", 7, create),
    ("__pageframe_anim_command", 3, command),
    ("__pageframe_anim_state", 1, state),
    ("__pageframe_anim_cancel", 1, cancel),
    ("__pageframe_anim_list", 2, list),
    ("__pageframe_anim_dropped", 0, dropped),
];

pub(crate) fn register(ctx: &DomCtx, context: &mut Context) {
    let element_proto = ctx.state.borrow().protos().element.clone();
    context
        .register_global_property(
            JsString::from("__pageframe_anim_element_proto"),
            element_proto,
            Attribute::WRITABLE.union(Attribute::CONFIGURABLE),
        )
        .expect("failed to register animation element prototype");
    for &(name, length, body) in NATIVES {
        context
            .register_global_callable(
                JsString::from(name),
                length,
                NativeFunction::from_fn_ptr(body),
            )
            .expect("failed to register animation function");
    }
}

pub(crate) fn sync_timeline(ctx: &DomCtx) {
    let (now, advancing) = {
        let state = ctx.state.borrow();
        (state.high_res_now(), !state.clock.is_virtual())
    };
    ctx.doc.borrow_mut().set_animation_timeline(now, advancing);
}

fn synced_ctx(context: &mut Context) -> JsResult<DomCtx> {
    let ctx = dom_ctx(context)?;
    sync_timeline(&ctx);
    Ok(ctx)
}

fn arg(args: &[JsValue], index: usize) -> JsValue {
    args.get(index).cloned().unwrap_or_default()
}

fn number_at(value: &JsValue, context: &mut Context) -> JsResult<f64> {
    value.to_number(context)
}

fn optional_number(value: &JsValue, context: &mut Context) -> JsResult<Option<f64>> {
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    value.to_number(context).map(Some)
}

fn optional_js(value: Option<f64>) -> JsValue {
    value.map_or_else(JsValue::null, JsValue::from)
}

fn id_arg(args: &[JsValue], context: &mut Context) -> JsResult<u64> {
    Ok(saturate(number_at(&arg(args, 0), context)?))
}

fn item(list: &JsValue, index: u32, context: &mut Context) -> JsResult<JsValue> {
    let object = list
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("expected an array"))?;
    object.get(index, context)
}

fn item_string(list: &JsValue, index: u32, context: &mut Context) -> JsResult<String> {
    let value = item(list, index, context)?;
    to_rust_string(&value, context)
}

fn item_number(list: &JsValue, index: u32, context: &mut Context) -> JsResult<f64> {
    let value = item(list, index, context)?;
    number_at(&value, context)
}

fn length_of(list: &JsValue, context: &mut Context) -> JsResult<u32> {
    let length = item_length(list, context)?;
    Ok(saturate(length))
}

fn item_length(list: &JsValue, context: &mut Context) -> JsResult<f64> {
    let object = list
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("expected an array"))?;
    object
        .get(JsString::from("length"), context)?
        .to_number(context)
}

fn animation_error(error: WebAnimationError, context: &mut Context) -> boa_engine::JsError {
    match error {
        WebAnimationError::InvalidState(message) => {
            dom_exception(context, "InvalidStateError", message)
        }
        WebAnimationError::Type(message) => JsNativeError::typ().with_message(message).into(),
    }
}

fn fill_mode(text: &str) -> FillMode {
    match text {
        "forwards" => FillMode::Forwards,
        "backwards" => FillMode::Backwards,
        "both" => FillMode::Both,
        _ => FillMode::None,
    }
}

fn direction(text: &str) -> PlaybackDirection {
    match text {
        "reverse" => PlaybackDirection::Reverse,
        "alternate" => PlaybackDirection::Alternate,
        "alternate-reverse" => PlaybackDirection::AlternateReverse,
        _ => PlaybackDirection::Normal,
    }
}

fn composite_mode(text: &str) -> CompositeMode {
    match text {
        "add" => CompositeMode::Add,
        "accumulate" => CompositeMode::Accumulate,
        _ => CompositeMode::Replace,
    }
}

const fn play_state_name(state: PlayState) -> &'static str {
    match state {
        PlayState::Idle => "idle",
        PlayState::Running => "running",
        PlayState::Paused => "paused",
        PlayState::Finished => "finished",
    }
}

fn read_timing(ctx: &DomCtx, value: &JsValue, context: &mut Context) -> JsResult<EffectTiming> {
    let easing_text = item_string(value, 7, context)?;
    let easing = ctx
        .doc
        .borrow()
        .parse_animation_easing(&easing_text)
        .ok_or_else(|| {
            JsNativeError::typ().with_message(format!("'{easing_text}' is not a valid easing"))
        })?;
    Ok(EffectTiming {
        delay: item_number(value, 0, context)?,
        end_delay: item_number(value, 1, context)?,
        fill: fill_mode(&item_string(value, 2, context)?),
        iteration_start: item_number(value, 3, context)?,
        iterations: item_number(value, 4, context)?,
        duration: item_number(value, 5, context)?,
        direction: direction(&item_string(value, 6, context)?),
        easing,
    })
}

fn read_keyframes(value: &JsValue, context: &mut Context) -> JsResult<Vec<KeyframeInput>> {
    let count = length_of(value, context)?;
    let mut keyframes = Vec::new();
    for index in 0..count {
        let frame = item(value, index, context)?;
        let offset = item(&frame, 0, context)?;
        keyframes.push(KeyframeInput {
            offset: optional_number(&offset, context)?,
            easing: item_string(&frame, 1, context)?,
            declarations: item_string(&frame, 2, context)?,
        });
    }
    Ok(keyframes)
}

fn timing_array(timing: &ComputedTiming, context: &mut Context) -> JsValue {
    let values = [
        JsValue::from(timing.end_time),
        JsValue::from(timing.active_duration),
        optional_js(timing.local_time),
        optional_js(timing.progress),
        optional_js(timing.current_iteration),
    ];
    JsArray::from_iter(values, context).into()
}

fn state_array(state: &WebAnimationState, context: &mut Context) -> JsValue {
    let timing = timing_array(&state.timing, context);
    let values = [
        js_str(play_state_name(state.play_state)),
        optional_js(state.current_time),
        optional_js(state.start_time),
        JsValue::from(state.playback_rate),
        JsValue::from(state.persisted),
        timing,
    ];
    JsArray::from_iter(values, context).into()
}

fn timeline_now(_: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = synced_ctx(context)?;
    let now = ctx.doc.borrow().animation_timeline_time();
    Ok(JsValue::from(now))
}

fn check_easing(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let text = to_rust_string(&arg(args, 0), context)?;
    let valid = ctx.doc.borrow().parse_animation_easing(&text).is_some();
    Ok(JsValue::from(valid))
}

fn check_keyframes(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let keyframes = read_keyframes(&arg(args, 0), context)?;
    let checked = ctx.doc.borrow().check_keyframes(&keyframes);
    let offsets = checked.map_err(|error| animation_error(error, context))?;
    Ok(JsArray::from_iter(offsets.into_iter().map(JsValue::from), context).into())
}

fn compute_timing(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let timing = read_timing(&ctx, &arg(args, 0), context)?;
    let local = optional_number(&arg(args, 1), context)?;
    let backwards = arg(args, 2).to_boolean();
    let computed = timing.compute(local, backwards);
    Ok(timing_array(&computed, context))
}

fn create(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = synced_ctx(context)?;
    let target = node_id_of_value(&arg(args, 0));
    let keyframes = read_keyframes(&arg(args, 1), context)?;
    let timing = read_timing(&ctx, &arg(args, 2), context)?;
    let composite = composite_mode(&to_rust_string(&arg(args, 3), context)?);
    let spec = WebAnimationSpec {
        target,
        keyframes,
        timing,
        composite,
        start_time: optional_number(&arg(args, 4), context)?,
        hold_time: optional_number(&arg(args, 5), context)?,
        playback_rate: number_at(&arg(args, 6), context)?,
    };
    let created = ctx.doc.borrow_mut().create_web_animation(spec);
    let id = created.map_err(|error| animation_error(error, context))?;
    Ok(JsValue::from(to_f64(id)))
}

fn parse_command(name: &str, value: &JsValue, context: &mut Context) -> JsResult<PlaybackCommand> {
    let parsed = match name {
        "play" => PlaybackCommand::Play,
        "pause" => PlaybackCommand::Pause,
        "finish" => PlaybackCommand::Finish,
        "reverse" => PlaybackCommand::Reverse,
        "persist" => PlaybackCommand::Persist,
        "rate" => PlaybackCommand::UpdateRate(number_at(value, context)?),
        "current" => PlaybackCommand::SetCurrentTime(number_at(value, context)?),
        "start" => PlaybackCommand::SetStartTime(optional_number(value, context)?),
        _ => {
            return Err(JsNativeError::typ()
                .with_message("unknown animation command")
                .into());
        }
    };
    Ok(parsed)
}

fn command(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = synced_ctx(context)?;
    let id = id_arg(args, context)?;
    let name = to_rust_string(&arg(args, 1), context)?;
    let parsed = parse_command(&name, &arg(args, 2), context)?;
    let applied = ctx.doc.borrow_mut().web_animation_command(id, parsed);
    applied.map_err(|error| animation_error(error, context))?;
    Ok(JsValue::undefined())
}

fn state(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = synced_ctx(context)?;
    let id = id_arg(args, context)?;
    let current = ctx.doc.borrow().web_animation_state(id);
    Ok(current.map_or_else(JsValue::null, |found| state_array(&found, context)))
}

fn cancel(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = synced_ctx(context)?;
    let id = id_arg(args, context)?;
    ctx.doc.borrow_mut().cancel_web_animation(id);
    Ok(JsValue::undefined())
}

fn ids_array(ids: Vec<u64>, context: &mut Context) -> JsValue {
    let values = ids.into_iter().map(|id| JsValue::from(to_f64(id)));
    JsArray::from_iter(values, context).into()
}

fn list(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = synced_ctx(context)?;
    let scope = node_id_of_value(&arg(args, 0));
    let subtree = arg(args, 1).to_boolean();
    let ids = ctx.doc.borrow().web_animation_ids(scope, subtree);
    Ok(ids_array(ids, context))
}

fn dropped(_: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = synced_ctx(context)?;
    let ids = ctx.doc.borrow_mut().take_dropped_web_animations();
    Ok(ids_array(ids, context))
}
