    const FALLBACK_ITERATOR_LIMIT = 32;
    const liveIterators = [];

    const isNode = (value) => value !== null && typeof value === "object" && typeof value.nodeType === "number";

    const isInclusiveAncestor = (ancestor, node) => {
        for (let current = node; current !== null && current !== undefined; current = current.parentNode) {
            if (current === ancestor) return true;
        }
        return false;
    };

    const followingOutside = (node, root, skipped) => {
        for (let current = node; current !== null && current !== root; current = current.parentNode) {
            let sibling = current.nextSibling;
            while (sibling !== null && skipped !== null && skipped.has(sibling)) {
                sibling = sibling.nextSibling;
            }
            if (sibling !== null) return sibling;
        }
        return null;
    };

    const previousOutside = (node, skipped) => {
        let sibling = node.previousSibling;
        while (sibling !== null && skipped !== null && skipped.has(sibling)) {
            sibling = sibling.previousSibling;
        }
        return sibling;
    };

    const lastInclusiveDescendant = (node, skipped) => {
        let current = node;
        for (;;) {
            let child = current.lastChild;
            while (child !== null && skipped !== null && skipped.has(child)) {
                child = child.previousSibling;
            }
            if (child === null) return current;
            current = child;
        }
    };

    const adjustIterator = (state, toBeRemoved, skipped) => {
        if (toBeRemoved === state.root || !isInclusiveAncestor(toBeRemoved, state.reference)) return;
        if (!isInclusiveAncestor(state.root, toBeRemoved)) return;
        if (state.beforeReference) {
            const next = followingOutside(toBeRemoved, state.root, skipped);
            if (next !== null) {
                state.reference = next;
                return;
            }
            state.beforeReference = false;
        }
        const previous = previousOutside(toBeRemoved, skipped);
        state.reference = previous === null ? toBeRemoved.parentNode : lastInclusiveDescendant(previous, skipped);
    };

    const notifyPreRemove = (toBeRemoved, skipped = null) => {
        if (liveIterators.length === 0 || !isNode(toBeRemoved)) return;
        if (toBeRemoved.parentNode === null || toBeRemoved.parentNode === undefined) return;
        for (let index = liveIterators.length - 1; index >= 0; index -= 1) {
            const iterator = liveIterators[index].deref();
            if (iterator === undefined) {
                liveIterators.splice(index, 1);
                continue;
            }
            adjustIterator(traversals.get(iterator), toBeRemoved, skipped);
        }
    };

    const notifyPreRemoveBatch = (nodes) => {
        if (liveIterators.length === 0 || nodes.length === 0) return;
        if (nodes.length === 1) {
            notifyPreRemove(nodes[0]);
            return;
        }
        const skipped = new Set(nodes);
        for (const node of nodes) notifyPreRemove(node, skipped);
    };

    const collectChildren = (parent, out) => {
        for (let child = parent.firstChild; child !== null; child = child.nextSibling) {
            out.push(child);
        }
    };

    const collectInserted = (nodes, out) => {
        for (const node of nodes) {
            if (node.nodeType === 11) {
                collectChildren(node, out);
            } else {
                out.push(node);
            }
        }
    };

    const notifyChildren = (parent) => {
        if (liveIterators.length === 0) return;
        const children = [];
        collectChildren(parent, children);
        notifyPreRemoveBatch(children);
    };

    const notifyInserted = (node) => {
        if (!isNode(node)) return;
        if (node.nodeType === 11) {
            notifyChildren(node);
            return;
        }
        notifyPreRemove(node);
    };

    const canInsert = (node, parent) => isNode(parent) && isNode(node) && node.nodeType !== 9
        && !isInclusiveAncestor(node, parent);

    const notifyInsertedAll = (nodes, parent, extraRemoved = []) => {
        const moved = nodes.filter(isNode);
        if (!moved.every((node) => canInsert(node, parent))) return;
        const removed = extraRemoved.slice();
        collectInserted(moved, removed);
        notifyPreRemoveBatch(removed);
    };

    const isText = (node) => node.nodeType === 3;

    const notifyNormalize = (root) => {
        for (let node = root.firstChild; node !== null; node = following(node, root)) {
            const previous = node.previousSibling;
            if (!isText(node) || (previous !== null && isText(previous))) continue;
            const run = [];
            for (let sibling = node; sibling !== null && isText(sibling); sibling = sibling.nextSibling) {
                run.push(sibling);
            }
            const isEmpty = run.every((text) => String(text.nodeValue ?? "").length === 0);
            notifyPreRemoveBatch(isEmpty ? run : run.slice(1));
        }
    };

    const adjacentParent = (element, where) => {
        const position = String(where).toLowerCase();
        if (position === "beforebegin" || position === "afterend") return element.parentNode;
        if (position === "afterbegin" || position === "beforeend") return element;
        return null;
    };

    const methodHooks = {
        removeChild(child) {
            if (isNode(child) && child.parentNode === this) notifyPreRemove(child);
        },
        replaceChild(node, child) {
            if (!isNode(child) || child.parentNode !== this || !canInsert(node, this)) return;
            const removed = [child];
            if (node !== child) collectInserted([node], removed);
            notifyPreRemoveBatch(removed);
        },
        appendChild(node) {
            if (canInsert(node, this)) notifyInserted(node);
        },
        insertBefore(node, reference) {
            if (isNode(reference) && reference.parentNode !== this) return;
            if (canInsert(node, this)) notifyInserted(node);
        },
        normalize() {
            notifyNormalize(this);
        },
        remove() {
            notifyPreRemove(this);
        },
        replaceWith(...nodes) {
            notifyInsertedAll(nodes, this.parentNode, [this]);
        },
        before(...nodes) {
            notifyInsertedAll(nodes, this.parentNode);
        },
        after(...nodes) {
            notifyInsertedAll(nodes, this.parentNode);
        },
        append(...nodes) {
            notifyInsertedAll(nodes, this);
        },
        prepend(...nodes) {
            notifyInsertedAll(nodes, this);
        },
        replaceChildren(...nodes) {
            const existing = [];
            collectChildren(this, existing);
            notifyInsertedAll(nodes, this, existing);
        },
        insertAdjacentElement(where, element) {
            if (!isNode(element) || element.nodeType !== 1) return;
            const parent = adjacentParent(this, where);
            if (canInsert(element, parent)) notifyInserted(element);
        },
    };

    const notifyContainerChildren = function notifyContainerChildren() {
        if (this.nodeType === 1 || this.nodeType === 11) notifyChildren(this);
    };

    const setterHooks = {
        innerHTML: notifyContainerChildren,
        textContent: notifyContainerChildren,
        innerText: notifyContainerChildren,
        outerHTML() {
            const parent = this.parentNode;
            if (isNode(parent) && parent.nodeType !== 9) notifyPreRemove(this);
        },
    };

    const hookRoots = () => [
        globalThis.Element?.prototype,
        globalThis.HTMLElement?.prototype,
        globalThis.CharacterData?.prototype,
        globalThis.Text?.prototype,
        globalThis.DocumentFragment?.prototype,
        Object.getPrototypeOf(document),
    ].filter(Boolean);

    const hookOwners = (roots, name) => {
        const owners = new Set();
        for (const root of roots) {
            for (let proto = root; proto; proto = Object.getPrototypeOf(proto)) {
                if (Object.prototype.hasOwnProperty.call(proto, name)) {
                    owners.add(proto);
                    break;
                }
            }
        }
        return owners;
    };

    const wrapMethod = (owner, name, hook) => {
        const descriptor = Object.getOwnPropertyDescriptor(owner, name);
        const original = descriptor.value;
        if (typeof original !== "function") return;
        const wrapper = {
            [name](...args) {
                if (liveIterators.length !== 0) hook.apply(this, args);
                return original.apply(this, args);
            },
        }[name];
        Object.defineProperty(wrapper, "length", { value: original.length, configurable: true });
        descriptor.value = wrapper;
        Object.defineProperty(owner, name, descriptor);
    };

    const wrapSetter = (owner, name, hook) => {
        const descriptor = Object.getOwnPropertyDescriptor(owner, name);
        const original = descriptor.set;
        if (typeof original !== "function") return;
        const setter = function (value) {
            if (liveIterators.length !== 0) hook.call(this);
            original.call(this, value);
        };
        Object.defineProperty(setter, "name", { value: "set " + name, configurable: true });
        descriptor.set = setter;
        Object.defineProperty(owner, name, descriptor);
    };

    let preRemoveInstalled = false;
    const installPreRemove = () => {
        if (preRemoveInstalled) return;
        preRemoveInstalled = true;
        const roots = hookRoots();
        for (const [name, hook] of Object.entries(methodHooks)) {
            for (const owner of hookOwners(roots, name)) wrapMethod(owner, name, hook);
        }
        for (const [name, hook] of Object.entries(setterHooks)) {
            for (const owner of hookOwners(roots, name)) wrapSetter(owner, name, hook);
        }
    };

    const trackIterator = (iterator) => {
        installPreRemove();
        if (typeof WeakRef === "function") {
            liveIterators.push(new WeakRef(iterator));
            return;
        }
        if (liveIterators.length >= FALLBACK_ITERATOR_LIMIT) liveIterators.shift();
        liveIterators.push({ deref: () => iterator });
    };
