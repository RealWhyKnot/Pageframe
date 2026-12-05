use keyboard_types::Modifiers;
use pageframe_dom::{Document, DocumentConfig};
use pageframe_traits::events::DomEvent;

use crate::ScriptDocument;
use crate::runtime::bootstrap::{
    MOD_CANVAS, MOD_GEOMETRY, MOD_MEDIA, MOD_NETWORK, MOD_OBSERVERS, MOD_STYLESHEETS,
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
        "<style>body { color: black; }</style><div id='box'></div>",
        DocumentConfig::default(),
    )
    .without_timer_thread();

    doc.eval("const check = 1 + 1;");
    assert_eq!(doc.loaded_modules(), 0);

    doc.eval("const mat = new DOMMatrix([1, 0, 0, 1, 5, 6]); if (!(mat instanceof DOMMatrix) || mat.e !== 5) throw new Error('geometry');");
    assert_eq!(doc.loaded_modules(), MOD_GEOMETRY);

    doc.eval("const params = new URL('https://example.test/?k=1').searchParams; if (params.get('k') !== '1' || typeof fetch !== 'function') throw new Error('network');");
    assert_eq!(doc.loaded_modules(), MOD_GEOMETRY | MOD_NETWORK);

    doc.eval("const mo = new MutationObserver(() => {}); if (!(mo instanceof MutationObserver)) throw new Error('observers');");
    assert_eq!(
        doc.loaded_modules(),
        MOD_GEOMETRY | MOD_NETWORK | MOD_OBSERVERS
    );

    doc.eval("if (document.styleSheets.length !== 1 || !(document.styleSheets[0] instanceof CSSStyleSheet) || document.fonts.status !== 'loaded') throw new Error('stylesheets');");
    assert_eq!(
        doc.loaded_modules(),
        MOD_GEOMETRY | MOD_NETWORK | MOD_OBSERVERS | MOD_STYLESHEETS
    );

    doc.eval("const canvas = document.createElement('canvas'); const ctx = canvas.getContext('2d'); if (!(ctx instanceof CanvasRenderingContext2D)) throw new Error('canvas');");
    assert_eq!(
        doc.loaded_modules(),
        MOD_GEOMETRY | MOD_NETWORK | MOD_OBSERVERS | MOD_STYLESHEETS | MOD_CANVAS
    );

    doc.eval("const audio = new AudioContext(); if (!(audio instanceof AudioContext) || !(HTMLVideoElement.prototype instanceof HTMLMediaElement)) throw new Error('media');");
    assert_eq!(
        doc.loaded_modules(),
        MOD_GEOMETRY | MOD_NETWORK | MOD_OBSERVERS | MOD_STYLESHEETS | MOD_CANVAS | MOD_MEDIA
    );

    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
}
