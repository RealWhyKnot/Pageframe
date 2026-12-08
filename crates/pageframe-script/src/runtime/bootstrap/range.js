    const state = new WeakMap();
    let constructing = false;

    const domError = (name, message) => new DOMException(message, name);
    const isCharData = (node) => node.nodeType === 3 || node.nodeType === 8;
    const isText = (node) => node.nodeType === 3;
    const nodeLength = (node) => (isCharData(node) ? node.data.length : node.childNodes.length);

    const indexOf = (node) => {
        let index = 0;
        for (let sibling = node.previousSibling; sibling; sibling = sibling.previousSibling) index++;
        return index;
    };

    const ancestry = (node) => {
        const chain = [];
        for (let current = node; current; current = current.parentNode) chain.push(current);
        return chain.reverse();
    };

    const rootOf = (node) => ancestry(node)[0];

    const isInclusiveAncestor = (ancestor, node) => {
        for (let current = node; current; current = current.parentNode) {
            if (current === ancestor) return true;
        }
        return false;
    };

    const treeOrder = (first, second) => {
        if (first === second) return 0;
        const firstChain = ancestry(first);
        const secondChain = ancestry(second);
        let depth = 0;
        while (depth < firstChain.length && depth < secondChain.length && firstChain[depth] === secondChain[depth]) depth++;
        if (depth === firstChain.length) return -1;
        if (depth === secondChain.length) return 1;
        return indexOf(firstChain[depth]) < indexOf(secondChain[depth]) ? -1 : 1;
    };

    const comparePoints = (nodeA, offsetA, nodeB, offsetB) => {
        if (nodeA === nodeB) {
            if (offsetA === offsetB) return 0;
            return offsetA < offsetB ? -1 : 1;
        }
        if (treeOrder(nodeA, nodeB) === 1) {
            const reversed = comparePoints(nodeB, offsetB, nodeA, offsetA);
            return reversed === 0 ? 0 : -reversed;
        }
        if (isInclusiveAncestor(nodeA, nodeB)) {
            let child = nodeB;
            while (child.parentNode !== nodeA) child = child.parentNode;
            if (indexOf(child) < offsetA) return 1;
        }
        return -1;
    };

    const toOffset = (value) => {
        const number = Number(value);
        return Number.isFinite(number) ? Math.trunc(number) >>> 0 : 0;
    };

    const requireNode = (node, method) => {
        if (!(node instanceof Node)) {
            throw new TypeError(`Failed to execute '${method}' on 'Range': parameter 1 is not of type 'Node'.`);
        }
        return node;
    };

    const checkBoundary = (node, offset, method) => {
        requireNode(node, method);
        if (offset > nodeLength(node)) {
            throw domError("IndexSizeError", `Failed to execute '${method}' on 'Range': The offset ${offset} is larger than the node's length (${nodeLength(node)}).`);
        }
    };

    const parentOrThrow = (node, method) => {
        requireNode(node, method);
        const parent = node.parentNode;
        if (!parent) throw domError("InvalidNodeTypeError", `Failed to execute '${method}' on 'Range': the given Node has no parent.`);
        return parent;
    };

    const isContained = (node, range) => {
        const data = state.get(range);
        return rootOf(node) === rootOf(data.startContainer)
            && comparePoints(node, 0, data.startContainer, data.startOffset) === 1
            && comparePoints(node, nodeLength(node), data.endContainer, data.endOffset) === -1;
    };

    const isPartiallyContained = (node, range) => {
        const data = state.get(range);
        return isInclusiveAncestor(node, data.startContainer) !== isInclusiveAncestor(node, data.endContainer);
    };

    const nextInTree = (node, root) => {
        if (node.firstChild) return node.firstChild;
        for (let current = node; current && current !== root; current = current.parentNode) {
            if (current.nextSibling) return current.nextSibling;
        }
        return null;
    };

    const containedNodes = (range) => {
        const data = state.get(range);
        const root = commonAncestor(data);
        const nodes = [];
        for (let node = nextInTree(root, root); node; node = nextInTree(node, root)) {
            if (comparePoints(node, 0, data.endContainer, data.endOffset) === 1) break;
            if (isContained(node, range)) nodes.push(node);
        }
        return nodes;
    };

    const commonAncestor = (data) => {
        let ancestor = data.startContainer;
        while (!isInclusiveAncestor(ancestor, data.endContainer)) ancestor = ancestor.parentNode;
        return ancestor;
    };

    const setBoundary = (range, isStart, node, offset) => {
        const data = state.get(range);
        if (isStart) {
            data.startContainer = node;
            data.startOffset = offset;
            if (rootOf(node) !== rootOf(data.endContainer) || comparePoints(node, offset, data.endContainer, data.endOffset) === 1) {
                data.endContainer = node;
                data.endOffset = offset;
            }
        } else {
            data.endContainer = node;
            data.endOffset = offset;
            if (rootOf(node) !== rootOf(data.startContainer) || comparePoints(node, offset, data.startContainer, data.startOffset) === -1) {
                data.startContainer = node;
                data.startOffset = offset;
            }
        }
    };

    const collapseTo = (range, node, offset) => {
        const data = state.get(range);
        data.startContainer = node;
        data.startOffset = offset;
        data.endContainer = node;
        data.endOffset = offset;
    };

    const ownerOf = (node) => (node.nodeType === 9 ? node : node.ownerDocument || document);

    const splitText = (text, offset) => {
        const data = text.data;
        const tail = ownerOf(text).createTextNode(data.slice(offset));
        if (text.parentNode) text.parentNode.insertBefore(tail, text.nextSibling);
        text.data = data.slice(0, offset);
        return tail;
    };

    const collapsePointAfterRemoval = (data) => {
        if (isInclusiveAncestor(data.startContainer, data.endContainer)) {
            return [data.startContainer, data.startOffset];
        }
        let reference = data.startContainer;
        while (reference.parentNode && !isInclusiveAncestor(reference.parentNode, data.endContainer)) {
            reference = reference.parentNode;
        }
        return [reference.parentNode, indexOf(reference) + 1];
    };

    const partialChildren = (data, root) => {
        const children = Array.from(root.childNodes);
        const first = isInclusiveAncestor(data.startContainer, data.endContainer)
            ? null
            : children.find((child) => isInclusiveAncestor(child, data.startContainer)) ?? null;
        const last = isInclusiveAncestor(data.endContainer, data.startContainer)
            ? null
            : children.findLast((child) => isInclusiveAncestor(child, data.endContainer)) ?? null;
        return { children, first, last };
    };

    const subrange = (startNode, startOffset, endNode, endOffset) => {
        const range = newRange(startNode, startOffset);
        setBoundary(range, false, endNode, endOffset);
        return range;
    };

    const copyContents = (range, extracting) => {
        const data = state.get(range);
        const fragment = ownerOf(data.startContainer).createDocumentFragment();
        if (data.startContainer === data.endContainer && data.startOffset === data.endOffset) return fragment;
        const { startContainer: startNode, startOffset, endContainer: endNode, endOffset } = data;
        if (startNode === endNode && isCharData(startNode)) {
            const clone = startNode.cloneNode(false);
            clone.data = startNode.data.slice(startOffset, endOffset);
            fragment.appendChild(clone);
            if (extracting) {
                startNode.data = startNode.data.slice(0, startOffset) + startNode.data.slice(endOffset);
                collapseTo(range, startNode, startOffset);
            }
            return fragment;
        }
        const root = commonAncestor(data);
        const { children, first, last } = partialChildren(data, root);
        const contained = children.filter((child) => isContained(child, range));
        const [newNode, newOffset] = collapsePointAfterRemoval(data);
        if (first && isCharData(first)) {
            const clone = first.cloneNode(false);
            clone.data = first.data.slice(startOffset);
            fragment.appendChild(clone);
            if (extracting) first.data = first.data.slice(0, startOffset);
        } else if (first) {
            const clone = first.cloneNode(false);
            fragment.appendChild(clone);
            clone.appendChild(copyContents(subrange(startNode, startOffset, first, nodeLength(first)), extracting));
        }
        for (const child of contained) {
            fragment.appendChild(extracting ? child : child.cloneNode(true));
        }
        if (last && isCharData(last)) {
            const clone = last.cloneNode(false);
            clone.data = last.data.slice(0, endOffset);
            fragment.appendChild(clone);
            if (extracting) last.data = last.data.slice(endOffset);
        } else if (last) {
            const clone = last.cloneNode(false);
            fragment.appendChild(clone);
            clone.appendChild(copyContents(subrange(last, 0, endNode, endOffset), extracting));
        }
        if (extracting) collapseTo(range, newNode, newOffset);
        return fragment;
    };

    const deleteRangeContents = (range) => {
        const data = state.get(range);
        if (data.startContainer === data.endContainer && data.startOffset === data.endOffset) return;
        const { startContainer: startNode, startOffset, endContainer: endNode, endOffset } = data;
        if (startNode === endNode && isCharData(startNode)) {
            startNode.data = startNode.data.slice(0, startOffset) + startNode.data.slice(endOffset);
            collapseTo(range, startNode, startOffset);
            return;
        }
        const removable = containedNodes(range).filter((node) => !isContained(node.parentNode, range));
        const [newNode, newOffset] = collapsePointAfterRemoval(data);
        if (isCharData(startNode)) startNode.data = startNode.data.slice(0, startOffset);
        for (const node of removable) node.parentNode.removeChild(node);
        if (isCharData(endNode)) endNode.data = endNode.data.slice(endOffset);
        collapseTo(range, newNode, newOffset);
    };

    const insertIntoRange = (range, node) => {
        requireNode(node, "insertNode");
        const data = state.get(range);
        const start = data.startContainer;
        if (start.nodeType === 8 || (isText(start) && !start.parentNode) || start === node) {
            throw domError("HierarchyRequestError", "Failed to execute 'insertNode' on 'Range': The node to be inserted is not allowed here.");
        }
        let reference = isText(start) ? start : start.childNodes[data.startOffset] ?? null;
        const parent = reference ? reference.parentNode : start;
        if (isInclusiveAncestor(node, parent)) {
            throw domError("HierarchyRequestError", "Failed to execute 'insertNode' on 'Range': The new child element contains the parent.");
        }
        if (isText(start)) {
            const tail = splitText(start, data.startOffset);
            if (data.endContainer === start && data.endOffset > data.startOffset) {
                data.endContainer = tail;
                data.endOffset -= data.startOffset;
            }
            reference = tail;
        }
        if (node === reference) reference = node.nextSibling;
        if (node.parentNode) node.parentNode.removeChild(node);
        const insertAt = reference ? indexOf(reference) : nodeLength(parent);
        const count = node.nodeType === 11 ? node.childNodes.length : 1;
        const wasCollapsed = data.startContainer === data.endContainer && data.startOffset === data.endOffset;
        parent.insertBefore(node, reference);
        if (data.endContainer === parent && data.endOffset > insertAt) data.endOffset += count;
        if (wasCollapsed) {
            data.endContainer = parent;
            data.endOffset = insertAt + count;
        }
    };

    const contextualFragment = (range, html) => {
        const start = state.get(range).startContainer;
        let element = start.nodeType === 1 ? start : start.parentNode;
        if (element && (element.nodeType !== 1 || element.tagName === "HTML")) element = null;
        const owner = ownerOf(start);
        const holder = owner.createElement(element ? element.tagName.toLowerCase() : "body");
        holder.innerHTML = String(html);
        const fragment = owner.createDocumentFragment();
        while (holder.firstChild) fragment.appendChild(holder.firstChild);
        return fragment;
    };

    const plainRect = (rect) => ({ x: rect.x, y: rect.y, width: rect.width, height: rect.height });

    const textRects = (node, start, end) => {
        const numbers = globalThis.__pageframe_text_range_rects(node, start, end);
        const rects = [];
        for (let index = 0; index + 3 < numbers.length; index += 4) {
            rects.push({ x: numbers[index], y: numbers[index + 1], width: numbers[index + 2], height: numbers[index + 3] });
        }
        return rects;
    };

    const rangeRects = (range) => {
        const data = state.get(range);
        const { startContainer: startNode, startOffset, endContainer: endNode, endOffset } = data;
        if (startNode === endNode && isText(startNode)) return textRects(startNode, startOffset, endOffset);
        const rects = [];
        if (isText(startNode)) rects.push(...textRects(startNode, startOffset, startNode.data.length));
        for (const node of containedNodes(range)) {
            if (isText(node)) {
                rects.push(...textRects(node, 0, node.data.length));
            } else if (node.nodeType === 1 && !isContained(node.parentNode, range)) {
                rects.push(...Array.from(node.getClientRects(), plainRect));
            }
        }
        if (isText(endNode)) rects.push(...textRects(endNode, 0, endOffset));
        return rects;
    };

    const boundingRect = (rects) => {
        const sized = rects.filter((rect) => rect.width !== 0 || rect.height !== 0);
        if (sized.length === 0) return rects[0] ?? { x: 0, y: 0, width: 0, height: 0 };
        const left = Math.min(...sized.map((rect) => rect.x));
        const top = Math.min(...sized.map((rect) => rect.y));
        const right = Math.max(...sized.map((rect) => rect.x + rect.width));
        const bottom = Math.max(...sized.map((rect) => rect.y + rect.height));
        return { x: left, y: top, width: right - left, height: bottom - top };
    };

    const rangeText = (range) => {
        const data = state.get(range);
        const { startContainer: startNode, startOffset, endContainer: endNode, endOffset } = data;
        if (startNode === endNode && isText(startNode)) return startNode.data.slice(startOffset, endOffset);
        let text = isText(startNode) ? startNode.data.slice(startOffset) : "";
        for (const node of containedNodes(range)) {
            if (isText(node)) text += node.data;
        }
        if (isText(endNode)) text += endNode.data.slice(0, endOffset);
        return text;
    };

    const boundaryGetter = (key) => function () {
        const data = state.get(this);
        if (!data) throw new TypeError("Illegal invocation");
        return data[key];
    };

    class AbstractRange {
        constructor() {
            if (!constructing) throw new TypeError("Illegal constructor");
        }

        get collapsed() {
            const data = state.get(this);
            if (!data) throw new TypeError("Illegal invocation");
            return data.startContainer === data.endContainer && data.startOffset === data.endOffset;
        }
    }
    for (const key of ["startContainer", "startOffset", "endContainer", "endOffset"]) {
        Object.defineProperty(AbstractRange.prototype, key, { get: boundaryGetter(key), configurable: true, enumerable: true });
    }

    class StaticRange extends AbstractRange {
        constructor(init) {
            if (init === undefined || init === null) throw new TypeError("Failed to construct 'StaticRange': 1 argument required, but only 0 present.");
            constructing = true;
            try {
                super();
            } finally {
                constructing = false;
            }
            const startNode = requireNode(init.startContainer, "StaticRange");
            const endNode = requireNode(init.endContainer, "StaticRange");
            state.set(this, {
                startContainer: startNode,
                startOffset: toOffset(init.startOffset),
                endContainer: endNode,
                endOffset: toOffset(init.endOffset),
            });
        }
    }

    class Range extends AbstractRange {
        constructor() {
            constructing = true;
            try {
                super();
            } finally {
                constructing = false;
            }
            state.set(this, { startContainer: document, startOffset: 0, endContainer: document, endOffset: 0 });
        }

        get commonAncestorContainer() {
            return commonAncestor(state.get(this));
        }

        setStart(node, offset) {
            const position = toOffset(offset);
            checkBoundary(node, position, "setStart");
            setBoundary(this, true, node, position);
        }

        setEnd(node, offset) {
            const position = toOffset(offset);
            checkBoundary(node, position, "setEnd");
            setBoundary(this, false, node, position);
        }

        setStartBefore(node) {
            setBoundary(this, true, parentOrThrow(node, "setStartBefore"), indexOf(node));
        }

        setStartAfter(node) {
            setBoundary(this, true, parentOrThrow(node, "setStartAfter"), indexOf(node) + 1);
        }

        setEndBefore(node) {
            setBoundary(this, false, parentOrThrow(node, "setEndBefore"), indexOf(node));
        }

        setEndAfter(node) {
            setBoundary(this, false, parentOrThrow(node, "setEndAfter"), indexOf(node) + 1);
        }

        collapse(toStart = false) {
            const data = state.get(this);
            if (toStart) collapseTo(this, data.startContainer, data.startOffset);
            else collapseTo(this, data.endContainer, data.endOffset);
        }

        selectNode(node) {
            const parent = parentOrThrow(node, "selectNode");
            const index = indexOf(node);
            const data = state.get(this);
            data.startContainer = parent;
            data.startOffset = index;
            data.endContainer = parent;
            data.endOffset = index + 1;
        }

        selectNodeContents(node) {
            requireNode(node, "selectNodeContents");
            const data = state.get(this);
            data.startContainer = node;
            data.startOffset = 0;
            data.endContainer = node;
            data.endOffset = nodeLength(node);
        }

        compareBoundaryPoints(how, sourceRange) {
            const mode = Number(how) & 0xffff;
            if (mode > 3) throw domError("NotSupportedError", "Failed to execute 'compareBoundaryPoints' on 'Range': The comparison method provided must be one of 'START_TO_START', 'START_TO_END', 'END_TO_END', or 'END_TO_START'.");
            const source = state.get(sourceRange);
            if (!(sourceRange instanceof Range) || !source) throw new TypeError("Failed to execute 'compareBoundaryPoints' on 'Range': parameter 2 is not of type 'Range'.");
            const data = state.get(this);
            if (rootOf(data.startContainer) !== rootOf(source.startContainer)) {
                throw domError("WrongDocumentError", "Failed to execute 'compareBoundaryPoints' on 'Range': The source range is in a different document than this range.");
            }
            const thisPoint = mode === 0 || mode === 3 ? [data.startContainer, data.startOffset] : [data.endContainer, data.endOffset];
            const sourcePoint = mode === 0 || mode === 1 ? [source.startContainer, source.startOffset] : [source.endContainer, source.endOffset];
            return comparePoints(thisPoint[0], thisPoint[1], sourcePoint[0], sourcePoint[1]);
        }

        comparePoint(node, offset) {
            const position = toOffset(offset);
            const data = state.get(this);
            requireNode(node, "comparePoint");
            if (rootOf(node) !== rootOf(data.startContainer)) throw domError("WrongDocumentError", "Failed to execute 'comparePoint' on 'Range': The node provided and the range are not in the same tree.");
            checkBoundary(node, position, "comparePoint");
            if (comparePoints(node, position, data.startContainer, data.startOffset) === -1) return -1;
            if (comparePoints(node, position, data.endContainer, data.endOffset) === 1) return 1;
            return 0;
        }

        isPointInRange(node, offset) {
            const data = state.get(this);
            requireNode(node, "isPointInRange");
            if (rootOf(node) !== rootOf(data.startContainer)) return false;
            return this.comparePoint(node, offset) === 0;
        }

        intersectsNode(node) {
            requireNode(node, "intersectsNode");
            const data = state.get(this);
            if (rootOf(node) !== rootOf(data.startContainer)) return false;
            const parent = node.parentNode;
            if (!parent) return true;
            const index = indexOf(node);
            return comparePoints(parent, index, data.endContainer, data.endOffset) === -1
                && comparePoints(parent, index + 1, data.startContainer, data.startOffset) === 1;
        }

        cloneRange() {
            const data = state.get(this);
            const clone = newRange(data.startContainer, data.startOffset);
            setBoundary(clone, false, data.endContainer, data.endOffset);
            return clone;
        }

        detach() {}

        deleteContents() {
            deleteRangeContents(this);
        }

        extractContents() {
            return copyContents(this, true);
        }

        cloneContents() {
            return copyContents(this, false);
        }

        insertNode(node) {
            insertIntoRange(this, node);
        }

        surroundContents(newParent) {
            requireNode(newParent, "surroundContents");
            const data = state.get(this);
            const blocked = [data.startContainer, data.endContainer].some((node) => !isText(node) && isPartiallyContained(node, this));
            if (blocked) throw domError("InvalidStateError", "Failed to execute 'surroundContents' on 'Range': The Range has partially selected a non-Text node.");
            const fragment = copyContents(this, true);
            while (newParent.firstChild) newParent.removeChild(newParent.firstChild);
            insertIntoRange(this, newParent);
            newParent.appendChild(fragment);
            this.selectNode(newParent);
        }

        createContextualFragment(html) {
            return contextualFragment(this, html);
        }

        getClientRects() {
            void globalThis.DOMRect;
            return globalThis.__pageframe_rect_list(rangeRects(this));
        }

        getBoundingClientRect() {
            const rect = boundingRect(rangeRects(this));
            return new DOMRect(rect.x, rect.y, rect.width, rect.height);
        }

        toString() {
            return rangeText(this);
        }
    }

    const RANGE_CONSTANTS = [["START_TO_START", 0], ["START_TO_END", 1], ["END_TO_END", 2], ["END_TO_START", 3]];
    for (const [name, value] of RANGE_CONSTANTS) {
        Object.defineProperty(Range, name, { value, enumerable: true });
        Object.defineProperty(Range.prototype, name, { value, enumerable: true });
    }

    const newRange = (node, offset) => {
        const range = new Range();
        collapseTo(range, node, offset);
        return range;
    };

    for (const [name, value] of [["AbstractRange", AbstractRange], ["StaticRange", StaticRange], ["Range", Range]]) {
        Object.defineProperty(globalThis, name, { value, writable: true, configurable: true });
    }
    globalThis.__pageframe_create_range = () => new Range();
    globalThis.__pageframe_is_range = (value) => state.has(value) && value instanceof Range;
    globalThis.__pageframe_range_between = (anchorNode, anchorOffset, focusNode, focusOffset) => {
        const range = newRange(anchorNode, anchorOffset);
        setBoundary(range, comparePoints(focusNode, focusOffset, anchorNode, anchorOffset) === -1, focusNode, focusOffset);
        return range;
    };
