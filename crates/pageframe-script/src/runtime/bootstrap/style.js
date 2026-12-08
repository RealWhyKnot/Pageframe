    const styleProto = globalThis.__pageframe_style_proto ?? null;
    const computedStyleProto = globalThis.__pageframe_computed_style_proto ?? null;
    const installStyleAccessors = __pageframe_install_style_accessors;
    const cssPropertySupported = __pageframe_css_property_supported;
    delete globalThis.__pageframe_style_proto;
    delete globalThis.__pageframe_computed_style_proto;
    delete globalThis.__pageframe_install_style_accessors;
    delete globalThis.__pageframe_css_property_supported;

    if (styleProto) {
        const CSSStyleDeclaration = function CSSStyleDeclaration() {
            throw new TypeError("Illegal constructor");
        };
        CSSStyleDeclaration.prototype = styleProto;
        Object.defineProperty(styleProto, "constructor", {
            value: CSSStyleDeclaration,
            writable: true,
            configurable: true,
        });
        Object.defineProperty(CSSStyleDeclaration, Symbol.hasInstance, {
            value: (value) => {
                if (typeof value !== "object" || value === null) return false;
                return styleProto.isPrototypeOf(value)
                    || (computedStyleProto !== null && computedStyleProto.isPrototypeOf(value));
            },
            configurable: true,
        });
        if (!Object.hasOwn(globalThis, "CSSStyleDeclaration")) {
            globalThis.CSSStyleDeclaration = CSSStyleDeclaration;
        }
    }

    // A Proxy wrapper for CSSStyleDeclaration objects which maps camelCase
    // property access (e.g. `style.gridTemplateColumns`) onto
    // `getPropertyValue`/`setProperty` calls with kebab-case property names.
    const KEBAB_OVERRIDES = { cssFloat: "float" };
    const kebabCache = new Map();
    const toKebab = (prop) => {
        const cached = kebabCache.get(prop);
        if (cached !== undefined) return cached;
        const override = KEBAB_OVERRIDES[prop];
        let kebab = override || prop.replace(/[A-Z]/g, (ch) => "-" + ch.toLowerCase());
        // Vendor-prefixed IDL attributes (webkitTransform, msFlex, mozUserSelect)
        // map to dashed prefixes (-webkit-transform, ...) per CSSOM. Uppercase
        // first letters (MozUserSelect) already gain the leading dash above.
        if (!override && /^(webkit|moz|ms)-/.test(kebab)) kebab = "-" + kebab;
        if (kebabCache.size >= 1024) kebabCache.clear();
        kebabCache.set(prop, kebab);
        return kebab;
    };
    // camelCase (`gridTemplateColumns`) or kebab-case (`grid-template-columns`,
    // via indexed access) property names
    const isCssPropName = (prop) =>
        typeof prop === "string" && /^-?[a-zA-Z][a-zA-Z0-9-]*$/.test(prop);
    // Declarations exposing `length`/`item()` (e.g. `getComputedStyle()`) also
    // support indexed access (`style[0]`) and iteration.
    const isIndex = (prop) => typeof prop === "string" && /^\d+$/.test(prop);
    const isIndexed = (target) => typeof target.item === "function";
    const styleIterator = function* () {
        for (let i = 0; i < this.length; i++) yield this.item(i);
    };
    const stylePrototypes = new WeakSet();
    const installStyleProperties = (proto) => {
        if (stylePrototypes.has(proto)) return;
        installStyleAccessors(proto);
        stylePrototypes.add(proto);
    };
    globalThis.__pageframe_wrap_style = function (native) {
        installStyleProperties(Object.getPrototypeOf(native));
        return new Proxy(native, {
            get(target, prop) {
                if (isIndexed(target)) {
                    if (isIndex(prop)) {
                        return Number(prop) < target.length ? target.item(Number(prop)) : undefined;
                    }
                    if (prop === Symbol.iterator && !(prop in target)) {
                        return styleIterator.bind(target);
                    }
                }
                if (!(prop in target) && isCssPropName(prop)) {
                    return target.getPropertyValue(toKebab(prop));
                }
                const value = Reflect.get(target, prop, target);
                return typeof value === "function" ? value.bind(target) : value;
            },
            set(target, prop, value) {
                if (!(prop in target) && isCssPropName(prop)) {
                    target.setProperty(
                        toKebab(prop),
                        value === null || value === undefined ? "" : String(value)
                    );
                    return true;
                }
                return Reflect.set(target, prop, value, target);
            },
            // `'propertyName' in style` reports whether the engine supports the
            // property (used by WPT's computed-value test helpers)
            has(target, prop) {
                if (Reflect.has(target, prop)) return true;
                if (isIndexed(target)) {
                    if (isIndex(prop)) return Number(prop) < target.length;
                    if (prop === Symbol.iterator) return true;
                }
                return (
                    isCssPropName(prop) && cssPropertySupported(toKebab(prop))
                );
            },
            ownKeys(target) {
                const keys = [];
                if (isIndexed(target)) {
                    for (let i = 0; i < target.length; i++) keys.push(String(i));
                }
                for (const key of Reflect.ownKeys(target)) {
                    if (!keys.includes(key)) keys.push(key);
                }
                return keys;
            },
            getOwnPropertyDescriptor(target, prop) {
                if (isIndexed(target) && isIndex(prop) && Number(prop) < target.length) {
                    return {
                        value: target.item(Number(prop)),
                        enumerable: true,
                        configurable: true,
                        writable: false,
                    };
                }
                return Reflect.getOwnPropertyDescriptor(target, prop);
            },
        });
    };
