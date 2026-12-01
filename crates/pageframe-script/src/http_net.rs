use std::collections::VecDeque;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use pageframe_traits::net::{Body, Bytes, NetHandler, NetProvider, Request};

use crate::fetch::{FetchError, read_local_file};
use crate::http::{HttpClient, HttpRequest};

const RESIDENT_WORKERS: usize = 16;
const WORKER_LIMIT: usize = 64;
const QUEUE_LIMIT: usize = 1024;
type Job = Box<dyn FnOnce() + Send>;

struct Pool {
    state: Mutex<PoolState>,
    ready: Condvar,
}

struct PoolState {
    jobs: VecDeque<Job>,
    workers: usize,
    idle: usize,
}

static POOL: Pool = Pool {
    state: Mutex::new(PoolState {
        jobs: VecDeque::new(),
        workers: 0,
        idle: 0,
    }),
    ready: Condvar::new(),
};

impl Pool {
    fn state(&self) -> MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) fn enqueue(job: impl FnOnce() + Send + 'static) -> io::Result<()> {
    let index = {
        let mut state = POOL.state();
        if state.jobs.len() >= QUEUE_LIMIT {
            return Err(io::Error::other("the HTTP request queue is full"));
        }
        state.jobs.push_back(Box::new(job));
        if state.idle > 0 {
            POOL.ready.notify_one();
        }
        if state.jobs.len() <= state.idle || state.workers >= WORKER_LIMIT {
            return Ok(());
        }
        state.workers += 1;
        state.workers
    };
    let spawned = std::thread::Builder::new()
        .name(format!("pageframe-http-{index}"))
        .spawn(|| work(&POOL));
    let Err(error) = spawned else {
        return Ok(());
    };
    let mut state = POOL.state();
    state.workers -= 1;
    let workers = state.workers;
    if workers == 0 {
        state.jobs.pop_back();
        return Err(error);
    }
    drop(state);
    tracing::warn!(%error, workers, "Could not start another HTTP worker");
    Ok(())
}

fn work(pool: &Pool) {
    let mut state = pool.state();
    loop {
        if let Some(job) = state.jobs.pop_front() {
            drop(state);
            if catch_unwind(AssertUnwindSafe(job)).is_err() {
                tracing::warn!("An HTTP request panicked");
            }
            state = pool.state();
        } else if state.workers > RESIDENT_WORKERS {
            state.workers -= 1;
            return;
        } else {
            state.idle += 1;
            state = pool
                .ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
            state.idle -= 1;
        }
    }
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

#[cfg(test)]
mod tests {
    use std::sync::RwLock;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::*;

    #[test]
    fn busy_pool_queues_work_past_the_worker_limit() {
        let gate = Arc::new(RwLock::new(()));
        let closed = gate.write().expect("close the gate");
        let (done, finished) = channel();
        let total = WORKER_LIMIT + 8;
        for _ in 0..total {
            let gate = Arc::clone(&gate);
            let done = done.clone();
            enqueue(move || {
                drop(gate.read());
                let _ = done.send(());
            })
            .expect("queue blocked work");
        }
        assert!(POOL.state().workers <= WORKER_LIMIT);
        drop(closed);
        for _ in 0..total {
            finished
                .recv_timeout(Duration::from_secs(30))
                .expect("queued work runs once workers free up");
        }
    }
}
