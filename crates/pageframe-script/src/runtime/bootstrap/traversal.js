    const ACCEPT = 1;
    const REJECT = 2;
    const SKIP = 3;

    const NodeFilter = function NodeFilter() {
        throw new TypeError("Illegal constructor");
    };
    for (const [name, value] of [
        ["FILTER_ACCEPT", ACCEPT],
        ["FILTER_REJECT", REJECT],
        ["FILTER_SKIP", SKIP],
        ["SHOW_ALL", 0xFFFFFFFF],
        ["SHOW_ELEMENT", 0x1],
        ["SHOW_ATTRIBUTE", 0x2],
        ["SHOW_TEXT", 0x4],
        ["SHOW_CDATA_SECTION", 0x8],
        ["SHOW_ENTITY_REFERENCE", 0x10],
        ["SHOW_ENTITY", 0x20],
        ["SHOW_PROCESSING_INSTRUCTION", 0x40],
        ["SHOW_COMMENT", 0x80],
        ["SHOW_DOCUMENT", 0x100],
        ["SHOW_DOCUMENT_TYPE", 0x200],
        ["SHOW_DOCUMENT_FRAGMENT", 0x400],
        ["SHOW_NOTATION", 0x800],
    ]) {
        Object.defineProperty(NodeFilter, name, { value, enumerable: true });
    }

    const illegal = Symbol("illegal");
    const requireNode = (value, method) => {
        if (value === null || typeof value !== "object" || typeof value.nodeType !== "number") {
            throw new TypeError(`Failed to execute '${method}' on 'Document': parameter 1 is not of type 'Node'.`);
        }
        return value;
    };

    const traversals = new WeakMap();

    const filterNode = (traversal, node) => {
        const state = traversals.get(traversal);
        if (state.active) throw new DOMException("The filter is already running.", "InvalidStateError");
        if (!(state.whatToShow & (1 << (node.nodeType - 1)))) return SKIP;
        if (state.filter === null) return ACCEPT;
        state.active = true;
        try {
            const filter = state.filter;
            const result = typeof filter === "function" ? filter.call(undefined, node) : filter.acceptNode(node);
            return Number(result) & 0xFFFF;
        } finally {
            state.active = false;
        }
    };

    class Traversal {
        constructor(token, root, whatToShow, filter) {
            if (token !== illegal) throw new TypeError("Illegal constructor");
            traversals.set(this, { root, whatToShow: whatToShow >>> 0, filter: filter ?? null, active: false });
        }

        get root() {
            return traversals.get(this).root;
        }

        get whatToShow() {
            return traversals.get(this).whatToShow;
        }

        get filter() {
            return traversals.get(this).filter;
        }
    }

    class TreeWalker extends Traversal {
        #current;

        constructor(token, root, whatToShow, filter) {
            super(token, root, whatToShow, filter);
            this.#current = root;
        }

        get currentNode() {
            return this.#current;
        }

        set currentNode(node) {
            this.#current = requireNode(node, "currentNode");
        }

        #accept(node) {
            this.#current = node;
            return node;
        }

        parentNode() {
            let node = this.#current;
            while (node !== null && node !== this.root) {
                node = node.parentNode;
                if (node !== null && filterNode(this, node) === ACCEPT) return this.#accept(node);
            }
            return null;
        }

        #children(first) {
            let node = first ? this.#current.firstChild : this.#current.lastChild;
            while (node !== null) {
                const result = filterNode(this, node);
                if (result === ACCEPT) return this.#accept(node);
                if (result === SKIP) {
                    const child = first ? node.firstChild : node.lastChild;
                    if (child !== null) {
                        node = child;
                        continue;
                    }
                }
                while (node !== null) {
                    const sibling = first ? node.nextSibling : node.previousSibling;
                    if (sibling !== null) {
                        node = sibling;
                        break;
                    }
                    const parent = node.parentNode;
                    if (parent === null || parent === this.root || parent === this.#current) return null;
                    node = parent;
                }
            }
            return null;
        }

        firstChild() {
            return this.#children(true);
        }

        lastChild() {
            return this.#children(false);
        }

        #siblings(next) {
            let node = this.#current;
            if (node === this.root) return null;
            for (;;) {
                let sibling = next ? node.nextSibling : node.previousSibling;
                while (sibling !== null) {
                    node = sibling;
                    const result = filterNode(this, node);
                    if (result === ACCEPT) return this.#accept(node);
                    sibling = next ? node.firstChild : node.lastChild;
                    if (result === REJECT || sibling === null) sibling = next ? node.nextSibling : node.previousSibling;
                }
                node = node.parentNode;
                if (node === null || node === this.root) return null;
                if (filterNode(this, node) === ACCEPT) return null;
            }
        }

        nextSibling() {
            return this.#siblings(true);
        }

        previousSibling() {
            return this.#siblings(false);
        }

        previousNode() {
            let node = this.#current;
            while (node !== this.root) {
                let sibling = node.previousSibling;
                while (sibling !== null) {
                    node = sibling;
                    let result = filterNode(this, node);
                    while (result !== REJECT && node.lastChild !== null) {
                        node = node.lastChild;
                        result = filterNode(this, node);
                    }
                    if (result === ACCEPT) return this.#accept(node);
                    sibling = node.previousSibling;
                }
                if (node === this.root || node.parentNode === null) return null;
                node = node.parentNode;
                if (filterNode(this, node) === ACCEPT) return this.#accept(node);
            }
            return null;
        }

        nextNode() {
            let node = this.#current;
            let result = ACCEPT;
            for (;;) {
                while (result !== REJECT && node.firstChild !== null) {
                    node = node.firstChild;
                    result = filterNode(this, node);
                    if (result === ACCEPT) return this.#accept(node);
                }
                let sibling = null;
                for (let temporary = node; temporary !== null; temporary = temporary.parentNode) {
                    if (temporary === this.root) return null;
                    sibling = temporary.nextSibling;
                    if (sibling !== null) break;
                }
                if (sibling === null) return null;
                node = sibling;
                result = filterNode(this, node);
                if (result === ACCEPT) return this.#accept(node);
            }
        }

        get [Symbol.toStringTag]() {
            return "TreeWalker";
        }
    }

    const following = (node, root) => {
        if (node.firstChild !== null) return node.firstChild;
        for (let current = node; current !== null; current = current.parentNode) {
            if (current === root) return null;
            if (current.nextSibling !== null) return current.nextSibling;
        }
        return null;
    };

    const preceding = (node, root) => {
        if (node === root) return null;
        let current = node.previousSibling;
        if (current === null) return node.parentNode;
        while (current.lastChild !== null) current = current.lastChild;
        return current;
    };

    class NodeIterator extends Traversal {
        constructor(token, root, whatToShow, filter) {
            super(token, root, whatToShow, filter);
            const state = traversals.get(this);
            state.reference = root;
            state.beforeReference = true;
        }

        get referenceNode() {
            return traversals.get(this).reference;
        }

        get pointerBeforeReferenceNode() {
            return traversals.get(this).beforeReference;
        }

        #traverse(next) {
            const state = traversals.get(this);
            let node = state.reference;
            let before = state.beforeReference;
            for (;;) {
                if (next && !before) {
                    node = following(node, this.root);
                    if (node === null) return null;
                } else if (!next && before) {
                    node = preceding(node, this.root);
                    if (node === null) return null;
                } else {
                    before = !before;
                }
                if (filterNode(this, node) === ACCEPT) break;
            }
            state.reference = node;
            state.beforeReference = before;
            return node;
        }

        nextNode() {
            return this.#traverse(true);
        }

        previousNode() {
            return this.#traverse(false);
        }

        detach() {}

        get [Symbol.toStringTag]() {
            return "NodeIterator";
        }
    }

    const createTreeWalker = function createTreeWalker(root, whatToShow = 0xFFFFFFFF, filter = null) {
        return new TreeWalker(illegal, requireNode(root, "createTreeWalker"), whatToShow, filter);
    };
    const createNodeIterator = function createNodeIterator(root, whatToShow = 0xFFFFFFFF, filter = null) {
        const iterator = new NodeIterator(illegal, requireNode(root, "createNodeIterator"), whatToShow, filter);
        trackIterator(iterator);
        return iterator;
    };

    const parserTypes = ["text/html", "text/xml", "application/xml", "application/xhtml+xml", "image/svg+xml"];

    const elementsOf = (root) => [...root.querySelectorAll("*")];

    class ParsedDocument {
        #root;
        #type;

        constructor(token, root, type) {
            if (token !== illegal) throw new TypeError("Illegal constructor");
            this.#root = root;
            this.#type = type;
        }

        get nodeType() { return 9; }
        get nodeName() { return "#document"; }
        get contentType() { return this.#type; }
        get textContent() { return null; }
        set textContent(value) {}
        get nodeValue() { return null; }
        get parentNode() { return null; }
        get parentElement() { return null; }
        get ownerDocument() { return null; }
        get isConnected() { return false; }
        get childNodes() { return this.#root.childNodes; }
        get firstChild() { return this.#root.firstChild; }
        get lastChild() { return this.#root.lastChild; }
        get children() { return this.#root.children; }
        get childElementCount() { return this.#root.childElementCount; }
        get firstElementChild() { return this.#root.firstElementChild; }
        get lastElementChild() { return this.#root.lastElementChild; }
        get documentElement() { return this.#root.firstElementChild; }

        #rootChild(...names) {
            const html = this.documentElement;
            if (html === null || html.localName !== "html") return null;
            return [...html.children].find((child) => names.includes(child.localName)) ?? null;
        }

        get head() { return this.#rootChild("head"); }
        get body() { return this.#rootChild("body", "frameset"); }

        get title() {
            const title = this.#root.querySelector("title");
            return title ? title.textContent.replace(/[\t\n\f\r ]+/g, " ").trim() : "";
        }

        hasChildNodes() { return this.#root.hasChildNodes(); }
        contains(node) { return node === this || this.#root.contains(node); }
        querySelector(selectors) { return this.#root.querySelector(selectors); }
        querySelectorAll(selectors) { return this.#root.querySelectorAll(selectors); }

        getElementById(id) {
            const key = String(id);
            return elementsOf(this.#root).find((element) => element.id === key) ?? null;
        }

        getElementsByTagName(name) {
            const key = String(name);
            if (key === "*") return elementsOf(this.#root);
            const lower = key.toLowerCase();
            return elementsOf(this.#root).filter((element) => element.localName === key
                || (element.namespaceURI === "http://www.w3.org/1999/xhtml" && element.localName === lower));
        }

        getElementsByClassName(names) {
            const wanted = String(names).split(/[\t\n\f\r ]+/).filter(Boolean);
            if (wanted.length === 0) return [];
            return elementsOf(this.#root).filter((element) => {
                const classes = String(element.getAttribute("class") ?? "").split(/[\t\n\f\r ]+/);
                return wanted.every((name) => classes.includes(name));
            });
        }

        createElement(...args) { return document.createElement(...args); }
        createElementNS(...args) { return document.createElementNS(...args); }
        createTextNode(...args) { return document.createTextNode(...args); }
        createComment(...args) { return document.createComment(...args); }
        createDocumentFragment() { return document.createDocumentFragment(); }
        importNode(...args) { return document.importNode(...args); }
        adoptNode(node) { return node; }
        createTreeWalker(...args) { return createTreeWalker(...args); }
        createNodeIterator(...args) { return createNodeIterator(...args); }

        get [Symbol.toStringTag]() {
            return this.#type === "text/html" ? "HTMLDocument" : "XMLDocument";
        }
    }

    class DOMParser {
        parseFromString(string, type) {
            if (arguments.length < 2) {
                throw new TypeError(`Failed to execute 'parseFromString' on 'DOMParser': 2 arguments required, but only ${arguments.length} present.`);
            }
            const mime = String(type);
            if (!parserTypes.includes(mime)) {
                throw new TypeError(`Failed to execute 'parseFromString' on 'DOMParser': The provided value '${mime}' is not a valid enum value of type DOMParserSupportedType.`);
            }
            return new ParsedDocument(illegal, __pageframe_parse_document(String(string), mime), mime);
        }

        get [Symbol.toStringTag]() {
            return "DOMParser";
        }
    }

    const documentProto = Object.getPrototypeOf(document);
    for (const [name, value] of [["createTreeWalker", createTreeWalker], ["createNodeIterator", createNodeIterator]]) {
        Object.defineProperty(documentProto, name, { value, writable: true, configurable: true });
    }
    for (const [name, value] of [
        ["NodeFilter", NodeFilter],
        ["TreeWalker", TreeWalker],
        ["NodeIterator", NodeIterator],
        ["DOMParser", DOMParser],
    ]) {
        Object.defineProperty(globalThis, name, { value, writable: true, configurable: true });
    }
