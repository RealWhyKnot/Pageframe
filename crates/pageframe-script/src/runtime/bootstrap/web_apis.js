    const BaseEventTarget = globalThis.__pageframe_base_event_target ?? globalThis.EventTarget;
    delete globalThis.__pageframe_base_event_target;
    const perfNow = __pageframe_performance_now;
    {
        const timeOrigin = Date.now() - perfNow();
        const entries = [];
        class PerformanceEntry {
            constructor(name, entryType, startTime, duration, detail) {
                Object.defineProperties(this, {
                    name: { value: name, enumerable: true },
                    entryType: { value: entryType, enumerable: true },
                    startTime: { value: startTime, enumerable: true },
                    duration: { value: duration, enumerable: true },
                    detail: { value: detail ?? null, enumerable: true },
                });
            }
            toJSON() {
                return { name: this.name, entryType: this.entryType, startTime: this.startTime, duration: this.duration };
            }
        }
        const markTime = (value) => {
            if (value === undefined) return undefined;
            if (typeof value === "number") return value;
            const mark = entries.findLast((entry) => entry.entryType === "mark" && entry.name === String(value));
            if (!mark) {
                throw new DOMException("Failed to execute 'measure' on 'Performance': The mark '" + value + "' does not exist.", "SyntaxError");
            }
            return mark.startTime;
        };
        const performance = {
            timeOrigin,
            now: () => perfNow(),
            mark(name, options) {
                const entry = new PerformanceEntry(String(name), "mark", options?.startTime ?? perfNow(), 0, options?.detail);
                entries.push(entry);
                return entry;
            },
            measure(name, startOrOptions, endMark) {
                const options = typeof startOrOptions === "object" && startOrOptions !== null ? startOrOptions : null;
                const start = markTime(options ? options.start : startOrOptions) ?? 0;
                const end = markTime(options ? options.end : endMark) ?? perfNow();
                const entry = new PerformanceEntry(String(name), "measure", start, end - start, options?.detail);
                entries.push(entry);
                return entry;
            },
            getEntries: () => entries.slice(),
            getEntriesByType: (type) => entries.filter((entry) => entry.entryType === type),
            getEntriesByName: (name, type) =>
                entries.filter((entry) => entry.name === name && (type === undefined || entry.entryType === type)),
            clearMarks(name) {
                for (let i = entries.length - 1; i >= 0; i--) {
                    if (entries[i].entryType === "mark" && (name === undefined || entries[i].name === name)) entries.splice(i, 1);
                }
            },
            clearMeasures(name) {
                for (let i = entries.length - 1; i >= 0; i--) {
                    if (entries[i].entryType === "measure" && (name === undefined || entries[i].name === name)) entries.splice(i, 1);
                }
            },
            toJSON() { return { timeOrigin }; },
        };
        if (!Object.hasOwn(globalThis, "PerformanceEntry")) globalThis.PerformanceEntry = PerformanceEntry;
        if (!Object.hasOwn(globalThis, "performance")) globalThis.performance = performance;
    }

    {
        const makeStorage = () => {
            const data = new Map();
            const api = {
                get length() { return data.size; },
                key(index) { return [...data.keys()][Number(index)] ?? null; },
                getItem(key) { return data.has(String(key)) ? data.get(String(key)) : null; },
                setItem(key, value) { data.set(String(key), String(value)); },
                removeItem(key) { data.delete(String(key)); },
                clear() { data.clear(); },
            };
            return new Proxy(api, {
                get(target, prop) {
                    if (typeof prop !== "string" || prop in target) return Reflect.get(target, prop);
                    return data.has(prop) ? data.get(prop) : undefined;
                },
                set(target, prop, value) {
                    if (typeof prop !== "string" || prop in target) return Reflect.set(target, prop, value);
                    data.set(prop, String(value));
                    return true;
                },
                has(target, prop) { return prop in target || data.has(prop); },
                deleteProperty(target, prop) {
                    if (typeof prop === "string") data.delete(prop);
                    return true;
                },
                ownKeys() { return [...data.keys()]; },
                getOwnPropertyDescriptor(target, prop) {
                    if (typeof prop === "string" && data.has(prop)) {
                        return { value: data.get(prop), writable: true, enumerable: true, configurable: true };
                    }
                    return undefined;
                },
            });
        };
        if (!Object.hasOwn(globalThis, "Storage")) {
            globalThis.Storage = function Storage() {
                throw new TypeError("Illegal constructor");
            };
        }
        if (!Object.hasOwn(globalThis, "localStorage")) globalThis.localStorage = makeStorage();
        if (!Object.hasOwn(globalThis, "sessionStorage")) globalThis.sessionStorage = makeStorage();
    }

    {
        const env = () => {
            const [width, height, resolution, dark] = __pageframe_media_env();
            return { width, height, resolution, dark };
        };
        const lengthPx = (text) => {
            const match = /^(-?[\d.]+)(px|em|rem)?$/.exec(text.trim());
            if (!match) return NaN;
            const value = Number(match[1]);
            return match[2] === "em" || match[2] === "rem" ? value * 16 : value;
        };
        const resolutionValue = (text) => {
            const match = /^([\d.]+)(dppx|x|dpi|dpcm)$/.exec(text.trim());
            if (!match) return NaN;
            const value = Number(match[1]);
            return { dppx: value, x: value, dpi: value / 96, dpcm: value * 2.54 / 96 }[match[2]];
        };
        const ratio = (text) => {
            const [a, b] = text.split("/").map((part) => Number(part.trim()));
            return b === undefined ? a : a / b;
        };
        const feature = (name, value, values) => {
            const compare = (actual, expected, prefix) =>
                prefix === "min" ? actual >= expected : prefix === "max" ? actual <= expected : actual === expected;
            const match = /^(min-|max-)?(.+)$/.exec(name);
            const prefix = match[1] ? match[1].slice(0, 3) : "";
            const base = match[2];
            switch (base) {
                case "width": return value === undefined ? values.width > 0 : compare(values.width, lengthPx(value), prefix);
                case "height": return value === undefined ? values.height > 0 : compare(values.height, lengthPx(value), prefix);
                case "aspect-ratio": return compare(values.width / values.height, ratio(value), prefix);
                case "resolution": return compare(values.resolution, resolutionValue(value), prefix);
                case "-webkit-device-pixel-ratio": return compare(values.resolution, Number(value), prefix);
                case "orientation": return value === (values.height >= values.width ? "portrait" : "landscape");
                case "prefers-color-scheme": return value === undefined || value === (values.dark ? "dark" : "light");
                case "prefers-reduced-motion":
                case "prefers-reduced-transparency":
                case "prefers-reduced-data":
                    return value === undefined ? false : value === "no-preference";
                case "prefers-contrast": return value === undefined ? false : value === "no-preference";
                case "forced-colors": return value === undefined ? false : value === "none";
                case "inverted-colors": return value === undefined ? false : value === "none";
                case "pointer":
                case "any-pointer":
                    return value === undefined || value === "fine";
                case "hover":
                case "any-hover":
                    return value === undefined || value === "hover";
                case "color": return value === undefined ? true : compare(8, Number(value), prefix);
                case "monochrome": return value === undefined ? false : compare(0, Number(value), prefix);
                case "display-mode": return value === "browser";
                case "scripting": return value === undefined || value === "enabled";
                case "update": return value === undefined || value === "fast";
                case "dynamic-range":
                case "video-dynamic-range":
                    return value === "standard";
                case "color-gamut": return value === "srgb";
                default: return null;
            }
        };
        const evaluateCondition = (text, values) => {
            const trimmed = text.trim();
            if (trimmed === "") return true;
            const parts = trimmed.split(/\s+and\s+/i);
            let typeOk = true;
            let negate = false;
            for (let index = 0; index < parts.length; index++) {
                let part = parts[index].trim();
                if (index === 0) {
                    const typed = /^(not\s+|only\s+)?(all|screen|print|speech|tty|tv|projection|handheld|braille|embossed|aural)\b\s*(.*)$/i.exec(part);
                    if (typed) {
                        negate = /^not/i.test(typed[1] ?? "");
                        const mediaType = typed[2].toLowerCase();
                        typeOk = mediaType === "all" || mediaType === "screen";
                        part = typed[3];
                        if (part === "") continue;
                    }
                }
                const notFeature = /^not\s+\((.*)\)$/i.exec(part);
                const inner = notFeature ? notFeature[1] : /^\((.*)\)$/.exec(part)?.[1];
                if (inner === undefined) return false;
                const colon = inner.indexOf(":");
                const name = (colon < 0 ? inner : inner.slice(0, colon)).trim().toLowerCase();
                const value = colon < 0 ? undefined : inner.slice(colon + 1).trim().toLowerCase();
                const result = feature(name, value, values);
                if (result === null) return false;
                if (notFeature ? result : !result) typeOk = false;
            }
            return negate ? !typeOk : typeOk;
        };
        const evaluate = (query) => {
            const values = env();
            return String(query).split(",").some((part) => evaluateCondition(part, values));
        };
        const lists = new Set();
        class MediaQueryList extends BaseEventTarget {
            #media;
            #matches;
            onchange = null;
            constructor(media) {
                super();
                this.#media = media;
                this.#matches = evaluate(media);
            }
            get media() { return this.#media; }
            get matches() { return evaluate(this.#media); }
            addListener(callback) {
                if (typeof callback === "function") this.addEventListener("change", callback);
            }
            removeListener(callback) { this.removeEventListener("change", callback); }
            addEventListener(type, callback, options) {
                super.addEventListener(type, callback, options);
                lists.add(this);
            }
            refresh() {
                const matches = evaluate(this.#media);
                if (matches === this.#matches) return;
                this.#matches = matches;
                this.dispatchEvent(new MediaQueryListEvent("change", { media: this.#media, matches }));
            }
        }
        const refresh = MediaQueryList.prototype.refresh;
        delete MediaQueryList.prototype.refresh;
        if (!Object.hasOwn(globalThis, "MediaQueryList")) globalThis.MediaQueryList = MediaQueryList;
        globalThis.__pageframe_media_changed = () => {
            for (const list of lists) refresh.call(list);
        };
        if (!Object.hasOwn(globalThis, "matchMedia")) {
            globalThis.matchMedia = function matchMedia(query) {
                if (arguments.length === 0) {
                    throw new TypeError("Failed to execute 'matchMedia' on 'Window': 1 argument required, but only 0 present.");
                }
                const media = String(query).trim().replace(/\s+/g, " ").toLowerCase();
                return new MediaQueryList(media === "" ? "" : media);
            };
        }
    }

    if (!Object.hasOwn(globalThis, "crypto")) {
        const readRandomBytes = __pageframe_random_bytes;
        const fill = (array) => {
            if (!ArrayBuffer.isView(array) || array instanceof Float32Array || array instanceof Float64Array || array instanceof DataView) {
                throw new DOMException("Failed to execute 'getRandomValues' on 'Crypto': The provided ArrayBufferView is of type '" + (array?.constructor?.name ?? typeof array) + "', which is not an integer array type.", "TypeMismatchError");
            }
            if (array.byteLength > 65536) {
                throw new DOMException("Failed to execute 'getRandomValues' on 'Crypto': The ArrayBufferView's byte length (" + array.byteLength + ") exceeds the number of bytes of entropy available via this API (65536).", "QuotaExceededError");
            }
            const bytes = readRandomBytes(array.byteLength);
            new Uint8Array(array.buffer, array.byteOffset, array.byteLength).set(bytes);
            return array;
        };
        globalThis.crypto = {
            getRandomValues: fill,
            randomUUID() {
                const bytes = fill(new Uint8Array(16));
                bytes[6] = (bytes[6] & 0x0f) | 0x40;
                bytes[8] = (bytes[8] & 0x3f) | 0x80;
                const hex = [...bytes].map((byte) => byte.toString(16).padStart(2, "0")).join("");
                return hex.slice(0, 8) + "-" + hex.slice(8, 12) + "-" + hex.slice(12, 16) + "-" + hex.slice(16, 20) + "-" + hex.slice(20);
            },
        };
    }

    if (!Object.hasOwn(globalThis, "requestIdleCallback")) {
        globalThis.requestIdleCallback = function requestIdleCallback(callback, options) {
            if (typeof callback !== "function") {
                throw new TypeError("Failed to execute 'requestIdleCallback' on 'Window': parameter 1 is not of type 'IdleRequestCallback'.");
            }
            const timeout = Number(options?.timeout) || 0;
            const start = perfNow();
            return setTimeout(() => {
                const didTimeout = timeout > 0 && perfNow() - start >= timeout;
                callback({ didTimeout, timeRemaining: () => Math.max(0, 50 - (perfNow() - start - 1)) });
            }, 1);
        };
    }
    if (!Object.hasOwn(globalThis, "cancelIdleCallback")) {
        globalThis.cancelIdleCallback = function cancelIdleCallback(handle) {
            clearTimeout(handle);
        };
    }

    {
        const blobBytes = new WeakMap();
        const diskFiles = new WeakMap();
        const readFile = __pageframe_read_file;
        delete globalThis.__pageframe_read_file;
        const bytesOf = (blob) => {
            let bytes = blobBytes.get(blob);
            if (bytes) return bytes;
            const disk = diskFiles.get(blob);
            if (!disk) return new Uint8Array(0);
            bytes = new Uint8Array(readFile(disk.path));
            blobBytes.set(blob, bytes);
            return bytes;
        };
        const partBytes = (part) => {
            if (part instanceof Blob) return bytesOf(part);
            if (part instanceof ArrayBuffer) return new Uint8Array(part.slice(0));
            if (ArrayBuffer.isView(part)) return new Uint8Array(part.buffer.slice(part.byteOffset, part.byteOffset + part.byteLength));
            return new TextEncoder().encode(String(part));
        };
        class Blob {
            #type;
            constructor(parts = [], options = {}) {
                const chunks = [...parts].map(partBytes);
                const bytes = new Uint8Array(chunks.reduce((total, chunk) => total + chunk.length, 0));
                let offset = 0;
                for (const chunk of chunks) {
                    bytes.set(chunk, offset);
                    offset += chunk.length;
                }
                blobBytes.set(this, bytes);
                const type = String(options?.type ?? "");
                this.#type = /^[\x20-\x7e]*$/.test(type) ? type.toLowerCase() : "";
            }
            get size() { return blobBytes.get(this)?.length ?? diskFiles.get(this)?.size ?? 0; }
            get type() { return this.#type; }
            slice(start = 0, end = this.size, type = "") {
                const size = this.size;
                const clamp = (value) => (value < 0 ? Math.max(size + value, 0) : Math.min(value, size));
                return new Blob([bytesOf(this).slice(clamp(start), clamp(end))], { type });
            }
            text() { return Promise.resolve().then(() => new TextDecoder().decode(bytesOf(this))); }
            arrayBuffer() { return Promise.resolve().then(() => bytesOf(this).slice().buffer); }
            bytes() { return Promise.resolve().then(() => bytesOf(this).slice()); }
            get [Symbol.toStringTag]() { return "Blob"; }
        }
        class File extends Blob {
            #name;
            #lastModified;
            constructor(parts, name, options = {}) {
                super(parts, options);
                this.#name = String(name);
                this.#lastModified = options?.lastModified === undefined ? Date.now() : Number(options.lastModified);
            }
            get name() { return this.#name; }
            get lastModified() { return this.#lastModified; }
            get webkitRelativePath() { return ""; }
            get [Symbol.toStringTag]() { return "File"; }
        }
        class FileReader extends BaseEventTarget {
            static EMPTY = 0;
            static LOADING = 1;
            static DONE = 2;
            #readyState = 0;
            #result = null;
            #error = null;
            #pending = null;
            onloadstart = null;
            onprogress = null;
            onload = null;
            onloadend = null;
            onerror = null;
            onabort = null;
            get readyState() { return this.#readyState; }
            get result() { return this.#result; }
            get error() { return this.#error; }
            #read(blob, convert) {
                if (!(blob instanceof Blob)) {
                    throw new TypeError("Failed to execute 'read' on 'FileReader': parameter 1 is not of type 'Blob'.");
                }
                if (this.#readyState === 1) {
                    throw new DOMException("Failed to execute 'read' on 'FileReader': The object is already busy reading Blobs.", "InvalidStateError");
                }
                this.#readyState = 1;
                this.#result = null;
                let bytes;
                try {
                    bytes = bytesOf(blob);
                } catch (error) {
                    this.#readyState = 2;
                    this.#error = new DOMException(String(error?.message ?? error), "NotReadableError");
                    setTimeout(() => {
                        this.dispatchEvent(new ProgressEvent("error"));
                        this.dispatchEvent(new ProgressEvent("loadend"));
                    }, 0);
                    return;
                }
                const fire = (type) => this.dispatchEvent(new ProgressEvent(type, { lengthComputable: true, loaded: bytes.length, total: bytes.length }));
                const token = {};
                this.#pending = token;
                setTimeout(() => {
                    if (this.#pending !== token) return;
                    fire("loadstart");
                    this.#result = convert(bytes, blob);
                    this.#readyState = 2;
                    this.#pending = null;
                    fire("progress");
                    fire("load");
                    fire("loadend");
                }, 0);
            }
            readAsArrayBuffer(blob) { this.#read(blob, (bytes) => bytes.slice().buffer); }
            readAsText(blob, label) { this.#read(blob, (bytes) => new TextDecoder(label ?? "utf-8").decode(bytes)); }
            readAsBinaryString(blob) { this.#read(blob, (bytes) => Array.from(bytes, (byte) => String.fromCharCode(byte)).join("")); }
            readAsDataURL(blob) {
                this.#read(blob, (bytes, source) => {
                    let binary = "";
                    for (let i = 0; i < bytes.length; i += 0x8000) {
                        binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
                    }
                    return "data:" + (source.type || "application/octet-stream") + ";base64," + btoa(binary);
                });
            }
            abort() {
                if (this.#readyState !== 1) return;
                this.#pending = null;
                this.#readyState = 2;
                this.#result = null;
                this.dispatchEvent(new ProgressEvent("abort"));
                this.dispatchEvent(new ProgressEvent("loadend"));
            }
        }
        if (!Object.hasOwn(globalThis, "Blob")) globalThis.Blob = Blob;
        if (!Object.hasOwn(globalThis, "File")) globalThis.File = File;
        if (!Object.hasOwn(globalThis, "FileReader")) globalThis.FileReader = FileReader;
        globalThis.__pageframe_blob_bytes = (blob) => bytesOf(blob);

        const diskFile = (entry) => {
            const file = new File([], entry.name, { type: entry.type, lastModified: entry.lastModified });
            blobBytes.delete(file);
            diskFiles.set(file, { path: entry.path, size: entry.size });
            Object.defineProperty(file, "path", { value: entry.path, enumerable: true });
            return file;
        };
        const listToken = {};
        class FileList {
            #files = [];
            constructor(token) {
                if (token !== listToken) throw new TypeError("Illegal constructor");
            }
            get length() { return this.#files.length; }
            item(index) { return this.#files[index >>> 0] ?? null; }
            [Symbol.iterator]() { return this.#files[Symbol.iterator](); }
            get [Symbol.toStringTag]() { return "FileList"; }
            static make(files) {
                const list = new FileList(listToken);
                list.#files = files;
                files.forEach((file, index) => Object.defineProperty(list, index, { value: file, enumerable: true }));
                return list;
            }
        }
        const fileList = (entries) => FileList.make(entries.filter((entry) => !entry.directory).map(diskFile));
        const effects = ["none", "copy", "move", "link"];
        const allowed = ["none", "copy", "copyLink", "copyMove", "link", "linkMove", "move", "all", "uninitialized"];
        class DataTransfer {
            #files = FileList.make([]);
            #hasFiles = false;
            #data = new Map();
            #dropEffect = "none";
            #effectAllowed = "uninitialized";
            get dropEffect() { return this.#dropEffect; }
            set dropEffect(value) { if (effects.includes(value)) this.#dropEffect = value; }
            get effectAllowed() { return this.#effectAllowed; }
            set effectAllowed(value) { if (allowed.includes(value)) this.#effectAllowed = value; }
            get files() { return this.#files; }
            get types() {
                const types = [...this.#data.keys()];
                if (this.#hasFiles) types.push("Files");
                return Object.freeze(types);
            }
            get items() {
                const items = [...this.#files].map((file) => ({ kind: "file", type: file.type, getAsFile: () => file, getAsString() {} }));
                for (const [type, value] of this.#data) items.push({ kind: "string", type, getAsFile: () => null, getAsString: (callback) => callback?.(value) });
                return Object.freeze(items);
            }
            getData(format) { return this.#data.get(String(format).toLowerCase()) ?? ""; }
            setData(format, data) { this.#data.set(String(format).toLowerCase(), String(data)); }
            clearData(format) {
                if (format === undefined) this.#data.clear();
                else this.#data.delete(String(format).toLowerCase());
            }
            setDragImage() {}
            get [Symbol.toStringTag]() { return "DataTransfer"; }
            static fromFiles(entries) {
                const transfer = new DataTransfer();
                transfer.#files = fileList(entries);
                transfer.#hasFiles = true;
                return transfer;
            }
        }
        if (!Object.hasOwn(globalThis, "FileList")) globalThis.FileList = FileList;
        if (!Object.hasOwn(globalThis, "DataTransfer")) globalThis.DataTransfer = DataTransfer;
        const hidden = (name, value) => Object.defineProperty(globalThis, name, { value, configurable: true });
        hidden("__pageframe_data_transfer", (entries) => DataTransfer.fromFiles(entries));
        hidden("__pageframe_file_list", (entries) => fileList(entries));
    }

    {
        const writeClipboardText = __pageframe_clipboard_write_text;
        delete globalThis.__pageframe_clipboard_write_text;
        const token = Symbol("Clipboard");
        class Clipboard extends BaseEventTarget {
            constructor(key) {
                if (key !== token) throw new TypeError("Illegal constructor");
                super();
            }
            writeText(data) {
                if (arguments.length < 1) {
                    return Promise.reject(new TypeError(
                        "Failed to execute 'writeText' on 'Clipboard': 1 argument required, but only 0 present.",
                    ));
                }
                let text;
                try {
                    text = String(data);
                } catch (error) {
                    return Promise.reject(error);
                }
                if (writeClipboardText(text)) return Promise.resolve(undefined);
                return Promise.reject(new DOMException(
                    "Failed to execute 'writeText' on 'Clipboard': Write permission denied.",
                    "NotAllowedError",
                ));
            }
        }
        const clipboard = new Clipboard(token);
        if (!Object.hasOwn(globalThis, "Clipboard")) globalThis.Clipboard = Clipboard;
        const canInstallProto = globalThis.__pageframe_can_install_proto;
        if (
            globalThis.navigator
            && typeof globalThis.navigator === "object"
            && (!canInstallProto || canInstallProto(globalThis.navigator, "clipboard"))
        ) {
            Object.defineProperty(globalThis.navigator, "clipboard", {
                get: () => clipboard,
                enumerable: true,
                configurable: true,
            });
        }
    }

    {
        const token = Symbol("VisualViewport");
        const rootClientSize = (name, fallback) => {
            const root = globalThis.document?.documentElement;
            return root ? root[name] : globalThis[fallback];
        };
        class VisualViewport extends BaseEventTarget {
            onresize = null;
            onscroll = null;
            onscrollend = null;
            constructor(key) {
                if (key !== token) throw new TypeError("Illegal constructor");
                super();
            }
            get offsetLeft() { return 0; }
            get offsetTop() { return 0; }
            get pageLeft() { return globalThis.scrollX; }
            get pageTop() { return globalThis.scrollY; }
            get width() { return rootClientSize("clientWidth", "innerWidth"); }
            get height() { return rootClientSize("clientHeight", "innerHeight"); }
            get scale() { return 1; }
            get [Symbol.toStringTag]() { return "VisualViewport"; }
        }
        const visualViewport = new VisualViewport(token);
        if (!Object.hasOwn(globalThis, "VisualViewport")) globalThis.VisualViewport = VisualViewport;
        if (!Object.hasOwn(globalThis, "visualViewport")) {
            Object.defineProperty(globalThis, "visualViewport", {
                get: () => visualViewport,
                enumerable: true,
                configurable: true,
            });
        }
    }
