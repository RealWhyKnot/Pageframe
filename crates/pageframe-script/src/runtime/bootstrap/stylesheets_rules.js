    const CSS_RULE_TYPES = {
        STYLE_RULE: 1,
        CHARSET_RULE: 2,
        IMPORT_RULE: 3,
        MEDIA_RULE: 4,
        FONT_FACE_RULE: 5,
        PAGE_RULE: 6,
        KEYFRAMES_RULE: 7,
        KEYFRAME_RULE: 8,
        MARGIN_RULE: 9,
        NAMESPACE_RULE: 10,
        COUNTER_STYLE_RULE: 11,
        SUPPORTS_RULE: 12,
        DOCUMENT_RULE: 13,
        FONT_FEATURE_VALUES_RULE: 14,
        VIEWPORT_RULE: 15,
        REGION_STYLE_RULE: 16,
    };

    class CSSRule {
        constructor() {
            if (!constructing) illegal();
        }
        get type() {
            return data(this).info().type;
        }
        get cssText() {
            return data(this).info().cssText;
        }
        set cssText(_) {}
        get parentRule() {
            return data(this).parentRule;
        }
        get parentStyleSheet() {
            return data(this).sheet;
        }
    }
    for (const [name, value] of Object.entries(CSS_RULE_TYPES)) {
        CSSRule[name] = value;
        CSSRule.prototype[name] = value;
    }

    const attrGetter = (name, convert) =>
        function () {
            const value = data(this).info().attrs[name];
            return convert ? convert(value) : value;
        };
    const defineAttrs = (cls, attrs) => {
        for (const [name, convert] of Object.entries(attrs)) {
            Object.defineProperty(cls.prototype, name, {
                get: attrGetter(name, convert),
                configurable: true,
                enumerable: true,
            });
        }
    };
    const cssRulesGetter = function () {
        const record = data(this);
        return record.rules || (record.rules = makeRuleList(record.sheet, record.owner, record.path, this));
    };
    const groupingMethods = {
        get cssRules() {
            return cssRulesGetter.call(this);
        },
        insertRule(rule, index) {
            const record = data(this);
            index = index === undefined ? 0 : Number(index) >>> 0;
            const result = __pageframe_sheet_insert_rule(record.owner, record.path, String(rule), index);
            record.sheet && invalidateRules(record.sheet);
            return result;
        },
        deleteRule(index) {
            const record = data(this);
            __pageframe_sheet_delete_rule(record.owner, record.path, Number(index) >>> 0);
            record.sheet && invalidateRules(record.sheet);
        },
    };
    const styleGetter = {
        get style() {
            const record = data(this);
            return record.style || (record.style = makeRuleStyle(record.owner, record.path, this));
        },
    };

    const ruleClasses = {};
    const defineRuleClass = (name, base, mixins, attrs) => {
        const cls = class extends base {
            constructor() {
                super();
            }
        };
        Object.defineProperty(cls, "name", { value: name, configurable: true });
        for (const mixin of mixins) {
            Object.defineProperties(cls.prototype, Object.getOwnPropertyDescriptors(mixin));
        }
        if (attrs) defineAttrs(cls, attrs);
        ruleClasses[name] = cls;
        if (!Object.hasOwn(globalThis, name)) globalThis[name] = cls;
        return cls;
    };
    const str = (value) => (value === undefined ? "" : value);
    const CSSGroupingRule = defineRuleClass("CSSGroupingRule", CSSRule, [groupingMethods]);
    const CSSConditionRule = defineRuleClass("CSSConditionRule", CSSGroupingRule, [], {
        conditionText: str,
    });
    defineRuleClass("CSSStyleRule", CSSGroupingRule, [styleGetter], { selectorText: str });
    Object.defineProperty(ruleClasses.CSSStyleRule.prototype, "selectorText", {
        get: attrGetter("selectorText", str),
        set(value) {
            const record = data(this);
            __pageframe_sheet_set_selector_text(record.owner, record.path, String(value));
            touchSheet(record.sheet);
        },
        configurable: true,
        enumerable: true,
    });
    defineRuleClass("CSSNestedDeclarations", CSSRule, [styleGetter]);
    defineRuleClass("CSSMediaRule", CSSConditionRule, [
        {
            get media() {
                return makeMediaList(this.conditionText);
            },
        },
    ]);
    defineRuleClass("CSSSupportsRule", CSSConditionRule, []);
    defineRuleClass("CSSContainerRule", CSSConditionRule, [], {
        containerName: str,
        containerQuery: str,
    });
    defineRuleClass("CSSMozDocumentRule", CSSConditionRule, []);
    defineRuleClass("CSSLayerBlockRule", CSSGroupingRule, [], { name: str });
    defineRuleClass("CSSLayerStatementRule", CSSRule, [], {
        nameList: (value) => (value ? value.split(",").map((text) => text.trim()) : []),
    });
    defineRuleClass("CSSScopeRule", CSSGroupingRule, []);
    defineRuleClass("CSSStartingStyleRule", CSSGroupingRule, []);
    defineRuleClass("CSSPageRule", CSSGroupingRule, [styleGetter], { selectorText: str });
    defineRuleClass("CSSMarginRule", CSSRule, [styleGetter], { name: str });
    defineRuleClass("CSSImportRule", CSSRule, [], {
        href: str,
        media: (value) => makeMediaList(str(value)),
        styleSheet: () => null,
        layerName: (value) => (value === undefined ? null : value),
        supportsText: (value) => (value === undefined ? null : value),
    });
    defineRuleClass("CSSNamespaceRule", CSSRule, [], { namespaceURI: str, prefix: str });
    defineRuleClass("CSSFontFaceRule", CSSRule, [styleGetter]);
    defineRuleClass("CSSFontFeatureValuesRule", CSSRule, [], { fontFamily: str });
    defineRuleClass("CSSFontPaletteValuesRule", CSSRule, [], {
        name: str,
        fontFamily: str,
        basePalette: str,
        overrideColors: str,
    });
    defineRuleClass("CSSCounterStyleRule", CSSRule, [], { name: str });
    defineRuleClass("CSSPropertyRule", CSSRule, [], {
        name: str,
        syntax: str,
        inherits: (value) => value === "true",
        initialValue: (value) => (value ? value : null),
    });
    defineRuleClass("CSSPositionTryRule", CSSRule, [styleGetter], { name: str });
    defineRuleClass("CSSViewTransitionRule", CSSRule, []);
    defineRuleClass("CSSAppearanceBaseRule", CSSGroupingRule, []);
    defineRuleClass("CSSCustomMediaRule", CSSRule, []);
    defineRuleClass("CSSKeyframeRule", CSSRule, [styleGetter], { keyText: str });
    defineRuleClass(
        "CSSKeyframesRule",
        CSSRule,
        [
            {
                get cssRules() {
                    return cssRulesGetter.call(this);
                },
                get length() {
                    return this.cssRules.length;
                },
                appendRule(rule) {
                    const record = data(this);
                    __pageframe_sheet_insert_rule(record.owner, record.path, String(rule), 0);
                    record.sheet && invalidateRules(record.sheet);
                },
                deleteRule(select) {
                    const index = findKeyframeIndex(this, select);
                    if (index === -1) return;
                    const record = data(this);
                    __pageframe_sheet_delete_rule(record.owner, record.path, index);
                    record.sheet && invalidateRules(record.sheet);
                },
                findRule(select) {
                    const index = findKeyframeIndex(this, select);
                    return index === -1 ? null : this.cssRules.item(index);
                },
            },
        ],
        { name: str }
    );
    const findKeyframeIndex = (keyframesRule, select) => {
        const normalise = (text) =>
            String(text)
                .split(",")
                .map((key) => key.trim().toLowerCase())
                .map((key) => (key === "from" ? "0%" : key === "to" ? "100%" : key))
                .join(", ");
        const wanted = normalise(select);
        const rules = keyframesRule.cssRules;
        for (let position = rules.length - 1; position >= 0; position--) {
            if (normalise(rules.item(position).keyText) === wanted) return position;
        }
        return -1;
    };

    const sheetGeneration = (sheet) => (sheet && internals.get(sheet)?.generation) || 0;
    const generation = (sheet) =>
        __pageframe_stylesheet_generation() + ":" + sheetGeneration(sheet);
    const touchSheet = (sheet) => {
        const record = sheet && internals.get(sheet);
        if (record) record.generation = (record.generation || 0) + 1;
    };
    const invalidateRules = (sheet) => {
        const record = sheet && internals.get(sheet);
        if (record) record.ruleCache = undefined;
        touchSheet(sheet);
    };
    const ruleAt = (sheet, owner, path, parentRule) => {
        const key = path.join("/");
        const sheetData = sheet && internals.get(sheet);
        let cache = sheetData && sheetData.ruleCache;
        if (cache && cache.generation !== generation(sheet)) {
            sheetData.ruleCache = undefined;
            cache = undefined;
        }
        if (cache && cache.has(key)) return cache.get(key);
        let info = __pageframe_sheet_rule_info(owner, path);
        if (info === null) return null;
        let infoGeneration = generation(sheet);
        const cls = ruleClasses[info.interface] || CSSRule;
        const rule = construct(cls, (created) =>
            internals.set(created, {
                sheet,
                owner,
                path,
                parentRule,
                info: () => {
                    const current = generation(sheet);
                    if (current !== infoGeneration) {
                        info = __pageframe_sheet_rule_info(owner, path) || info;
                        infoGeneration = current;
                    }
                    return info;
                },
            })
        );
        if (sheetData) {
            if (!cache) {
                cache = new Map();
                cache.generation = infoGeneration;
                sheetData.ruleCache = cache;
            }
            cache.set(key, rule);
        }
        return rule;
    };
    if (!Object.hasOwn(globalThis, "CSSRule")) globalThis.CSSRule = CSSRule;
