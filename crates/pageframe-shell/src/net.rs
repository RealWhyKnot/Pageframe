//! Data-URI only networking for Pageframe
//!
//! Provides an implementation of the [`pageframe_traits::net::NetProvider`] trait.

use data_url::DataUrl;
use pageframe_traits::net::{Bytes, NetHandler, NetProvider, NetWaker, Request};
use std::sync::Arc;

pub struct DataUriNetProvider {
    _waker: Option<Arc<dyn NetWaker>>,
}

impl DataUriNetProvider {
    #[must_use]
    pub fn new(waker: Option<Arc<dyn NetWaker>>) -> Self {
        Self { _waker: waker }
    }

    #[must_use]
    pub fn shared(waker: Option<Arc<dyn NetWaker>>) -> Arc<dyn NetProvider> {
        Arc::new(Self::new(waker))
    }
}

impl NetProvider for DataUriNetProvider {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        if request.url.scheme() != "data" {
            return;
        }
        let Ok(data_url) = DataUrl::process(request.url.as_str()) else {
            return;
        };
        let Ok(decoded) = data_url.decode_to_vec() else {
            return;
        };
        let bytes = Bytes::from(decoded.0);
        handler.bytes(request.url.to_string(), bytes);
    }
}
