    const isBlobLike = (value) => value !== null && typeof value === "object"
        && typeof Blob === "function" && value instanceof Blob;

    const entryValue = (value, filename) => {
        if (!isBlobLike(value)) return String(value);
        const isFile = typeof File === "function" && value instanceof File;
        if (isFile && filename === undefined) return value;
        const name = filename !== undefined ? String(filename) : isFile ? value.name : "blob";
        return new File([value], name, { type: value.type, lastModified: isFile ? value.lastModified : Date.now() });
    };

    const requireArgs = (method, args, count) => {
        if (args.length < count) {
            throw new TypeError(`Failed to execute '${method}' on 'FormData': ${count} arguments required, but only ${args.length} present.`);
        }
    };

    const isSubmitButton = (element) => {
        const kind = String(element.getAttribute("type") ?? "").toLowerCase();
        if (element.localName === "button") return kind !== "reset" && kind !== "button";
        return element.localName === "input" && (kind === "submit" || kind === "image");
    };

    class FormData {
        #entries = [];

        constructor(form = undefined, submitter = null) {
            if (form === undefined) return;
            if (!(form instanceof HTMLFormElement)) {
                throw new TypeError("Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'.");
            }
            if (submitter !== null && submitter !== undefined) {
                if (!(submitter instanceof HTMLElement) || !isSubmitButton(submitter)) {
                    throw new TypeError("Failed to construct 'FormData': The specified element is not a submit button.");
                }
                if (submitter.form !== form) {
                    throw new DOMException("Failed to construct 'FormData': The specified element is not owned by this form element.", "NotFoundError");
                }
            }
            for (const [name, value] of __pageframe_form_entries(form, submitter ?? null)) {
                this.#entries.push([name, value]);
            }
        }

        append(name, value, filename = undefined) {
            requireArgs("append", arguments, 2);
            this.#entries.push([String(name), entryValue(value, filename)]);
        }

        delete(name) {
            requireArgs("delete", arguments, 1);
            const key = String(name);
            for (let index = this.#entries.length - 1; index >= 0; index--) {
                if (this.#entries[index][0] === key) this.#entries.splice(index, 1);
            }
        }

        get(name) {
            requireArgs("get", arguments, 1);
            const key = String(name);
            const found = this.#entries.find((entry) => entry[0] === key);
            return found ? found[1] : null;
        }

        getAll(name) {
            requireArgs("getAll", arguments, 1);
            const key = String(name);
            return this.#entries.filter((entry) => entry[0] === key).map((entry) => entry[1]);
        }

        has(name) {
            requireArgs("has", arguments, 1);
            const key = String(name);
            return this.#entries.some((entry) => entry[0] === key);
        }

        set(name, value, filename = undefined) {
            requireArgs("set", arguments, 2);
            const key = String(name);
            const entry = [key, entryValue(value, filename)];
            const first = this.#entries.findIndex((item) => item[0] === key);
            if (first === -1) {
                this.#entries.push(entry);
                return;
            }
            this.#entries[first] = entry;
            for (let index = this.#entries.length - 1; index > first; index--) {
                if (this.#entries[index][0] === key) this.#entries.splice(index, 1);
            }
        }

        *entries() {
            for (let index = 0; index < this.#entries.length; index++) {
                const [name, value] = this.#entries[index];
                yield [name, value];
            }
        }

        *keys() {
            for (const [name] of this.entries()) yield name;
        }

        *values() {
            for (const [, value] of this.entries()) yield value;
        }

        forEach(callback, thisArg = undefined) {
            if (typeof callback !== "function") {
                throw new TypeError("Failed to execute 'forEach' on 'FormData': The callback provided as parameter 1 is not a function.");
            }
            for (const [name, value] of this.entries()) callback.call(thisArg, value, name, this);
        }

        [Symbol.iterator]() {
            return this.entries();
        }

        get [Symbol.toStringTag]() {
            return "FormData";
        }
    }

    const crlf = (text) => text.replace(/\r\n|\r|\n/g, "\r\n");
    const escapeName = (text) => text.replace(/\n/g, "%0A").replace(/\r/g, "%0D").replace(/"/g, "%22");
    const boundaryChars = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

    const encodeFormData = (formData) => {
        let boundary = "----PageframeFormBoundary";
        for (let index = 0; index < 16; index++) {
            boundary += boundaryChars[Math.floor(Math.random() * boundaryChars.length)];
        }
        const encoder = new TextEncoder();
        const chunks = [];
        for (const [name, value] of formData) {
            let head = `--${boundary}\r\nContent-Disposition: form-data; name="${escapeName(crlf(name))}"`;
            if (typeof value === "string") {
                chunks.push(encoder.encode(`${head}\r\n\r\n${crlf(value)}\r\n`));
                continue;
            }
            head += `; filename="${escapeName(value.name)}"\r\nContent-Type: ${value.type || "application/octet-stream"}\r\n\r\n`;
            chunks.push(encoder.encode(head), globalThis.__pageframe_blob_bytes(value), encoder.encode("\r\n"));
        }
        chunks.push(encoder.encode(`--${boundary}--\r\n`));
        const body = new Uint8Array(chunks.reduce((total, chunk) => total + chunk.length, 0));
        let offset = 0;
        for (const chunk of chunks) {
            body.set(chunk, offset);
            offset += chunk.length;
        }
        return { body, contentType: `multipart/form-data; boundary=${boundary}` };
    };

    Object.defineProperty(globalThis, "FormData", { value: FormData, writable: true, configurable: true });
    globalThis.__pageframe_encode_form_data = encodeFormData;
