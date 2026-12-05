    // `document.fonts` (FontFaceSet) stub: all fonts report as loaded
    const fontFaceSet = {
        status: "loaded",
        size: 0,
        check: () => true,
        load: () => Promise.resolve([]),
        forEach() {},
        addEventListener() {},
        removeEventListener() {},
        dispatchEvent() {
            return true;
        },
    };
    fontFaceSet.ready = Promise.resolve(fontFaceSet);
    {
        const docProto = Object.getPrototypeOf(document);
        const canInstallProto = globalThis.__pageframe_can_install_proto;
        if (!canInstallProto || canInstallProto(docProto, "fonts")) {
            Object.defineProperty(docProto, "fonts", {
                get() {
                    return fontFaceSet;
                },
                enumerable: true,
                configurable: true,
            });
        }
    }
