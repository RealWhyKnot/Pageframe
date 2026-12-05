use std::time::Duration;

use pageframe_dom::{Document, DocumentConfig};
use pageframe_script::ScriptDocument;
use pageframe_traits::shell::{ColorScheme, Viewport};

fn eval_messages(html: &str, script: &str) -> Vec<String> {
    let mut doc = ScriptDocument::from_html(html, DocumentConfig::default()).without_timer_thread();
    doc.eval(&format!(
        "const say = (value) => __pageframe_send_message(String(value));\n{script}"
    ));
    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
    doc.take_messages()
}

#[test]
fn lazy_modules_preserve_instanceof_and_prototype_chains() {
    let geometry = eval_messages(
        "<div id='box' style='width:40px;height:20px'></div>",
        r#"
        const rect = document.getElementById("box").getBoundingClientRect();
        const matrix = new DOMMatrix([1, 0, 0, 1, 10, 20]);
        say([
            rect instanceof DOMRect,
            rect instanceof DOMRectReadOnly,
            matrix instanceof DOMMatrix,
            matrix instanceof DOMMatrixReadOnly,
            matrix.e,
            matrix.f,
            typeof MessageChannel,
        ].join(","));
        "#,
    );
    assert_eq!(geometry, ["true,true,true,true,10,20,function"]);

    let media = eval_messages(
        "<video id='vid'></video><audio id='aud'></audio><div id='box'></div>",
        r#"
        const audioCtx = new AudioContext();
        const vid = document.getElementById("vid");
        const aud = document.getElementById("aud");
        const box = document.getElementById("box");
        say([
            audioCtx instanceof AudioContext,
            audioCtx instanceof BaseAudioContext,
            HTMLVideoElement.prototype instanceof HTMLMediaElement,
            HTMLAudioElement.prototype instanceof HTMLMediaElement,
            HTMLDivElement.prototype instanceof HTMLMediaElement,
            vid instanceof HTMLVideoElement,
            vid instanceof HTMLMediaElement,
            aud instanceof HTMLAudioElement,
            aud instanceof HTMLMediaElement,
            box instanceof HTMLMediaElement,
            typeof HTMLMediaElement.prototype.play,
            HTMLMediaElement.HAVE_ENOUGH_DATA,
        ].join(","));
        "#,
    );
    assert_eq!(
        media,
        ["true,true,true,true,false,true,true,true,true,false,function,4"]
    );

    let stylesheets = eval_messages(
        "<style>.card { color: red; }</style>",
        r#"
        const sheet = document.styleSheets[0];
        const rule = sheet.cssRules[0];
        say([
            document.styleSheets instanceof StyleSheetList,
            sheet instanceof CSSStyleSheet,
            rule instanceof CSSStyleRule,
            rule instanceof CSSRule,
            document.fonts.status,
            document.fonts === document.fonts,
        ].join(","));
        "#,
    );
    assert_eq!(stylesheets, ["true,true,true,true,loaded,true"]);
}

#[test]
fn lazy_modules_preserve_canvas_network_and_observer_prototypes() {
    let canvas = eval_messages(
        "<body></body>",
        r#"
        const blank = document.createElement("canvas");
        blank.width = 2;
        blank.height = 2;
        const dataUrl = blank.toDataURL();
        const ctx = blank.getContext("2d");
        const off = new OffscreenCanvas(4, 4);
        say([
            dataUrl.startsWith("data:image/png;base64,"),
            ctx instanceof CanvasRenderingContext2D,
            off instanceof OffscreenCanvas,
            ctx.getTransform() instanceof DOMMatrix,
        ].join(","));
        "#,
    );
    assert_eq!(canvas, ["true,true,true,true"]);

    let network = eval_messages(
        "<body></body>",
        r#"
        const url = new URL("https://example.test/page?a=1&b=2");
        url.searchParams.set("a", "9");
        const controller = new AbortController();
        const response = new Response("ok", { status: 201 });
        say([
            url.search,
            url.searchParams instanceof URLSearchParams,
            typeof fetch,
            controller.signal instanceof AbortSignal,
            response instanceof Response,
            response.headers instanceof Headers,
            response.status,
        ].join(","));
        "#,
    );
    assert_eq!(network, ["?a=9&b=2,true,function,true,true,true,201"]);

    let observers = eval_messages(
        "<div id='target'></div>",
        r#"
        const mo = new MutationObserver(() => {});
        const ro = new ResizeObserver(() => {});
        const io = new IntersectionObserver(() => {});
        say([
            mo instanceof MutationObserver,
            ro instanceof ResizeObserver,
            io instanceof IntersectionObserver,
        ].join(","));
        "#,
    );
    assert_eq!(observers, ["true,true,true"]);
}

#[test]
fn inner_html_teardown_drops_unreferenced_nodes_and_keeps_wrapped_nodes() {
    let mut doc = ScriptDocument::from_html("<div id='root'></div>", DocumentConfig::default())
        .without_timer_thread();
    doc.eval("const root = document.getElementById('root'); root.innerHTML = '<div><span>0</span></div>';");
    let baseline_nodes = doc.inner().tree().len();

    doc.eval(
        r#"
        for (let idx = 1; idx <= 200; idx++) {
            root.innerHTML = `<div class="row"><span>${idx}</span><b>item</b></div>`;
        }
        "#,
    );
    let after_churn = doc.inner().tree().len();
    assert!(
        after_churn <= baseline_nodes + 4,
        "expected SlotMap node count to stay bounded: baseline={baseline_nodes}, after_churn={after_churn}"
    );

    // A wrapped child detached by innerHTML replacement must stay alive and re-attachable.
    doc.eval(
        r#"
        root.innerHTML = `<p id="keep"><span>alive</span></p><p>discard</p>`;
        const keep = document.getElementById("keep");
        root.innerHTML = "";
        root.appendChild(keep);
        __pageframe_send_message(keep.textContent + ":" + root.children.length);
        "#,
    );
    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
    assert_eq!(doc.take_messages(), ["alive:1"]);
}

#[test]
fn style_class_list_and_dataset_identity_and_class_lookup() {
    let messages = eval_messages(
        r#"<div id="a" class="alpha beta"></div><div id="b" class="beta gamma"></div><div id="c"></div>"#,
        r#"
        const alpha = document.getElementById("a");
        const style1 = alpha.style;
        const style2 = alpha.style;
        style1.color = "red";
        style1.color = "red";
        const colorBefore = style2.color;
        const removed = style2.removeProperty("color");
        const removedAgain = style2.removeProperty("color");

        const cl1 = alpha.classList;
        const cl2 = alpha.classList;
        cl1.add("delta");
        cl1.add("delta");
        cl2.remove("alpha");

        const ds1 = alpha.dataset;
        const ds2 = alpha.dataset;
        ds1.userName = "ada";

        const byBeta = document.getElementsByClassName("beta");
        const byDup = document.getElementsByClassName("delta delta");

        say([
            style1 === style2,
            colorBefore,
            removed,
            removedAgain,
            cl1 === cl2,
            cl1.contains("delta"),
            cl1.contains("alpha"),
            ds1 === ds2,
            alpha.getAttribute("data-user-name"),
            byBeta.length,
            byDup.length,
            byDup[0] === alpha,
        ].join(","));
        "#,
    );
    assert_eq!(
        messages,
        ["true,red,red,,true,true,false,true,ada,2,1,true"]
    );
}

#[test]
fn observer_polling_stops_after_unobserve_and_disconnect() {
    let mut doc = ScriptDocument::from_html(
        "<div id='box' style='width:50px;height:50px'></div>",
        DocumentConfig::default(),
    )
    .without_timer_thread()
    .with_virtual_time();
    doc.inner_mut()
        .set_viewport(Viewport::new(800, 600, 1.0, ColorScheme::Light));

    doc.eval(
        r#"
        {
            const box = document.getElementById("box");
            const ro = new ResizeObserver(() => {});
            ro.observe(box);
            ro.unobserve(box);
        }
        "#,
    );
    // Advance one frame so the initial wake rAF runs and sees zero remaining targets.
    let now = doc.clock_now();
    doc.advance_clock_to(now + Duration::from_millis(20));
    doc.poll(None);
    assert_eq!(doc.next_timer_deadline(), None);

    // Observing a detached element keeps slow 200ms polling active so appending
    // it later still fires the observer; disconnect() stops all timers completely.
    doc.eval(
        r#"
        const detached = document.createElement("div");
        detached.style.width = "40px";
        detached.style.height = "30px";
        let fires = 0;
        const ro2 = new ResizeObserver((entries) => {
            fires += entries.length;
            __pageframe_send_message("resized:" + fires);
        });
        ro2.observe(detached);
        "#,
    );
    let now = doc.clock_now();
    doc.advance_clock_to(now + Duration::from_millis(250));
    doc.poll(None);
    assert_eq!(doc.take_messages(), Vec::<String>::new());
    assert!(doc.next_timer_deadline().is_some());

    doc.eval("document.body.appendChild(detached);");
    let now = doc.clock_now();
    doc.advance_clock_to(now + Duration::from_millis(250));
    doc.poll(None);
    assert_eq!(doc.take_messages(), ["resized:1"]);

    doc.eval("ro2.disconnect();");
    assert_eq!(doc.next_timer_deadline(), None);
    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
}

#[test]
fn inline_event_handler_caches_suppresses_on_null_and_re_enables_on_set_attribute() {
    let messages = eval_messages(
        r#"<button id="btn" onclick="window.__hits = (window.__hits || 0) + 1;"></button>"#,
        r#"
        const btn = document.getElementById("btn");
        const firstRead = btn.onclick;
        const secondRead = btn.onclick;
        btn.dispatchEvent(new MouseEvent("click", { bubbles: true }));
        const afterFirstClick = window.__hits;

        btn.onclick = null;
        const afterNull = btn.onclick;
        btn.dispatchEvent(new MouseEvent("click", { bubbles: true }));
        const afterSuppressedClick = window.__hits;

        btn.setAttribute("onclick", "window.__hits += 10;");
        const afterSetAttr = typeof btn.onclick;
        btn.dispatchEvent(new MouseEvent("click", { bubbles: true }));
        const afterReEnabledClick = window.__hits;

        btn.onclick = {};
        const afterNonCallable = btn.onclick;
        btn.dispatchEvent(new MouseEvent("click", { bubbles: true }));
        const afterNonCallableClick = window.__hits;

        btn.removeAttribute("onclick");
        btn.dispatchEvent(new MouseEvent("click", { bubbles: true }));
        const afterRemoveAttr = btn.onclick;

        say([
            typeof firstRead,
            firstRead === secondRead,
            afterFirstClick,
            afterNull === null,
            afterSuppressedClick,
            afterSetAttr,
            afterReEnabledClick,
            afterNonCallable === null,
            afterNonCallableClick,
            afterRemoveAttr === null,
        ].join(","));
        "#,
    );
    assert_eq!(
        messages,
        ["function,true,1,true,1,function,11,true,11,true"]
    );
}

#[test]
fn overriding_one_lazy_global_preserves_sibling_exports() {
    let network = eval_messages(
        "<body></body>",
        r#"
        window.fetch = () => "mock";
        window.AbortController = class CustomAbortController {};
        const headers = new Headers({ "x-test": "1" });
        const response = new Response("ok", { status: 202 });
        say([
            fetch(),
            headers.get("x-test"),
            response.status,
            typeof AbortSignal,
            new AbortController().constructor.name,
        ].join(","));
        "#,
    );
    assert_eq!(network, ["mock,1,202,function,CustomAbortController"]);

    let observers = eval_messages(
        "<body></body>",
        r#"
        window.ResizeObserver = class CustomResizeObserver {};
        window.IntersectionObserver = class CustomIntersectionObserver {};
        say([
            typeof ResizeObserverEntry,
            typeof IntersectionObserverEntry,
            new ResizeObserver().constructor.name,
            new IntersectionObserver().constructor.name,
        ].join(","));
        "#,
    );
    assert_eq!(
        observers,
        ["function,function,CustomResizeObserver,CustomIntersectionObserver"]
    );

    let geometry = eval_messages(
        "<body></body>",
        r#"
        window.MessageChannel = class CustomMessageChannel {};
        say([
            typeof MessagePort,
            new MessageChannel().constructor.name,
        ].join(","));
        "#,
    );
    assert_eq!(geometry, ["function,CustomMessageChannel"]);
}

#[test]
fn canvas_user_overrides_do_not_break_lazy_canvas_initialization() {
    let nulled = eval_messages(
        "<body></body>",
        r#"
        window.CanvasRenderingContext2D = null;
        const canvas = document.createElement("canvas");
        const ctx = canvas.getContext("2d");
        const matrix = ctx.getTransform();
        const img = ctx.createImageData(2, 2);
        say([
            window.CanvasRenderingContext2D === null,
            typeof OffscreenCanvasRenderingContext2D,
            ctx instanceof OffscreenCanvasRenderingContext2D,
            matrix instanceof DOMMatrix,
            img instanceof ImageData,
        ].join(","));
        "#,
    );
    assert_eq!(nulled, ["true,function,true,true,true"]);

    let custom = eval_messages(
        "<body></body>",
        r#"
        class CustomCanvasCtx {}
        window.CanvasRenderingContext2D = CustomCanvasCtx;
        const canvas = document.createElement("canvas");
        const ctx = canvas.getContext("2d");
        const matrix = ctx.getTransform();
        say([
            window.CanvasRenderingContext2D === CustomCanvasCtx,
            "getTransform" in CustomCanvasCtx.prototype,
            OffscreenCanvasRenderingContext2D !== CustomCanvasCtx,
            ctx instanceof OffscreenCanvasRenderingContext2D,
            matrix instanceof DOMMatrix,
        ].join(","));
        "#,
    );
    assert_eq!(custom, ["true,false,true,true,true"]);
}

#[test]
fn media_user_overrides_do_not_break_lazy_media_initialization() {
    let nulled = eval_messages(
        "<body></body>",
        r#"
        window.HTMLMediaElement = null;
        const audioCtx = new AudioContext();
        const video = document.createElement("video");
        say([
            window.HTMLMediaElement === null,
            audioCtx instanceof AudioContext,
            video instanceof HTMLVideoElement,
            typeof video.play,
            video.HAVE_ENOUGH_DATA,
        ].join(","));
        "#,
    );
    assert_eq!(nulled, ["true,true,true,function,4"]);

    let custom = eval_messages(
        "<body></body>",
        r#"
        class CustomMediaElement {}
        window.HTMLMediaElement = CustomMediaElement;
        const audioCtx = new AudioContext();
        const video = document.createElement("video");
        say([
            window.HTMLMediaElement === CustomMediaElement,
            "HAVE_ENOUGH_DATA" in CustomMediaElement,
            audioCtx instanceof AudioContext,
            video instanceof HTMLVideoElement,
            typeof video.play,
            video.HAVE_ENOUGH_DATA,
        ].join(","));
        "#,
    );
    assert_eq!(custom, ["true,false,true,true,function,4"]);
}

#[test]
fn repeated_lazy_global_and_prototype_access_stays_consistent() {
    let messages = eval_messages(
        "<body></body>",
        r#"
        const makeMatrix = (tx) => new DOMMatrix([1, 0, 0, 1, tx, 0]).e;
        const matrixValues = [1, 2, 3, 4].map(makeMatrix);
        const makeParams = (idx) => new URL("https://example.test/?k=" + idx).searchParams.get("k");
        const paramValues = [0, 1, 2, 3].map(makeParams);
        const readFonts = () => document.fonts.status;
        const fontValues = [0, 1, 2].map(readFonts);
        say([
            matrixValues.join(":"),
            paramValues.join(":"),
            fontValues.join(":"),
        ].join("|"));
        "#,
    );
    assert_eq!(messages, ["1:2:3:4|0:1:2:3|loaded:loaded:loaded"]);
}
