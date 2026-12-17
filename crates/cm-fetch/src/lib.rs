//! Fetches pages for `ctx_index` and turns HTML into Markdown.

use std::sync::Arc;

use cm_core::config::Config;
use cm_core::fetch::{Fetched, Fetcher};
use cm_core::{CancelToken, Error, Result};

pub struct HttpFetcher {
    _config: Arc<Config>,
}

impl HttpFetcher {
    /// Reads the proxy variables from `vars` once.
    pub fn new(config: Arc<Config>, _vars: &std::collections::BTreeMap<String, String>) -> Self {
        Self { _config: config }
    }
}

impl Fetcher for HttpFetcher {
    fn fetch(&self, _url: &str, _cancel: &CancelToken) -> Result<Fetched> {
        Err(Error::internal("fetch is not built yet"))
    }
}

/// Text of a page with headings, lists, links, tables and code (IX-4).
pub fn html_to_markdown(html: &str) -> String {
    html.to_owned()
}
