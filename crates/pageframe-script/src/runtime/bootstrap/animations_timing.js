    const nowNative = __pageframe_anim_now;
    const easingValid = __pageframe_anim_easing;
    const keyframesNative = __pageframe_anim_keyframes;
    const computeNative = __pageframe_anim_compute;
    const createNative = __pageframe_anim_create;
    const commandNative = __pageframe_anim_command;
    const stateNative = __pageframe_anim_state;
    const cancelNative = __pageframe_anim_cancel;
    const listNative = __pageframe_anim_list;
    const droppedNative = __pageframe_anim_dropped;
    const elementProto = globalThis.__pageframe_anim_element_proto;
    for (const name of [
        "__pageframe_anim_now",
        "__pageframe_anim_easing",
        "__pageframe_anim_keyframes",
        "__pageframe_anim_compute",
        "__pageframe_anim_create",
        "__pageframe_anim_command",
        "__pageframe_anim_state",
        "__pageframe_anim_cancel",
        "__pageframe_anim_list",
        "__pageframe_anim_dropped",
        "__pageframe_anim_element_proto",
    ]) {
        delete globalThis[name];
    }

    const FILLS = ["none", "forwards", "backwards", "both", "auto"];
    const DIRECTIONS = ["normal", "reverse", "alternate", "alternate-reverse"];
    const COMPOSITES = ["replace", "add", "accumulate"];
    const KEYFRAME_COMPOSITES = ["replace", "add", "accumulate", "auto"];
    const RESERVED = new Set(["offset", "easing", "composite"]);
    const DEFAULT_TIMING = Object.freeze({
        delay: 0,
        endDelay: 0,
        fill: "auto",
        iterationStart: 0,
        iterations: 1,
        duration: "auto",
        direction: "normal",
        easing: "linear",
    });

    const effects = new WeakMap();
    const records = new WeakMap();
    const live = new Map();

    const fail = (context, message) => new TypeError("Failed to " + context + ": " + message);
    const finiteRate = (value) => {
        const rate = Number(value);
        if (!Number.isFinite(rate)) throw new TypeError("The provided double value is non-finite.");
        return rate;
    };

    const enumValue = (value, allowed, typeName, context) => {
        const text = String(value);
        if (!allowed.includes(text)) {
            throw fail(context, "The provided value '" + text + "' is not a valid enum value of type " + typeName + ".");
        }
        return text;
    };

    const finiteNumber = (value, name, context) => {
        const number = Number(value);
        if (!Number.isFinite(number)) throw fail(context, name + " must be a finite number.");
        return number;
    };

    const checkDuration = (value, context) => {
        if (typeof value === "string") {
            if (value === "auto") return value;
            throw fail(context, "duration must be non-negative or auto.");
        }
        const number = Number(value);
        if (Number.isNaN(number) || number < 0) throw fail(context, "duration must be non-negative or auto.");
        return number;
    };

    const checkEasing = (value, context) => {
        const text = String(value);
        if (!easingValid(text)) throw fail(context, "'" + text + "' is not a valid value for easing");
        return text;
    };

    function readTiming(options, context, base = DEFAULT_TIMING) {
        const timing = { ...base };
        if (options === undefined || options === null) return timing;
        if (typeof options !== "object") {
            timing.duration = checkDuration(Number(options), context);
            return timing;
        }
        if (options.delay !== undefined) timing.delay = finiteNumber(options.delay, "delay", context);
        if (options.endDelay !== undefined) timing.endDelay = finiteNumber(options.endDelay, "endDelay", context);
        if (options.fill !== undefined) timing.fill = enumValue(options.fill, FILLS, "FillMode", context);
        if (options.iterationStart !== undefined) {
            const start = Number(options.iterationStart);
            if (!Number.isFinite(start) || start < 0) throw fail(context, "iterationStart must be non-negative.");
            timing.iterationStart = start;
        }
        if (options.iterations !== undefined) {
            const iterations = Number(options.iterations);
            if (Number.isNaN(iterations) || iterations < 0) throw fail(context, "iterationCount must be non-negative.");
            timing.iterations = iterations;
        }
        if (options.duration !== undefined) timing.duration = checkDuration(options.duration, context);
        if (options.direction !== undefined) {
            timing.direction = enumValue(options.direction, DIRECTIONS, "PlaybackDirection", context);
        }
        if (options.easing !== undefined) timing.easing = checkEasing(options.easing, context);
        return timing;
    }

    const timingArray = (timing) => [
        timing.delay,
        timing.endDelay,
        timing.fill === "auto" ? "none" : timing.fill,
        timing.iterationStart,
        timing.iterations,
        timing.duration === "auto" ? 0 : timing.duration,
        timing.direction,
        timing.easing,
    ];

    const cssName = (name) => {
        if (name.startsWith("--")) return name;
        if (name === "cssFloat") return "float";
        if (name === "cssOffset") return "offset";
        const hyphenated = name.replace(/[A-Z]/g, (letter) => "-" + letter.toLowerCase());
        return hyphenated.startsWith("webkit-") ? "-" + hyphenated : hyphenated;
    };

    const propertyEntries = (source) => {
        const entries = [];
        for (const name of Object.keys(source)) {
            if (RESERVED.has(name) || name === "float") continue;
            if (name.includes("-") && !name.startsWith("--")) continue;
            entries.push([name, cssName(name), source[name]]);
        }
        return entries;
    };

    const keyframeComposite = (value, context) => (value === undefined || value === null
        ? "auto"
        : enumValue(value, KEYFRAME_COMPOSITES, "CompositeOperationOrAuto", context));

    function arrayFrames(list, context) {
        return Array.from(list, (raw) => {
            if (raw !== null && raw !== undefined && typeof raw !== "object") {
                throw fail(context, "Keyframes must be objects.");
            }
            const source = raw ?? {};
            let offset = null;
            if (source.offset !== undefined && source.offset !== null) {
                offset = finiteNumber(source.offset, "offset", context);
            }
            const easing = source.easing === undefined ? "linear" : String(source.easing);
            const composite = keyframeComposite(source.composite, context);
            const props = propertyEntries(source).map(([js, css, value]) => [js, css, String(value)]);
            return { offset, at: offset, easing, composite, props };
        });
    }

    const listOf = (value) => (Array.isArray(value) ? value : [value]);

    function indexedFrames(source, context) {
        const frames = [];
        for (const [js, css, raw] of propertyEntries(source)) {
            const values = listOf(raw).map(String);
            values.forEach((value, index) => {
                const at = values.length === 1 ? 1 : index / (values.length - 1);
                let frame = frames.find((candidate) => candidate.at === at);
                if (!frame) {
                    frame = { offset: null, at, easing: "linear", composite: "auto", props: [] };
                    frames.push(frame);
                }
                frame.props.push([js, css, value]);
            });
        }
        frames.sort((left, right) => left.at - right.at);
        if (source.offset !== undefined && source.offset !== null) {
            listOf(source.offset).forEach((value, index) => {
                if (index < frames.length && value !== null) {
                    frames[index].offset = finiteNumber(value, "offset", context);
                    frames[index].at = frames[index].offset;
                }
            });
        }
        if (source.easing !== undefined) {
            const easings = listOf(source.easing).map(String);
            if (easings.length > 0) frames.forEach((frame, index) => { frame.easing = easings[index % easings.length]; });
        }
        if (source.composite !== undefined) {
            const composites = listOf(source.composite).map((value) => keyframeComposite(value, context));
            if (composites.length > 0) {
                frames.forEach((frame, index) => { frame.composite = composites[index % composites.length]; });
            }
        }
        return frames;
    }

    const frameTuples = (frames) => frames.map((frame) => [
        frame.at,
        frame.easing,
        frame.props.map(([, css, value]) => css + ": " + value).join("; "),
    ]);

    function processKeyframes(input, context) {
        let frames = [];
        if (input !== null && input !== undefined) {
            if (typeof input !== "object") throw fail(context, "Keyframes must be an object or an array.");
            frames = typeof input[Symbol.iterator] === "function"
                ? arrayFrames(input, context)
                : indexedFrames(input, context);
        }
        let offsets;
        try {
            offsets = keyframesNative(frameTuples(frames));
        } catch (error) {
            throw fail(context, error.message);
        }
        return { frames, offsets };
    }

    const isElement = (value) => typeof value === "object" && value !== null && value.nodeType === 1;

    const effectData = (effect) => {
        const data = effects.get(effect);
        if (!data) throw new TypeError("Illegal invocation");
        return data;
    };

    const recordOf = (animation) => {
        const rec = records.get(animation);
        if (!rec) throw new TypeError("Illegal invocation");
        return rec;
    };

    const recordTiming = (rec) => timingArray(rec.effect ? effectData(rec.effect).timing : DEFAULT_TIMING);

    function freshFinished(rec) {
        rec.finished = new Promise((resolve, reject) => {
            rec.resolveFinished = resolve;
            rec.rejectFinished = reject;
        });
        rec.finished.catch(() => {});
        rec.finishFired = false;
    }

    function fire(rec, type, currentTime) {
        queueMicrotask(() => {
            const event = new AnimationPlaybackEvent(type, { currentTime, timelineTime: nowNative() });
            rec.animation.dispatchEvent(event);
        });
    }

    function drain() {
        if (live.size === 0) return;
        for (const id of droppedNative()) {
            const rec = live.get(id);
            if (!rec) continue;
            live.delete(id);
            rec.id = null;
            rec.offlineFinished = true;
            const timing = recordTiming(rec);
            const end = computeNative(timing, null, false)[0];
            const filling = computeNative(timing, rec.rate < 0 ? 0 : end, rec.rate < 0)[3] !== null;
            if (filling && !rec.persisted) {
                rec.replaceState = "removed";
                fire(rec, "remove", rec.rate < 0 ? 0 : end);
            }
        }
    }

    function offlineState(rec) {
        const timing = recordTiming(rec);
        const backwards = rec.rate < 0;
        if (!rec.offlineFinished) {
            return { playState: "idle", currentTime: null, startTime: null, rate: rec.rate, timing: computeNative(timing, null, backwards) };
        }
        const current = backwards ? 0 : computeNative(timing, null, false)[0];
        return { playState: "finished", currentTime: current, startTime: rec.start, rate: rec.rate, timing: computeNative(timing, current, backwards) };
    }

    function snapshot(rec) {
        drain();
        if (rec.id !== null) {
            const state = stateNative(rec.id);
            if (state !== null) {
                rec.start = state[2];
                rec.rate = state[3];
                return { playState: state[0], currentTime: state[1], startTime: state[2], rate: state[3], timing: state[5] };
            }
            live.delete(rec.id);
            rec.id = null;
            rec.offlineFinished = true;
        }
        return offlineState(rec);
    }

    function createEntry(rec, start, hold, rate) {
        const data = rec.effect ? effectData(rec.effect) : null;
        const id = createNative(
            data ? data.target : null,
            data ? frameTuples(data.frames) : [],
            recordTiming(rec),
            data ? data.composite : "replace",
            start,
            hold,
            rate,
        );
        rec.id = id;
        rec.offlineFinished = false;
        live.set(id, rec);
        if (rec.persisted) commandNative(id, "persist", null);
        return id;
    }

    function dropEntry(rec) {
        if (rec.id === null) return;
        cancelNative(rec.id);
        live.delete(rec.id);
        rec.id = null;
    }

    function schedule(rec, state) {
        const end = state.timing[0];
        const current = state.currentTime ?? 0;
        const remaining = state.rate > 0 ? (end - current) / state.rate : current / -state.rate;
        if (!Number.isFinite(remaining)) return;
        rec.timer = setTimeout(() => {
            rec.timer = null;
            settle(rec, snapshot(rec));
        }, Math.max(1, Math.ceil(remaining)));
    }

    function settle(rec, state) {
        if (rec.timer !== null) {
            clearTimeout(rec.timer);
            rec.timer = null;
        }
        if (state.playState === "finished") {
            if (!rec.finishFired) {
                rec.finishFired = true;
                rec.resolveFinished(rec.animation);
                fire(rec, "finish", state.currentTime);
            }
            return;
        }
        if (rec.finishFired) freshFinished(rec);
        if (state.playState === "running" && state.rate !== 0) schedule(rec, state);
    }

    function afterChange(rec) {
        const state = snapshot(rec);
        if (state.playState === "idle" && rec.id !== null) {
            dropEntry(rec);
            rec.offlineFinished = false;
        }
        settle(rec, state);
        return state;
    }

    function run(rec, command, value = null) {
        drain();
        if (rec.id === null) createEntry(rec, rec.offlineFinished ? rec.start : null, null, rec.rate);
        try {
            commandNative(rec.id, command, value);
        } finally {
            afterChange(rec);
        }
    }

    function rebuild(rec) {
        drain();
        if (rec.id === null) return;
        const state = stateNative(rec.id);
        dropEntry(rec);
        if (state === null) return;
        createEntry(rec, state[2], state[2] === null ? state[1] : null, state[3]);
        afterChange(rec);
    }

    function attach(rec, effect) {
        const data = effectData(effect);
        if (data.animation && data.animation !== rec) {
            const previous = data.animation;
            previous.effect = null;
            rebuild(previous);
        }
        data.animation = rec;
        rec.effect = effect;
    }
