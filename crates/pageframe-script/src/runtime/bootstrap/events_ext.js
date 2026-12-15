    {
        const BaseEvent = globalThis.__pageframe_base_event;
        delete globalThis.__pageframe_base_event;
        const constructError = (name, args) => {
            if (args.length === 0) {
                return new TypeError("Failed to construct '" + name + "': 1 argument required, but only 0 present.");
            }
            return null;
        };
        const readonly = (target, values) => {
            for (const [key, value] of Object.entries(values)) {
                Object.defineProperty(target, key, { value, writable: false, enumerable: true, configurable: true });
            }
        };
        const dictionary = (init) => (init === undefined || init === null ? {} : Object(init));
        const subclass = (name, parent, defaults) => {
            const cls = {
                [name]: class extends parent {
                    constructor(type, init) {
                        const missing = constructError(name, arguments);
                        if (missing) throw missing;
                        super(type, init);
                        const options = dictionary(init);
                        const values = {};
                        for (const [key, fallback] of Object.entries(defaults)) {
                            values[key] = options[key] === undefined ? fallback : options[key];
                        }
                        readonly(this, values);
                    }
                },
            }[name];
            if (!Object.hasOwn(globalThis, name)) {
                globalThis[name] = cls;
            }
            return cls;
        };

        const modifiers = { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false };
        const UIEvent = subclass("UIEvent", BaseEvent, { view: null, detail: 0, which: 0 });
        const MouseEvent = subclass("MouseEvent", UIEvent, {
            ...modifiers,
            screenX: 0, screenY: 0, clientX: 0, clientY: 0, button: 0, buttons: 0,
            relatedTarget: null, movementX: 0, movementY: 0,
        });
        for (const [alias, source] of [["x", "clientX"], ["y", "clientY"], ["pageX", "clientX"], ["pageY", "clientY"], ["offsetX", "clientX"], ["offsetY", "clientY"]]) {
            Object.defineProperty(MouseEvent.prototype, alias, {
                configurable: true,
                get() { return this[source]; },
            });
        }
        Object.defineProperty(MouseEvent.prototype, "getModifierState", {
            configurable: true,
            writable: true,
            value(key) {
                return { Control: this.ctrlKey, Shift: this.shiftKey, Alt: this.altKey, Meta: this.metaKey }[key] === true;
            },
        });
        const PointerEvent = subclass("PointerEvent", MouseEvent, {
            pointerId: 0, width: 1, height: 1, pressure: 0, tangentialPressure: 0,
            tiltX: 0, tiltY: 0, twist: 0, altitudeAngle: Math.PI / 2, azimuthAngle: 0,
            pointerType: "", isPrimary: false,
        });
        PointerEvent.prototype.getCoalescedEvents = function () { return []; };
        PointerEvent.prototype.getPredictedEvents = function () { return []; };
        const WheelEvent = subclass("WheelEvent", MouseEvent, { deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0 });
        Object.assign(WheelEvent, { DOM_DELTA_PIXEL: 0, DOM_DELTA_LINE: 1, DOM_DELTA_PAGE: 2 });
        const KeyboardEvent = subclass("KeyboardEvent", UIEvent, {
            ...modifiers, key: "", code: "", location: 0, repeat: false, isComposing: false,
            charCode: 0, keyCode: 0,
        });
        KeyboardEvent.prototype.getModifierState = MouseEvent.prototype.getModifierState;
        subclass("InputEvent", UIEvent, { data: null, inputType: "", isComposing: false, dataTransfer: null });
        subclass("FocusEvent", UIEvent, { relatedTarget: null });
        subclass("CompositionEvent", UIEvent, { data: "" });
        subclass("TouchEvent", UIEvent, { ...modifiers, touches: [], targetTouches: [], changedTouches: [] });
        const CustomEvent = subclass("CustomEvent", BaseEvent, { detail: null });
        CustomEvent.prototype.initCustomEvent = function (type, bubbles, cancelable, detail) {
            this.initEvent(type, bubbles, cancelable);
            readonly(this, { detail: detail === undefined ? null : detail });
        };
        subclass("MessageEvent", BaseEvent, { data: null, origin: "", lastEventId: "", source: null, ports: [] });
        subclass("ErrorEvent", BaseEvent, { message: "", filename: "", lineno: 0, colno: 0, error: undefined });
        subclass("HashChangeEvent", BaseEvent, { oldURL: "", newURL: "" });
        subclass("PopStateEvent", BaseEvent, { state: null, hasUAVisualTransition: false });
        subclass("PageTransitionEvent", BaseEvent, { persisted: false });
        subclass("ProgressEvent", BaseEvent, { lengthComputable: false, loaded: 0, total: 0 });
        subclass("MediaQueryListEvent", BaseEvent, { media: "", matches: false });
        subclass("PromiseRejectionEvent", BaseEvent, { promise: undefined, reason: undefined });
        subclass("SubmitEvent", BaseEvent, { submitter: null });
        subclass("ToggleEvent", BaseEvent, { oldState: "", newState: "" });
        subclass("DragEvent", MouseEvent, { dataTransfer: null });
        subclass("AnimationEvent", BaseEvent, { animationName: "", elapsedTime: 0, pseudoElement: "" });
        subclass("TransitionEvent", BaseEvent, { propertyName: "", elapsedTime: 0, pseudoElement: "" });
    }
