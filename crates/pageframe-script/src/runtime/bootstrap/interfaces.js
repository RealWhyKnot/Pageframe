    // DOM interface objects (`Node`, `Element`, ...) wired up to the native
    // wrapper prototypes so that constants and `instanceof` checks work.
    const makeInterface = (name, proto) => {
        const iface = function () {
            throw new TypeError("Illegal constructor");
        };
        Object.defineProperty(iface, "name", { value: name, configurable: true });
        iface.prototype = proto;
        Object.defineProperty(proto, "constructor", {
            value: iface,
            writable: true,
            configurable: true,
        });
        return iface;
    };

    const documentProto = Object.getPrototypeOf(document);
    const nodeProto = Object.getPrototypeOf(documentProto);
    globalThis.Node = makeInterface("Node", nodeProto);
    globalThis.Document = makeInterface("Document", documentProto);
    globalThis.HTMLDocument = globalThis.Document;

    // Stub constructors for interfaces referenced by `instanceof` probes
    // (e.g. React probes `x instanceof HTMLInputElement`); without them such
    // probes throw "right-hand side of 'instanceof' is not an object". All
    // pageframe-script elements share a single prototype, so tag-specific
    // interfaces cannot be truthfully modelled: these always answer false.
    // `Window`: the global object's interface (`window instanceof Window`).
    // Feature-detection code (and WPT's idlharness) uses `'Window' in self`
    // to tell a window global from a worker or ShadowRealm global.
    if (typeof globalThis.Window === "undefined") {
        const windowProto = Object.create(Object.getPrototypeOf(globalThis));
        Object.setPrototypeOf(globalThis, windowProto);
        globalThis.Window = makeInterface("Window", windowProto);
    }

    const elementProto = globalThis.__pageframe_element_proto
        ?? (document.documentElement ? Object.getPrototypeOf(document.documentElement) : null);
    const characterDataProto = globalThis.__pageframe_character_data_proto ?? null;
    delete globalThis.__pageframe_element_proto;
    delete globalThis.__pageframe_character_data_proto;

    if (characterDataProto && typeof globalThis.CharacterData === "undefined") {
        globalThis.CharacterData = makeInterface("CharacterData", characterDataProto);
    }

    for (const name of [
        "EventTarget", "CharacterData", "Text", "Comment", "DocumentFragment",
        "Event", "CustomEvent", "UIEvent", "MouseEvent", "PointerEvent",
        "KeyboardEvent", "InputEvent", "FocusEvent",
    ]) {
        if (typeof globalThis[name] === "undefined") {
            globalThis[name] = makeInterface(name, {});
        }
    }
    if (elementProto) {
        globalThis.Element = makeInterface("Element", elementProto);
        globalThis.HTMLElement = globalThis.Element;

        // `classList` (DOMTokenList), backed by the `class` attribute and cached per element
        const tokenListOwner = new WeakMap();
        const classListCache = new WeakMap();
        const readClasses = (el) =>
            (el.getAttribute("class") || "").split(/\s+/).filter(Boolean);
        const writeClasses = (el, list) => el.setAttribute("class", list.join(" "));
        const tokenListProto = {
            add(...names) {
                const el = tokenListOwner.get(this);
                const list = readClasses(el);
                let changed = false;
                for (const name of names) {
                    const token = String(name);
                    if (!list.includes(token)) {
                        list.push(token);
                        changed = true;
                    }
                }
                if (changed) writeClasses(el, list);
            },
            remove(...names) {
                const el = tokenListOwner.get(this);
                const removed = names.map(String);
                const list = readClasses(el);
                const next = list.filter((name) => !removed.includes(name));
                if (next.length !== list.length) writeClasses(el, next);
            },
            toggle(name, force) {
                const el = tokenListOwner.get(this);
                const token = String(name);
                const list = readClasses(el);
                const has = list.includes(token);
                const shouldHave = force !== undefined ? Boolean(force) : !has;
                if (shouldHave && !has) {
                    list.push(token);
                    writeClasses(el, list);
                } else if (!shouldHave && has) {
                    list.splice(list.indexOf(token), 1);
                    writeClasses(el, list);
                }
                return shouldHave;
            },
            replace(oldToken, newToken) {
                const el = tokenListOwner.get(this);
                const from = String(oldToken);
                const to = String(newToken);
                const list = readClasses(el);
                const idx = list.indexOf(from);
                if (idx === -1) return false;
                const existing = list.indexOf(to);
                if (existing === -1) {
                    list[idx] = to;
                } else if (existing !== idx) {
                    list.splice(idx, 1);
                }
                writeClasses(el, list);
                return true;
            },
            contains(name) {
                return readClasses(tokenListOwner.get(this)).includes(String(name));
            },
            item(index) {
                return readClasses(tokenListOwner.get(this))[index] ?? null;
            },
            get length() {
                return readClasses(tokenListOwner.get(this)).length;
            },
            get value() {
                return tokenListOwner.get(this).getAttribute("class") || "";
            },
            set value(val) {
                tokenListOwner.get(this).setAttribute("class", String(val));
            },
            toString() {
                return tokenListOwner.get(this).getAttribute("class") || "";
            },
            forEach(callback, thisArg) {
                readClasses(tokenListOwner.get(this)).forEach(callback, thisArg);
            },
            [Symbol.iterator]() {
                return readClasses(tokenListOwner.get(this))[Symbol.iterator]();
            },
        };
        Object.defineProperty(elementProto, "classList", {
            configurable: true,
            get() {
                let list = classListCache.get(this);
                if (!list) {
                    list = Object.create(tokenListProto);
                    tokenListOwner.set(list, this);
                    classListCache.set(this, list);
                }
                return list;
            },
        });

        // `dataset` (DOMStringMap), backed by `data-*` attributes and cached per element
        const datasetCache = new WeakMap();
        const toDataAttr = (prop) =>
            "data-" + prop.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());
        Object.defineProperty(elementProto, "dataset", {
            configurable: true,
            get() {
                let map = datasetCache.get(this);
                if (!map) {
                    const el = this;
                    map = new Proxy(Object.create(null), {
                        get(_, prop) {
                            if (typeof prop !== "string") return undefined;
                            const value = el.getAttribute(toDataAttr(prop));
                            return value === null ? undefined : value;
                        },
                        set(_, prop, value) {
                            if (typeof prop === "string") el.setAttribute(toDataAttr(prop), String(value));
                            return true;
                        },
                        has(_, prop) {
                            return typeof prop === "string" && el.getAttribute(toDataAttr(prop)) !== null;
                        },
                        deleteProperty(_, prop) {
                            if (typeof prop === "string") el.removeAttribute(toDataAttr(prop));
                            return true;
                        },
                    });
                    datasetCache.set(this, map);
                }
                return map;
            },
        });
    }
