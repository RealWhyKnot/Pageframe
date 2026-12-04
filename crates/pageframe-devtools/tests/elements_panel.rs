//! Integration test: connect to the CDP server over HTTP/WebSocket and
//! exercise the Elements-panel message sequence against a real document.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pageframe_devtools::{CdpServer, DevtoolsWaker, DocumentProvider, PickerEvent};
use pageframe_dom::{BaseDocument, DocumentConfig};
use pageframe_html::HtmlDocument;
use pageframe_traits::shell::{ColorScheme, Viewport};
use serde_json::json;
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

struct TestWaker(Mutex<Sender<()>>);
impl DevtoolsWaker for TestWaker {
    fn wake(&self) {
        let _ = self.0.lock().expect("test waker mutex poisoned").send(());
    }
}

struct SingleDocProvider(BaseDocument);
impl DocumentProvider for SingleDocProvider {
    fn document_ids(&self) -> Vec<usize> {
        vec![self.0.id()]
    }
    fn with_document(&mut self, id: usize, cb: &mut dyn FnMut(&mut BaseDocument)) {
        if id == self.0.id() {
            // Re-resolve styles/layout before each access, as the shell's
            // event loop does between commands (after a mutation's redraw)
            self.0.resolve(0.0);
            cb(&mut self.0);
        }
    }
}

type Ws = WebSocket<MaybeTlsStream<TcpStream>>;

/// Read WebSocket messages until a reply to the given command id arrives,
/// collecting any events received before it
fn read_reply(ws: &mut Ws, id: u64, events: &mut Vec<serde_json::Value>) -> serde_json::Value {
    loop {
        let msg = ws.read().expect("read ws message");
        let Message::Text(text) = msg else { continue };
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        if parsed.get("id").and_then(serde_json::Value::as_u64) == Some(id) {
            assert!(
                parsed.get("error").is_none(),
                "command {id} failed: {parsed}"
            );
            return parsed["result"].clone();
        }
        if parsed.get("method").is_some() {
            events.push(parsed);
        }
    }
}

/// Read WebSocket messages until an event with the given method arrives,
/// collecting other events into `events`
fn read_event(ws: &mut Ws, method: &str, events: &mut Vec<serde_json::Value>) -> serde_json::Value {
    loop {
        let msg = ws.read().expect("read ws message");
        let Message::Text(text) = msg else { continue };
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        if parsed.get("method").and_then(serde_json::Value::as_str) == Some(method) {
            return parsed["params"].clone();
        }
        if parsed.get("method").is_some() {
            events.push(parsed);
        }
    }
}

fn send_command(ws: &mut Ws, id: u64, method: &str, params: &serde_json::Value) {
    let msg = json!({ "id": id, "method": method, "params": params });
    ws.send(Message::text(msg.to_string())).expect("send ws");
}

/// Read WebSocket messages until a reply to the given command id arrives,
/// asserting that it is an error reply
fn expect_error(ws: &mut Ws, id: u64) {
    loop {
        let msg = ws.read().expect("read ws message");
        let Message::Text(text) = msg else { continue };
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        if parsed.get("id").and_then(serde_json::Value::as_u64) == Some(id) {
            assert!(parsed.get("error").is_some(), "command {id} should fail");
            return;
        }
    }
}

#[test]
fn elements_panel_session() {
    let html = "<html><head><title>Test Page</title></head>\
         <body><div id=\"container\" style=\"display: flex\">\
         <span class=\"a\">Hello</span> <span class=\"b\">World</span>\
         </div><p id=\"para\" style=\"width: 100px\">aaaa aaaa \
         <span id=\"wrapped\">bbbb bbbb bbbb bbbb</span> aaaa</p>\
         <div id=\"abs\" style=\"position: absolute; top: 20px; left: 30px; \
         width: 50px; height: 40px\"></div><div id=\"bb\" style=\"box-sizing: \
         border-box; width: 60px; height: 50px; padding: 5px; \
         border: 2px solid black\"></div><div id=\"voids\"><img alt=\"x\"><br>\
         text<input type=\"text\"></div><!-- marker comment --></body></html>";
    let mut doc: BaseDocument = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport::new(1200, 800, 1.0, ColorScheme::Light)),
            ..Default::default()
        },
    )
    .into();
    doc.resolve(0.0);
    let mut provider = SingleDocProvider(doc);
    let doc_id = provider.0.id();

    let (wake_sender, wake_receiver) = channel();
    let mut server = CdpServer::new(Arc::new(TestWaker(Mutex::new(wake_sender))));
    // Port 0: let the OS assign a free port
    server.start_listening("127.0.0.1:0");
    let addr = server
        .wait_for_local_addr(Duration::from_secs(10))
        .expect("server should start listening");

    // Channel used by the client thread to simulate embedder-side element
    // picker input events (mouse moves/clicks while picking)
    let (picker_sender, picker_receiver) = channel::<PickerKind>();

    let done = Arc::new(Mutex::new(false));
    std::thread::scope(|scope| {
        let done2 = Arc::clone(&done);
        scope.spawn(move || {
            // Set the done flag even if the client panics, so the server
            // loop below doesn't spin forever on test failure
            struct DoneGuard(Arc<Mutex<bool>>);
            impl Drop for DoneGuard {
                fn drop(&mut self) {
                    *self.0.lock().unwrap() = true;
                }
            }
            let _guard = DoneGuard(done2);
            client_session(addr, doc_id, &picker_sender);
        });

        while !*done.lock().unwrap() {
            if wake_receiver
                .recv_timeout(Duration::from_millis(50))
                .is_ok()
            {
                server.process_messages(&mut provider);
            }
            while let Ok(kind) = picker_receiver.try_recv() {
                let event = match kind {
                    PickerKind::Hovered(pos_x, pos_y) => PickerEvent::Hovered {
                        doc_id,
                        x: pos_x,
                        y: pos_y,
                    },
                    PickerKind::Picked(pos_x, pos_y) => PickerEvent::Picked {
                        doc_id,
                        x: pos_x,
                        y: pos_y,
                    },
                };
                server.notify_picker_event(event, &mut provider);
            }
        }
    });
}

/// Negative depths mean the entire subtree (per the CDP spec); positive
/// depths limit the number of levels returned
#[test]
fn subtree_depth() {
    let html = "<html><body><div id=\"outer\"><p id=\"mid\">\
         <span id=\"inner\"><b id=\"deep\">x</b></span></p></div></body></html>";
    let mut doc: BaseDocument = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport::new(1200, 800, 1.0, ColorScheme::Light)),
            ..Default::default()
        },
    )
    .into();
    doc.resolve(0.0);
    let mut provider = SingleDocProvider(doc);
    let doc_id = provider.0.id();

    let (wake_sender, wake_receiver) = channel();
    let mut server = CdpServer::new(Arc::new(TestWaker(Mutex::new(wake_sender))));
    server.start_listening("127.0.0.1:0");
    let addr = server
        .wait_for_local_addr(Duration::from_secs(10))
        .expect("server should start listening");

    let done = Arc::new(Mutex::new(false));
    std::thread::scope(|scope| {
        let done2 = Arc::clone(&done);
        scope.spawn(move || {
            struct DoneGuard(Arc<Mutex<bool>>);
            impl Drop for DoneGuard {
                fn drop(&mut self) {
                    *self.0.lock().unwrap() = true;
                }
            }
            let _guard = DoneGuard(done2);
            depth_client_session(addr, doc_id);
        });

        while !*done.lock().unwrap() {
            if wake_receiver
                .recv_timeout(Duration::from_millis(50))
                .is_ok()
            {
                server.process_messages(&mut provider);
            }
        }
    });
}

fn depth_client_session(addr: std::net::SocketAddr, doc_id: usize) {
    let (mut ws, _response) =
        tungstenite::connect(format!("ws://{addr}/devtools/page/{doc_id}")).expect("ws connect");
    let mut events = Vec::new();

    // depth: -1 returns the entire subtree
    send_command(&mut ws, 1, "DOM.getDocument", &json!({ "depth": -1 }));
    let result = read_reply(&mut ws, 1, &mut events);
    let deep = find_by_id(&result["root"], "deep").expect("deep node in full subtree");
    assert_eq!(deep["nodeName"], "B");

    // Reconnect for a fresh session (children are only sent once per session)
    let (mut ws, _response) =
        tungstenite::connect(format!("ws://{addr}/devtools/page/{doc_id}")).expect("ws connect");

    // depth: 1 returns a single level
    send_command(&mut ws, 1, "DOM.getDocument", &json!({ "depth": 1 }));
    let result = read_reply(&mut ws, 1, &mut events);
    let root = &result["root"];
    let html_node = &root["children"][0];
    assert_eq!(html_node["nodeName"], "HTML");
    assert!(html_node["children"].as_array().is_none());
    assert!(find_by_id(root, "outer").is_none());

    // requestChildNodes with depth: -1 sends the node's entire subtree
    let html_id = html_node["nodeId"].as_u64().expect("html nodeId");
    send_command(
        &mut ws,
        2,
        "DOM.requestChildNodes",
        &json!({ "nodeId": html_id, "depth": -1 }),
    );
    read_reply(&mut ws, 2, &mut events);
    let set_children = events
        .iter()
        .find(|event| event["method"] == "DOM.setChildNodes")
        .expect("DOM.setChildNodes event");
    assert_eq!(set_children["params"]["parentId"], html_id);
    let deep = set_children["params"]["nodes"]
        .as_array()
        .expect("setChildNodes nodes array")
        .iter()
        .find_map(|node| find_by_id(node, "deep"))
        .expect("deep node in full subtree");
    assert_eq!(deep["nodeName"], "B");
    events.clear();

    // A repeated requestChildNodes does not resend already-sent children
    send_command(
        &mut ws,
        3,
        "DOM.requestChildNodes",
        &json!({ "nodeId": html_id, "depth": -1 }),
    );
    read_reply(&mut ws, 3, &mut events);
    assert!(
        !events
            .iter()
            .any(|event| event["method"] == "DOM.setChildNodes")
    );
}

/// A target id supplied in the WebSocket path is fixed for the session's
/// lifetime: if that document does not exist (e.g. it has closed), commands
/// fail rather than falling back to another document
#[test]
fn unknown_target_id_errors() {
    let html = "<html><body><div>Hello</div></body></html>";
    let mut doc: BaseDocument = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport::new(1200, 800, 1.0, ColorScheme::Light)),
            ..Default::default()
        },
    )
    .into();
    doc.resolve(0.0);
    let mut provider = SingleDocProvider(doc);
    let doc_id = provider.0.id();

    let (wake_sender, wake_receiver) = channel();
    let mut server = CdpServer::new(Arc::new(TestWaker(Mutex::new(wake_sender))));
    server.start_listening("127.0.0.1:0");
    let addr = server
        .wait_for_local_addr(Duration::from_secs(10))
        .expect("server should start listening");

    let done = Arc::new(Mutex::new(false));
    std::thread::scope(|scope| {
        let done2 = Arc::clone(&done);
        scope.spawn(move || {
            struct DoneGuard(Arc<Mutex<bool>>);
            impl Drop for DoneGuard {
                fn drop(&mut self) {
                    *self.0.lock().unwrap() = true;
                }
            }
            let _guard = DoneGuard(done2);

            // A session bound to a nonexistent document id errors
            let (mut ws, _response) =
                tungstenite::connect(format!("ws://{addr}/devtools/page/{}", doc_id + 1))
                    .expect("ws connect");
            send_command(&mut ws, 1, "DOM.getDocument", &json!({ "depth": 1 }));
            loop {
                let msg = ws.read().expect("read ws message");
                let Message::Text(text) = msg else { continue };
                let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
                if parsed.get("id").and_then(serde_json::Value::as_u64) == Some(1) {
                    assert_eq!(parsed["error"]["message"], "No document");
                    break;
                }
            }
        });

        while !*done.lock().unwrap() {
            if wake_receiver
                .recv_timeout(Duration::from_millis(50))
                .is_ok()
            {
                server.process_messages(&mut provider);
            }
        }
    });
}

/// A document's devtools title (if set) is advertised instead of its `<title>`
#[test]
fn devtools_title_overrides_target_title() {
    let html = "<html><head><title>Page Title</title></head><body></body></html>";
    let mut doc: BaseDocument = HtmlDocument::from_html(html, DocumentConfig::default()).into();
    doc.set_devtools_title(Some("App UI".to_string()));
    let mut provider = SingleDocProvider(doc);

    let (wake_sender, wake_receiver) = channel();
    let mut server = CdpServer::new(Arc::new(TestWaker(Mutex::new(wake_sender))));
    server.start_listening("127.0.0.1:0");
    let addr = server
        .wait_for_local_addr(Duration::from_secs(10))
        .expect("server should start listening");

    std::thread::scope(|scope| {
        let client = scope.spawn(move || {
            let mut http = TcpStream::connect(addr).expect("connect for /json/list");
            http.write_all(format!("GET /json/list HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
                .unwrap();
            let mut response = String::new();
            http.read_to_string(&mut response).unwrap();
            let body = response.split("\r\n\r\n").nth(1).expect("http body");
            let list: serde_json::Value =
                serde_json::from_str(body).expect("valid /json/list body");
            assert_eq!(list[0]["title"], "App UI");
        });

        while !client.is_finished() {
            if wake_receiver
                .recv_timeout(Duration::from_millis(50))
                .is_ok()
            {
                server.process_messages(&mut provider);
            }
        }
        client.join().unwrap();
    });
}

/// Closing a connection must clear any inspect-mode/highlight state its
/// session set on the document (e.g. `DevTools` window closed mid-picking)
#[test]
fn connection_close_clears_devtools_state() {
    let html = "<html><body><div id=\"d\">Hello</div></body></html>";
    let mut doc: BaseDocument = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport::new(1200, 800, 1.0, ColorScheme::Light)),
            ..Default::default()
        },
    )
    .into();
    doc.resolve(0.0);
    let mut provider = SingleDocProvider(doc);
    let doc_id = provider.0.id();

    let (wake_sender, wake_receiver) = channel();
    let mut server = CdpServer::new(Arc::new(TestWaker(Mutex::new(wake_sender))));
    server.start_listening("127.0.0.1:0");
    let addr = server
        .wait_for_local_addr(Duration::from_secs(10))
        .expect("server should start listening");

    let pump = |server: &mut CdpServer,
                provider: &mut SingleDocProvider,
                until: &dyn Fn(&SingleDocProvider) -> bool| {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !until(provider) {
            assert!(std::time::Instant::now() < deadline, "timed out waiting");
            if wake_receiver
                .recv_timeout(Duration::from_millis(50))
                .is_ok()
            {
                server.process_messages(provider);
            }
        }
    };

    let (mut ws, _response) =
        tungstenite::connect(format!("ws://{addr}/devtools/page/{doc_id}")).expect("ws connect");

    // Enter inspect mode and highlight a node during hover
    send_command(
        &mut ws,
        1,
        "Overlay.setInspectMode",
        &json!({ "mode": "searchForNode", "highlightConfig": {} }),
    );
    pump(&mut server, &mut provider, &|prov| {
        prov.0.devtools().element_picker
    });
    server.notify_picker_event(
        PickerEvent::Hovered {
            doc_id,
            x: 10.0,
            y: 10.0,
        },
        &mut provider,
    );
    assert!(provider.0.devtools().highlight_node.is_some());

    // Closing the connection clears the state left on the document
    ws.close(None).expect("close ws");
    pump(&mut server, &mut provider, &|prov| {
        !prov.0.devtools().element_picker && prov.0.devtools().highlight_node.is_none()
    });
}

enum PickerKind {
    Hovered(f32, f32),
    Picked(f32, f32),
}

struct TestClient {
    ws: Ws,
    events: Vec<serde_json::Value>,
    next_id: u64,
}

impl TestClient {
    fn connect(ws_url: &str) -> Self {
        let (ws, _response) = tungstenite::connect(ws_url).expect("websocket connect");
        Self {
            ws,
            events: Vec::new(),
            next_id: 0,
        }
    }

    fn send(&mut self, method: &str, params: &serde_json::Value) -> u64 {
        self.next_id += 1;
        send_command(&mut self.ws, self.next_id, method, params);
        self.next_id
    }

    fn call(&mut self, method: &str, params: &serde_json::Value) -> serde_json::Value {
        let id = self.send(method, params);
        read_reply(&mut self.ws, id, &mut self.events)
    }

    fn call_error(&mut self, method: &str, params: &serde_json::Value) {
        let id = self.send(method, params);
        expect_error(&mut self.ws, id);
    }

    fn read_event(&mut self, method: &str) -> serde_json::Value {
        read_event(&mut self.ws, method, &mut self.events)
    }
}

fn find_node<'a>(
    node: &'a serde_json::Value,
    pred: &dyn Fn(&serde_json::Value) -> bool,
) -> Option<&'a serde_json::Value> {
    if pred(node) {
        return Some(node);
    }
    node["children"]
        .as_array()?
        .iter()
        .find_map(|child| find_node(child, pred))
}

fn client_session(addr: std::net::SocketAddr, doc_id: usize, picker_sender: &Sender<PickerKind>) {
    let ws_url = verify_http_discovery(addr, doc_id);
    let mut client = TestClient::connect(&ws_url);
    let (root_id, container_id) = verify_dom_inspection(&mut client);
    verify_matched_and_computed_styles(&mut client, root_id, container_id);
    verify_inline_style_editing(&mut client, container_id);
    verify_box_model_and_overlay(&mut client, root_id, container_id, picker_sender);
    verify_dom_mutations_and_errors(&mut client, root_id, container_id);
}

fn verify_http_discovery(addr: std::net::SocketAddr, doc_id: usize) -> String {
    // HTTP discovery: /json/list should advertise our document
    let mut http = TcpStream::connect(addr).expect("connect for /json/list");
    http.write_all(format!("GET /json/list HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
        .expect("write /json/list request");
    let mut response = String::new();
    http.read_to_string(&mut response)
        .expect("read /json/list response");
    let body = response.split("\r\n\r\n").nth(1).expect("http body");
    let list: serde_json::Value = serde_json::from_str(body).expect("valid /json/list body");
    let targets = list.as_array().expect("target list");
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0]["title"], "Test Page");
    assert_eq!(targets[0]["type"], "page");
    let ws_url = targets[0]["webSocketDebuggerUrl"]
        .as_str()
        .expect("webSocketDebuggerUrl")
        .to_string();
    assert!(ws_url.ends_with(&format!("/devtools/page/{doc_id}")));
    // Must be the regular devtools app (not the screencast app, which routes
    // inspect mode away from the Overlay domain) and must use 127.0.0.1
    // (the frontend's CSP silently blocks `localhost` websockets)
    let frontend_url = targets[0]["devtoolsFrontendUrl"]
        .as_str()
        .expect("devtoolsFrontendUrl");
    assert!(
        frontend_url.starts_with("devtools://devtools/bundled/devtools_app.html?ws=127.0.0.1:")
    );

    // HTTP discovery: /json/version
    let mut http = TcpStream::connect(addr).expect("connect for /json/version");
    http.write_all(format!("GET /json/version HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
        .expect("write /json/version request");
    let mut response = String::new();
    http.read_to_string(&mut response)
        .expect("read /json/version response");
    let body = response.split("\r\n\r\n").nth(1).expect("http body");
    let version: serde_json::Value = serde_json::from_str(body).expect("valid /json/version body");
    assert_eq!(version["Browser"], "Pageframe");

    ws_url
}

fn verify_dom_inspection(client: &mut TestClient) -> (u64, u64) {
    // Frontend startup: enables and stubs must not error
    for method in [
        "Page.enable",
        "Runtime.enable",
        "DOM.enable",
        "CSS.enable",
        "Overlay.enable",
    ] {
        client.call(method, &json!({}));
    }
    client.call(
        "Target.setAutoAttach",
        &json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
    );

    // Page.getResourceTree provides the frame tree
    let result = client.call("Page.getResourceTree", &json!({}));
    assert!(result["frameTree"]["frame"]["id"].is_string());

    // DOM.getDocument
    let result = client.call("DOM.getDocument", &json!({ "depth": 2 }));
    let root = &result["root"];
    assert_eq!(root["nodeType"], 9);
    assert_eq!(root["nodeName"], "#document");
    let html_node = &root["children"][0];
    assert_eq!(html_node["nodeName"], "HTML");
    let body = html_node["children"]
        .as_array()
        .expect("html children array")
        .iter()
        .find(|child| child["nodeName"] == "BODY")
        .expect("body node");
    let body_id = body["nodeId"].as_u64().expect("body nodeId");

    // DOM.requestChildNodes emits DOM.setChildNodes before the reply
    client.call("DOM.requestChildNodes", &json!({ "nodeId": body_id }));
    let set_children = client
        .events
        .iter()
        .find(|event| event["method"] == "DOM.setChildNodes")
        .expect("DOM.setChildNodes event");
    assert_eq!(set_children["params"]["parentId"], body_id);
    let body_children = set_children["params"]["nodes"]
        .as_array()
        .expect("body children array");
    assert_eq!(body_children.len(), 6);
    assert_eq!(body_children[0]["nodeName"], "DIV");
    let comment = &body_children[5];
    assert_eq!(comment["nodeName"], "#comment");
    assert_eq!(comment["nodeValue"], " marker comment ");
    client.events.clear();

    // DOM.querySelector for the flex container
    let root_id = root["nodeId"].as_u64().expect("root nodeId");
    let result = client.call(
        "DOM.querySelector",
        &json!({ "nodeId": root_id, "selector": "#container" }),
    );
    let container_id = result["nodeId"].as_u64().expect("container nodeId");
    assert_ne!(container_id, 0);
    client.events.clear();

    // DOM.querySelector is scoped to its context node: #abs exists in the
    // document but not within #container
    let result = client.call(
        "DOM.querySelector",
        &json!({ "nodeId": container_id, "selector": "#abs" }),
    );
    assert_eq!(result["nodeId"], 0);
    let result = client.call(
        "DOM.querySelector",
        &json!({ "nodeId": root_id, "selector": "#para" }),
    );
    let para_id = result["nodeId"].as_u64().expect("para nodeId");
    assert_ne!(para_id, 0);
    let result = client.call(
        "DOM.querySelector",
        &json!({ "nodeId": para_id, "selector": "span" }),
    );
    assert_ne!(result["nodeId"].as_u64().expect("span nodeId"), 0);
    client.events.clear();

    // An invalid selector is a protocol error, not "no match"
    client.call_error(
        "DOM.querySelector",
        &json!({ "nodeId": root_id, "selector": "div[" }),
    );
    // A nonexistent context node is a protocol error
    client.call_error(
        "DOM.querySelector",
        &json!({ "nodeId": 999_999, "selector": "div" }),
    );

    (root_id, container_id)
}

fn verify_matched_and_computed_styles(client: &mut TestClient, root_id: u64, container_id: u64) {
    // CSS.getMatchedStylesForNode: the inline style attribute should be
    // reported as the inlineStyle
    let result = client.call(
        "CSS.getMatchedStylesForNode",
        &json!({ "nodeId": container_id }),
    );
    let inline_props = result["inlineStyle"]["cssProperties"]
        .as_array()
        .expect("inlineStyle cssProperties");
    assert!(
        inline_props
            .iter()
            .any(|prop| prop["name"] == "display" && prop["value"] == "flex")
    );
    // Matched rules should include user-agent rules (e.g. for div)
    let matched = result["matchedCSSRules"]
        .as_array()
        .expect("matchedCSSRules");
    assert!(matched.iter().any(|rule_match| {
        rule_match["rule"]["origin"] == "user-agent"
            && rule_match["rule"]["selectorList"]["text"]
                .as_str()
                .expect("selectorList text")
                .contains("div")
    }));
    // Inherited entries should be present (body, html ancestors)
    let inherited = result["inherited"].as_array().expect("inherited array");
    assert_ne!(inherited.len(), 0, "inherited styles should be present");

    // CSS.getComputedStyleForNode
    let result = client.call(
        "CSS.getComputedStyleForNode",
        &json!({ "nodeId": container_id }),
    );
    let computed = result["computedStyle"].as_array().expect("computedStyle");
    assert!(
        computed
            .iter()
            .any(|prop| prop["name"] == "display" && prop["value"] == "flex")
    );
    // width/height report used (post-layout) pixel values, not the
    // specified `auto`, so the Box Model diagram shows real dimensions
    for name in ["width", "height"] {
        let value = computed
            .iter()
            .find(|prop| prop["name"] == name)
            .and_then(|prop| prop["value"].as_str())
            .expect("computed box value");
        assert!(value.ends_with("px"), "{name} should be in px: {value}");
        assert!(
            value
                .trim_end_matches("px")
                .parse::<f64>()
                .expect("numeric px value")
                > 0.0
        );
    }

    // Inset properties resolve to used px values for positioned elements
    let result = client.call(
        "DOM.querySelector",
        &json!({ "nodeId": root_id, "selector": "#abs" }),
    );
    let abs_id = result["nodeId"].as_u64().expect("abs nodeId");
    assert_ne!(abs_id, 0);
    client.events.clear();
    let result = client.call("CSS.getComputedStyleForNode", &json!({ "nodeId": abs_id }));
    let computed = result["computedStyle"].as_array().expect("computedStyle");
    for (name, expected) in [("top", "20px"), ("left", "30px"), ("width", "50px")] {
        let value = computed
            .iter()
            .find(|prop| prop["name"] == name)
            .and_then(|prop| prop["value"].as_str())
            .expect("computed inset value");
        assert_eq!(value, expected, "used value for {name}");
    }

    // Reported width/height are box-sizing aware: border-box elements
    // report their border-box size
    let result = client.call(
        "DOM.querySelector",
        &json!({ "nodeId": root_id, "selector": "#bb" }),
    );
    let bb_id = result["nodeId"].as_u64().expect("bb nodeId");
    assert_ne!(bb_id, 0);
    client.events.clear();
    let result = client.call("CSS.getComputedStyleForNode", &json!({ "nodeId": bb_id }));
    let computed = result["computedStyle"].as_array().expect("computedStyle");
    for (name, expected) in [("width", "60px"), ("height", "50px")] {
        let value = computed
            .iter()
            .find(|prop| prop["name"] == name)
            .and_then(|prop| prop["value"].as_str())
            .expect("computed border-box value");
        assert_eq!(value, expected, "border-box used value for {name}");
    }
}

fn verify_inline_style_editing(client: &mut TestClient, container_id: u64) {
    // CSS.getInlineStylesForNode
    let result = client.call(
        "CSS.getInlineStylesForNode",
        &json!({ "nodeId": container_id }),
    );
    let inline_style = &result["inlineStyle"];
    let inline_props = inline_style["cssProperties"]
        .as_array()
        .expect("inlineStyle cssProperties");
    assert!(inline_props.iter().any(|prop| prop["name"] == "display"));

    // The inline style is editable: it carries a synthetic style sheet id
    // and source ranges into its serialized cssText
    let sheet_id = inline_style["styleSheetId"]
        .as_str()
        .expect("styleSheetId")
        .to_string();
    let css_text = inline_style["cssText"]
        .as_str()
        .expect("cssText")
        .to_string();
    assert_eq!(
        inline_style["range"]["endColumn"]
            .as_u64()
            .expect("range endColumn"),
        u64::try_from(css_text.len()).expect("css_text len fits in u64")
    );
    let first_prop = &inline_props[0];
    let range = &first_prop["range"];
    assert_eq!(range["startLine"], 0);
    let start = usize::try_from(range["startColumn"].as_u64().expect("startColumn"))
        .expect("startColumn fits in usize");
    let end = usize::try_from(range["endColumn"].as_u64().expect("endColumn"))
        .expect("endColumn fits in usize");
    assert_eq!(
        &css_text[start..end],
        first_prop["text"].as_str().expect("first_prop text")
    );

    // CSS.getStyleSheetText returns the text the ranges refer to
    let result = client.call(
        "CSS.getStyleSheetText",
        &json!({ "styleSheetId": sheet_id }),
    );
    assert_eq!(result["text"].as_str().expect("sheet text"), css_text);

    // Unknown style sheet ids are an error
    client.call_error(
        "CSS.getStyleSheetText",
        &json!({ "styleSheetId": "no-such-sheet" }),
    );
    client.events.clear();

    // CSS.setStyleTexts replaces the element's style attribute and returns
    // the new style (re-serialized, with fresh ranges)
    let result = client.call(
        "CSS.setStyleTexts",
        &json!({ "edits": [{
            "styleSheetId": sheet_id,
            "range": { "startLine": 0, "startColumn": 0, "endLine": 0, "endColumn": css_text.len() },
            "text": "display: flex; background-color: rgb(0, 128, 0);",
        }] }),
    );
    let new_style = &result["styles"][0];
    let new_props = new_style["cssProperties"]
        .as_array()
        .expect("new_style cssProperties");
    assert!(
        new_props
            .iter()
            .any(|prop| prop["name"] == "background-color" && prop["value"] == "rgb(0, 128, 0)")
    );
    assert_eq!(
        new_style["styleSheetId"]
            .as_str()
            .expect("new_style styleSheetId"),
        sheet_id
    );
    assert!(client.events.iter().any(|event| {
        event["method"] == "CSS.styleSheetChanged"
            && event["params"]["styleSheetId"] == json!(sheet_id)
    }));
    assert!(client.events.iter().any(|event| {
        event["method"] == "DOM.attributeModified"
            && event["params"]["nodeId"] == json!(container_id)
            && event["params"]["name"] == "style"
    }));
    client.events.clear();

    // The edit is reflected in the document's styles and sheet text
    let result = client.call(
        "CSS.getComputedStyleForNode",
        &json!({ "nodeId": container_id }),
    );
    let computed = result["computedStyle"].as_array().expect("computedStyle");
    assert!(
        computed
            .iter()
            .any(|prop| prop["name"] == "background-color" && prop["value"] == "rgb(0, 128, 0)")
    );
    let result = client.call(
        "CSS.getStyleSheetText",
        &json!({ "styleSheetId": sheet_id }),
    );
    assert!(
        result["text"]
            .as_str()
            .expect("updated sheet text")
            .contains("background-color")
    );

    verify_inline_subrange_and_disable_edits(client, container_id, &sheet_id);
    verify_inline_batch_and_restore_edits(client, container_id, &sheet_id, &css_text);
}

fn verify_inline_subrange_and_disable_edits(
    client: &mut TestClient,
    container_id: u64,
    sheet_id: &str,
) {
    verify_inline_subrange_edits(client, container_id, sheet_id);
    verify_inline_disable_and_reenable_edits(client, container_id, sheet_id);
}

fn verify_inline_subrange_edits(client: &mut TestClient, container_id: u64, sheet_id: &str) {
    // Editing a single property's sub-range (as the frontend does when one
    // declaration is edited inline) must preserve the other declarations,
    // including multi-token shorthand values
    let result = client.call(
        "CSS.getInlineStylesForNode",
        &json!({ "nodeId": container_id }),
    );
    let props = result["inlineStyle"]["cssProperties"]
        .as_array()
        .expect("inlineStyle cssProperties");
    let bg_range = props
        .iter()
        .find(|prop| prop["name"] == "background-color")
        .expect("background-color prop")["range"]
        .clone();
    let result = client.call(
        "CSS.setStyleTexts",
        &json!({ "edits": [{
            "styleSheetId": sheet_id,
            "range": bg_range,
            "text": "outline: 3px solid blue;",
        }] }),
    );
    let new_props = result["styles"][0]["cssProperties"]
        .as_array()
        .expect("subrange cssProperties");
    assert!(
        new_props
            .iter()
            .any(|prop| prop["name"] == "display" && prop["value"] == "flex"),
        "sub-range edit must preserve other declarations"
    );
    // The authored shorthand round-trips verbatim (DevTools re-commits the
    // reported text while editing, so expanding it would corrupt the edit)
    assert!(
        new_props
            .iter()
            .any(|prop| prop["name"] == "outline" && prop["value"] == "3px solid blue"),
        "shorthand edit must be preserved as authored"
    );
    assert!(
        !new_props
            .iter()
            .any(|prop| prop["name"] == "background-color")
    );
    // ...while the parsed style applies the shorthand's longhands
    let result = client.call(
        "CSS.getComputedStyleForNode",
        &json!({ "nodeId": container_id }),
    );
    let computed = result["computedStyle"].as_array().expect("computedStyle");
    for (name, value) in [
        ("outline-width", "3px"),
        ("outline-style", "solid"),
        ("outline-color", "rgb(0, 0, 255)"),
    ] {
        assert!(
            computed
                .iter()
                .any(|prop| prop["name"] == name && prop["value"] == value),
            "shorthand edit must apply {name}: {value}"
        );
    }
    client.events.clear();
}

fn verify_inline_disable_and_reenable_edits(
    client: &mut TestClient,
    container_id: u64,
    sheet_id: &str,
) {
    // Disabling a declaration via its checkbox comments it out; the
    // commented declaration is reported as a disabled property (with the
    // comment as its text/range) so re-enabling round-trips
    let result = client.call(
        "CSS.getInlineStylesForNode",
        &json!({ "nodeId": container_id }),
    );
    let props = result["inlineStyle"]["cssProperties"]
        .as_array()
        .expect("inlineStyle cssProperties");
    let display_range = props
        .iter()
        .find(|prop| prop["name"] == "display")
        .expect("display prop")["range"]
        .clone();
    let result = client.call(
        "CSS.setStyleTexts",
        &json!({ "edits": [{
            "styleSheetId": sheet_id,
            "range": display_range,
            "text": "/* display: flex; */",
        }] }),
    );
    let props = result["styles"][0]["cssProperties"]
        .as_array()
        .expect("disabled cssProperties");
    let disabled_prop = props
        .iter()
        .find(|prop| prop["name"] == "display")
        .expect("disabled display prop");
    assert_eq!(disabled_prop["value"], "flex");
    assert_eq!(disabled_prop["disabled"], true);
    assert_eq!(disabled_prop["text"], "/* display: flex; */");
    // Re-enable it: the frontend replaces the comment's range with the
    // plain declaration
    let range = disabled_prop["range"].clone();
    let result = client.call(
        "CSS.setStyleTexts",
        &json!({ "edits": [{
            "styleSheetId": sheet_id,
            "range": range,
            "text": "display: flex;",
        }] }),
    );
    let props = result["styles"][0]["cssProperties"]
        .as_array()
        .expect("re-enabled cssProperties");
    let prop = props
        .iter()
        .find(|entry| entry["name"] == "display")
        .expect("re-enabled display prop");
    assert_eq!(prop["disabled"], false);
    assert!(
        !result["styles"][0]["cssText"]
            .as_str()
            .expect("re-enabled cssText")
            .contains("/*")
    );
    client.events.clear();
}

fn verify_inline_batch_and_restore_edits(
    client: &mut TestClient,
    container_id: u64,
    sheet_id: &str,
    original_css_text: &str,
) {
    // A batch of edits all carries ranges computed against the same original
    // snapshot of the sheet text: applying an earlier edit must not shift the
    // offsets that later edits in the batch refer to
    let result = client.call(
        "CSS.getInlineStylesForNode",
        &json!({ "nodeId": container_id }),
    );
    let props = result["inlineStyle"]["cssProperties"]
        .as_array()
        .expect("batch cssProperties");
    let display_range = props
        .iter()
        .find(|entry| entry["name"] == "display")
        .expect("display prop")["range"]
        .clone();
    let outline_range = props
        .iter()
        .find(|entry| entry["name"] == "outline")
        .expect("outline prop")["range"]
        .clone();
    let result = client.call(
        "CSS.setStyleTexts",
        &json!({ "edits": [
            {
                "styleSheetId": sheet_id,
                "range": display_range,
                "text": "display: inline-block;",
            },
            {
                "styleSheetId": sheet_id,
                "range": outline_range,
                "text": "outline: 1px dashed red;",
            },
        ] }),
    );
    let styles = result["styles"].as_array().expect("batch styles");
    assert_eq!(styles.len(), 2, "one resulting style per edit");
    for style in styles {
        let props = style["cssProperties"]
            .as_array()
            .expect("style cssProperties");
        assert!(
            props
                .iter()
                .any(|entry| entry["name"] == "display" && entry["value"] == "inline-block"),
            "batched edit 1 must apply"
        );
        assert!(
            props
                .iter()
                .any(|entry| entry["name"] == "outline" && entry["value"] == "1px dashed red"),
            "batched edit 2 must apply at its original offsets"
        );
    }
    client.events.clear();

    // Restore the original inline style (replacing the whole sheet text)
    let result = client.call(
        "CSS.getStyleSheetText",
        &json!({ "styleSheetId": sheet_id }),
    );
    let current_len = result["text"].as_str().expect("current sheet text").len();
    client.call(
        "CSS.setStyleTexts",
        &json!({ "edits": [{
            "styleSheetId": sheet_id,
            "range": { "startLine": 0, "startColumn": 0, "endLine": 0, "endColumn": current_len },
            "text": original_css_text,
        }] }),
    );
    client.events.clear();
}

fn verify_box_model_and_overlay(
    client: &mut TestClient,
    root_id: u64,
    container_id: u64,
    picker_sender: &Sender<PickerKind>,
) {
    // DOM.getBoxModel
    let result = client.call("DOM.getBoxModel", &json!({ "nodeId": container_id }));
    let model = &result["model"];
    assert_eq!(model["border"].as_array().expect("border quad").len(), 8);
    assert!(model["width"].as_i64().expect("model width") > 0);
    assert!(model["height"].as_i64().expect("model height") > 0);

    // A non-atomic inline element that wraps across line boxes has no layout
    // box of its own: getBoxModel must report the bounding rect of its
    // line-box fragments
    let result = client.call(
        "DOM.querySelector",
        &json!({ "nodeId": root_id, "selector": "#wrapped" }),
    );
    let wrapped_id = result["nodeId"].as_u64().expect("wrapped nodeId");
    assert_ne!(wrapped_id, 0);
    client.events.clear();

    let result = client.call("DOM.getBoxModel", &json!({ "nodeId": wrapped_id }));
    let model = &result["model"];
    assert!(model["width"].as_i64().expect("wrapped width") > 0);
    assert!(model["height"].as_i64().expect("wrapped height") > 0);

    // Overlay.highlightNode / hideHighlight
    client.call(
        "Overlay.highlightNode",
        &json!({ "nodeId": container_id, "highlightConfig": { "contentColor": { "r": 111, "g": 168, "b": 220, "a": 0.66 } } }),
    );
    client.call("Overlay.hideHighlight", &json!({}));

    // Page.startScreencast (sent by the chrome://inspect screencast app)
    // reports the screencast as not visible, since frames are not supported
    client.call(
        "Page.startScreencast",
        &json!({ "format": "jpeg", "quality": 80, "maxWidth": 800, "maxHeight": 600 }),
    );
    assert!(client.events.iter().any(|event| {
        event["method"] == "Page.screencastVisibilityChanged" && event["params"]["visible"] == false
    }));
    client.events.clear();

    // Element picker: after setInspectMode, simulated mouse events should
    // produce nodeHighlightRequested/inspectNodeRequested events
    client.call(
        "Overlay.setInspectMode",
        &json!({ "mode": "searchForNode", "highlightConfig": {} }),
    );

    picker_sender
        .send(PickerKind::Hovered(10.0, 10.0))
        .expect("send hovered picker event");
    let params = client.read_event("Overlay.nodeHighlightRequested");
    let hovered_id = params["nodeId"].as_u64().expect("hovered nodeId");
    assert_ne!(hovered_id, 0);
    // The hovered node's ancestor path is described (before the highlight
    // event) via setChildNodes, so the frontend can reveal it in realtime
    assert!(
        client
            .events
            .iter()
            .any(|event| event["method"] == "DOM.setChildNodes")
    );
    client.events.clear();

    picker_sender
        .send(PickerKind::Picked(10.0, 10.0))
        .expect("send picked picker event");
    let params = client.read_event("Overlay.inspectNodeRequested");
    let backend_id = params["backendNodeId"]
        .as_u64()
        .expect("picked backendNodeId");
    assert_eq!(backend_id, hovered_id);

    // Frontend reveals the picked node
    let result = client.call(
        "DOM.pushNodesByBackendIdsToFrontend",
        &json!({ "backendNodeIds": [backend_id] }),
    );
    assert_eq!(
        result["nodeIds"][0].as_u64().expect("pushed nodeId"),
        backend_id
    );
    // The node's ancestor path was already sent while hovering, so it is
    // not resent here
    assert!(
        !client
            .events
            .iter()
            .any(|event| event["method"] == "DOM.setChildNodes")
    );
    client.events.clear();

    // Pushing the same node again must not resend children the frontend
    // already knows (that would replace its node objects and break the
    // tree's selection/expansion state)
    let result = client.call(
        "DOM.pushNodesByBackendIdsToFrontend",
        &json!({ "backendNodeIds": [backend_id] }),
    );
    assert_eq!(
        result["nodeIds"][0].as_u64().expect("re-pushed nodeId"),
        backend_id
    );
    assert!(
        !client
            .events
            .iter()
            .any(|event| event["method"] == "DOM.setChildNodes")
    );
    client.events.clear();
}

fn verify_dom_mutations_and_errors(client: &mut TestClient, root_id: u64, container_id: u64) {
    verify_dom_attribute_mutations(client, container_id);
    verify_dom_node_value_and_error_handling(client, root_id, container_id);
}

fn verify_dom_attribute_mutations(client: &mut TestClient, container_id: u64) {
    // DOM.setAttributeValue sets the attribute and confirms it via an
    // attributeModified event
    client.call(
        "DOM.setAttributeValue",
        &json!({ "nodeId": container_id, "name": "data-x", "value": "1" }),
    );
    assert!(client.events.iter().any(|event| {
        event["method"] == "DOM.attributeModified"
            && event["params"]["nodeId"] == container_id
            && event["params"]["name"] == "data-x"
            && event["params"]["value"] == "1"
    }));
    client.events.clear();
    let result = client.call("DOM.getOuterHTML", &json!({ "nodeId": container_id }));
    assert!(
        result["outerHTML"]
            .as_str()
            .expect("outerHTML after setAttributeValue")
            .contains("data-x=\"1\"")
    );

    // DOM.setAttributesAsText replaces the attribute being edited with the
    // attributes parsed from the raw markup text
    client.call(
        "DOM.setAttributesAsText",
        &json!({ "nodeId": container_id, "name": "data-x", "text": "data-y='2' flag" }),
    );
    assert!(client.events.iter().any(|event| {
        event["method"] == "DOM.attributeRemoved" && event["params"]["name"] == "data-x"
    }));
    assert!(client.events.iter().any(|event| {
        event["method"] == "DOM.attributeModified"
            && event["params"]["name"] == "data-y"
            && event["params"]["value"] == "2"
    }));
    assert!(client.events.iter().any(|event| {
        event["method"] == "DOM.attributeModified" && event["params"]["name"] == "flag"
    }));
    client.events.clear();
    let result = client.call("DOM.getOuterHTML", &json!({ "nodeId": container_id }));
    let outer = result["outerHTML"]
        .as_str()
        .expect("outerHTML after setAttributesAsText");
    assert!(outer.contains("data-y=\"2\""));
    assert!(outer.contains("flag"));
    assert!(!outer.contains("data-x"));

    // DOM.removeAttribute
    client.call(
        "DOM.removeAttribute",
        &json!({ "nodeId": container_id, "name": "data-y" }),
    );
    assert!(client.events.iter().any(|event| {
        event["method"] == "DOM.attributeRemoved" && event["params"]["name"] == "data-y"
    }));
    client.events.clear();
    let result = client.call("DOM.getOuterHTML", &json!({ "nodeId": container_id }));
    assert!(
        !result["outerHTML"]
            .as_str()
            .expect("outerHTML after removeAttribute")
            .contains("data-y")
    );
}

fn verify_dom_node_value_and_error_handling(
    client: &mut TestClient,
    root_id: u64,
    container_id: u64,
) {
    // DOM.setNodeValue edits text nodes and comments
    let result = client.call("DOM.getDocument", &json!({ "depth": -1 }));
    client.events.clear();
    let text_id = find_node(&result["root"], &|node| {
        node["nodeType"] == 3 && node["nodeValue"] == "Hello"
    })
    .expect("text node")["nodeId"]
        .as_u64()
        .expect("text nodeId");
    let comment_id = find_node(&result["root"], &|node| node["nodeType"] == 8)
        .expect("comment node")["nodeId"]
        .as_u64()
        .expect("comment nodeId");
    client.call(
        "DOM.setNodeValue",
        &json!({ "nodeId": text_id, "value": "Howdy" }),
    );
    assert!(client.events.iter().any(|event| {
        event["method"] == "DOM.characterDataModified"
            && event["params"]["nodeId"] == text_id
            && event["params"]["characterData"] == "Howdy"
    }));
    client.events.clear();
    let result = client.call("DOM.getOuterHTML", &json!({ "nodeId": container_id }));
    assert!(
        result["outerHTML"]
            .as_str()
            .expect("outerHTML after setNodeValue")
            .contains("Howdy")
    );
    client.call(
        "DOM.setNodeValue",
        &json!({ "nodeId": comment_id, "value": " edited " }),
    );
    client.events.clear();
    let result = client.call("DOM.getOuterHTML", &json!({ "nodeId": comment_id }));
    assert_eq!(result["outerHTML"], "<!-- edited -->");

    // Void elements are serialized without closing tags (a closing tag
    // would re-parse into a different document); non-void empty elements
    // keep their explicit closing tag
    let result = client.call(
        "DOM.querySelector",
        &json!({ "nodeId": root_id, "selector": "#voids" }),
    );
    let voids_id = result["nodeId"].as_u64().expect("voids nodeId");
    let result = client.call("DOM.getOuterHTML", &json!({ "nodeId": voids_id }));
    assert_eq!(
        result["outerHTML"],
        "<div id=\"voids\"><img alt=\"x\"><br>text<input type=\"text\"></div>"
    );
    // Elements are not character data nodes
    client.call_error(
        "DOM.setNodeValue",
        &json!({ "nodeId": container_id, "value": "nope" }),
    );

    // Turning inspect mode off after picking is a no-op
    client.call(
        "Overlay.setInspectMode",
        &json!({ "mode": "none", "highlightConfig": {} }),
    );

    // Unknown methods produce a method-not-found error, not a hang
    let bogus_id = client.send("Bogus.method", &json!({}));
    loop {
        let msg = client.ws.read().expect("read ws message");
        let Message::Text(text) = msg else { continue };
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        if parsed.get("id").and_then(serde_json::Value::as_u64) == Some(bogus_id) {
            assert_eq!(parsed["error"]["code"], -32601);
            break;
        }
    }
}

/// Serve a document parsed from `html` and run `client` against it
fn run_structural_session(html: &str, client: impl FnOnce(std::net::SocketAddr, usize) + Send) {
    let mut doc: BaseDocument = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport::new(1200, 800, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(pageframe_html::HtmlProvider)),
            ..Default::default()
        },
    )
    .into();
    doc.resolve(0.0);
    let mut provider = SingleDocProvider(doc);
    let doc_id = provider.0.id();

    let (wake_sender, wake_receiver) = channel();
    let mut server = CdpServer::new(Arc::new(TestWaker(Mutex::new(wake_sender))));
    server.start_listening("127.0.0.1:0");
    let addr = server
        .wait_for_local_addr(Duration::from_secs(10))
        .expect("server should start listening");

    let done = Arc::new(Mutex::new(false));
    std::thread::scope(|scope| {
        let done2 = Arc::clone(&done);
        scope.spawn(move || {
            struct DoneGuard(Arc<Mutex<bool>>);
            impl Drop for DoneGuard {
                fn drop(&mut self) {
                    *self.0.lock().expect("done mutex poisoned") = true;
                }
            }
            let _guard = DoneGuard(done2);
            client(addr, doc_id);
        });

        while !*done.lock().expect("done mutex poisoned") {
            if wake_receiver
                .recv_timeout(Duration::from_millis(50))
                .is_ok()
            {
                server.process_messages(&mut provider);
            }
        }
    });
}

/// Find a node with the given "id" attribute anywhere in a `children` subtree
fn find_by_id<'a>(node: &'a serde_json::Value, id: &str) -> Option<&'a serde_json::Value> {
    let attrs = node["attributes"].as_array();
    if attrs.is_some_and(|attrs| {
        attrs
            .windows(2)
            .any(|pair| pair[0] == "id" && pair[1] == id)
    }) {
        return Some(node);
    }
    node["children"]
        .as_array()?
        .iter()
        .find_map(|child| find_by_id(child, id))
}

fn node_id_of(root: &serde_json::Value, id: &str) -> u64 {
    find_by_id(root, id).expect(id)["nodeId"]
        .as_u64()
        .expect("nodeId should be u64")
}

#[test]
fn remove_node() {
    let html = "<html><body><div id=\"list\"><p id=\"a\">a</p><p id=\"b\">b</p></div>\
         </body></html>";
    run_structural_session(html, |addr, doc_id| {
        let (mut ws, _response) =
            tungstenite::connect(format!("ws://{addr}/devtools/page/{doc_id}"))
                .expect("ws connect");
        let mut events = Vec::new();

        send_command(&mut ws, 1, "DOM.getDocument", &json!({ "depth": -1 }));
        let root = read_reply(&mut ws, 1, &mut events)["root"].clone();
        let list_id = node_id_of(&root, "list");
        let a_id = node_id_of(&root, "a");

        // Removing a node whose parent's children are known emits childNodeRemoved
        send_command(&mut ws, 2, "DOM.removeNode", &json!({ "nodeId": a_id }));
        read_reply(&mut ws, 2, &mut events);
        assert!(events.iter().any(|event| {
            event["method"] == "DOM.childNodeRemoved"
                && event["params"]["parentNodeId"] == list_id
                && event["params"]["nodeId"] == a_id
        }));
        events.clear();
        send_command(
            &mut ws,
            3,
            "DOM.getOuterHTML",
            &json!({ "nodeId": list_id }),
        );
        let result = read_reply(&mut ws, 3, &mut events);
        assert_eq!(
            result["outerHTML"],
            "<div id=\"list\"><p id=\"b\">b</p></div>"
        );

        // The removed node is gone
        send_command(&mut ws, 4, "DOM.getOuterHTML", &json!({ "nodeId": a_id }));
        expect_error(&mut ws, 4);

        // The document element cannot be removed
        let html_id = root["children"][0]["nodeId"].as_u64().unwrap();
        send_command(&mut ws, 5, "DOM.removeNode", &json!({ "nodeId": html_id }));
        expect_error(&mut ws, 5);
    });
}

#[test]
fn set_outer_html() {
    let html = "<html><body><div id=\"list\"><p id=\"a\">a</p><p id=\"b\">b</p></div>\
         <table><tbody id=\"rows\"><tr id=\"row\"><td>x</td></tr></tbody></table></body></html>";
    run_structural_session(html, |addr, doc_id| {
        let (mut ws, _response) =
            tungstenite::connect(format!("ws://{addr}/devtools/page/{doc_id}"))
                .expect("ws connect");
        let mut events = Vec::new();

        send_command(&mut ws, 1, "DOM.getDocument", &json!({ "depth": -1 }));
        let root = read_reply(&mut ws, 1, &mut events)["root"].clone();
        let list_id = node_id_of(&root, "list");
        let a_id = node_id_of(&root, "a");

        // The node is replaced by the parsed nodes: insertions (each after the
        // previous one) followed by its removal, in the order they were made
        send_command(
            &mut ws,
            2,
            "DOM.setOuterHTML",
            &json!({ "nodeId": a_id, "outerHTML": "<h1 id=\"x\">x</h1>text<!--c-->" }),
        );
        read_reply(&mut ws, 2, &mut events);
        let kinds: Vec<&str> = events
            .iter()
            .map(|event| event["method"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "DOM.childNodeInserted",
                "DOM.childNodeInserted",
                "DOM.childNodeInserted",
                "DOM.childNodeRemoved"
            ],
            "{events:#?}"
        );
        assert_eq!(events[3]["params"]["nodeId"], a_id);
        let inserted: Vec<&serde_json::Value> =
            events[..3].iter().map(|event| &event["params"]).collect();
        assert!(
            inserted
                .iter()
                .all(|params| params["parentNodeId"] == list_id)
        );
        assert_eq!(inserted[0]["previousNodeId"], 0);
        assert_eq!(inserted[0]["node"]["nodeName"], "H1");
        assert_eq!(inserted[1]["previousNodeId"], inserted[0]["node"]["nodeId"]);
        assert_eq!(inserted[1]["node"]["nodeValue"], "text");
        assert_eq!(inserted[2]["previousNodeId"], inserted[1]["node"]["nodeId"]);
        assert_eq!(inserted[2]["node"]["nodeType"], 8);
        events.clear();
        send_command(
            &mut ws,
            3,
            "DOM.getOuterHTML",
            &json!({ "nodeId": list_id }),
        );
        let result = read_reply(&mut ws, 3, &mut events);
        assert_eq!(
            result["outerHTML"],
            "<div id=\"list\"><h1 id=\"x\">x</h1>text<!--c--><p id=\"b\">b</p></div>"
        );

        // Markup is parsed in the context of the node's parent (a `<tr>`
        // parsed outside a table would lose its tags)
        let tbody_id = node_id_of(&root, "rows");
        let row_id = node_id_of(&root, "row");
        send_command(
            &mut ws,
            4,
            "DOM.setOuterHTML",
            &json!({ "nodeId": row_id, "outerHTML": "<tr><td>y</td></tr><tr><td>z</td></tr>" }),
        );
        read_reply(&mut ws, 4, &mut events);
        send_command(
            &mut ws,
            5,
            "DOM.getOuterHTML",
            &json!({ "nodeId": tbody_id }),
        );
        let result = read_reply(&mut ws, 5, &mut events);
        assert_eq!(
            result["outerHTML"],
            "<tbody id=\"rows\"><tr><td>y</td></tr><tr><td>z</td></tr></tbody>"
        );

        // An empty string removes the node
        let b_id = node_id_of(&root, "b");
        events.clear();
        send_command(
            &mut ws,
            6,
            "DOM.setOuterHTML",
            &json!({ "nodeId": b_id, "outerHTML": "" }),
        );
        read_reply(&mut ws, 6, &mut events);
        assert!(events.iter().any(|event| {
            event["method"] == "DOM.childNodeRemoved" && event["params"]["nodeId"] == b_id
        }));
        assert!(
            !events
                .iter()
                .any(|event| event["method"] == "DOM.childNodeInserted")
        );
    });
}

#[test]
fn move_to() {
    let html = "<html><body><div id=\"list\"><p id=\"a\">a</p><p id=\"b\">b</p><p id=\"c\">c</p></div>\
         <div id=\"other\"><span id=\"s\">s</span></div></body></html>";
    run_structural_session(html, |addr, doc_id| {
        let (mut ws, _response) =
            tungstenite::connect(format!("ws://{addr}/devtools/page/{doc_id}"))
                .expect("ws connect");
        let mut events = Vec::new();

        send_command(&mut ws, 1, "DOM.getDocument", &json!({ "depth": -1 }));
        let root = read_reply(&mut ws, 1, &mut events)["root"].clone();
        let list_id = node_id_of(&root, "list");
        let other_id = node_id_of(&root, "other");
        let [a_id, b_id, c_id, s_id] = ["a", "b", "c", "s"].map(|id| node_id_of(&root, id));

        // Moving within a parent: a removal then an insertion of the same node
        send_command(
            &mut ws,
            2,
            "DOM.moveTo",
            &json!({ "nodeId": c_id, "targetNodeId": list_id, "insertBeforeNodeId": a_id }),
        );
        let result = read_reply(&mut ws, 2, &mut events);
        assert_eq!(result["nodeId"], c_id);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["method"], "DOM.childNodeRemoved");
        assert_eq!(events[0]["params"]["parentNodeId"], list_id);
        assert_eq!(events[0]["params"]["nodeId"], c_id);
        assert_eq!(events[1]["method"], "DOM.childNodeInserted");
        assert_eq!(events[1]["params"]["parentNodeId"], list_id);
        assert_eq!(events[1]["params"]["previousNodeId"], 0);
        assert_eq!(events[1]["params"]["node"]["nodeId"], c_id);
        events.clear();
        send_command(
            &mut ws,
            3,
            "DOM.getOuterHTML",
            &json!({ "nodeId": list_id }),
        );
        let result = read_reply(&mut ws, 3, &mut events);
        assert_eq!(
            result["outerHTML"],
            "<div id=\"list\"><p id=\"c\">c</p><p id=\"a\">a</p><p id=\"b\">b</p></div>"
        );

        // Without an anchor the node is appended to the target
        send_command(
            &mut ws,
            4,
            "DOM.moveTo",
            &json!({ "nodeId": a_id, "targetNodeId": other_id }),
        );
        read_reply(&mut ws, 4, &mut events);
        let inserted = events
            .iter()
            .find(|event| event["method"] == "DOM.childNodeInserted")
            .expect("childNodeInserted");
        assert_eq!(inserted["params"]["parentNodeId"], other_id);
        assert_eq!(inserted["params"]["previousNodeId"], s_id);
        events.clear();
        send_command(
            &mut ws,
            5,
            "DOM.getOuterHTML",
            &json!({ "nodeId": other_id }),
        );
        let result = read_reply(&mut ws, 5, &mut events);
        assert_eq!(
            result["outerHTML"],
            "<div id=\"other\"><span id=\"s\">s</span><p id=\"a\">a</p></div>"
        );

        // A node cannot be moved into its own subtree, and the anchor must
        // be a child of the target
        send_command(
            &mut ws,
            6,
            "DOM.moveTo",
            &json!({ "nodeId": list_id, "targetNodeId": b_id }),
        );
        expect_error(&mut ws, 6);
        send_command(
            &mut ws,
            7,
            "DOM.moveTo",
            &json!({ "nodeId": b_id, "targetNodeId": other_id, "insertBeforeNodeId": c_id }),
        );
        expect_error(&mut ws, 7);
    });

    verify_move_to_unloaded_target(html);
}

fn verify_move_to_unloaded_target(html: &str) {
    // Moving into a node whose children the frontend hasn't loaded updates
    // its child count instead
    run_structural_session(html, |addr, doc_id| {
        let (mut ws, _response) =
            tungstenite::connect(format!("ws://{addr}/devtools/page/{doc_id}"))
                .expect("ws connect");
        let mut events = Vec::new();
        // Depth 3 sends html, body and body's children, but not theirs
        send_command(&mut ws, 1, "DOM.getDocument", &json!({ "depth": 3 }));
        let root = read_reply(&mut ws, 1, &mut events)["root"].clone();
        let body = &root["children"][0]["children"][1];
        assert_eq!(body["nodeName"], "BODY");
        let other = find_by_id(body, "other").expect("other");
        assert!(other["children"].as_array().is_none());
        let other_id = other["nodeId"].as_u64().expect("other nodeId");
        let list_id = node_id_of(body, "list");

        send_command(
            &mut ws,
            2,
            "DOM.moveTo",
            &json!({ "nodeId": list_id, "targetNodeId": other_id }),
        );
        read_reply(&mut ws, 2, &mut events);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["method"], "DOM.childNodeRemoved");
        assert_eq!(events[0]["params"]["parentNodeId"], body["nodeId"]);
        assert_eq!(events[1]["method"], "DOM.childNodeCountUpdated");
        assert_eq!(events[1]["params"]["nodeId"], other_id);
        assert_eq!(events[1]["params"]["childNodeCount"], 2);
    });
}

/// A mutation for the server thread to apply to the document, acknowledged
/// once applied
type Mutation = (Box<dyn FnOnce(&mut BaseDocument) + Send>, Sender<()>);

/// Apply a mutation to the document (as the embedder would, outside of any
/// CDP command) and wait until it has been applied
fn mutate(mutations: &Sender<Mutation>, apply: impl FnOnce(&mut BaseDocument) + Send + 'static) {
    let (ack_sender, ack_receiver) = channel();
    mutations
        .send((Box::new(apply), ack_sender))
        .expect("send mutation");
    ack_receiver.recv().expect("receive mutation ack");
}

/// Like `run_structural_session`, but the client can also mutate the
/// document directly
fn run_mutation_session(
    html: &str,
    client: impl FnOnce(std::net::SocketAddr, usize, Sender<Mutation>) + Send,
) {
    let mut doc: BaseDocument = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport::new(1200, 800, 1.0, ColorScheme::Light)),
            ..Default::default()
        },
    )
    .into();
    doc.resolve(0.0);
    let mut provider = SingleDocProvider(doc);
    let doc_id = provider.0.id();

    let (wake_sender, wake_receiver) = channel();
    let mut server = CdpServer::new(Arc::new(TestWaker(Mutex::new(wake_sender))));
    server.start_listening("127.0.0.1:0");
    let addr = server
        .wait_for_local_addr(Duration::from_secs(10))
        .expect("server should start listening");
    let (mutation_sender, mutation_receiver) = channel::<Mutation>();

    let done = Arc::new(Mutex::new(false));
    std::thread::scope(|scope| {
        let done2 = Arc::clone(&done);
        scope.spawn(move || {
            struct DoneGuard(Arc<Mutex<bool>>);
            impl Drop for DoneGuard {
                fn drop(&mut self) {
                    *self.0.lock().expect("done mutex poisoned") = true;
                }
            }
            let _guard = DoneGuard(done2);
            client(addr, doc_id, mutation_sender);
        });

        while !*done.lock().expect("done mutex poisoned") {
            if wake_receiver
                .recv_timeout(Duration::from_millis(10))
                .is_ok()
            {
                server.process_messages(&mut provider);
            }
            while let Ok((mutation, ack)) = mutation_receiver.try_recv() {
                mutation(&mut provider.0);
                let _ = ack.send(());
            }
        }
    });
}

/// The ids of the elements with the given "id" attributes
fn element_ids(doc: &BaseDocument, ids: &[&str]) -> Vec<pageframe_traits::node_id::NodeId> {
    ids.iter()
        .map(|id| doc.get_element_by_id(id).expect(id))
        .collect()
}

/// The mutation events received before the reply to a no-op command
fn mutation_events(ws: &mut Ws, id: u64) -> Vec<serde_json::Value> {
    let mut events = Vec::new();
    send_command(ws, id, "Runtime.runIfWaitingForDebugger", &json!({}));
    read_reply(ws, id, &mut events);
    events
}

#[test]
fn live_mutations() {
    let html = "<html><body><div id=\"list\"><p id=\"a\">a</p><p id=\"b\">b</p></div>\
         </body></html>";
    run_mutation_session(html, |addr, doc_id, mutations| {
        let (mut ws, _response) =
            tungstenite::connect(format!("ws://{addr}/devtools/page/{doc_id}"))
                .expect("ws connect");
        let mut events = Vec::new();

        // Mutations made before the document is requested are not reported
        mutate(&mutations, |doc| {
            let [list] = element_ids(doc, &["list"])[..] else {
                unreachable!()
            };
            let mut mutr = doc.mutate();
            let para = mutr.create_element(pageframe_dom::qual_name!("p"), vec![]);
            mutr.append_children(list, &[para]);
            mutr.remove_and_drop_node(para);
        });
        send_command(&mut ws, 1, "DOM.getDocument", &json!({ "depth": -1 }));
        let root = read_reply(&mut ws, 1, &mut events)["root"].clone();
        assert!(events.is_empty(), "{events:?}");
        let list_id = node_id_of(&root, "list");
        let b_id = node_id_of(&root, "b");
        let b_text_id = find_by_id(&root, "b").unwrap()["children"][0]["nodeId"].clone();

        // Insertion into a node whose children are known
        mutate(&mutations, |doc| {
            let [list] = element_ids(doc, &["list"])[..] else {
                unreachable!()
            };
            let mut mutr = doc.mutate();
            let attr = pageframe_dom::Attribute {
                name: pageframe_dom::qual_name!("id"),
                value: "c".into(),
            };
            let para = mutr.create_element(pageframe_dom::qual_name!("p"), vec![attr]);
            let text = mutr.create_text_node("c");
            mutr.append_children(para, &[text]);
            mutr.append_children(list, &[para]);
        });
        let event = read_event(&mut ws, "DOM.childNodeInserted", &mut events);
        assert_eq!(event["parentNodeId"], list_id);
        assert_eq!(event["previousNodeId"], b_id);
        assert_eq!(event["node"]["attributes"], json!(["id", "c"]));
        assert_eq!(event["node"]["children"][0]["nodeValue"], "c");
        let c_id = event["node"]["nodeId"].clone();

        // Attribute and text changes (repeated changes are reported once,
        // with the current value)
        mutate(&mutations, |doc| {
            let [item_b] = element_ids(doc, &["b"])[..] else {
                unreachable!()
            };
            let text = doc.get_node(item_b).unwrap().children[0];
            let mut mutr = doc.mutate();
            mutr.set_attribute(item_b, pageframe_dom::qual_name!("class"), "x");
            mutr.set_attribute(item_b, pageframe_dom::qual_name!("class"), "y");
            mutr.set_attribute(item_b, pageframe_dom::qual_name!("title"), "t");
            mutr.clear_attribute(item_b, pageframe_dom::qual_name!("title"));
            mutr.set_node_text(text, "bb");
        });
        let events = mutation_events(&mut ws, 2);
        let summary: Vec<(String, serde_json::Value)> = events
            .iter()
            .map(|event| {
                (
                    event["method"].as_str().unwrap().to_string(),
                    event["params"].clone(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (
                    "DOM.attributeModified".to_string(),
                    json!({ "nodeId": b_id, "name": "class", "value": "y" })
                ),
                (
                    "DOM.attributeRemoved".to_string(),
                    json!({ "nodeId": b_id, "name": "title" })
                ),
                (
                    "DOM.characterDataModified".to_string(),
                    json!({ "nodeId": b_text_id, "characterData": "bb" })
                ),
            ]
        );

        verify_live_mutation_moves_and_order(&mut ws, &mutations, &root, &c_id);
    });
}

fn verify_live_mutation_moves_and_order(
    ws: &mut Ws,
    mutations: &Sender<Mutation>,
    root: &serde_json::Value,
    c_id: &serde_json::Value,
) {
    // An insertion undone in the same batch is not reported; a move is
    // reported as a removal and an insertion
    mutate(mutations, |doc| {
        let [list, item_a, item_c] = element_ids(doc, &["list", "a", "c"])[..] else {
            unreachable!()
        };
        let mut mutr = doc.mutate();
        let para = mutr.create_element(pageframe_dom::qual_name!("p"), vec![]);
        mutr.append_children(list, &[para]);
        mutr.remove_and_drop_node(para);
        mutr.insert_nodes_before(item_a, &[item_c]);
    });
    let events = mutation_events(ws, 3);
    let kinds: Vec<&str> = events
        .iter()
        .map(|event| event["method"].as_str().expect("event method"))
        .collect();
    assert_eq!(kinds, ["DOM.childNodeRemoved", "DOM.childNodeInserted"]);
    assert_eq!(events[0]["params"]["nodeId"], *c_id);
    assert_eq!(events[1]["params"]["node"]["nodeId"], *c_id);
    assert_eq!(events[1]["params"]["previousNodeId"], 0);

    // Insertions are reported in the order they were made
    mutate(mutations, |doc| {
        let [list, item_b] = element_ids(doc, &["list", "b"])[..] else {
            unreachable!()
        };
        let mut mutr = doc.mutate();
        let italic = mutr.create_element(pageframe_dom::qual_name!("i"), vec![]);
        let underline = mutr.create_element(pageframe_dom::qual_name!("u"), vec![]);
        mutr.append_children(list, &[italic]);
        mutr.insert_nodes_before(item_b, &[underline]);
    });
    let events = mutation_events(ws, 4);
    let names: Vec<&serde_json::Value> = events
        .iter()
        .map(|event| &event["params"]["node"]["localName"])
        .collect();
    assert_eq!(names, ["i", "u"]);
    assert_eq!(
        events[0]["params"]["previousNodeId"],
        find_by_id(root, "b").expect("b element")["nodeId"]
    );
}

#[test]
fn live_mutations_in_unloaded_nodes() {
    let html = "<html><body><div id=\"list\"><p id=\"a\">a</p></div></body></html>";
    run_mutation_session(html, |addr, doc_id, mutations| {
        let (mut ws, _response) =
            tungstenite::connect(format!("ws://{addr}/devtools/page/{doc_id}"))
                .expect("ws connect");
        let mut events = Vec::new();

        // Only the document and its `<html>` child are known to the frontend
        send_command(&mut ws, 1, "DOM.getDocument", &json!({ "depth": 1 }));
        let root = read_reply(&mut ws, 1, &mut events)["root"].clone();
        let html_id = root["children"][0]["nodeId"].clone();

        // Changes inside unknown nodes are not reported; a known node whose
        // children aren't loaded gets its child count updated
        mutate(&mutations, |doc| {
            let [list] = element_ids(doc, &["list"])[..] else {
                unreachable!()
            };
            let html = doc.root_element().id;
            let mut mutr = doc.mutate();
            let para = mutr.create_element(pageframe_dom::qual_name!("p"), vec![]);
            mutr.append_children(list, &[para]);
            mutr.set_attribute(list, pageframe_dom::qual_name!("class"), "x");
            let body = mutr.create_element(pageframe_dom::qual_name!("footer"), vec![]);
            mutr.append_children(html, &[body]);
        });
        let events = mutation_events(&mut ws, 2);
        let summary: Vec<(&str, &serde_json::Value)> = events
            .iter()
            .map(|event| (event["method"].as_str().unwrap(), &event["params"]))
            .collect();
        assert_eq!(
            summary,
            [(
                "DOM.childNodeCountUpdated",
                &json!({ "nodeId": html_id, "childNodeCount": 3 })
            )]
        );
    });
}

/// The matched rule with the given selector text
fn matched_rule<'a>(matched: &'a serde_json::Value, selector: &str) -> &'a serde_json::Value {
    matched["matchedCSSRules"]
        .as_array()
        .expect("matchedCSSRules should be array")
        .iter()
        .map(|rule_match| &rule_match["rule"])
        .find(|rule| rule["selectorList"]["text"] == selector)
        .unwrap_or_else(|| panic!("no matched rule {selector}: {matched}"))
}

fn computed_value(ws: &mut Ws, id: u64, node_id: u64, name: &str) -> serde_json::Value {
    send_command(
        ws,
        id,
        "CSS.getComputedStyleForNode",
        &json!({ "nodeId": node_id }),
    );
    let result = read_reply(ws, id, &mut Vec::new());
    result["computedStyle"]
        .as_array()
        .expect("computedStyle should be array")
        .iter()
        .find(|prop| prop["name"] == name)
        .expect("computed property should exist")["value"]
        .clone()
}

#[test]
fn style_sheet_rule_editing() {
    let html = "<html><head><style id=\"sheet\">/* header */\n\
         .a, .b { color: red; /* margin: 0; */ }\n\
         @media (min-width: 1px) {\n  #t { padding: 1px }\n}\n</style></head>\
         <body><div id=\"t\" class=\"a\">x</div></body></html>";
    run_structural_session(html, |addr, doc_id| {
        let (mut ws, _response) =
            tungstenite::connect(format!("ws://{addr}/devtools/page/{doc_id}"))
                .expect("ws connect");
        let mut events = Vec::new();

        send_command(&mut ws, 1, "DOM.getDocument", &json!({ "depth": -1 }));
        let root = read_reply(&mut ws, 1, &mut events)["root"].clone();
        let style_id = node_id_of(&root, "sheet");
        let t_id = node_id_of(&root, "t");

        // Enabling the CSS domain reports the document's style sheets
        events.clear();
        send_command(&mut ws, 2, "CSS.enable", &json!({}));
        read_reply(&mut ws, 2, &mut events);
        let headers: Vec<_> = events
            .iter()
            .filter(|event| event["method"] == "CSS.styleSheetAdded")
            .map(|event| event["params"]["header"].clone())
            .collect();
        assert_eq!(headers.len(), 1, "{events:?}");
        let header = &headers[0];
        assert_eq!(header["ownerNode"], style_id);
        assert_eq!(header["isInline"], true);
        let sheet_id = header["styleSheetId"].as_str().unwrap().to_string();

        // Matched rules carry the sheet id and source ranges into its text
        send_command(
            &mut ws,
            3,
            "CSS.getMatchedStylesForNode",
            &json!({ "nodeId": t_id }),
        );
        let matched = read_reply(&mut ws, 3, &mut events);
        let rule = matched_rule(&matched, ".a, .b");
        assert_eq!(rule["styleSheetId"], sheet_id.as_str());
        assert_eq!(rule["selectorList"]["selectors"][1]["text"], ".b");
        assert_eq!(
            rule["selectorList"]["selectors"][0]["range"],
            json!({ "startLine": 1, "startColumn": 0, "endLine": 1, "endColumn": 2 })
        );
        let style = &rule["style"];
        assert_eq!(style["cssText"], " color: red; /* margin: 0; */ ");
        assert_eq!(
            style["range"],
            json!({ "startLine": 1, "startColumn": 8, "endLine": 1, "endColumn": 38 })
        );
        let props = style["cssProperties"].as_array().unwrap();
        assert!(
            props
                .iter()
                .any(|prop| prop["name"] == "color" && prop["disabled"] == false)
        );
        assert!(
            props
                .iter()
                .any(|prop| prop["name"] == "margin" && prop["disabled"] == true)
        );
        let media_rule = matched_rule(&matched, "#t");
        assert_eq!(media_rule["style"]["cssText"], " padding: 1px ");

        verify_rule_edits_and_removal(
            &mut ws,
            &mut events,
            style_id,
            t_id,
            &sheet_id,
            &style["range"],
        );
    });
}

fn verify_rule_edits_and_removal(
    ws: &mut Ws,
    events: &mut Vec<serde_json::Value>,
    style_id: u64,
    t_id: u64,
    sheet_id: &str,
    style_range: &serde_json::Value,
) {
    verify_rule_declaration_edits(ws, events, style_id, t_id, sheet_id, style_range);
    verify_shifted_rule_edits_and_removal(ws, events, style_id, t_id, sheet_id);
}

fn verify_rule_declaration_edits(
    ws: &mut Ws,
    events: &mut Vec<serde_json::Value>,
    style_id: u64,
    t_id: u64,
    sheet_id: &str,
    style_range: &serde_json::Value,
) {
    // Editing a rule's declarations restyles the document, without
    // changing the `<style>` element
    events.clear();
    send_command(
        ws,
        4,
        "CSS.setStyleTexts",
        &json!({ "edits": [{
            "styleSheetId": sheet_id,
            "range": style_range,
            "text": " color: rgb(0, 128, 0); /* margin: 0; */ ",
        }] }),
    );
    let result = read_reply(ws, 4, events);
    assert_eq!(
        result["styles"][0]["cssText"],
        " color: rgb(0, 128, 0); /* margin: 0; */ "
    );
    assert_eq!(result["styles"][0]["styleSheetId"], sheet_id);
    assert!(
        !events
            .iter()
            .any(|event| event["method"] == "CSS.styleSheetChanged"),
        "{events:?}"
    );
    assert_eq!(computed_value(ws, 5, t_id, "color"), "rgb(0, 128, 0)");
    send_command(ws, 6, "DOM.getOuterHTML", &json!({ "nodeId": style_id }));
    let outer = read_reply(ws, 6, events);
    assert!(
        outer["outerHTML"]
            .as_str()
            .expect("style outerHTML")
            .contains("color: red")
    );

    // The sheet text keeps the edit and the comments
    send_command(
        ws,
        7,
        "CSS.getStyleSheetText",
        &json!({ "styleSheetId": sheet_id }),
    );
    let text = read_reply(ws, 7, events)["text"]
        .as_str()
        .expect("sheet text")
        .to_string();
    assert!(text.starts_with("/* header */\n.a, .b { color: rgb(0, 128, 0);"));
}

fn verify_shifted_rule_edits_and_removal(
    ws: &mut Ws,
    events: &mut Vec<serde_json::Value>,
    style_id: u64,
    t_id: u64,
    sheet_id: &str,
) {
    // Ranges after the edit are shifted: edit one property of the
    // rule nested in `@media`
    send_command(
        ws,
        8,
        "CSS.getMatchedStylesForNode",
        &json!({ "nodeId": t_id }),
    );
    let matched = read_reply(ws, 8, events);
    let padding_range = matched_rule(&matched, "#t")["style"]["cssProperties"][0]["range"].clone();
    send_command(
        ws,
        9,
        "CSS.setStyleTexts",
        &json!({ "edits": [{
            "styleSheetId": sheet_id,
            "range": padding_range,
            "text": "padding: 5px",
        }] }),
    );
    let result = read_reply(ws, 9, events);
    assert_eq!(result["styles"][0]["cssText"], " padding: 5px ");
    assert_eq!(computed_value(ws, 10, t_id, "padding-top"), "5px");

    // Edits must stay within a rule's declarations and keep the rules
    let selector_range =
        matched_rule(&matched, "#t")["selectorList"]["selectors"][0]["range"].clone();
    send_command(
        ws,
        11,
        "CSS.setStyleTexts",
        &json!({ "edits": [{ "styleSheetId": sheet_id, "range": selector_range, "text": "#u" }] }),
    );
    expect_error(ws, 11);
    send_command(
        ws,
        12,
        "CSS.setStyleTexts",
        &json!({ "edits": [{
            "styleSheetId": sheet_id,
            "range": padding_range,
            "text": "} .c { color: blue",
        }] }),
    );
    expect_error(ws, 12);

    // Removing the owner element removes the sheet
    events.clear();
    send_command(ws, 13, "DOM.removeNode", &json!({ "nodeId": style_id }));
    read_reply(ws, 13, events);
    send_command(
        ws,
        14,
        "CSS.getMatchedStylesForNode",
        &json!({ "nodeId": t_id }),
    );
    read_reply(ws, 14, events);
    assert!(
        events.iter().any(|event| {
            event["method"] == "CSS.styleSheetRemoved"
                && event["params"]["styleSheetId"] == sheet_id
        }),
        "{events:?}"
    );
}

#[test]
fn style_sheet_rule_selector_editing() {
    let html = "<html><head><style id=\"sheet\">.a { color: red }\n\
         .c { color: blue }\n</style></head>\
         <body><div id=\"t\" class=\"a\">x</div></body></html>";
    run_structural_session(html, |addr, doc_id| {
        let (mut ws, _response) =
            tungstenite::connect(format!("ws://{addr}/devtools/page/{doc_id}"))
                .expect("ws connect");
        let mut events = Vec::new();

        send_command(&mut ws, 1, "DOM.getDocument", &json!({ "depth": -1 }));
        let root = read_reply(&mut ws, 1, &mut events)["root"].clone();
        let t_id = node_id_of(&root, "t");
        send_command(&mut ws, 2, "CSS.enable", &json!({}));
        read_reply(&mut ws, 2, &mut events);
        let sheet_id = events
            .iter()
            .find(|event| event["method"] == "CSS.styleSheetAdded")
            .map(|event| event["params"]["header"]["styleSheetId"].clone())
            .unwrap();

        // Selecting the element with the second rule restyles it
        send_command(
            &mut ws,
            3,
            "CSS.setRuleSelector",
            &json!({
                "styleSheetId": sheet_id,
                "range": { "startLine": 1, "startColumn": 0, "endLine": 1, "endColumn": 2 },
                "selector": "#t,  .z",
            }),
        );
        let result = read_reply(&mut ws, 3, &mut events);
        assert_eq!(result["selectorList"]["text"], "#t,  .z");
        assert_eq!(result["selectorList"]["selectors"][1]["text"], ".z");
        assert_eq!(
            result["selectorList"]["selectors"][1]["range"],
            json!({ "startLine": 1, "startColumn": 5, "endLine": 1, "endColumn": 7 })
        );
        assert_eq!(computed_value(&mut ws, 4, t_id, "color"), "rgb(0, 0, 255)");

        // The edited rule is reported with ranges into the new text
        send_command(
            &mut ws,
            5,
            "CSS.getMatchedStylesForNode",
            &json!({ "nodeId": t_id }),
        );
        let matched = read_reply(&mut ws, 5, &mut events);
        let rule = matched_rule(&matched, "#t,  .z");
        assert_eq!(rule["styleSheetId"], sheet_id);
        assert_eq!(rule["style"]["cssText"], " color: blue ");

        // Invalid selectors, and ranges that are not a selector list, are
        // rejected and leave the sheet unchanged
        for (id, range, selector) in [
            (
                6,
                rule["selectorList"]["selectors"][0]["range"].clone(),
                "!!",
            ),
            (
                7,
                rule["selectorList"]["selectors"][0]["range"].clone(),
                ".y {} .x",
            ),
            (
                8,
                rule["selectorList"]["selectors"][1]["range"].clone(),
                ".y",
            ),
        ] {
            send_command(
                &mut ws,
                id,
                "CSS.setRuleSelector",
                &json!({ "styleSheetId": sheet_id, "range": range, "selector": selector }),
            );
            expect_error(&mut ws, id);
        }
        send_command(
            &mut ws,
            9,
            "CSS.getStyleSheetText",
            &json!({ "styleSheetId": sheet_id }),
        );
        assert_eq!(
            read_reply(&mut ws, 9, &mut events)["text"],
            ".a { color: red }\n#t,  .z { color: blue }\n"
        );
        assert_eq!(computed_value(&mut ws, 10, t_id, "color"), "rgb(0, 0, 255)");
    });
}

#[test]
fn style_sheet_add_rule() {
    let html = "<html><head><style id=\"sheet\">.a { color: red }\n\
         @media (min-width: 1px) {\n  .b { color: blue }\n}\n</style></head>\
         <body><div id=\"t\" class=\"a\">x</div></body></html>";
    run_structural_session(html, |addr, doc_id| {
        let (mut ws, _response) =
            tungstenite::connect(format!("ws://{addr}/devtools/page/{doc_id}"))
                .expect("ws connect");
        let mut events = Vec::new();

        send_command(&mut ws, 1, "DOM.getDocument", &json!({ "depth": -1 }));
        let root = read_reply(&mut ws, 1, &mut events)["root"].clone();
        let t_id = node_id_of(&root, "t");
        send_command(&mut ws, 2, "CSS.enable", &json!({}));
        read_reply(&mut ws, 2, &mut events);
        let sheet_id = events
            .iter()
            .find(|event| event["method"] == "CSS.styleSheetAdded")
            .map(|event| event["params"]["header"]["styleSheetId"].clone())
            .unwrap();
        let at = |line: u64, column: u64| json!({ "startLine": line, "startColumn": column, "endLine": line, "endColumn": column });

        // A rule added at the end of the sheet
        send_command(
            &mut ws,
            3,
            "CSS.addRule",
            &json!({ "styleSheetId": sheet_id, "ruleText": "\n#t { color: green }", "location": at(4, 0) }),
        );
        let rule = read_reply(&mut ws, 3, &mut events)["rule"].clone();
        assert_eq!(rule["styleSheetId"], sheet_id);
        assert_eq!(rule["selectorList"]["text"], "#t");
        assert_eq!(rule["style"]["cssText"], " color: green ");
        assert_eq!(
            rule["style"]["range"],
            json!({ "startLine": 5, "startColumn": 4, "endLine": 5, "endColumn": 18 })
        );
        assert_eq!(computed_value(&mut ws, 4, t_id, "color"), "rgb(0, 128, 0)");

        // A rule added inside `@media`, after its rule
        send_command(
            &mut ws,
            5,
            "CSS.addRule",
            &json!({
                "styleSheetId": sheet_id,
                "ruleText": "\n  #t#t { color: rgb(1, 2, 3) }",
                "location": at(2, 20),
            }),
        );
        let rule = read_reply(&mut ws, 5, &mut events)["rule"].clone();
        assert_eq!(
            rule["selectorList"]["selectors"][0]["range"],
            json!({
                "startLine": 3, "startColumn": 2, "endLine": 3, "endColumn": 6
            })
        );
        assert_eq!(computed_value(&mut ws, 6, t_id, "color"), "rgb(1, 2, 3)");

        // Added rules can be edited like the others
        send_command(
            &mut ws,
            7,
            "CSS.setStyleTexts",
            &json!({ "edits": [{
                "styleSheetId": sheet_id,
                "range": rule["style"]["range"],
                "text": " color: rgb(4, 5, 6) ",
            }] }),
        );
        read_reply(&mut ws, 7, &mut events);
        assert_eq!(computed_value(&mut ws, 8, t_id, "color"), "rgb(4, 5, 6)");

        // Text that is not a single valid style rule is rejected
        for (id, rule_text) in [(9, "!! { color: red }"), (10, ".x {} .y {}"), (11, ".x {")] {
            send_command(
                &mut ws,
                id,
                "CSS.addRule",
                &json!({ "styleSheetId": sheet_id, "ruleText": rule_text, "location": at(0, 0) }),
            );
            expect_error(&mut ws, id);
        }
        send_command(
            &mut ws,
            12,
            "CSS.getStyleSheetText",
            &json!({ "styleSheetId": sheet_id }),
        );
        assert_eq!(
            read_reply(&mut ws, 12, &mut events)["text"],
            ".a { color: red }\n@media (min-width: 1px) {\n  .b { color: blue }\n  \
             #t#t { color: rgb(4, 5, 6) }\n}\n\n#t { color: green }"
        );
    });
}
