use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use pageframe_dom::{Document, DocumentConfig};
use pageframe_script::{HttpClient, HttpRequest, ScriptDocument};
use pageframe_traits::net::{Bytes, NetHandler, NetProvider, Request};
use url::Url;

struct Received {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Received {
    fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
            .unwrap_or("")
    }
}

fn serve(handler: fn(&Received) -> String) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").expect("loopback bind");
    let port = listener.local_addr().expect("bound address").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().expect("socket clones"));
                let mut line = String::new();
                reader.read_line(&mut line).expect("request line reads");
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let path = parts.next().unwrap_or("").to_string();
                let mut headers = Vec::new();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).expect("header reads");
                    let header = header.trim_end();
                    if header.is_empty() {
                        break;
                    }
                    let (name, value) = header.split_once(':').expect("header has a colon");
                    headers.push((name.trim().to_string(), value.trim().to_string()));
                }
                let length = headers
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .map(|(_, value)| value.parse::<usize>().expect("content length is a number"))
                    .unwrap_or(0);
                let mut body = vec![0; length];
                reader.read_exact(&mut body).expect("body reads");
                let received = Received {
                    method,
                    path,
                    headers,
                    body: String::from_utf8(body).expect("body is UTF-8"),
                };
                let _ = stream.write_all(handler(&received).as_bytes());
            });
        }
    });
    Url::parse(&format!("http://127.0.0.1:{port}/")).expect("loopback URL parses")
}

fn reply(status: &str, extra: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{body}",
        body.len()
    )
}

fn page(base: &Url, html: &str, client: HttpClient) -> ScriptDocument {
    let config = DocumentConfig {
        base_url: Some(base.to_string()),
        ..Default::default()
    };
    let mut doc = ScriptDocument::from_html(html, config)
        .without_timer_thread()
        .with_fetcher(client);
    doc.execute_scripts();
    doc
}

fn text_of(doc: &ScriptDocument, selector: &str) -> String {
    let inner = doc.inner();
    let id = inner
        .query_selector(selector)
        .expect("selector parses")
        .expect("element exists");
    inner.get_node(id).expect("node exists").text_content()
}

fn pump_until(doc: &mut ScriptDocument, selector: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        doc.poll(None);
        let text = text_of(doc, selector);
        if !text.is_empty() || Instant::now() > deadline {
            return text;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn login_server(request: &Received) -> String {
    match request.path.as_str() {
        "/?t=secret" => reply(
            "302 Found",
            "Location: /\r\nSet-Cookie: sid=abc; Path=/; HttpOnly\r\n",
            "",
        ),
        "/" if request.header("cookie") == "sid=abc" => reply("200 OK", "", "home"),
        "/app.js" if request.header("cookie") == "sid=abc" => reply(
            "200 OK",
            "Content-Type: text/javascript\r\n",
            "document.getElementById('out').textContent = 'loaded';",
        ),
        _ => reply("401 Unauthorized", "", "no"),
    }
}

#[test]
fn http_scripts_load_after_cookie_redirect() {
    let base = serve(login_server);
    let client = HttpClient::new();
    let landing = client
        .request(&HttpRequest::get(base.join("/?t=secret").unwrap()))
        .unwrap();
    assert_eq!(landing.status, 200);
    assert!(landing.redirected);
    assert_eq!(landing.url, base);
    assert_eq!(String::from_utf8(landing.body).unwrap(), "home");
    let mut doc = page(
        &base,
        r#"<div id="out"></div><script src="/app.js"></script>"#,
        client,
    );
    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
    assert_eq!(text_of(&doc, "#out"), "loaded");
}

fn echo_server(request: &Received) -> String {
    let body = format!(
        "{{\"method\":\"{}\",\"type\":\"{}\",\"custom\":\"{}\",\"body\":{}}}",
        request.method,
        request.header("content-type"),
        request.header("x-custom"),
        request.body
    );
    reply(
        "201 Created",
        "Content-Type: application/json\r\nX-Reply: yes\r\n",
        &body,
    )
}

#[test]
fn fetch_posts_json_without_blocking() {
    let base = serve(echo_server);
    let mut doc = page(
        &base,
        r#"<div id="out"></div><div id="sync"></div><script>
            let settled = false;
            fetch("/api/echo", {
                method: "POST",
                headers: new Headers({ "Content-Type": "application/json", "X-Custom": "42" }),
                body: JSON.stringify({ a: 1 }),
                signal: AbortSignal.timeout(60000),
            })
                .then((r) => r.json().then((json) => [r.status, r.statusText, r.headers.get("x-reply"), json]))
                .then(([status, text, header, json]) => {
                    settled = true;
                    document.getElementById("out").textContent = [
                        status, text, header, json.method, json.type, json.custom, json.body.a,
                    ].join("|");
                });
            document.getElementById("sync").textContent = String(settled);
        </script>"#,
        HttpClient::new(),
    );
    assert_eq!(text_of(&doc, "#sync"), "false");
    assert_eq!(
        pump_until(&mut doc, "#out"),
        "201|Created|yes|POST|application/json|42|1"
    );
    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
}

#[test]
fn aborted_fetch_rejects_with_abort_error() {
    let base = serve(echo_server);
    let mut doc = page(
        &base,
        r#"<div id="out"></div><script>
            const controller = new AbortController();
            const pending = fetch("/slow", { signal: controller.signal });
            controller.abort();
            pending.catch((e) => {
                document.getElementById("out").textContent = e.name + " " + controller.signal.aborted;
            });
        </script>"#,
        HttpClient::new(),
    );
    assert_eq!(pump_until(&mut doc, "#out"), "AbortError true");
}

#[test]
fn aborted_fetch_closes_an_active_http_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let (started, request) = std::sync::mpsc::sync_channel(1);
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut stream = BufReader::new(stream);
        assert!(read_request(&mut stream).unwrap().starts_with("GET /slow "));
        started.send(()).unwrap();
        match stream.read(&mut [0]) {
            Ok(0) => {}
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
            result => panic!("the aborted socket should close: {result:?}"),
        }
    });
    let mut doc = page(
        &base,
        r#"<div id="out"></div><script>
            globalThis.stopRequest = new AbortController();
            fetch("/slow", { signal: stopRequest.signal }).catch((error) => {
                document.getElementById("out").textContent = error.name;
            });
        </script>"#,
        HttpClient::new(),
    );
    request.recv_timeout(Duration::from_secs(3)).unwrap();
    doc.eval("stopRequest.abort()");
    assert_eq!(pump_until(&mut doc, "#out"), "AbortError");
    server.join().unwrap();
}

fn events_server(request: &Received) -> String {
    if request.header("accept") != "text/event-stream" {
        return reply("406 Not Acceptable", "", "");
    }
    let stream = ": hi\nretry: 50\nevent: hello\ndata: one\ndata: two\nid: 7\n\ndata: plain\n\n";
    reply("200 OK", "Content-Type: text/event-stream\r\n", stream)
}

#[test]
fn event_source_dispatches_named_and_default_messages() {
    let base = serve(events_server);
    let mut doc = page(
        &base,
        r##"<div id="out"></div><script>
            const seen = [];
            const source = new EventSource("/events");
            source.onopen = () => seen.push("open " + source.readyState);
            source.addEventListener("hello", (e) => seen.push(e.data + "#" + e.lastEventId));
            source.onmessage = (e) => {
                seen.push(e.data);
                source.close();
                document.getElementById("out").textContent = seen.join(",") + " " + source.readyState;
            };
        </script>"##,
        HttpClient::new(),
    );
    assert_eq!(pump_until(&mut doc, "#out"), "open 1,one\ntwo#7,plain 2");
    assert_eq!(doc.take_js_errors(), Vec::<String>::new());
}

#[test]
fn fetch_rejects_methods_and_headers_that_would_split_the_request() {
    let base = serve(echo_server);
    let mut doc = page(
        &base,
        r#"<div id="out"></div><script>
            const seen = [];
            fetch("/api/echo", { method: "GET /x HTTP/1.1\r\nX-Evil: 1\r\n" })
                .catch((e) => seen.push(e.name))
                .then(() => fetch("/api/echo", { method: "POST", headers: [["X-Bad:Name", "1"], ["X-Custom", "ok"]], body: "{}" }))
                .then((r) => r.json())
                .then((json) => {
                    seen.push(json.method + " " + json.custom);
                    document.getElementById("out").textContent = seen.join("|");
                });
        </script>"#,
        HttpClient::new(),
    );
    assert_eq!(pump_until(&mut doc, "#out"), "TypeError|POST ok");
}

#[test]
fn a_post_survives_a_server_that_answers_after_one_read() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a local port");
    let port = listener.local_addr().expect("the port").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buffer = [0; 8192];
            if stream.read(&mut buffer).is_err() {
                continue;
            }
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        }
    });
    let url = Url::parse(&format!("http://127.0.0.1:{port}/notice")).expect("a valid URL");
    let client = HttpClient::new();
    let failures: Vec<String> = (0..300)
        .filter_map(|_| {
            let request = HttpRequest {
                method: "POST".to_string(),
                body: b"{}".to_vec(),
                ..HttpRequest::get(url.clone())
            };
            match client.request(&request) {
                Ok(response) if response.body == b"ok" => None,
                Ok(response) => Some(format!("{} {:?}", response.status, response.body)),
                Err(error) => Some(error.to_string()),
            }
        })
        .collect();
    assert_eq!(failures, Vec::<String>::new());
}

fn read_request(stream: &mut BufReader<std::net::TcpStream>) -> Option<String> {
    let mut line = String::new();
    if stream.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut request = line.clone();
    loop {
        line.clear();
        if stream.read_line(&mut line).ok()? == 0 {
            return None;
        }
        request.push_str(&line);
        if line == "\r\n" {
            return Some(request);
        }
    }
}

#[test]
fn sequential_requests_reuse_a_socket_after_chunk_trailers_and_fixed_bodies() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut stream = BufReader::new(stream);
        let responses = [
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n2;name=value\r\ncd\r\n0\r\nX-Trailer: yes\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nxyz",
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        ];
        for (index, response) in responses.iter().enumerate() {
            let request = read_request(&mut stream).unwrap();
            assert!(request.starts_with(&format!("GET /{index} ")));
            assert!(request.contains("Connection: keep-alive\r\n"));
            stream.get_mut().write_all(response.as_bytes()).unwrap();
        }
    });
    let client = HttpClient::new().with_read_timeout(Duration::from_secs(3));
    for (index, expected) in [b"abcd".as_slice(), b"xyz", b"ok"].iter().enumerate() {
        let url = Url::parse(&format!("http://{address}/{index}")).unwrap();
        let response = client.request(&HttpRequest::get(url)).unwrap();
        assert_eq!(&response.body, expected);
    }
    server.join().unwrap();
}

#[test]
fn a_closed_idle_socket_is_retried_once_on_a_fresh_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (closed, closure) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        for index in 0..2 {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut stream = BufReader::new(stream);
            assert!(
                read_request(&mut stream)
                    .unwrap()
                    .starts_with(&format!("GET /{index} "))
            );
            stream
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx")
                .unwrap();
            drop(stream);
            if index == 0 {
                closed.send(()).unwrap();
            }
        }
    });
    let client = HttpClient::new().with_read_timeout(Duration::from_secs(3));
    for index in 0..2 {
        let url = Url::parse(&format!("http://{address}/{index}")).unwrap();
        assert_eq!(client.request(&HttpRequest::get(url)).unwrap().body, b"x");
        if index == 0 {
            closure.recv_timeout(Duration::from_secs(3)).unwrap();
        }
    }
    server.join().unwrap();
}

#[test]
fn concurrent_fetches_complete_through_the_worker_pool() {
    let base = serve(|request| reply("200 OK", "", &request.path));
    let client = HttpClient::new().with_read_timeout(Duration::from_secs(3));
    let mut doc = page(&base, "<output id='result'></output>", client);
    doc.eval(
        r#"
        Promise.all(Array.from({length: 60}, (_, id) =>
            fetch('/' + id).then(response => response.text())
        )).then(values => {
            result.textContent = String(values.every((value, id) => value === '/' + id));
        }, error => { result.textContent = String(error); });
    "#,
    );
    assert_eq!(pump_until(&mut doc, "#result"), "true");
}

struct Outcome(std::sync::mpsc::Sender<Result<String, String>>);

impl NetHandler for Outcome {
    fn bytes(self: Box<Self>, _: String, bytes: Bytes) {
        let _ = self
            .0
            .send(Ok(String::from_utf8_lossy(&bytes).into_owned()));
    }

    fn error(self: Box<Self>, _: String, error: String) {
        let _ = self.0.send(Err(error));
    }
}

#[test]
fn a_stalled_host_does_not_block_requests_to_another_host() {
    let stalled = TcpListener::bind("127.0.0.1:0").expect("loopback bind");
    let stalled_port = stalled.local_addr().expect("bound address").port();
    let client = HttpClient::new().with_read_timeout(Duration::from_secs(30));
    let (stalled_sender, stalled_outcomes) = std::sync::mpsc::channel();
    for index in 0..24 {
        let url = Url::parse(&format!("http://127.0.0.1:{stalled_port}/{index}"))
            .expect("loopback URL parses");
        let handler = Box::new(Outcome(stalled_sender.clone()));
        client.fetch(0, Request::get(url), handler);
    }
    let base = serve(|request| reply("200 OK", "", &request.path));
    let (sender, outcome) = std::sync::mpsc::channel();
    let url = base.join("fast").expect("relative URL parses");
    client.fetch(0, Request::get(url), Box::new(Outcome(sender)));
    let result = outcome
        .recv_timeout(Duration::from_secs(5))
        .expect("the second host answers while the first one stalls");
    assert_eq!(result, Ok("/fast".to_string()));
    assert!(matches!(
        stalled_outcomes.try_recv(),
        Err(TryRecvError::Empty)
    ));
    drop(stalled);
}
