mod body;

use std::io::{self, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use url::Url;

use self::body::{ConnectionPool, ResponseBody, read_head, tokens};
use crate::cookies::CookieJar;
use crate::fetch::{DefaultScriptFetcher, FetchError, ScriptFetcher};

const MAX_REDIRECTS: usize = 20;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const MEDIA_READ_TIMEOUT: Duration = Duration::from_secs(5);
const MEDIA_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const MAX_RESPONSE_BYTES: u64 = 256 * 1024 * 1024;

struct SharedStream {
    stream: Arc<TcpStream>,
    media: Option<(TrackedSocket, Duration)>,
}

impl Read for SharedStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some((socket, timeout)) = &self.media {
            self.stream
                .set_read_timeout(Some(socket.remaining(*timeout)?))?;
        }
        (&*self.stream).read(buf)
    }
}

impl Write for SharedStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some((socket, timeout)) = &self.media {
            self.stream
                .set_write_timeout(Some(socket.remaining(*timeout)?))?;
        }
        (&*self.stream).write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        (&*self.stream).flush()
    }
}

#[derive(Clone, Copy)]
enum BodyWait<'a> {
    Timed(Option<&'a TrackedSocket>),
    Unbounded(Option<&'a TrackedSocket>),
    #[cfg(windows)]
    Media(&'a TrackedSocket),
}

#[derive(Clone, Default)]
pub(crate) struct TrackedSocket(Arc<Mutex<SocketSlot>>);

#[derive(Default)]
struct SocketSlot {
    closed: bool,
    stream: Weak<TcpStream>,
    read_deadline: Option<Instant>,
}

impl TrackedSocket {
    fn track(&self, stream: &Arc<TcpStream>) -> Result<(), FetchError> {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.closed {
            return Err(FetchError::Io(std::io::ErrorKind::ConnectionAborted.into()));
        }
        slot.stream = Arc::downgrade(stream);
        drop(slot);
        Ok(())
    }

    fn detach(&self) -> bool {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        slot.stream = Weak::new();
        !slot.closed
    }

    pub(crate) fn close(&self) {
        let stream = {
            let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            slot.closed = true;
            std::mem::take(&mut slot.stream).upgrade()
        };
        if let Some(stream) = stream {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).closed
    }

    #[cfg(windows)]
    pub(crate) fn set_read_deadline(&self, deadline: Option<Instant>) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .read_deadline = deadline;
    }

    fn remaining(&self, timeout: Duration) -> io::Result<Duration> {
        let SocketSlot {
            closed,
            read_deadline,
            ..
        } = *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if closed {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        if let Some(deadline) = read_deadline {
            return remaining(deadline).map(|remaining| remaining.min(timeout));
        }
        Ok(timeout)
    }
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(remaining)
}

#[derive(Clone, Debug)]
pub struct HttpRequest {
    pub method: String,
    pub url: Url,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    #[must_use]
    pub fn get(url: Url) -> Self {
        Self {
            method: "GET".to_string(),
            url,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    fn header(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }
}

#[derive(Clone, Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub status_text: String,
    pub url: Url,
    pub redirected: bool,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    #[must_use]
    pub fn ok(url: Url, body: Vec<u8>) -> Self {
        Self {
            status: 200,
            status_text: "OK".to_string(),
            url,
            redirected: false,
            headers: Vec::new(),
            body,
        }
    }

    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

#[derive(Clone)]
pub struct HttpClient {
    jar: Arc<Mutex<CookieJar>>,
    pool: ConnectionPool,
    read_timeout: Duration,
    max_response_bytes: u64,
}

impl Default for HttpClient {
    fn default() -> Self {
        Self {
            jar: Arc::default(),
            pool: ConnectionPool::default(),
            read_timeout: READ_TIMEOUT,
            max_response_bytes: MAX_RESPONSE_BYTES,
        }
    }
}

impl HttpClient {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_read_timeout(mut self, timeout: Duration) -> Self {
        self.read_timeout = timeout.max(Duration::from_millis(1));
        self
    }

    #[must_use]
    pub fn with_max_response_bytes(mut self, limit: u64) -> Self {
        self.max_response_bytes = limit;
        self
    }

    #[must_use]
    pub fn cookie_header(&self, url: &Url) -> Option<String> {
        self.jar.lock().ok()?.header_for(url)
    }

    pub fn request(&self, request: &HttpRequest) -> Result<HttpResponse, FetchError> {
        self.request_tracked(request, None)
    }

    pub(crate) fn request_tracked(
        &self,
        request: &HttpRequest,
        socket: Option<&TrackedSocket>,
    ) -> Result<HttpResponse, FetchError> {
        let (mut response, body) = self.follow(request, BodyWait::Timed(socket))?;
        if body.is_empty() {
            return Ok(response);
        }
        let limit = self.max_response_bytes;
        let too_large = || FetchError::TooLarge(response.url.clone(), limit);
        if body.content_length().is_some_and(|length| length > limit) {
            return Err(too_large());
        }
        let mut bytes = Vec::new();
        body.take(limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(FetchError::Io)?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limit {
            return Err(too_large());
        }
        response.body = bytes;
        Ok(response)
    }

    pub fn open(
        &self,
        request: &HttpRequest,
    ) -> Result<(HttpResponse, Box<dyn Read + Send>), FetchError> {
        let (response, body) = self.follow(request, BodyWait::Unbounded(None))?;
        Ok((response, Box::new(body)))
    }

    pub(crate) fn open_tracked(
        &self,
        request: &HttpRequest,
        socket: &TrackedSocket,
    ) -> Result<(HttpResponse, Box<dyn Read + Send>), FetchError> {
        let (response, body) = self.follow(request, BodyWait::Unbounded(Some(socket)))?;
        Ok((response, Box::new(body)))
    }

    #[cfg(windows)]
    pub(crate) fn open_media(
        &self,
        request: &HttpRequest,
        socket: &TrackedSocket,
    ) -> Result<(HttpResponse, Box<dyn Read + Send>), FetchError> {
        let (response, body) = self.follow(request, BodyWait::Media(socket))?;
        Ok((response, Box::new(body)))
    }

    fn follow(
        &self,
        request: &HttpRequest,
        wait: BodyWait<'_>,
    ) -> Result<(HttpResponse, ResponseBody), FetchError> {
        let mut current = request.clone();
        let mut redirected = false;
        for _ in 0..=MAX_REDIRECTS {
            let (mut response, body) = self.send_once(&current, wait)?;
            if let Ok(mut jar) = self.jar.lock() {
                jar.store(&current.url, &response.headers);
            }
            let location = response
                .header("location")
                .filter(|_| matches!(response.status, 301 | 302 | 303 | 307 | 308))
                .and_then(|location| current.url.join(location).ok());
            let Some(mut next) = location else {
                response.redirected = redirected;
                return Ok((response, body));
            };
            if next.fragment().is_none() {
                next.set_fragment(current.url.fragment());
            }
            let to_get = match response.status {
                301 | 302 => current.method.eq_ignore_ascii_case("POST"),
                303 => {
                    !current.method.eq_ignore_ascii_case("GET")
                        && !current.method.eq_ignore_ascii_case("HEAD")
                }
                _ => false,
            };
            if to_get {
                current.method = "GET".to_string();
                current.body.clear();
                current
                    .headers
                    .retain(|(key, _)| !key.eq_ignore_ascii_case("content-type"));
            }
            if next.origin() != current.url.origin() {
                current
                    .headers
                    .retain(|(key, _)| !key.eq_ignore_ascii_case("authorization"));
            }
            current.url = next;
            redirected = true;
        }
        Err(FetchError::InvalidData(format!(
            "too many redirects loading {}",
            request.url
        )))
    }

    fn send_once(
        &self,
        request: &HttpRequest,
        wait: BodyWait<'_>,
    ) -> Result<(HttpResponse, ResponseBody), FetchError> {
        let url = &request.url;
        match url.scheme() {
            "http" => {}
            "https" => return Err(FetchError::HttpsUnsupported(url.clone())),
            scheme => return Err(FetchError::UnsupportedScheme(scheme.to_string())),
        }
        if !is_token(&request.method) {
            return Err(FetchError::InvalidData(format!(
                "{:?} is not a valid HTTP method",
                request.method
            )));
        }
        let host = url
            .host_str()
            .ok_or_else(|| FetchError::InvalidData(format!("{url} has no host")))?;
        let port = url.port_or_known_default().unwrap_or(80);
        let keep_alive = matches!(wait, BodyWait::Timed(_))
            && is_idempotent(&request.method)
            && request.header("range").is_none()
            && !tokens(&request.headers, "connection")
                .any(|value| value.eq_ignore_ascii_case("close"))
            && !tokens(&request.headers, "accept")
                .any(|value| value.eq_ignore_ascii_case("text/event-stream"));
        let (socket, media_socket) = match wait {
            BodyWait::Timed(socket) => (socket, None),
            BodyWait::Unbounded(socket) => (socket, None),
            #[cfg(windows)]
            BodyWait::Media(socket) => (Some(socket), Some(socket)),
        };
        let mut message = request_head(request, self.cookie_header(url), keep_alive).into_bytes();
        message.extend_from_slice(&request.body);
        let exchange = |stream| {
            if let Some(socket) = socket {
                socket.track(&stream)?;
            }
            self.exchange(request, wait, stream, &message, keep_alive)
        };
        if keep_alive && let Some(stream) = self.pool.take(host, port) {
            match exchange(stream) {
                Err(FetchError::Io(error))
                    if stale_connection(&error)
                        && socket.is_none_or(|socket| !socket.is_closed()) => {}
                result => return result,
            }
        }
        let stream = Arc::new(if let Some(socket) = media_socket {
            connect_media(host, port, socket).map_err(FetchError::Io)?
        } else {
            connect(host, port, socket)?
        });
        exchange(stream)
    }

    fn exchange(
        &self,
        request: &HttpRequest,
        wait: BodyWait<'_>,
        stream: Arc<TcpStream>,
        message: &[u8],
        keep_alive: bool,
    ) -> Result<(HttpResponse, ResponseBody), FetchError> {
        let media_socket: Option<&TrackedSocket> = match wait {
            #[cfg(windows)]
            BodyWait::Media(socket) => Some(socket),
            _ => None,
        };
        let read_timeout = if media_socket.is_some() {
            self.read_timeout.min(MEDIA_READ_TIMEOUT)
        } else {
            self.read_timeout
        };
        stream
            .set_read_timeout(Some(read_timeout))
            .and_then(|()| stream.set_write_timeout(Some(self.read_timeout)))
            .map_err(FetchError::Io)?;
        let mut stream = SharedStream {
            stream,
            media: media_socket.map(|socket| (socket.clone(), read_timeout)),
        };
        stream.write_all(message).map_err(FetchError::Io)?;
        let mut reader = BufReader::new(stream);
        let head = read_head(&mut reader)?;
        if matches!(wait, BodyWait::Unbounded(_)) {
            reader
                .get_ref()
                .stream
                .set_read_timeout(None)
                .map_err(FetchError::Io)?;
        }
        let pool = (keep_alive && head.persistent).then(|| self.pool.clone());
        let tracked = match wait {
            BodyWait::Timed(socket) => socket,
            BodyWait::Unbounded(_) => None,
            #[cfg(windows)]
            BodyWait::Media(_) => None,
        };
        let response = HttpResponse {
            status: head.status,
            status_text: head.status_text,
            url: request.url.clone(),
            redirected: false,
            headers: head.headers,
            body: Vec::new(),
        };
        let body =
            ResponseBody::new(reader, request, &response, pool, tracked).map_err(FetchError::Io)?;
        Ok((response, body))
    }
}

fn is_idempotent(method: &str) -> bool {
    ["GET", "HEAD", "OPTIONS", "TRACE", "PUT", "DELETE"]
        .iter()
        .any(|name| method.eq_ignore_ascii_case(name))
}

fn stale_connection(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
    )
}

fn loopback_or_literal(host: &str, port: u16) -> Option<Vec<SocketAddr>> {
    if let Ok(address) = host.parse::<IpAddr>() {
        return Some(vec![SocketAddr::new(address, port)]);
    }
    host.eq_ignore_ascii_case("localhost").then(|| {
        vec![
            SocketAddr::from(([127, 0, 0, 1], port)),
            SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port)),
        ]
    })
}

fn connect_media(host: &str, port: u16, socket: &TrackedSocket) -> io::Result<TcpStream> {
    let deadline = Instant::now() + socket.remaining(MEDIA_CONNECT_TIMEOUT)?;
    let wait = || socket.remaining(remaining(deadline)?);
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let addresses = if let Some(addresses) = loopback_or_literal(host, port) {
        addresses
    } else {
        let host = host.to_owned();
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("pageframe-media-dns".to_string())
            .spawn(move || {
                let addresses = (host.as_str(), port)
                    .to_socket_addrs()
                    .map(Iterator::collect::<Vec<_>>);
                let _ = sender.send(addresses);
            })?;
        loop {
            match receiver.recv_timeout(wait()?.min(Duration::from_millis(50))) {
                Ok(addresses) => break addresses?,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("media DNS lookup ended"));
                }
            }
        }
    };
    let mut last_error = io::Error::new(io::ErrorKind::NotFound, "no address for media host");
    for address in addresses {
        match TcpStream::connect_timeout(&address, wait()?) {
            Ok(stream) => {
                wait()?;
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(error) => last_error = error,
        }
    }
    wait()?;
    Err(last_error)
}

fn connect(host: &str, port: u16, socket: Option<&TrackedSocket>) -> Result<TcpStream, FetchError> {
    let check_open = || {
        if socket.is_some_and(TrackedSocket::is_closed) {
            Err(FetchError::Io(std::io::ErrorKind::ConnectionAborted.into()))
        } else {
            Ok(())
        }
    };
    check_open()?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let addresses = match loopback_or_literal(host, port) {
        Some(addresses) => addresses,
        None => (host, port)
            .to_socket_addrs()
            .map_err(FetchError::Io)?
            .collect(),
    };
    let mut last_error = None;
    for address in addresses {
        check_open()?;
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(error) => last_error = Some(error),
        }
    }
    Err(FetchError::Io(last_error.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("no address for {host}"),
        )
    })))
}

fn is_token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

fn push_header(head: &mut String, name: &str, value: &str) {
    head.push_str(name);
    head.push_str(": ");
    head.push_str(value);
    head.push_str("\r\n");
}

fn request_head(request: &HttpRequest, cookies: Option<String>, keep_alive: bool) -> String {
    let url = &request.url;
    let mut target = url.path().to_string();
    if let Some(query) = url.query() {
        target.push('?');
        target.push_str(query);
    }
    let host = match url.port() {
        Some(port) => format!("{}:{port}", url.host_str().unwrap_or_default()),
        None => url.host_str().unwrap_or_default().to_string(),
    };
    let mut head = format!(
        "{} {target} HTTP/1.1\r\n",
        request.method.to_ascii_uppercase()
    );
    push_header(&mut head, "Host", &host);
    push_header(
        &mut head,
        "Connection",
        if keep_alive { "keep-alive" } else { "close" },
    );
    for (name, value) in &request.headers {
        let lower = name.to_ascii_lowercase();
        let reserved = matches!(
            lower.as_str(),
            "host" | "connection" | "content-length" | "transfer-encoding" | "cookie"
        );
        if reserved || !is_token(name) || value.contains(['\r', '\n', '\0']) {
            continue;
        }
        push_header(&mut head, name, value);
    }
    if request.header("accept").is_none() {
        push_header(&mut head, "Accept", "*/*");
    }
    if let Some(cookies) = cookies {
        push_header(&mut head, "cookie", &cookies);
    }
    if !request.body.is_empty() || !matches!(request.method.as_str(), "GET" | "HEAD") {
        push_header(&mut head, "Content-Length", &request.body.len().to_string());
    }
    head.push_str("\r\n");
    head
}

impl ScriptFetcher for HttpClient {
    fn fetch(&self, url: &Url) -> Result<String, FetchError> {
        if !matches!(url.scheme(), "http" | "https") {
            return DefaultScriptFetcher.fetch(url);
        }
        let response = HttpClient::request(self, &HttpRequest::get(url.clone()))?;
        if !(200..300).contains(&response.status) {
            return Err(FetchError::Status(response.status, url.clone()));
        }
        String::from_utf8(response.body).map_err(|error| FetchError::InvalidData(error.to_string()))
    }

    fn request(&self, request: &HttpRequest) -> Result<HttpResponse, FetchError> {
        if !matches!(request.url.scheme(), "http" | "https") {
            return DefaultScriptFetcher.request(request);
        }
        HttpClient::request(self, request)
    }

    fn http_client(&self) -> Option<HttpClient> {
        Some(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::{FetchError, HttpClient, HttpRequest, TrackedSocket};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::Weak;
    use url::Url;

    #[test]
    fn event_source_socket_has_no_body_read_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() != 0 && line != "\r\n" {
                line.clear();
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
                .unwrap();
        });
        let socket = TrackedSocket::default();
        let url = Url::parse(&format!("http://{address}/events")).unwrap();
        let (_, _body) = HttpClient::new()
            .open_tracked(&HttpRequest::get(url), &socket)
            .unwrap();
        let stream = Weak::upgrade(&socket.0.lock().unwrap().stream).unwrap();
        assert_eq!(stream.read_timeout().unwrap(), None);
        server.join().unwrap();
    }

    #[test]
    fn a_server_closing_before_headers_gets_a_clear_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() != 0 && line != "\r\n" {
                line.clear();
            }
        });
        let url = Url::parse(&format!("http://{address}/")).unwrap();
        let error = HttpClient::new()
            .request(&HttpRequest::get(url))
            .unwrap_err();
        assert!(
            matches!(
                &error,
                FetchError::Io(cause) if cause.kind() == std::io::ErrorKind::UnexpectedEof
            ),
            "{error}"
        );
        assert!(
            error
                .to_string()
                .contains("connection closed while reading response headers"),
            "{error}"
        );
        server.join().unwrap();
    }
}
