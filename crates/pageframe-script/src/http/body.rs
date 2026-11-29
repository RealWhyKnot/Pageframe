use std::io::{self, BufRead, BufReader, Read};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, PoisonError};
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

#[derive(Clone, Default)]
pub(super) struct ConnectionPool(Arc<Mutex<Vec<IdleConnection>>>);

impl ConnectionPool {
    pub(super) fn take(&self, host: &str, port: u16) -> Option<Arc<TcpStream>> {
        let mut idle = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        idle.retain(|connection| connection.since.elapsed() < IDLE_TTL);
        let index = idle
            .iter()
            .rposition(|connection| connection.origin.0 == host && connection.origin.1 == port)?;
        Some(idle.swap_remove(index).stream)
    }

    fn put(&self, origin: Origin, stream: Arc<TcpStream>) {
        let mut idle = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        idle.retain(|connection| connection.since.elapsed() < IDLE_TTL);
        let mut matching = idle
            .iter()
            .enumerate()
            .filter(|(_, connection)| connection.origin == origin);
        if let Some((first, _)) = matching.next()
            && matching.count() >= MAX_IDLE_PER_ORIGIN - 1
        {
            idle.swap_remove(first);
        }
        if idle.len() >= MAX_IDLE
            && let Some((oldest, _)) = idle
                .iter()
                .enumerate()
                .min_by_key(|(_, connection)| connection.since)
        {
            idle.swap_remove(oldest);
        }
        idle.push(IdleConnection {
            origin,
            stream,
            since: Instant::now(),
        });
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
        return Err(FetchError::Io(io::ErrorKind::UnexpectedEof.into()));
    }
    if *total > MAX_HEADER_BYTES {
        return Err(FetchError::InvalidData(format!(
            "response headers are larger than {MAX_HEADER_BYTES} bytes"
        )));
    }
    if !line.ends_with('\n') {
        return Err(FetchError::Io(io::ErrorKind::UnexpectedEof.into()));
    }
    Ok(())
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
