    const illegal = () => {
        throw new TypeError("Illegal constructor");
    };
    let constructing = false;
    const construct = (cls, init) => {
        constructing = true;
        try {
            const obj = new cls();
            init(obj);
            return obj;
        } finally {
            constructing = false;
        }
    };
    let readInternal, writeInternal;
    class InternalBase {
        constructor(target) {
            return target;
        }
    }
    class InternalSlot extends InternalBase {
        #slot;
        constructor(target, value) {
            super(target);
            this.#slot = value;
        }
        static {
            readInternal = (obj) => {
                if (
                    obj === null ||
                    (typeof obj !== "object" && typeof obj !== "function") ||
                    !(#slot in obj)
                ) {
                    return undefined;
                }
                return obj.#slot;
            };
            writeInternal = (obj, value) => {
                if (#slot in obj) {
                    obj.#slot = value;
                } else {
                    new InternalSlot(obj, value);
                }
            };
        }
    }
    const internals = {
        get: (obj) => readInternal(obj),
        set: (obj, value) => writeInternal(obj, value),
    };
    const data = (obj) => {
        const record = internals.get(obj);
        if (!record) throw new TypeError("Illegal invocation");
        return record;
    };

    const indexedProxy = (target) =>
        new Proxy(target, {
            get(target, prop) {
                if (typeof prop === "string" && /^\d+$/.test(prop)) {
                    const item = target.item(Number(prop));
                    return item === null ? undefined : item;
                }
                const value = Reflect.get(target, prop, target);
                return typeof value === "function" ? value.bind(target) : value;
            },
            set(target, prop, value) {
                return Reflect.set(target, prop, value, target);
            },
            has(target, prop) {
                if (typeof prop === "string" && /^\d+$/.test(prop)) {
                    return Number(prop) < target.length;
                }
                return Reflect.has(target, prop);
            },
            ownKeys(target) {
                const keys = [];
                for (let position = 0; position < target.length; position++) keys.push(String(position));
                return keys.concat(Reflect.ownKeys(target));
            },
            getOwnPropertyDescriptor(target, prop) {
                if (typeof prop === "string" && /^\d+$/.test(prop) && Number(prop) < target.length) {
                    return { value: target.item(Number(prop)), enumerable: true, configurable: true, writable: false };
                }
                return Reflect.getOwnPropertyDescriptor(target, prop);
            },
        });
    const defineIterable = (proto) => {
        proto[Symbol.iterator] = function* () {
            for (let position = 0; position < this.length; position++) yield this.item(position);
        };
        proto.forEach = function (callback, thisArg) {
            for (let position = 0; position < this.length; position++) callback.call(thisArg, this.item(position), position, this);
        };
    };

    class MediaList {
        constructor() {
            if (!constructing) illegal();
        }
        get mediaText() {
            return data(this).text;
        }
        get length() {
            return this.mediaText === "" ? 0 : this.mediaText.split(",").length;
        }
        item(index) {
            if (this.mediaText === "") return null;
            return this.mediaText.split(",").map((text) => text.trim())[index] ?? null;
        }
        toString() {
            return this.mediaText;
        }
    }
    defineIterable(MediaList.prototype);
    const makeMediaList = (text) =>
        indexedProxy(construct(MediaList, (media) => internals.set(media, { text })));

    class StyleSheet {
        constructor() {
            if (!constructing) illegal();
        }
        get type() {
            return "text/css";
        }
        get ownerNode() {
            const record = data(this);
            return record.constructed ? null : record.owner;
        }
        get href() {
            const record = data(this);
            if (record.constructed) return null;
            return record.owner.localName === "link" ? record.owner.getAttribute("href") : null;
        }
        get title() {
            const record = data(this);
            return record.constructed ? null : record.owner.getAttribute("title");
        }
        get media() {
            const record = data(this);
            if (record.constructed) return makeMediaList(__pageframe_sheet_media(record.owner));
            return makeMediaList(record.owner.getAttribute("media") || "");
        }
        get parentStyleSheet() {
            return null;
        }
        get ownerRule() {
            return null;
        }
        get disabled() {
            return __pageframe_sheet_disabled(data(this).owner);
        }
        set disabled(value) {
            __pageframe_sheet_set_disabled(data(this).owner, !!value);
        }
    }

    class RuleStyleDeclaration {
        constructor() {
            if (!constructing) illegal();
        }
        get cssText() {
            const record = data(this);
            return __pageframe_sheet_style_css_text(record.owner, record.path);
        }
        set cssText(value) {
            const record = data(this);
            __pageframe_sheet_style_set_css_text(record.owner, record.path, String(value));
            touchSheet(data(record.rule).sheet);
        }
        get length() {
            const record = data(this);
            return __pageframe_sheet_style_property_names(record.owner, record.path).length;
        }
        item(index) {
            const record = data(this);
            return __pageframe_sheet_style_property_names(record.owner, record.path)[index] ?? "";
        }
        getPropertyValue(name) {
            const record = data(this);
            return __pageframe_sheet_style_get(record.owner, record.path, String(name))[0];
        }
        getPropertyPriority(name) {
            const record = data(this);
            return __pageframe_sheet_style_get(record.owner, record.path, String(name))[1] ? "important" : "";
        }
        setProperty(name, value, priority) {
            const record = data(this);
            value = value === null || value === undefined ? "" : String(value);
            const important = String(priority ?? "").toLowerCase() === "important";
            __pageframe_sheet_style_set(record.owner, record.path, String(name), value, important);
            touchSheet(data(record.rule).sheet);
        }
        removeProperty(name) {
            const record = data(this);
            const removed = __pageframe_sheet_style_remove(record.owner, record.path, String(name));
            touchSheet(data(record.rule).sheet);
            return removed;
        }
        get parentRule() {
            return data(this).rule;
        }
    }
    defineIterable(RuleStyleDeclaration.prototype);
    const makeRuleStyle = (owner, path, rule) =>
        __pageframe_wrap_style(
            indexedProxy(
                construct(RuleStyleDeclaration, (style) => internals.set(style, { owner, path, rule }))
            )
        );

    class CSSRuleList {
        constructor() {
            if (!constructing) illegal();
        }
        get length() {
            const record = data(this);
            return Math.max(0, __pageframe_sheet_rule_count(record.owner, record.path));
        }
        item(index) {
            const record = data(this);
            index = Number(index);
            if (!(index >= 0 && index < this.length)) return null;
            return ruleAt(record.sheet, record.owner, record.path.concat(index), record.parentRule);
        }
    }
    defineIterable(CSSRuleList.prototype);
    const makeRuleList = (sheet, owner, path, parentRule) =>
        indexedProxy(
            construct(CSSRuleList, (list) => internals.set(list, { sheet, owner, path, parentRule }))
        );

    const mediaOptionText = (media) => {
        if (media === undefined || media === null) return "";
        return typeof media === "string" ? media : String(media.mediaText ?? media);
    };
    const notAllowed = (message) => new DOMException(message, "NotAllowedError");

    class CSSStyleSheet extends StyleSheet {
        constructor(options) {
            const internal = constructing;
            constructing = true;
            try {
                super();
            } finally {
                constructing = internal;
            }
            if (internal) return;
            const opts = options ?? {};
            const baseURL = opts.baseURL === undefined ? undefined : String(opts.baseURL);
            const id = __pageframe_sheet_construct(
                baseURL,
                mediaOptionText(opts.media),
                !!opts.disabled
            );
            internals.set(this, { owner: id, constructed: true });
        }
        replaceSync(text) {
            const record = data(this);
            if (!record.constructed) {
                throw notAllowed("Can't call replaceSync on non-constructed CSSStyleSheets.");
            }
            __pageframe_sheet_replace(record.owner, String(text));
            invalidateRules(this);
        }
        replace(text) {
            try {
                const record = data(this);
                if (!record.constructed) {
                    throw notAllowed("Can't call replace on non-constructed CSSStyleSheets.");
                }
                this.replaceSync(text);
                return Promise.resolve(this);
            } catch (err) {
                return Promise.reject(err);
            }
        }
        get cssRules() {
            const record = data(this);
            return record.rules || (record.rules = makeRuleList(this, record.owner, [], null));
        }
        get rules() {
            return this.cssRules;
        }
        insertRule(rule, index) {
            const record = data(this);
            index = index === undefined ? 0 : Number(index) >>> 0;
            const result = __pageframe_sheet_insert_rule(record.owner, [], String(rule), index);
            invalidateRules(this);
            return result;
        }
        deleteRule(index) {
            const record = data(this);
            __pageframe_sheet_delete_rule(record.owner, [], Number(index) >>> 0);
            invalidateRules(this);
        }
        addRule(selector, block, index) {
            const rule = (selector ?? "undefined") + " {" + (block ?? "undefined") + "}";
            this.insertRule(rule, index === undefined ? this.cssRules.length : index);
            return -1;
        }
        removeRule(index) {
            this.deleteRule(index ?? 0);
        }
    }

    class StyleSheetList {
        constructor() {
            if (!constructing) illegal();
        }
        get length() {
            return data(this).sheets.length;
        }
        item(index) {
            return data(this).sheets[index] ?? null;
        }
    }
    defineIterable(StyleSheetList.prototype);

    const sheets = new WeakMap();
    globalThis.__pageframe_sheet_for_node = (node) => {
        if (!__pageframe_node_has_stylesheet(node)) return null;
        let sheet = sheets.get(node);
        if (!sheet) {
            sheet = construct(CSSStyleSheet, (created) => internals.set(created, { owner: node }));
            sheets.set(node, sheet);
        }
        return sheet;
    };
    globalThis.__pageframe_style_sheets = () => {
        const list = __pageframe_stylesheet_owner_nodes().map(__pageframe_sheet_for_node);
        return indexedProxy(construct(StyleSheetList, (sheetList) => internals.set(sheetList, { sheets: list })));
    };

    const adopted = [];
    const adoptable = (sheet) => {
        if (!(sheet instanceof CSSStyleSheet)) {
            throw new TypeError("Failed to set 'adoptedStyleSheets': entry is not a CSSStyleSheet.");
        }
        if (!internals.get(sheet)?.constructed) {
            throw notAllowed("Can't adopt non-constructed stylesheets.");
        }
        return sheet;
    };
    const syncAdopted = () =>
        __pageframe_set_adopted_sheets(adopted.filter((sheet) => sheet !== undefined).map((sheet) => data(sheet).owner));
    const adoptedView = new Proxy(adopted, {
        set(target, prop, value) {
            if (typeof prop === "string" && /^\d+$/.test(prop)) adoptable(value);
            const ok = Reflect.set(target, prop, value);
            syncAdopted();
            return ok;
        },
        deleteProperty(target, prop) {
            const ok = Reflect.deleteProperty(target, prop);
            syncAdopted();
            return ok;
        },
    });
    globalThis.__pageframe_adopted_style_sheets = () => adoptedView;
    globalThis.__pageframe_set_adopted_style_sheets = (value) => {
        if (value === null || value === undefined || typeof value[Symbol.iterator] !== "function") {
            throw new TypeError("Failed to set 'adoptedStyleSheets': value is not iterable.");
        }
        const next = Array.from(value, adoptable);
        while (adopted.length > 0) adopted.pop();
        adopted.push(...next);
        syncAdopted();
    };

    if (!Object.hasOwn(globalThis, "StyleSheet")) globalThis.StyleSheet = StyleSheet;
    if (!Object.hasOwn(globalThis, "CSSStyleSheet")) globalThis.CSSStyleSheet = CSSStyleSheet;
    if (!Object.hasOwn(globalThis, "StyleSheetList")) globalThis.StyleSheetList = StyleSheetList;
    if (!Object.hasOwn(globalThis, "CSSRuleList")) globalThis.CSSRuleList = CSSRuleList;
    if (!Object.hasOwn(globalThis, "MediaList")) globalThis.MediaList = MediaList;
