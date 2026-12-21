//! Timer bindings and delivery of due callbacks.

use boa_engine::object::JsObject;
use boa_engine::{Context, JsResult, JsValue};
use web_time::{Duration, Instant};

use super::{ScriptRuntime, events::report_js_error};
use crate::convert::{saturate, to_f64};
use crate::dom::dom_ctx;
use crate::timers::TimerArgs;

impl ScriptRuntime {
    /// The deadline of the soonest pending timer (if any)
    pub(crate) fn next_timer_deadline(&self) -> Option<Instant> {
        let timer = self.ctx.state.borrow().timers.next_deadline();
        [
            timer,
            self.image_poll_deadline(),
            self.media_poll_deadline(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Run all timers that are currently due. Returns `true` if any JavaScript was run.
    pub(crate) fn run_due_timers(&mut self) -> bool {
        let (due, timestamp) = {
            let mut state = self.ctx.state.borrow_mut();
            let now = state.clock.now();
            (state.timers.take_due(now), state.high_res_time_at(now))
        };
        if due.is_empty() {
            return false;
        }
        for timer in due {
            let frame_args = [JsValue::from(timestamp)];
            let args = match &timer.args {
                TimerArgs::Values(values) => values.as_slice(),
                TimerArgs::FrameTimestamp => &frame_args,
            };
            if let Err(error) = timer
                .callback
                .call(&JsValue::undefined(), args, &mut self.context)
            {
                report_js_error(&self.ctx, &mut self.context, "timer callback", &error);
            }
        }
        self.run_jobs("timer microtasks");
        true
    }
}

fn timer_args(
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<Option<(JsObject, Duration, Vec<JsValue>)>> {
    let Some(callback) = args
        .first()
        .and_then(JsValue::as_object)
        .filter(JsObject::is_callable)
    else {
        return Ok(None);
    };
    let delay_ms = match args.get(1) {
        Some(value) => value.to_number(context)?,
        None => 0.0,
    };
    let delay_ms = if delay_ms.is_finite() && delay_ms > 0.0 {
        delay_ms
    } else {
        0.0
    };
    let rest: Vec<JsValue> = args.iter().skip(2).cloned().collect();
    Ok(Some((
        callback,
        Duration::from_secs_f64(delay_ms / 1000.0),
        rest,
    )))
}

pub(super) fn set_timeout(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some((callback, delay, rest)) = timer_args(args, context)? else {
        return Ok(JsValue::from(0));
    };
    let mut state = ctx.state.borrow_mut();
    let now = state.clock.now();
    let id = state
        .timers
        .add(now, delay, None, callback, TimerArgs::Values(rest));
    Ok(JsValue::from(to_f64(id)))
}

pub(super) fn set_interval(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some((callback, delay, rest)) = timer_args(args, context)? else {
        return Ok(JsValue::from(0));
    };
    let mut state = ctx.state.borrow_mut();
    let now = state.clock.now();
    let id = state
        .timers
        .add(now, delay, Some(delay), callback, TimerArgs::Values(rest));
    Ok(JsValue::from(to_f64(id)))
}

const FRAME_INTERVAL_NS: u128 = 16_666_667;
const MIN_FRAME_DELAY: Duration = Duration::from_millis(1);

pub(super) fn request_animation_frame(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let Some(callback) = args
        .first()
        .and_then(JsValue::as_object)
        .filter(JsObject::is_callable)
    else {
        return Ok(JsValue::from(0));
    };
    let mut state = ctx.state.borrow_mut();
    let now = state.clock.now();
    let origin = *state.time_origin.get_or_insert(now);
    let elapsed_ns = now.saturating_duration_since(origin).as_nanos();
    let rem_ns = elapsed_ns % FRAME_INTERVAL_NS;
    let wait_ns = FRAME_INTERVAL_NS - rem_ns;
    let delay = Duration::from_nanos(u64::try_from(wait_ns).unwrap_or(16_666_667));
    let delay = if delay < MIN_FRAME_DELAY {
        delay + Duration::from_nanos(u64::try_from(FRAME_INTERVAL_NS).unwrap_or(16_666_667))
    } else {
        delay
    };
    let id = state
        .timers
        .add(now, delay, None, callback, TimerArgs::FrameTimestamp);
    Ok(JsValue::from(to_f64(id)))
}

pub(super) fn clear_timer(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let id = match args.first() {
        Some(value) => value.to_number(context)?,
        None => return Ok(JsValue::undefined()),
    };
    if id.is_finite() && id >= 0.0 {
        ctx.state.borrow_mut().timers.remove(saturate(id));
    }
    Ok(JsValue::undefined())
}
