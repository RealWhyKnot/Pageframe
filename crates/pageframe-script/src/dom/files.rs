use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsArray;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue};
use num_traits::ToPrimitive;

use super::{dom_ctx, js_str, node_id_of_value, to_rust_string};
use crate::state::DomCtx;

fn mime_type(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map_or_default(str::to_ascii_lowercase);
    match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "opus" => "audio/opus",
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        _ => "",
    }
}

fn descriptor(path: &Path, context: &mut Context) -> JsValue {
    let metadata = std::fs::metadata(path).ok();
    let size = metadata
        .as_ref()
        .and_then(|meta| meta.len().to_f64())
        .unwrap_or(0.0);
    let modified = metadata
        .as_ref()
        .and_then(|meta| meta.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|elapsed| elapsed.as_millis().to_f64())
        .unwrap_or(0.0);
    let name = path
        .file_name()
        .map_or_default(|name| name.to_string_lossy().into_owned());
    let fields = [
        ("path", js_str(&path.to_string_lossy())),
        ("name", js_str(&name)),
        ("size", JsValue::from(size)),
        ("lastModified", JsValue::from(modified)),
        ("type", js_str(mime_type(path))),
        (
            "directory",
            JsValue::from(metadata.is_some_and(|meta| meta.is_dir())),
        ),
    ];
    let mut init = ObjectInitializer::new(context);
    for (key, value) in fields {
        init.property(JsString::from(key), value, Attribute::all());
    }
    init.build().into()
}

pub(crate) fn descriptors(ctx: &DomCtx, paths: &[PathBuf], context: &mut Context) -> JsValue {
    ctx.state
        .borrow_mut()
        .granted_files
        .extend(paths.iter().cloned());
    let values: Vec<JsValue> = paths.iter().map(|path| descriptor(path, context)).collect();
    JsArray::from_iter(values, context).into()
}

pub(crate) fn read_file(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let path = PathBuf::from(to_rust_string(
        args.first().unwrap_or(&JsValue::undefined()),
        context,
    )?);
    if !ctx.state.borrow().granted_files.contains(&path) {
        return Err(JsNativeError::typ()
            .with_message("Pageframe only reads files the user dropped or picked")
            .into());
    }
    let bytes = std::fs::read(&path).map_err(|error| {
        JsNativeError::error().with_message(format!("read {}: {error}", path.display()))
    })?;
    Ok(crate::canvas::bytes_value(&bytes, context))
}

pub(crate) fn input_files(
    _: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let ctx = dom_ctx(context)?;
    let paths = args
        .first()
        .and_then(node_id_of_value)
        .map_or_default(|node_id| ctx.doc.borrow().file_input_paths(node_id));
    Ok(descriptors(&ctx, &paths, context))
}

pub(crate) fn call_factory(
    ctx: &DomCtx,
    name: &str,
    argument: JsValue,
    context: &mut Context,
) -> JsResult<JsValue> {
    crate::runtime::bootstrap::ensure_lazy_module(
        ctx,
        crate::runtime::bootstrap::MOD_WEB_APIS,
        context,
    )?;
    let factory = context.global_object().get(JsString::from(name), context)?;
    let Some(callable) = factory.as_callable() else {
        return Ok(JsValue::null());
    };
    callable.call(&JsValue::undefined(), &[argument], context)
}
