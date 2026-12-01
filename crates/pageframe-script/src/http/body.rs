use std::io::{self, BufRead, BufReader, Read};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use super::{FetchError, HttpRequest, HttpResponse, SharedStream, TrackedSocket};

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_CHUNK_LINE_BYTES: usize = 4096;
const IDLE_TTL: Duration = Duration::from_secs(20);
const MAX_IDLE: usize = 64;
const MAX_IDLE_PER_ORIGIN: usize = 16;

type Origin = (String, u16);

struct IdleConnection {
    origin: Origin,
    stream: Arc<TcpStream>,
    since: Instant,
}

#[derive(Default)]
struct Idle {
    connections: Vec<IdleConnection>,
    reaping: bool,
}

#[derive(Clone)]
pub(super) struct ConnectionPool {
    idle: Arc<Mutex<Idle>>,
    ttl: Duration,
}

impl Default for ConnectionPool {
    fn default() -> Self {
        Self::with_ttl(IDLE_TTL)
    }
}

impl ConnectionPool {
    fn with_ttl(ttl: Duration) -> Self {
        Self {
            idle: Arc::default(),
            ttl,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Idle> {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn take(&self, host: &str, port: u16) -> Option<Arc<TcpStream>> {
        let mut idle = self.lock();
        let ttl = self.ttl;
        idle.connections
            .retain(|connection| connection.since.elapsed() < ttl);
        let index = idle
            .connections
            .iter()
            .rposition(|connection| connection.origin.0 == host && connection.origin.1 == port)?;
        Some(idle.connections.swap_remove(index).stream)
    }

    fn put(&self, origin: Origin, stream: Arc<TcpStream>) {
        let mut idle = self.lock();
        let ttl = self.ttl;
        let connections = &mut idle.connections;
        connections.retain(|connection| connection.since.elapsed() < ttl);
        let mut matching = connections
            .iter()
            .enumerate()
            .filter(|(_, connection)| connection.origin == origin);
        if let Some((first, _)) = matching.next()
            && matching.count() >= MAX_IDLE_PER_ORIGIN - 1
        {
            connections.swap_remove(first);
        }
        if connections.len() >= MAX_IDLE
            && let Some((oldest, _)) = connections
                .iter()
                .enumerate()
                .min_by_key(|(_, connection)| connection.since)
        {
            connections.swap_remove(oldest);
        }
        connections.push(IdleConnection {
            origin,
            stream,
            since: Instant::now(),
        });
        let start_reaper = !std::mem::replace(&mut idle.reaping, true);
        drop(idle);
        if start_reaper {
            self.start_reaper();
        }
    }

    fn start_reaper(&self) {
        let idle = Arc::downgrade(&self.idle);
        let ttl = self.ttl;
        let spawned = std::thread::Builder::new()
            .name("pageframe-http-idle".to_string())
            .spawn(move || reap(&idle, ttl));
        if let Err(error) = spawned {
            tracing::warn!(%error, "Could not start the idle connection reaper");
            self.lock().reaping = false;
        }
    }
}

fn reap(idle: &Weak<Mutex<Idle>>, ttl: Duration) {
    loop {
        let Some(idle) = idle.upgrade() else { return };
        let wait = {
            let mut idle = idle.lock().unwrap_or_else(PoisonError::into_inner);
            idle.connections
                .retain(|connection| connection.since.elapsed() < ttl);
            let oldest = idle
                .connections
                .iter()
                .map(|connection| connection.since)
                .min();
            if oldest.is_none() {
                idle.reaping = false;
            }
            oldest
        };
        drop(idle);
        let Some(oldest) = wait else { return };
        std::thread::sleep(ttl.saturating_sub(oldest.elapsed()));
    }
}

pub(super) fn tokens<'a>(
    headers: &'a [(String, String)],
    name: &'a str,
) -> impl Iterator<Item = &'a str> {
    headers
        .iter()
        .filter(move |(key, _)| key.eq_ignore_ascii_case(name))
        .flat_map(|(_, value)| value.split(',').map(str::trim))
}

pub(super) struct ResponseHead {
    pub(super) status: u16,
    pub(super) status_text: String,
    pub(super) headers: Vec<(String, String)>,
    pub(super) persistent: bool,
}

fn read_line(
    reader: &mut impl BufRead,
    line: &mut String,
    total: &mut usize,
) -> Result<(), FetchError> {
    line.clear();
    let limit = MAX_HEADER_BYTES.saturating_sub(*total) + 1;
    let read = (&mut *reader)
        .take(u64::try_from(limit).unwrap_or(u64::MAX))
        .read_line(line)
        .map_err(FetchError::Io)?;
    *total += read;
    if read == 0 {
        return Err(closed_before_headers());
    }
    if *total > MAX_HEADER_BYTES {
        return Err(FetchError::InvalidData(format!(
            "response headers are larger than {MAX_HEADER_BYTES} bytes"
        )));
    }
    if !line.ends_with('\n') {
        return Err(closed_before_headers());
    }
    Ok(())
}

fn closed_before_headers() -> FetchError {
    FetchError::Io(io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "connection closed while reading response headers",
    ))
}

pub(super) fn read_head(reader: &mut impl BufRead) -> Result<ResponseHead, FetchError> {
    let mut total = 0;
    let mut line = String::new();
    loop {
        loop {
            read_line(reader, &mut line, &mut total)?;
            if !line.trim().is_empty() {
                break;
            }
        }
        let status_line = line.trim_end().to_string();
        let mut status_parts = status_line.splitn(3, ' ');
        let version = status_parts.next().unwrap_or_default();
        let status = status_parts
            .next()
            .and_then(|code| code.parse::<u16>().ok())
            .filter(|_| version.starts_with("HTTP/"))
            .ok_or_else(|| {
                FetchError::InvalidData(format!("malformed status line {status_line:?}"))
            })?;
        let status_text = status_parts.next().unwrap_or_default().to_string();
        let mut headers = Vec::new();
        loop {
            read_line(reader, &mut line, &mut total)?;
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            if let Some((name, value)) = trimmed.split_once(':') {
                headers.push((name.trim().to_string(), value.trim().to_string()));
            }
        }
        if status == 101 || !(100..200).contains(&status) {
            let persistent = version == "HTTP/1.1"
                && status != 101
                && !tokens(&headers, "connection").any(|value| value.eq_ignore_ascii_case("close"));
            return Ok(ResponseHead {
                status,
                status_text,
                headers,
                persistent,
            });
        }
    }
}

enum Framing {
    Length {
        total: u64,
        remaining: u64,
    },
    Chunked {
        remaining: u64,
        needs_delimiter: bool,
    },
    UntilClose,
}

impl Framing {
    fn length(total: u64) -> Self {
        Self::Length {
            total,
            remaining: total,
        }
    }

    fn for_response(request: &HttpRequest, response: &HttpResponse) -> io::Result<Self> {
        if request.method.eq_ignore_ascii_case("HEAD") || matches!(response.status, 101 | 204 | 304)
        {
            return Ok(Self::length(0));
        }
        if let Some(encoding) = tokens(&response.headers, "transfer-encoding").last() {
            return Ok(if encoding.eq_ignore_ascii_case("chunked") {
                Self::Chunked {
                    remaining: 0,
                    needs_delimiter: false,
                }
            } else {
                Self::UntilClose
            });
        }
        let mut lengths = tokens(&response.headers, "content-length");
        if let Some(length) = lengths.next() {
            let length = parse_content_length(length).ok_or_else(invalid_length)?;
            if lengths.any(|other| parse_content_length(other) != Some(length)) {
                return Err(invalid_length());
            }
            return Ok(Self::length(length));
        }
        Ok(Self::UntilClose)
    }
}

fn parse_content_length(value: &str) -> Option<u64> {
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn invalid_length() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid HTTP content length")
}

pub(super) struct ResponseBody {
    reader: BufReader<SharedStream>,
    framing: Framing,
    recycle: Option<(ConnectionPool, Origin)>,
    tracked: Option<TrackedSocket>,
}

impl ResponseBody {
    pub(super) fn new(
        reader: BufReader<SharedStream>,
        request: &HttpRequest,
        response: &HttpResponse,
        pool: Option<ConnectionPool>,
        tracked: Option<&TrackedSocket>,
    ) -> io::Result<Self> {
        let framing = Framing::for_response(request, response)?;
        let recycle = pool
            .filter(|_| !matches!(framing, Framing::UntilClose))
            .filter(|_| {
                response.header("transfer-encoding").is_none()
                    || response.header("content-length").is_none()
            })
            .filter(|_| {
                response.status != 204
                    || (response.header("transfer-encoding").is_none()
                        && tokens(&response.headers, "content-length").all(|length| length == "0"))
            })
            .and_then(|pool| {
                let host = request.url.host_str()?.to_owned();
                let port = request.url.port_or_known_default()?;
                Some((pool, (host, port)))
            });
        Ok(Self {
            reader,
            framing,
            recycle,
            tracked: tracked.cloned(),
        })
    }

    pub(super) fn content_length(&self) -> Option<u64> {
        match self.framing {
            Framing::Length { total, .. } => Some(total),
            _ => None,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        matches!(self.framing, Framing::Length { remaining: 0, .. })
    }
}

impl Drop for ResponseBody {
    fn drop(&mut self) {
        if self.is_empty()
            && self.reader.buffer().is_empty()
            && let Some((pool, origin)) = self.recycle.take()
            && self.tracked.as_ref().is_none_or(TrackedSocket::detach)
        {
            pool.put(origin, Arc::clone(&self.reader.get_ref().stream));
        }
    }
}

impl Read for ResponseBody {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        match &mut self.framing {
            Framing::Length { total, remaining } => {
                read_payload(&mut self.reader, buf, remaining, |remaining| {
                    format!(
                        "the connection closed after {} of {total} bytes",
                        *total - remaining
                    )
                })
            }
            Framing::UntilClose => self.reader.read(buf),
            Framing::Chunked {
                remaining,
                needs_delimiter,
            } => {
                if *remaining == 0 {
                    *remaining = next_chunk(&mut self.reader, *needs_delimiter)?;
                    if *remaining == 0 {
                        self.framing = Framing::length(0);
                        return Ok(0);
                    }
                }
                *needs_delimiter = true;
                read_payload(&mut self.reader, buf, remaining, |_| {
                    "the connection closed in the middle of a chunk".to_string()
                })
            }
        }
    }
}

fn read_payload(
    reader: &mut impl Read,
    buf: &mut [u8],
    remaining: &mut u64,
    incomplete: impl FnOnce(u64) -> String,
) -> io::Result<usize> {
    if *remaining == 0 {
        return Ok(0);
    }
    let limit = buf
        .len()
        .min(usize::try_from(*remaining).unwrap_or(usize::MAX));
    let read = reader.read(&mut buf[..limit])?;
    if read == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            incomplete(*remaining),
        ));
    }
    *remaining -= u64::try_from(read).unwrap_or(*remaining);
    Ok(read)
}

fn next_chunk(reader: &mut impl BufRead, needs_delimiter: bool) -> io::Result<u64> {
    if needs_delimiter {
        let mut delimiter = [0; 2];
        reader.read_exact(&mut delimiter)?;
        if delimiter != *b"\r\n" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid HTTP chunk delimiter",
            ));
        }
    }
    let mut line = String::new();
    let mut total = 0;
    let limit = u64::try_from(MAX_CHUNK_LINE_BYTES).unwrap_or(u64::MAX);
    let read = (&mut *reader).take(limit).read_line(&mut line)?;
    if read == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the connection closed before the last chunk",
        ));
    }
    let size = line
        .strip_suffix("\r\n")
        .and_then(|line| line.split(';').next())
        .and_then(|size| u64::from_str_radix(size.trim(), 16).ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid HTTP chunk size"))?;
    if size == 0 {
        loop {
            read_line(reader, &mut line, &mut total).map_err(|error| match error {
                FetchError::Io(error) => error,
                error => io::Error::new(io::ErrorKind::InvalidData, error),
            })?;
            if line == "\r\n" {
                break;
            }
        }
    }
    Ok(size)
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;
    use std::time::Duration;

    use super::ConnectionPool;

    #[test]
    fn idle_connections_close_after_the_ttl_without_another_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let pool = ConnectionPool::with_ttl(Duration::from_millis(50));
        pool.put(("127.0.0.1".to_string(), port), Arc::new(client));
        assert_eq!(server.read(&mut [0]).unwrap(), 0);
        let remaining: Vec<_> = pool
            .lock()
            .connections
            .iter()
            .map(|connection| connection.origin.clone())
            .collect();
        assert_eq!(remaining, []);
    }
}
