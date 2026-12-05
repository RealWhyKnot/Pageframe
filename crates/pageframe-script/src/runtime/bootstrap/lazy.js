    {
        const nativeLoad = __pageframe_load_module;
        const registerCleanup = __pageframe_register_lazy_cleanup;
        delete globalThis.__pageframe_load_module;
        delete globalThis.__pageframe_register_lazy_cleanup;

        const cleanups = new Map();
        const addCleanup = (moduleName, fn) => {
            let list = cleanups.get(moduleName);
            if (!list) {
                list = [];
                cleanups.set(moduleName, list);
            }
            list.push(fn);
        };

        registerCleanup((moduleName) => {
            const list = cleanups.get(moduleName);
            if (!list) return;
            cleanups.delete(moduleName);
            for (const fn of list) fn();
        });

        // Place lazy global accessors two prototype hops above `globalThis`
        // (`globalThis -> Window.prototype -> lazyGlobalsProto -> Object.prototype`).
        // Boa 0.22 marks 2+-hop prototype lookups `NOT_CACHEABLE`, preventing
        // `GetNameGlobal` / `GetPropertyByName` from caching a stale accessor
        // slot under the post-load global shape after the getter replaces itself
        // with an own data property on `globalThis`.
        const windowProto = Object.getPrototypeOf(globalThis);
        const lazyGlobalsProto = Object.create(
            windowProto ? Object.getPrototypeOf(windowProto) : null,
        );
        if (windowProto) {
            Object.setPrototypeOf(windowProto, lazyGlobalsProto);
        }
        const lazyGlobalHost = windowProto ? lazyGlobalsProto : globalThis;

        const defineLazyGlobal = (name, moduleName) => {
            if (Object.hasOwn(globalThis, name) || Object.hasOwn(lazyGlobalHost, name)) return;
            const getter = function () {
                nativeLoad(moduleName);
                return globalThis[name];
            };
            const setter = function (value) {
                Object.defineProperty(globalThis, name, {
                    value,
                    writable: true,
                    enumerable: true,
                    configurable: true,
                });
            };
            Object.defineProperty(lazyGlobalHost, name, {
                get: getter,
                set: setter,
                enumerable: false,
                configurable: true,
            });
            addCleanup(moduleName, () => {
                const desc = Object.getOwnPropertyDescriptor(lazyGlobalHost, name);
                if (desc && desc.get === getter) {
                    delete lazyGlobalHost[name];
                }
            });
        };

        const defineLazyGlobalAccessor = (name, moduleName) => {
            if (Object.hasOwn(globalThis, name) || Object.hasOwn(lazyGlobalHost, name)) return;
            const getter = function () {
                nativeLoad(moduleName);
                return globalThis[name];
            };
            const setter = function (value) {
                nativeLoad(moduleName);
                globalThis[name] = value;
            };
            Object.defineProperty(lazyGlobalHost, name, {
                get: getter,
                set: setter,
                enumerable: false,
                configurable: true,
            });
            addCleanup(moduleName, () => {
                const desc = Object.getOwnPropertyDescriptor(lazyGlobalHost, name);
                if (desc && desc.get === getter) {
                    delete lazyGlobalHost[name];
                }
            });
        };

        const defineLazyGlobals = (moduleName, names) => {
            for (const name of names) defineLazyGlobal(name, moduleName);
        };

        const LAZY_TRAP = Symbol("pageframe.lazyTrap");
        const restoredPrevious = new WeakMap();
        const markRestoredPrevious = (target, prop) => {
            let set = restoredPrevious.get(target);
            if (!set) {
                set = new Set();
                restoredPrevious.set(target, set);
            }
            set.add(prop);
        };
        Object.defineProperty(globalThis, "__pageframe_can_install_proto", {
            value: (target, prop) => {
                const desc = Object.getOwnPropertyDescriptor(target, prop);
                return (
                    !desc ||
                    Boolean(desc.get?.[LAZY_TRAP] || desc.value?.[LAZY_TRAP]) ||
                    Boolean(restoredPrevious.get(target)?.has(prop))
                );
            },
            configurable: true,
        });

        const defineLazyProtoAccessor = (proto, prop, moduleName, writable) => {
            if (!proto) return;
            const previous = Object.getOwnPropertyDescriptor(proto, prop);
            const getter = function () {
                nativeLoad(moduleName);
                const current = Object.getOwnPropertyDescriptor(proto, prop);
                if (current && current.get === getter) return undefined;
                return this[prop];
            };
            getter[LAZY_TRAP] = true;
            const desc = {
                get: getter,
                enumerable: true,
                configurable: true,
            };
            if (writable) {
                const setter = function (value) {
                    nativeLoad(moduleName);
                    const current = Object.getOwnPropertyDescriptor(proto, prop);
                    if (current && current.set === setter) return;
                    this[prop] = value;
                };
                setter[LAZY_TRAP] = true;
                desc.set = setter;
            }
            Object.defineProperty(proto, prop, desc);
            if (previous) {
                addCleanup(moduleName, () => {
                    const current = Object.getOwnPropertyDescriptor(proto, prop);
                    if (current && current.get === getter) {
                        Object.defineProperty(proto, prop, previous);
                        markRestoredPrevious(proto, prop);
                    }
                });
            }
        };

        const defineLazyProtoGetter = (proto, prop, moduleName) => {
            defineLazyProtoAccessor(proto, prop, moduleName, false);
        };

        const defineLazyProtoMethod = (proto, prop, moduleName) => {
            if (!proto) return;
            const previous = Object.getOwnPropertyDescriptor(proto, prop);
            const trampoline = {
                [prop](...args) {
                    nativeLoad(moduleName);
                    if (proto[prop] === trampoline) return undefined;
                    return proto[prop].apply(this, args);
                },
            }[prop];
            trampoline[LAZY_TRAP] = true;
            Object.defineProperty(proto, prop, {
                value: trampoline,
                writable: true,
                enumerable: false,
                configurable: true,
            });
            if (previous) {
                addCleanup(moduleName, () => {
                    const desc = Object.getOwnPropertyDescriptor(proto, prop);
                    if (desc && desc.value === trampoline) {
                        Object.defineProperty(proto, prop, previous);
                        markRestoredPrevious(proto, prop);
                    }
                });
            }
        };

        const elementProto = globalThis.Element ? globalThis.Element.prototype : null;
        const documentProto = Object.getPrototypeOf(document);

        // 1. Geometry (geometry.js)
        defineLazyGlobals("geometry", [
            "DOMPointReadOnly", "DOMPoint",
            "DOMRectReadOnly", "DOMRect", "DOMRectList",
            "DOMQuad",
            "DOMMatrixReadOnly", "DOMMatrix",
            "SVGPoint", "SVGRect", "SVGMatrix", "WebKitCSSMatrix",
            "MessagePort", "MessageChannel",
        ]);
        defineLazyProtoMethod(elementProto, "getBoundingClientRect", "geometry");
        defineLazyProtoMethod(elementProto, "getClientRects", "geometry");

        // 2. Media (media.js + media::init)
        defineLazyGlobals("media", [
            "HTMLMediaElement", "HTMLAudioElement", "HTMLVideoElement",
            "Audio", "MediaError", "TimeRanges",
            "AudioContext", "webkitAudioContext", "BaseAudioContext",
            "AudioNode", "AudioDestinationNode", "GainNode",
            "MediaElementAudioSourceNode", "AudioParam",
        ]);

        // 3. Stylesheets & Fonts (stylesheets.js + fonts.js + stylesheet::register)
        defineLazyGlobals("stylesheets", [
            "StyleSheet", "CSSStyleSheet", "StyleSheetList",
            "CSSRuleList", "CSSRule", "MediaList",
            "CSSGroupingRule", "CSSConditionRule", "CSSStyleRule",
            "CSSNestedDeclarations", "CSSMediaRule", "CSSSupportsRule",
            "CSSContainerRule", "CSSMozDocumentRule", "CSSLayerBlockRule",
            "CSSLayerStatementRule", "CSSScopeRule", "CSSStartingStyleRule",
            "CSSPageRule", "CSSMarginRule", "CSSImportRule", "CSSNamespaceRule",
            "CSSFontFaceRule", "CSSFontFeatureValuesRule", "CSSFontPaletteValuesRule",
            "CSSCounterStyleRule", "CSSPropertyRule", "CSSPositionTryRule",
            "CSSViewTransitionRule", "CSSAppearanceBaseRule", "CSSCustomMediaRule",
            "CSSKeyframeRule", "CSSKeyframesRule",
        ]);
        defineLazyProtoGetter(documentProto, "fonts", "stylesheets");

        // 4. Canvas (canvas.js + canvas::init_lazy)
        defineLazyGlobals("canvas", [
            "CanvasRenderingContext2D", "CanvasGradient",
            "OffscreenCanvas", "OffscreenCanvasRenderingContext2D",
            "ImageData", "ImageBitmap",
        ]);
        defineLazyProtoMethod(elementProto, "toDataURL", "canvas");
        defineLazyProtoMethod(elementProto, "toBlob", "canvas");

        // 5. Network (url_search_params.js + fetch.js + event_source.js)
        defineLazyGlobals("network", [
            "URLSearchParams",
            "fetch", "Headers", "Response",
            "AbortController", "AbortSignal",
            "EventSource",
        ]);
        if (typeof globalThis.URL === "function") {
            defineLazyProtoGetter(globalThis.URL.prototype, "searchParams", "network");
        }

        // 6. Observers (observers.js + mutation_observer.js)
        defineLazyGlobals("observers", [
            "ResizeObserver", "ResizeObserverEntry",
            "IntersectionObserver", "IntersectionObserverEntry",
            "MutationObserver", "MutationRecord", "WebKitMutationObserver",
        ]);

        // 7. Web APIs (web_apis.js)
        defineLazyGlobals("web_apis", [
            "performance", "PerformanceEntry",
            "Storage", "localStorage", "sessionStorage",
            "MediaQueryList", "matchMedia",
            "crypto",
            "requestIdleCallback", "cancelIdleCallback",
            "Blob", "File", "FileReader",
            "Clipboard",
        ]);
        if (globalThis.navigator && typeof globalThis.navigator === "object") {
            defineLazyProtoGetter(globalThis.navigator, "clipboard", "web_apis");
        }

        // 8. Location & History (location.js)
        defineLazyGlobalAccessor("location", "location");
        defineLazyGlobals("location", ["Location", "history", "History"]);
        defineLazyProtoAccessor(documentProto, "location", "location", true);
        for (const prop of ["URL", "documentURI", "baseURI", "visibilityState", "hidden"]) {
            defineLazyProtoGetter(documentProto, prop, "location");
        }

        // 9. Style Proxy & CSSStyleDeclaration (style.js)
        defineLazyGlobals("style", ["CSSStyleDeclaration", "__pageframe_wrap_style"]);

        // 10. Extended Event subclasses (events_ext.js)
        defineLazyGlobals("events_ext", [
            "UIEvent", "MouseEvent", "PointerEvent", "WheelEvent",
            "KeyboardEvent", "InputEvent", "FocusEvent", "CompositionEvent",
            "TouchEvent", "CustomEvent", "MessageEvent", "ErrorEvent",
            "HashChangeEvent", "PopStateEvent", "PageTransitionEvent",
            "ProgressEvent", "MediaQueryListEvent", "PromiseRejectionEvent",
            "SubmitEvent", "ToggleEvent", "AnimationEvent", "TransitionEvent",
        ]);

        // 11. Elements (elements.js: Image, <dialog>, pointer capture, click)
        defineLazyGlobals("elements", ["Image"]);
        defineLazyProtoAccessor(elementProto, "open", "elements", true);
        defineLazyProtoAccessor(elementProto, "returnValue", "elements", true);
        for (const method of [
            "decode",
            "show", "showModal", "close", "requestClose",
            "setPointerCapture", "releasePointerCapture", "hasPointerCapture",
            "click",
        ]) {
            defineLazyProtoMethod(elementProto, method, "elements");
        }
    }
