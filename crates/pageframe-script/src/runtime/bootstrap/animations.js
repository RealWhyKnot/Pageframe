    class AnimationTimeline {
        constructor() {
            if (new.target === AnimationTimeline) throw new TypeError("Illegal constructor");
        }
        get currentTime() { return nowNative(); }
        get duration() { return null; }
    }

    class DocumentTimeline extends AnimationTimeline {
        #origin;
        constructor(options) {
            super();
            this.#origin = options?.originTime === undefined ? 0 : finiteNumber(options.originTime, "originTime", "construct 'DocumentTimeline'");
        }
        get currentTime() { return nowNative() - this.#origin; }
    }

    const documentTimeline = new DocumentTimeline();

    class AnimationPlaybackEvent extends Event {
        #currentTime;
        #timelineTime;
        constructor(type, init) {
            super(type, init);
            this.#currentTime = init?.currentTime ?? null;
            this.#timelineTime = init?.timelineTime ?? null;
        }
        get currentTime() { return this.#currentTime; }
        get timelineTime() { return this.#timelineTime; }
    }

    class KeyframeEffect {
        constructor(target, keyframes, options) {
            const context = "construct 'KeyframeEffect'";
            if (target instanceof KeyframeEffect && arguments.length === 1) {
                const source = effectData(target);
                effects.set(this, { ...source, timing: { ...source.timing }, animation: null });
                return;
            }
            if (target !== null && target !== undefined && !isElement(target)) {
                throw fail(context, "parameter 1 is not of type 'Element'.");
            }
            const timing = readTiming(options, context);
            const composite = options !== null && typeof options === "object" && options.composite !== undefined
                ? enumValue(options.composite, COMPOSITES, "CompositeOperation", context)
                : "replace";
            const { frames, offsets } = processKeyframes(keyframes, context);
            effects.set(this, { target: target ?? null, frames, offsets, timing, composite, animation: null });
        }

        get target() { return effectData(this).target; }
        set target(value) {
            if (value !== null && !isElement(value)) throw new TypeError("Failed to set the 'target' property on 'KeyframeEffect': The provided value is not of type 'Element'.");
            const data = effectData(this);
            data.target = value;
            if (data.animation) rebuild(data.animation);
        }

        get pseudoElement() { return null; }
        get iterationComposite() { return "replace"; }

        get composite() { return effectData(this).composite; }
        set composite(value) {
            const data = effectData(this);
            data.composite = enumValue(value, COMPOSITES, "CompositeOperation", "set the 'composite' property on 'KeyframeEffect'");
            if (data.animation) rebuild(data.animation);
        }

        getKeyframes() {
            const data = effectData(this);
            return data.frames.map((frame, index) => {
                const out = { offset: frame.offset, computedOffset: data.offsets[index], easing: frame.easing, composite: frame.composite };
                for (const [js, , value] of frame.props) out[js] = value;
                return out;
            });
        }

        setKeyframes(keyframes) {
            const data = effectData(this);
            const { frames, offsets } = processKeyframes(keyframes, "execute 'setKeyframes' on 'KeyframeEffect'");
            data.frames = frames;
            data.offsets = offsets;
            if (data.animation) rebuild(data.animation);
        }

        getTiming() {
            return { ...effectData(this).timing };
        }

        getComputedTiming() {
            const data = effectData(this);
            const timing = data.timing;
            const computed = data.animation
                ? snapshot(data.animation).timing
                : computeNative(timingArray(timing), null, false);
            return {
                delay: timing.delay,
                endDelay: timing.endDelay,
                fill: timing.fill === "auto" ? "none" : timing.fill,
                iterationStart: timing.iterationStart,
                iterations: timing.iterations,
                duration: timing.duration === "auto" ? 0 : timing.duration,
                direction: timing.direction,
                easing: timing.easing,
                endTime: computed[0],
                activeDuration: computed[1],
                localTime: computed[2],
                progress: computed[3],
                currentIteration: computed[4],
            };
        }

        updateTiming(timing) {
            const data = effectData(this);
            data.timing = readTiming(timing ?? {}, "execute 'updateTiming' on 'AnimationEffect'", data.timing);
            if (data.animation) rebuild(data.animation);
        }
    }

    class Animation extends EventTarget {
        constructor(effect = null, timeline = undefined) {
            super();
            if (effect !== null && !(effect instanceof KeyframeEffect)) {
                throw fail("construct 'Animation'", "parameter 1 is not of type 'AnimationEffect'.");
            }
            const rec = {
                animation: this,
                id: null,
                effect: null,
                timeline: timeline === undefined ? documentTimeline : timeline,
                name: "",
                start: null,
                rate: 1,
                offlineFinished: false,
                finishFired: false,
                finished: null,
                resolveFinished: null,
                rejectFinished: null,
                ready: Promise.resolve(this),
                timer: null,
                handlers: {},
                replaceState: "active",
                persisted: false,
            };
            records.set(this, rec);
            freshFinished(rec);
            if (effect) attach(rec, effect);
        }

        get id() { return recordOf(this).name; }
        set id(value) { recordOf(this).name = String(value); }

        get effect() { return recordOf(this).effect; }
        set effect(value) {
            if (value !== null && !(value instanceof KeyframeEffect)) {
                throw new TypeError("Failed to set the 'effect' property on 'Animation': The provided value is not of type 'AnimationEffect'.");
            }
            const rec = recordOf(this);
            if (rec.effect === value) return;
            if (rec.effect) effectData(rec.effect).animation = null;
            rec.effect = null;
            if (value) attach(rec, value);
            rebuild(rec);
        }

        get timeline() { return recordOf(this).timeline; }
        set timeline(value) { recordOf(this).timeline = value; }

        get playState() { return snapshot(recordOf(this)).playState; }
        get pending() { return false; }
        get replaceState() { return recordOf(this).replaceState; }
        get ready() { return recordOf(this).ready; }
        get finished() { return recordOf(this).finished; }

        get startTime() { return snapshot(recordOf(this)).startTime; }
        set startTime(value) {
            const rec = recordOf(this);
            const start = value === null || value === undefined ? null : Number(value);
            if (start === null && snapshot(rec).playState === "idle") return;
            run(rec, "start", start);
        }

        get currentTime() { return snapshot(recordOf(this)).currentTime; }
        set currentTime(value) {
            const rec = recordOf(this);
            if (value === null || value === undefined) {
                if (snapshot(rec).currentTime !== null) {
                    throw new TypeError("Failed to set the 'currentTime' property on 'Animation': currentTime may not be changed from resolved to unresolved");
                }
                return;
            }
            run(rec, "current", Number(value));
        }

        get playbackRate() { return snapshot(recordOf(this)).rate; }
        set playbackRate(value) { this.updatePlaybackRate(finiteRate(value)); }

        updatePlaybackRate(value) {
            const rec = recordOf(this);
            const rate = finiteRate(value);
            if (snapshot(rec).playState === "idle") {
                rec.rate = rate;
                return;
            }
            run(rec, "rate", rate);
        }

        play() { run(recordOf(this), "play"); }
        pause() { run(recordOf(this), "pause"); }
        finish() { run(recordOf(this), "finish"); }
        reverse() { run(recordOf(this), "reverse"); }

        cancel() {
            const rec = recordOf(this);
            const state = snapshot(rec);
            if (state.playState === "idle") return;
            dropEntry(rec);
            rec.offlineFinished = false;
            if (rec.timer !== null) {
                clearTimeout(rec.timer);
                rec.timer = null;
            }
            if (!rec.finishFired) {
                rec.rejectFinished(new DOMException("The user aborted a request.", "AbortError"));
            }
            freshFinished(rec);
            fire(rec, "cancel", null);
        }

        persist() {
            const rec = recordOf(this);
            rec.persisted = true;
            rec.replaceState = "persisted";
            if (rec.id !== null) commandNative(rec.id, "persist", null);
        }

        commitStyles() {
            const rec = recordOf(this);
            const target = rec.effect ? effectData(rec.effect).target : null;
            if (!target) {
                throw new DOMException("Failed to execute 'commitStyles' on 'Animation': Target element is not an element.", "InvalidModificationError");
            }
            const computed = getComputedStyle(target);
            const names = new Set();
            for (const frame of effectData(rec.effect).frames) {
                for (const [, css] of frame.props) names.add(css);
            }
            for (const name of names) target.style.setProperty(name, computed.getPropertyValue(name));
        }
    }

    for (const type of ["finish", "cancel", "remove"]) {
        Object.defineProperty(Animation.prototype, "on" + type, {
            get() { return recordOf(this).handlers[type] ?? null; },
            set(value) {
                const rec = recordOf(this);
                rec.handlers[type] = typeof value === "function" || (typeof value === "object" && value !== null) ? value : null;
            },
            configurable: true,
            enumerable: true,
        });
    }

    const animationsFor = (scope, subtree) => {
        drain();
        const found = [];
        for (const id of listNative(scope, subtree)) {
            const rec = live.get(id);
            if (rec) found.push(rec.animation);
        }
        return found;
    };

    const canInstallProto = globalThis.__pageframe_can_install_proto;
    const install = (proto, name, value) => {
        if (!canInstallProto || canInstallProto(proto, name)) {
            Object.defineProperty(proto, name, { value, writable: true, configurable: true });
        }
    };

    if (elementProto) {
        install(elementProto, "animate", function animate(keyframes, options) {
            const effect = new KeyframeEffect(this, keyframes, options);
            const animation = new Animation(effect, documentTimeline);
            if (options !== null && typeof options === "object" && options.id !== undefined) {
                animation.id = options.id;
            }
            animation.play();
            return animation;
        });
        install(elementProto, "getAnimations", function getAnimations(options) {
            return animationsFor(this, options?.subtree === true);
        });
    }

    const documentProto = Object.getPrototypeOf(document);
    install(documentProto, "getAnimations", function getAnimations() {
        return animationsFor(null, false);
    });
    if (!canInstallProto || canInstallProto(documentProto, "timeline")) {
        Object.defineProperty(documentProto, "timeline", {
            get() { return documentTimeline; },
            configurable: true,
            enumerable: true,
        });
    }

    for (const [name, value] of [
        ["AnimationTimeline", AnimationTimeline],
        ["DocumentTimeline", DocumentTimeline],
        ["AnimationPlaybackEvent", AnimationPlaybackEvent],
        ["KeyframeEffect", KeyframeEffect],
        ["Animation", Animation],
    ]) {
        Object.defineProperty(globalThis, name, { value, writable: true, configurable: true });
    }
