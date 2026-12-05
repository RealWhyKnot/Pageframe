//! Global registration, lean core JavaScript bootstrap, and on-demand lazy modules.

use boa_engine::object::{JsObject, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{Context, JsResult, JsString, JsValue, NativeFunction, Source, js_string};

use super::{css, events, media, net, timers, window};
use crate::dom::{dom_ctx, node_wrapper, to_rust_string};
use crate::state::DomCtx;

pub(crate) const MOD_GEOMETRY: u8 = 1 << 0;
pub(crate) const MOD_MEDIA: u8 = 1 << 1;
pub(crate) const MOD_STYLESHEETS: u8 = 1 << 2;
pub(crate) const MOD_CANVAS: u8 = 1 << 3;
pub(crate) const MOD_NETWORK: u8 = 1 << 4;
pub(crate) const MOD_OBSERVERS: u8 = 1 << 5;

const GEOMETRY_JS: &str = include_str!("../geometry.js");

const MEDIA_JS: &str = concat!(
    "(function () {\n",
    include_str!("bootstrap/media.js"),
    "\n})();\n",
);

const STYLESHEETS_JS: &str = concat!(
    "(function () {\n",
    include_str!("bootstrap/stylesheets.js"),
    "\n",
    include_str!("bootstrap/fonts.js"),
    "\n})();\n",
);

const CANVAS_JS: &str = concat!(
    "(function () {\n",
    include_str!("bootstrap/canvas.js"),
    "\n})();\n",
);

const NETWORK_JS: &str = concat!(
    "(function () {\n",
    include_str!("bootstrap/url_search_params.js"),
    "\n",
    include_str!("bootstrap/fetch.js"),
    "\n",
    include_str!("bootstrap/event_source.js"),
    "\n})();\n",
);

const OBSERVERS_JS: &str = concat!(
    "(function () {\n",
    include_str!("bootstrap/observers.js"),
    "\n",
    include_str!("bootstrap/mutation_observer.js"),
    "\n})();\n",
);

// Lean core bootstrap evaluated eagerly on `ScriptRuntime::new`. Heavy feature
// modules (geometry, media, stylesheets/fonts, canvas, network, observers) are
// installed as lazy traps by `bootstrap/lazy.js` and evaluated on first access.
pub(super) const CORE_BOOTSTRAP_JS: &str = concat!(
    "\n(function () {\n",
    include_str!("bootstrap/window.js"),
    "\n",
    include_str!("bootstrap/location.js"),
    "\n",
    include_str!("bootstrap/events.js"),
    "\n",
    include_str!("bootstrap/web_apis.js"),
    "\n",
    include_str!("bootstrap/dom_exception.js"),
    "\n",
    include_str!("bootstrap/style.js"),
    "\n",
    include_str!("bootstrap/interfaces.js"),
    "\n",
    include_str!("bootstrap/node_constants.js"),
    "\n",
    include_str!("bootstrap/element_interfaces.js"),
    "\n",
    include_str!("bootstrap/elements.js"),
    "\n",
    include_str!("bootstrap/ipc.js"),
    "\n",
    include_str!("bootstrap/css.js"),
    "\n",
    include_str!("bootstrap/lazy.js"),
    "\n})();\n",
);

pub(super) fn register_globals(ctx: &DomCtx, context: &mut Context) {
    register_window_globals(ctx, context);
    register_timer_and_event_globals(context);
    register_platform_globals(context);
    register_css_and_viewport_globals(context);
    register_global_fn(context, "__pageframe_load_module", 1, load_module_js);
    register_global_fn(
        context,
        "__pageframe_register_lazy_cleanup",
        1,
        register_lazy_cleanup,
    );
}

fn module_name_for_bit(module_bit: u8) -> &'static str {
    match module_bit {
        MOD_GEOMETRY => "geometry",
        MOD_MEDIA => "media",
        MOD_STYLESHEETS => "stylesheets",
        MOD_CANVAS => "canvas",
        MOD_NETWORK => "network",
        MOD_OBSERVERS => "observers",
        _ => "",
    }
}

fn module_bit_for_name(name: &str) -> Option<u8> {
    match name {
        "geometry" => Some(MOD_GEOMETRY),
        "media" => Some(MOD_MEDIA),
        "stylesheets" => Some(MOD_STYLESHEETS),
        "canvas" => Some(MOD_CANVAS),
        "network" => Some(MOD_NETWORK),
        "observers" => Some(MOD_OBSERVERS),
        _ => None,
    }
}

/// Ensure the lazy bootstrap module identified by `module_bit` has been loaded
/// (at most once per runtime), cleaning up its lazy placeholders first and
/// registering any native helpers it requires.
pub(crate) fn ensure_lazy_module(
    ctx: &DomCtx,
    module_bit: u8,
    context: &mut Context,
) -> JsResult<()> {
    let cleanup = {
        let mut state = ctx.state.borrow_mut();
        if state.loaded_modules & module_bit != 0 {
            return Ok(());
        }
        state.loaded_modules |= module_bit;
        state.lazy_cleanup.clone()
    };

    let name = module_name_for_bit(module_bit);
    if let Some(cleanup) = cleanup {
        cleanup.call(
            &JsValue::undefined(),
            &[JsString::from(name).into()],
            context,
        )?;
    }

    let source = match module_bit {
        MOD_GEOMETRY => GEOMETRY_JS,
        MOD_MEDIA => {
            crate::media::init(context);
            MEDIA_JS
        }
        MOD_STYLESHEETS => {
            crate::dom::stylesheet::register(context);
            STYLESHEETS_JS
        }
        MOD_CANVAS => {
            crate::canvas::init_lazy(ctx, context);
            CANVAS_JS
        }
        MOD_NETWORK => {
            register_network_natives(context);
            NETWORK_JS
        }
        MOD_OBSERVERS => {
            register_mutation_natives(context);
            OBSERVERS_JS
        }
        _ => return Ok(()),
    };

    context.eval(Source::from_bytes(source))?;
    Ok(())
}

fn load_module_js(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let name = to_rust_string(args.first().unwrap_or(&JsValue::undefined()), context)?;
    if let Some(module_bit) = module_bit_for_name(&name) {
        ensure_lazy_module(&ctx, module_bit, context)?;
    }
    Ok(JsValue::undefined())
}

fn register_lazy_cleanup(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let cleanup = args
        .first()
        .and_then(JsValue::as_object)
        .filter(JsObject::is_callable);
    ctx.state.borrow_mut().lazy_cleanup = cleanup;
    Ok(JsValue::undefined())
}

fn register_window_globals(ctx: &DomCtx, context: &mut Context) {
    // `document`
    let root_id = ctx.doc.borrow().root_node().id;
    let document_wrapper = node_wrapper(ctx, root_id, context);
    register_global(context, "document", document_wrapper.into());

    let (node_proto, element_proto, character_data_proto) = {
        let state = ctx.state.borrow();
        let protos = state.protos();
        (
            protos.node.clone(),
            protos.element.clone(),
            protos.character_data.clone(),
        )
    };
    let window_obj = context.global_object();
    crate::dom::listeners::install_shared_handler_accessors(&node_proto, &window_obj, context);
    register_global(context, "__pageframe_element_proto", element_proto.into());
    register_global(
        context,
        "__pageframe_character_data_proto",
        character_data_proto.into(),
    );

    // `window` and friends (aliases for the global object)
    let global: JsValue = window_obj.into();
    register_global(context, "window", global.clone());
    register_global(context, "self", global.clone());
    // There is only ever a single frame, so `parent` and `top` refer to the
    // window itself and `opener` is null
    register_global(context, "parent", global.clone());
    register_global(context, "top", global);
    register_global(context, "opener", JsValue::null());

    // `navigator`
    let navigator = ObjectInitializer::new(context)
        .property(
            js_string!("userAgent"),
            js_string!("Mozilla/5.0 (compatible; Pageframe)"),
            Attribute::all(),
        )
        .build();
    register_global(context, "navigator", navigator.into());
}

fn register_timer_and_event_globals(context: &mut Context) {
    // Timers and window event listeners
    register_global_fn(context, "setTimeout", 2, timers::set_timeout);
    register_global_fn(context, "clearTimeout", 1, timers::clear_timer);
    register_global_fn(context, "setInterval", 2, timers::set_interval);
    register_global_fn(context, "clearInterval", 1, timers::clear_timer);
    register_global_fn(
        context,
        "requestAnimationFrame",
        1,
        timers::request_animation_frame,
    );
    register_global_fn(context, "cancelAnimationFrame", 1, timers::clear_timer);
    register_global_fn(
        context,
        "addEventListener",
        2,
        events::window_add_event_listener,
    );
    register_global_fn(
        context,
        "removeEventListener",
        2,
        events::window_remove_event_listener,
    );
    register_global_fn(
        context,
        "dispatchEvent",
        1,
        crate::dom::dispatch::window_dispatch_event,
    );
    register_global_fn(
        context,
        "__pageframe_new_event",
        4,
        crate::dom::event::new_event,
    );
    register_global_fn(context, "__pageframe_event_flags", 1, |_, args, _| {
        Ok(crate::dom::event::event_flags(args))
    });
}

fn register_platform_globals(context: &mut Context) {
    register_global_fn(
        context,
        "__pageframe_performance_now",
        0,
        media::performance_now,
    );
    register_global_fn(context, "__pageframe_document_url", 0, media::document_url);
    register_global_fn(
        context,
        "__pageframe_set_document_url",
        1,
        media::set_document_url,
    );
    register_global_fn(context, "__pageframe_navigate", 1, media::navigate);
    register_global_fn(context, "__pageframe_media_env", 0, media::media_env);
    register_global_fn(context, "__pageframe_random_bytes", 1, media::random_bytes);

    // Embedder message channel (see `ScriptDocument::take_messages`)
    register_global_fn(context, "__pageframe_send_message", 1, window::send_message);
    register_global_fn(
        context,
        "__pageframe_document_hidden",
        0,
        window::document_hidden,
    );
    register_global_fn(
        context,
        "__pageframe_clipboard_write_text",
        1,
        window::clipboard_write_text,
    );
    register_global_fn(
        context,
        "__pageframe_dialog_set_modal",
        2,
        window::dialog_set_modal,
    );
    register_global_fn(
        context,
        "__pageframe_dialog_is_modal",
        1,
        window::dialog_is_modal,
    );
    register_global_fn(context, "__pageframe_active_modal", 0, window::active_modal);
    register_global_fn(context, "__pageframe_ipc_send", 3, crate::ipc::send);
}

fn register_network_natives(context: &mut Context) {
    register_global_fn(
        context,
        "__pageframe_parse_search_params",
        1,
        parse_search_params,
    );
    register_global_fn(context, "__pageframe_fetch_start", 4, net::fetch_start);
    register_global_fn(context, "__pageframe_fetch_cancel", 1, net::fetch_cancel);
    register_global_fn(
        context,
        "__pageframe_event_source_open",
        2,
        net::event_source_open,
    );
    register_global_fn(
        context,
        "__pageframe_event_source_close",
        1,
        net::event_source_close,
    );
}

fn register_css_and_viewport_globals(context: &mut Context) {
    // CSS property support check, used by the style Proxy's `has` trap
    register_global_fn(
        context,
        "__pageframe_css_property_names",
        0,
        |_, _, context| Ok(css::css_property_names(context)),
    );
    register_global_fn(
        context,
        "__pageframe_css_property_supported",
        1,
        css::css_property_supported,
    );

    // `getComputedStyle`
    register_global_fn(context, "getComputedStyle", 1, css::get_computed_style);
    register_global_fn(
        context,
        "getSelection",
        0,
        crate::dom::selection::get_selection,
    );
    register_global_fn(
        context,
        "__pageframe_parse_transform",
        1,
        css::parse_transform,
    );

    // Viewport dimensions
    register_global_accessor(context, "innerWidth", window::inner_width);
    register_global_accessor(context, "innerHeight", window::inner_height);
    register_global_accessor(context, "outerWidth", window::inner_width);
    register_global_accessor(context, "outerHeight", window::inner_height);
    register_global_accessor(context, "devicePixelRatio", window::device_pixel_ratio);

    // Viewport scrolling
    register_global_accessor(context, "scrollX", window::scroll_x);
    register_global_accessor(context, "scrollY", window::scroll_y);
    register_global_accessor(context, "pageXOffset", window::scroll_x);
    register_global_accessor(context, "pageYOffset", window::scroll_y);
    register_global_fn(context, "scroll", 2, window::window_scroll_to);
    register_global_fn(context, "scrollTo", 2, window::window_scroll_to);
    register_global_fn(context, "scrollBy", 2, window::window_scroll_by);

    // The `CSS` namespace object. `CSS.escape` is defined in the JS bootstrap.
    let css_namespace = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(css::css_supports),
            js_string!("supports"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(css::css_register_property),
            js_string!("registerProperty"),
            1,
        )
        .build();
    register_global(context, "CSS", css_namespace.into());
}

fn register_mutation_natives(context: &mut Context) {
    use crate::dom::mutations;
    register_global_fn(
        context,
        "__pageframe_mutation_observing",
        1,
        mutations::set_observing,
    );
    register_global_fn(context, "__pageframe_mutation_begin", 0, mutations::begin);
    register_global_fn(context, "__pageframe_mutation_end", 0, mutations::end);
    register_global_fn(context, "__pageframe_take_mutations", 0, mutations::take);
}

fn parse_search_params(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    use boa_engine::object::builtins::JsArray;

    let input = args[0].to_string(context)?.to_std_string_lossy();
    let pairs = url::form_urlencoded::parse(input.as_bytes())
        .map(|(name, value)| {
            JsArray::from_iter(
                [
                    JsValue::from(JsString::from(name.as_ref())),
                    JsValue::from(JsString::from(value.as_ref())),
                ],
                context,
            )
            .into()
        })
        .collect::<Vec<JsValue>>();
    Ok(JsArray::from_iter(pairs, context).into())
}

fn register_global(context: &mut Context, name: &str, value: JsValue) {
    context
        .register_global_property(
            JsString::from(name),
            value,
            Attribute::WRITABLE.union(Attribute::CONFIGURABLE),
        )
        .expect("failed to register global");
}

fn register_global_accessor(
    context: &mut Context,
    name: &str,
    getter: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) {
    use boa_engine::object::FunctionObjectBuilder;
    use boa_engine::property::{PropertyDescriptor, PropertyKey};

    let getter_fn =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(getter))
            .name(JsString::from(format!("get {name}")))
            .length(0)
            .build();
    context
        .global_object()
        .define_property_or_throw(
            PropertyKey::from(JsString::from(name)),
            PropertyDescriptor::builder()
                .get(getter_fn)
                .enumerable(false)
                .configurable(true)
                .build(),
            context,
        )
        .expect("failed to register global accessor");
}

fn register_global_fn(
    context: &mut Context,
    name: &str,
    length: usize,
    body: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) {
    context
        .register_global_callable(
            JsString::from(name),
            length,
            NativeFunction::from_fn_ptr(body),
        )
        .expect("failed to register global function");
}
