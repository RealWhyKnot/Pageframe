//! Synchronous ES module loading, caching, and evaluation.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use boa_engine::builtins::promise::PromiseState;
use boa_engine::module::{Module, ModuleLoader, ModuleRequest, Referrer};
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::{
    Context, JsError, JsNativeError, JsResult, JsString, JsValue, NativeFunction, Source, js_string,
};
use url::Url;

use super::{ScriptRuntime, events::report_js_error};
use crate::fetch::{FetchError, ScriptFetcher, document_may_load};

/// A [`ModuleLoader`] which fetches ES module imports synchronously via the
/// document's [`ScriptFetcher`], resolving specifiers as URLs (relative to the
/// importing module, or to the document base URL).
pub(super) struct PageframeModuleLoader {
    fetcher: Rc<RefCell<Box<dyn ScriptFetcher>>>,
    base_url: Option<Url>,
    /// Modules already fetched and parsed, keyed by resolved URL. Serving
    /// repeat imports from here breaks import cycles (e.g. `a.js` importing
    /// `b.js` which imports `a.js`), which would otherwise load forever.
    modules: RefCell<HashMap<Url, Module>>,
}

impl PageframeModuleLoader {
    pub(super) fn new(fetcher: Rc<RefCell<Box<dyn ScriptFetcher>>>, base_url: Option<Url>) -> Self {
        Self {
            fetcher,
            base_url,
            modules: RefCell::new(HashMap::new()),
        }
    }

    fn resolve_specifier(&self, referrer: &Referrer, specifier: &str) -> Option<Url> {
        if let Ok(url) = Url::parse(specifier) {
            return Some(url);
        }
        let referrer_url = referrer
            .path()
            .and_then(|path| path.to_str())
            .and_then(|path| Url::parse(path).ok());
        let base = referrer_url.or_else(|| self.base_url.clone())?;
        base.join(specifier).ok()
    }

    fn get(&self, url: &Url) -> Option<Module> {
        self.modules.borrow().get(url).cloned()
    }

    fn insert(&self, url: Url, module: Module) {
        self.modules.borrow_mut().insert(url, module);
    }
    fn load_imported_module_sync(
        &self,
        referrer: &Referrer,
        request: &ModuleRequest,
        context: &RefCell<&mut Context>,
    ) -> JsResult<Module> {
        let specifier = request.specifier().to_std_string_escaped();
        let url = self
            .resolve_specifier(referrer, &specifier)
            .ok_or_else(|| {
                JsError::from(
                    JsNativeError::typ()
                        .with_message(format!("could not resolve module specifier {specifier:?}")),
                )
            })?;
        if let Some(module) = self.get(&url) {
            return Ok(module);
        }
        let result = if document_may_load(self.base_url.as_ref(), &url) {
            self.fetcher.borrow().fetch(&url)
        } else {
            Err(FetchError::Forbidden(url.clone()))
        };
        let code = result.map_err(|error| {
            JsError::from(
                JsNativeError::typ().with_message(format!("failed to fetch module {url}: {error}")),
            )
        })?;
        let source = Source::from_reader(code.as_bytes(), Some(Path::new(url.as_str())));
        let module = Module::parse(source, None, &mut context.borrow_mut())?;
        self.insert(url, module.clone());
        Ok(module)
    }
}

fn resolve_from_module(module_url: &Url, specifier: &str) -> Option<Url> {
    if let Ok(url) = Url::parse(specifier) {
        return Some(url);
    }
    let is_relative = ["/", "./", "../"]
        .iter()
        .any(|prefix| specifier.starts_with(prefix));
    if is_relative {
        module_url.join(specifier).ok()
    } else {
        None
    }
}

fn import_meta_resolve(
    _this: &JsValue,
    args: &[JsValue],
    module_url: &JsString,
    context: &mut Context,
) -> JsResult<JsValue> {
    let specifier = args
        .first()
        .cloned()
        .unwrap_or_default()
        .to_string(context)?
        .to_std_string_escaped();
    let resolved = Url::parse(&module_url.to_std_string_escaped())
        .ok()
        .and_then(|base| resolve_from_module(&base, &specifier));
    resolved.map_or_else(
        || {
            Err(JsNativeError::typ()
                .with_message(format!(
                    "Failed to resolve module specifier {specifier:?}: relative references \
                     must start with \"/\", \"./\" or \"../\""
                ))
                .into())
        },
        |url| Ok(JsValue::from(JsString::from(url.as_str()))),
    )
}

impl ModuleLoader for PageframeModuleLoader {
    fn load_imported_module(
        self: Rc<Self>,
        referrer: Referrer,
        request: ModuleRequest,
        context: &RefCell<&mut Context>,
    ) -> impl std::future::Future<Output = JsResult<Module>> {
        std::future::ready(self.load_imported_module_sync(&referrer, &request, context))
    }

    fn init_import_meta(
        self: Rc<Self>,
        import_meta: &JsObject,
        module: &Module,
        context: &mut Context,
    ) {
        let Some(url) = module.path().and_then(Path::to_str) else {
            return;
        };
        let url = JsString::from(url);
        let resolve = FunctionObjectBuilder::new(
            context.realm(),
            NativeFunction::from_copy_closure_with_captures(import_meta_resolve, url.clone()),
        )
        .name(js_string!("resolve"))
        .length(1)
        .build();
        let defined = import_meta
            .create_data_property_or_throw(js_string!("url"), url, context)
            .and_then(|_| {
                import_meta.create_data_property_or_throw(js_string!("resolve"), resolve, context)
            });
        if let Err(error) = defined {
            tracing::warn!(%error, "import.meta could not be initialized");
        }
    }
}

impl ScriptRuntime {
    /// Evaluate an ES module script: parse it, load its imports (via the module
    /// loader), then link and evaluate it. Uncaught errors are logged (but not
    /// propagated), matching [`eval`](Self::eval).
    pub(crate) fn eval_module(&mut self, code: &str, url: Option<&Url>) {
        let description = url.map_or("<inline module>", Url::as_str).to_string();
        let path = url.map(|url| Path::new(url.as_str()));
        let source = Source::from_reader(code.as_bytes(), path);

        let module = match Module::parse(source, None, &mut self.context) {
            Ok(module) => module,
            Err(error) => {
                report_js_error(&self.ctx, &mut self.context, &description, &error);
                return;
            }
        };
        // Register the module so that imports resolving to this URL (including
        // circular ones) reuse it rather than re-fetching
        if let Some(url) = url
            && self.module_loader.get(url).is_none()
        {
            self.module_loader.insert(url.clone(), module.clone());
        }

        let promise = module.load_link_evaluate(&mut self.context);
        self.run_jobs(&description);
        if let PromiseState::Rejected(reason) = promise.state() {
            report_js_error(
                &self.ctx,
                &mut self.context,
                &description,
                &JsError::from_opaque(reason),
            );
        }
    }
}
