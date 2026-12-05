use keyboard_types::Modifiers;
use pageframe_dom::{Document, DocumentConfig};
use pageframe_traits::events::DomEvent;
use pageframe_traits::shell::{ColorScheme, Viewport};

use crate::ScriptDocument;
use crate::runtime::bootstrap::{
    MOD_CANVAS, MOD_ELEMENTS, MOD_EVENTS_EXT, MOD_GEOMETRY, MOD_LOCATION, MOD_MEDIA, MOD_NETWORK,
    MOD_OBSERVERS, MOD_STYLE, MOD_STYLESHEETS, MOD_WEB_APIS,
};

fn text_of(doc: &ScriptDocument, selector: &str) -> String {
    let inner = doc.inner();
    let node_id = inner
        .query_selector(selector)
        .expect("selector parses")
        .expect("node exists");
    inner.get_node(node_id).expect("node exists").text_content()
}

#[test]
fn static_html_never_boots_script_runtime() {
    let mut doc = ScriptDocument::from_html(
        "<html><body><button id='plain'>Hello</button></body></html>",
        DocumentConfig::default(),
    )
    .without_timer_thread();
    assert!(!doc.has_runtime());
    doc.execute_scripts();
    assert!(!doc.has_runtime());
    assert!(!doc.poll(None));
    assert!(!doc.has_runtime());

    let click = {
        let inner = doc.inner();
        let button = inner
            .query_selector("#plain")
            .expect("selector parses")
            .expect("#plain exists");
        DomEvent::new(
            button,
            inner
                .get_node(button)
                .expect("button node")
                .synthetic_click_event(Modifiers::empty()),
        )
    };
    doc.dispatch_dom_event(click);
    assert!(!doc.has_runtime());
}

#[test]
fn script_tag_boots_runtime_on_execute_scripts() {
    let mut doc = ScriptDocument::from_html(
        "<div id='out'></div><script>document.getElementById('out').textContent = 'ran';</script>",
        DocumentConfig::default(),
    )
    .without_timer_thread();
    assert!(!doc.has_runtime());
    doc.execute_scripts();
    assert!(doc.has_runtime());
    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
    assert_eq!(text_of(&doc, "#out"), "ran");
    assert_eq!(doc.loaded_modules(), 0);
}

#[test]
fn eval_boots_runtime_lazily_with_complete_ready_state() {
    let mut doc = ScriptDocument::from_html("<div id='out'></div>", DocumentConfig::default())
        .without_timer_thread();
    doc.execute_scripts();
    assert!(!doc.has_runtime());
    doc.eval("document.getElementById('out').textContent = document.readyState;");
    assert!(doc.has_runtime());
    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
    assert_eq!(text_of(&doc, "#out"), "complete");
    assert_eq!(doc.loaded_modules(), 0);
}

#[test]
fn inline_onclick_boots_runtime_lazily_on_click() {
    let mut doc = ScriptDocument::from_html(
        "<button id='btn' onclick=\"out.textContent = this.id + ':' + event.type\">Go</button><div id='out'></div>",
        DocumentConfig::default(),
    )
    .without_timer_thread();
    doc.execute_scripts();
    assert!(!doc.has_runtime());
    assert!(!doc.poll(None));
    assert!(!doc.has_runtime());

    let click = {
        let inner = doc.inner();
        let button = inner
            .query_selector("#btn")
            .expect("selector parses")
            .expect("#btn exists");
        DomEvent::new(
            button,
            inner
                .get_node(button)
                .expect("button node")
                .synthetic_click_event(Modifiers::empty()),
        )
    };
    doc.dispatch_dom_event(click);
    assert!(doc.has_runtime());
    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
    assert_eq!(text_of(&doc, "#out"), "btn:click");
}

#[test]
fn lazy_bootstrap_modules_load_only_when_accessed() {
    let mut doc = ScriptDocument::from_html(
        "<style>body { color: black; }</style><div id='box'></div><dialog id='dlg'></dialog>",
        DocumentConfig::default(),
    )
    .without_timer_thread();

    doc.eval("const check = 1 + 1;");
    assert_eq!(doc.loaded_modules(), 0);

    let steps: &[(&str, u16)] = &[
        (
            "const mat = new DOMMatrix([1, 0, 0, 1, 5, 6]); if (!(mat instanceof DOMMatrix) || mat.e !== 5) throw new Error('geometry');",
            MOD_GEOMETRY,
        ),
        (
            "const params = new URL('https://example.test/?k=1').searchParams; if (params.get('k') !== '1' || typeof fetch !== 'function') throw new Error('network');",
            MOD_NETWORK,
        ),
        (
            "const mo = new MutationObserver(() => {}); if (!(mo instanceof MutationObserver)) throw new Error('observers');",
            MOD_OBSERVERS,
        ),
        (
            "if (document.styleSheets.length !== 1 || !(document.styleSheets[0] instanceof CSSStyleSheet) || document.fonts.status !== 'loaded') throw new Error('stylesheets');",
            MOD_STYLESHEETS,
        ),
        (
            "const canvas = document.createElement('canvas'); const ctx = canvas.getContext('2d'); if (!(ctx instanceof CanvasRenderingContext2D)) throw new Error('canvas');",
            MOD_CANVAS,
        ),
        (
            "const box = document.getElementById('box'); box.style.color = 'red'; if (box.style.color !== 'red' || !(box.style instanceof CSSStyleDeclaration)) throw new Error('style');",
            MOD_STYLE,
        ),
        (
            "if (typeof document.URL !== 'string' || window.location !== document.location || history.length < 1) throw new Error('location');",
            MOD_LOCATION,
        ),
        (
            "const ev = new MouseEvent('click', { clientX: 7 }); if (!(ev instanceof MouseEvent) || !(ev instanceof UIEvent) || ev.clientX !== 7) throw new Error('events_ext');",
            MOD_EVENTS_EXT,
        ),
        (
            "const img = new Image(4, 5); const dlg = document.getElementById('dlg'); if (img.width !== 4 || dlg.open !== false) throw new Error('elements');",
            MOD_ELEMENTS,
        ),
        (
            "localStorage.setItem('k', 'v'); if (localStorage.getItem('k') !== 'v' || typeof performance.now() !== 'number' || typeof matchMedia !== 'function') throw new Error('web_apis');",
            MOD_WEB_APIS,
        ),
        (
            "const audio = new AudioContext(); if (!(audio instanceof AudioContext) || !(HTMLVideoElement.prototype instanceof HTMLMediaElement)) throw new Error('media');",
            MOD_MEDIA,
        ),
    ];

    let mut expected = 0_u16;
    for &(script, module_bit) in steps {
        doc.eval(script);
        expected |= module_bit;
        assert_eq!(doc.loaded_modules(), expected);
    }

    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
}

#[test]
fn deliver_media_changes_skips_unloaded_web_apis_and_fires_after_load() {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
        ..Default::default()
    };
    let mut doc = ScriptDocument::from_html("<div id='out'></div>", config).without_timer_thread();
    doc.eval("const check = 1 + 1;");
    assert_eq!(doc.loaded_modules(), 0);

    doc.poll(None);
    doc.inner_mut()
        .set_viewport(Viewport::new(800, 600, 1.0, ColorScheme::Dark));
    assert!(!doc.poll(None));
    assert_eq!(doc.loaded_modules(), 0);

    doc.eval(
        r#"
        const list = matchMedia("(prefers-color-scheme: light)");
        const seen = [list.matches];
        list.addEventListener("change", (event) => {
            seen.push(event.matches, event instanceof MediaQueryListEvent);
            document.getElementById("out").textContent = seen.join(",");
        });
        "#,
    );
    assert_eq!(doc.loaded_modules(), MOD_WEB_APIS);

    doc.inner_mut()
        .set_viewport(Viewport::new(800, 600, 1.0, ColorScheme::Light));
    assert!(doc.poll(None));
    assert_eq!(doc.loaded_modules(), MOD_WEB_APIS | MOD_EVENTS_EXT);
    assert_eq!(text_of(&doc, "#out"), "false,true,true");
    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
}

#[test]
fn location_loads_on_fragment_click_and_not_on_visibility_event() {
    let config = DocumentConfig {
        base_url: Some("http://example.test/page".to_string()),
        ..Default::default()
    };
    let mut doc = ScriptDocument::from_html(
        "<a id='link' href='#section'>Go</a><div id='out'></div>",
        config,
    )
    .without_timer_thread();
    doc.eval(
        "let visEvents = 0; document.addEventListener('visibilitychange', () => { visEvents++; });",
    );
    assert_eq!(doc.loaded_modules(), 0);

    assert!(doc.set_hidden(true));
    assert_eq!(doc.loaded_modules(), 0);

    let click = {
        let inner = doc.inner();
        let link = inner
            .query_selector("#link")
            .expect("selector parses")
            .expect("#link exists");
        DomEvent::new(
            link,
            inner
                .get_node(link)
                .expect("link node")
                .synthetic_click_event(Modifiers::empty()),
        )
    };
    doc.dispatch_dom_event(click);
    assert_eq!(doc.loaded_modules() & MOD_LOCATION, MOD_LOCATION);

    doc.eval("document.getElementById('out').textContent = [visEvents, document.hidden, document.visibilityState, location.hash].join(',');");
    assert_eq!(text_of(&doc, "#out"), "1,true,hidden,#section");
    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
}

#[test]
fn style_loads_lazily_on_computed_style_global_and_rule_style() {
    let mut doc_computed =
        ScriptDocument::from_html("<div id='box'></div>", DocumentConfig::default())
            .without_timer_thread();
    doc_computed.eval("const cs = getComputedStyle(document.getElementById('box')); if (!(cs instanceof CSSStyleDeclaration) || typeof cs.display !== 'string') throw new Error('computed');");
    assert_eq!(doc_computed.loaded_modules(), MOD_STYLE);
    assert_eq!(doc_computed.take_js_errors(), Vec::<String>::new());

    let mut doc_global =
        ScriptDocument::from_html("<div></div>", DocumentConfig::default()).without_timer_thread();
    doc_global.eval("if (typeof CSSStyleDeclaration !== 'function') throw new Error('global');");
    assert_eq!(doc_global.loaded_modules(), MOD_STYLE);
    assert_eq!(doc_global.take_js_errors(), Vec::<String>::new());

    let mut doc_rule = ScriptDocument::from_html(
        "<style>.card { color: red; }</style>",
        DocumentConfig::default(),
    )
    .without_timer_thread();
    doc_rule.eval("const rule = document.styleSheets[0].cssRules[0]; if (typeof rule.selectorText !== 'string') throw new Error('sheet');");
    assert_eq!(doc_rule.loaded_modules(), MOD_STYLESHEETS);
    doc_rule.eval("const col = document.styleSheets[0].cssRules[0].style.color; if (!col) throw new Error('rule style');");
    assert_eq!(doc_rule.loaded_modules(), MOD_STYLESHEETS | MOD_STYLE);
    assert_eq!(doc_rule.take_js_errors(), Vec::<String>::new());
}

#[test]
fn events_ext_stays_unloaded_for_plain_events_and_loads_for_ui_events() {
    let mut doc = ScriptDocument::from_html(
        "<button id='btn'>Go</button><div id='out'></div>",
        DocumentConfig::default(),
    )
    .without_timer_thread();
    doc.eval(
        r#"
        const bus = new EventTarget();
        let hits = 0;
        bus.addEventListener("ping", () => hits++);
        bus.dispatchEvent(new Event("ping"));
        if (hits !== 1 || !(window instanceof EventTarget)) throw new Error("core events");
        document.getElementById("btn").addEventListener("click", (event) => {
            document.getElementById("out").textContent = [
                event instanceof PointerEvent,
                event instanceof MouseEvent,
                event instanceof UIEvent,
                event instanceof Event,
            ].join(",");
        });
        "#,
    );
    assert_eq!(doc.loaded_modules(), 0);

    let click = {
        let inner = doc.inner();
        let button = inner
            .query_selector("#btn")
            .expect("selector parses")
            .expect("#btn exists");
        DomEvent::new(
            button,
            inner
                .get_node(button)
                .expect("button node")
                .synthetic_click_event(Modifiers::empty()),
        )
    };
    doc.dispatch_dom_event(click);
    assert_eq!(doc.loaded_modules(), MOD_EVENTS_EXT);
    assert_eq!(text_of(&doc, "#out"), "true,true,true,true");
    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
}

#[test]
fn named_element_globals_do_not_trigger_or_shadow_new_lazy_modules() {
    let mut doc = ScriptDocument::from_html(
        "<div id='localStorage'></div><div id='location'></div><div id='MouseEvent'></div><div id='CSSStyleDeclaration'></div><div id='Image'></div><div id='out'></div>",
        DocumentConfig::default(),
    )
    .without_timer_thread();
    doc.eval("const check = 1 + 1;");
    assert_eq!(doc.loaded_modules(), 0);

    doc.eval(
        r#"
        document.getElementById("out").textContent = [
            typeof localStorage.setItem,
            typeof location.href,
            typeof MouseEvent,
            typeof CSSStyleDeclaration,
            typeof Image,
            localStorage instanceof Element,
            location instanceof Element,
        ].join(",");
        "#,
    );
    assert_eq!(
        doc.loaded_modules(),
        MOD_WEB_APIS | MOD_LOCATION | MOD_EVENTS_EXT | MOD_STYLE | MOD_ELEMENTS
    );
    assert_eq!(
        text_of(&doc, "#out"),
        "function,string,function,function,function,false,false"
    );
    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
}
