use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use pageframe_traits::net::{Body, Bytes, NetHandler, NetProvider, Request};

use crate::fetch::{FetchError, read_local_file};
use crate::http::{HttpClient, HttpRequest};

const WORKER_COUNT: usize = 16;
type Job = Box<dyn FnOnce() + Send>;

struct Pool {
    jobs: SyncSender<Job>,
    idle: Arc<AtomicUsize>,
}

pub(crate) fn enqueue(job: impl FnOnce() + Send + 'static) -> io::Result<()> {
    static POOL: OnceLock<io::Result<Pool>> = OnceLock::new();
    let pool = POOL
        .get_or_init(start_workers)
        .as_ref()
        .map_err(|error| io::Error::new(error.kind(), error.to_string()))?;
    let reserved = pool
        .idle
        .try_update(Ordering::AcqRel, Ordering::Acquire, |idle| {
            idle.checked_sub(1)
        })
        .is_ok();
    if !reserved {
        return std::thread::Builder::new()
            .name("pageframe-http-overflow".to_string())
            .spawn(job)
            .map(drop);
    }
    pool.jobs.try_send(Box::new(job)).map_err(|error| {
        pool.idle.fetch_add(1, Ordering::AcqRel);
        match error {
            TrySendError::Full(_) => io::Error::other("the HTTP request queue is full"),
            TrySendError::Disconnected(_) => io::Error::other("HTTP workers stopped"),
        }
    })
}

fn start_workers() -> io::Result<Pool> {
    let (jobs, receiver) = sync_channel::<Job>(WORKER_COUNT);
    let receiver = Arc::new(Mutex::new(receiver));
    let idle = Arc::new(AtomicUsize::new(0));
    for index in 0..WORKER_COUNT {
        let receiver = Arc::clone(&receiver);
        let worker_idle = Arc::clone(&idle);
        let result = std::thread::Builder::new()
            .name(format!("pageframe-http-{index}"))
            .spawn(move || {
                loop {
                    let job = receiver
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .recv();
                    let Ok(job) = job else { return };
                    job();
                    worker_idle.fetch_add(1, Ordering::AcqRel);
                }
            });
        if let Err(error) = result {
            if index == 0 {
                return Err(error);
            }
            tracing::warn!(%error, index, "Could not start another HTTP worker");
            break;
        }
        idle.fetch_add(1, Ordering::AcqRel);
    }
    Ok(Pool { jobs, idle })
}

fn local_bytes(url: &url::Url) -> Result<Vec<u8>, FetchError> {
    match url.scheme() {
        "file" => {
            let path = url
                .to_file_path()
                .map_err(|()| FetchError::InvalidData(format!("invalid file URL: {url}")))?;
            read_local_file(url, &path)
        }
        "data" => {
            let data_url = data_url::DataUrl::process(url.as_str())
                .map_err(|err| FetchError::InvalidData(format!("{err:?}")))?;
            let (bytes, _) = data_url
                .decode_to_vec()
                .map_err(|err| FetchError::InvalidData(format!("{err:?}")))?;
            Ok(bytes)
        }
        "https" => Err(FetchError::HttpsUnsupported(url.clone())),
        scheme => Err(FetchError::UnsupportedScheme(scheme.to_string())),
    }
}

fn to_http_request(request: Request) -> HttpRequest {
    let mut converted = HttpRequest::get(request.url);
    converted.method = request.method.as_str().to_string();
    converted.headers = request
        .headers
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_string(), value.to_string()))
        })
        .collect();
    if let Some(content_type) = request.content_type {
        converted
            .headers
            .push(("content-type".to_string(), content_type));
    }
    if let Body::Bytes(bytes) = request.body {
        converted.body = bytes.to_vec();
    }
    converted
}

type HandlerSlot = Arc<Mutex<Option<Box<dyn NetHandler>>>>;

fn take_handler(slot: &HandlerSlot) -> Option<Box<dyn NetHandler>> {
    slot.lock().unwrap_or_else(PoisonError::into_inner).take()
}

impl NetProvider for HttpClient {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.clone();
        if url.scheme() != "http" {
            match local_bytes(&url) {
                Ok(bytes) => handler.bytes(url.to_string(), Bytes::from(bytes)),
                Err(error) => handler.error(url.to_string(), error.to_string()),
            }
            return;
        }
        let client = self.clone();
        let request = to_http_request(request);
        let slot: HandlerSlot = Arc::new(Mutex::new(Some(handler)));
        let worker_slot = Arc::clone(&slot);
        let queued = enqueue(move || {
            let Some(handler) = take_handler(&worker_slot) else {
                return;
            };
            match client.request(&request) {
                Ok(response) if (200..300).contains(&response.status) => {
                    handler.bytes(response.url.to_string(), Bytes::from(response.body));
                }
                Ok(response) => handler.error(
                    request.url.to_string(),
                    FetchError::Status(response.status, response.url).to_string(),
                ),
                Err(error) => handler.error(request.url.to_string(), error.to_string()),
            }
        });
        if let Err(error) = queued
            && let Some(handler) = take_handler(&slot)
        {
            handler.error(
                url.to_string(),
                format!("could not schedule a request to load {url}: {error}"),
            );
        }
    }
}
