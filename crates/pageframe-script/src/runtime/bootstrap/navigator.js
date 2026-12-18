    {
        const token = Symbol("WindowControlsOverlay");
        class WindowControlsOverlay extends BaseEventTarget {
            ongeometrychange = null;
            constructor(key) {
                if (key !== token) throw new TypeError("Illegal constructor");
                super();
            }
            get visible() { return false; }
            getTitlebarAreaRect() { return new DOMRect(0, 0, 0, 0); }
            get [Symbol.toStringTag]() { return "WindowControlsOverlay"; }
        }
        const overlay = new WindowControlsOverlay(token);
        if (!Object.hasOwn(globalThis, "WindowControlsOverlay")) {
            globalThis.WindowControlsOverlay = WindowControlsOverlay;
        }
        const canInstallProto = globalThis.__pageframe_can_install_proto;
        if (
            globalThis.navigator
            && typeof globalThis.navigator === "object"
            && (!canInstallProto || canInstallProto(globalThis.navigator, "windowControlsOverlay"))
        ) {
            Object.defineProperty(globalThis.navigator, "windowControlsOverlay", {
                get: () => overlay,
                enumerable: true,
                configurable: true,
            });
        }
    }
