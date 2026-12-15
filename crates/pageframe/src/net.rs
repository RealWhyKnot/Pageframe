use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;

use data_url::DataUrl;
use pageframe_traits::net::{Bytes, NetHandler, NetProvider, Request};
use url::Url;

pub(crate) const EMBEDDED_BASE: &str = "pageframe://app/";

struct FileJob {
    url: Url,
    handler: Box<dyn NetHandler>,
}

struct FilePool {
    sender: Option<mpsc::Sender<FileJob>>,
    workers: Vec<JoinHandle<()>>,
}

impl FilePool {
    fn new() -> Self {
        let count = std::thread::available_parallelism().map_or(2, |cpus| cpus.get().clamp(2, 4));
        let (tx, rx) = mpsc::channel::<FileJob>();
        let rx = Arc::new(Mutex::new(rx));
        let mut workers = Vec::with_capacity(count);
        for index in 0..count {
            let rx = Arc::clone(&rx);
            if let Ok(handle) = std::thread::Builder::new()
                .name(format!("pageframe-file-{index}"))
                .spawn(move || {
                    loop {
                        let job = match rx.lock() {
                            Ok(guard) => guard.recv().ok(),
                            Err(_) => None,
                        };
                        let Some(job) = job else {
                            break;
                        };
                        let url = job.url.to_string();
                        match load_file(&job.url) {
                            Ok(bytes) => job.handler.bytes(url, bytes),
                            Err(message) => {
                                tracing::warn!(%url, %message, "resource not loaded");
                                job.handler.error(url, message);
                            }
                        }
                    }
                })
            {
                workers.push(handle);
            }
        }
        Self {
            sender: if workers.is_empty() { None } else { Some(tx) },
            workers,
        }
    }

    fn dispatch(&self, url: Url, handler: Box<dyn NetHandler>) -> Result<(), FileJob> {
        let Some(sender) = &self.sender else {
            return Err(FileJob { url, handler });
        };
        sender.send(FileJob { url, handler }).map_err(|err| err.0)
    }
}

impl Drop for FilePool {
    fn drop(&mut self) {
        self.sender.take();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

pub(crate) struct LocalNet {
    assets: HashMap<String, &'static [u8]>,
    file_pool: Option<FilePool>,
}

impl LocalNet {
    pub(crate) fn new(assets: HashMap<String, &'static [u8]>) -> Self {
        Self {
            assets,
            file_pool: None,
        }
    }

    pub(crate) fn new_async_files(assets: HashMap<String, &'static [u8]>) -> Self {
        Self {
            assets,
            file_pool: Some(FilePool::new()),
        }
    }

    fn load(&self, url: &Url) -> Result<Bytes, String> {
        match url.scheme() {
            "data" => {
                let data = DataUrl::process(url.as_str())
                    .map_err(|error| format!("parse data URL: {error:?}"))?;
                let (body, _) = data
                    .decode_to_vec()
                    .map_err(|error| format!("decode data URL: {error:?}"))?;
                Ok(Bytes::from(body))
            }
            "file" => load_file(url),
            "pageframe" => {
                let name = url.path().trim_start_matches('/');
                self.assets
                    .get(name)
                    .map(|bytes| Bytes::from_static(bytes))
                    .ok_or_else(|| format!("no embedded asset named {name}"))
            }
            other => Err(format!("{other} URLs are not loaded")),
        }
    }
}

fn load_file(url: &Url) -> Result<Bytes, String> {
    let path = url
        .to_file_path()
        .map_err(|()| format!("{url} is not a local file path"))?;
    std::fs::read(&path)
        .map(Bytes::from)
        .map_err(|error| format!("read {}: {error}", path.display()))
}

fn should_load_file_sync(url: &Url) -> bool {
    let path = url.path();
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "css" | "html" | "htm" | "xhtml" | "woff" | "woff2" | "ttf" | "otf"
    )
}

impl NetProvider for LocalNet {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        if request.url.scheme() == "file"
            && !should_load_file_sync(&request.url)
            && let Some(pool) = &self.file_pool
        {
            match pool.dispatch(request.url, handler) {
                Ok(()) => return,
                Err(job) => {
                    let url = job.url.to_string();
                    match load_file(&job.url) {
                        Ok(bytes) => job.handler.bytes(url, bytes),
                        Err(message) => {
                            tracing::warn!(%url, %message, "resource not loaded");
                            job.handler.error(url, message);
                        }
                    }
                    return;
                }
            }
        }
        let url = request.url.to_string();
        match self.load(&request.url) {
            Ok(bytes) => handler.bytes(url, bytes),
            Err(message) => {
                tracing::warn!(%url, %message, "resource not loaded");
                handler.error(url, message);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use url::Url;

    use super::{EMBEDDED_BASE, LocalNet};

    fn net() -> LocalNet {
        LocalNet::new(HashMap::from([("img/logo.svg".to_owned(), &b"<svg/>"[..])]))
    }

    #[test]
    fn embedded_asset_resolves_against_base() {
        let url = Url::parse(EMBEDDED_BASE)
            .unwrap()
            .join("img/logo.svg")
            .unwrap();
        assert_eq!(net().load(&url).unwrap().as_ref(), b"<svg/>");
    }

    #[test]
    fn data_url_decodes() {
        let url = Url::parse("data:text/plain;base64,aGk=").unwrap();
        assert_eq!(net().load(&url).unwrap().as_ref(), b"hi");
    }

    #[test]
    fn missing_asset_and_remote_urls_fail() {
        let missing = Url::parse(EMBEDDED_BASE).unwrap().join("nope.css").unwrap();
        assert!(net().load(&missing).is_err());
        let remote = Url::parse("https://example.com/a.css").unwrap();
        assert!(net().load(&remote).is_err());
    }
}
