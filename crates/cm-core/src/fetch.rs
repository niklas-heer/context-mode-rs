//! Fetching a URL for `ctx_index`.

use crate::context::CancelToken;
use crate::error::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// After redirects.
    pub url: String,
    /// Lower case, without parameters.
    pub content_type: String,
    pub body: Vec<u8>,
}

pub trait Fetcher: Send + Sync {
    /// Every hop is checked after name resolution, and the checked address is the one used (IX-5).
    /// `allow` is asked for the URL and for every redirect before a connection is made, so that the user's rules cover
    /// each address.
    fn fetch(&self, url: &str, allow: &dyn Fn(&str) -> Result<()>, cancel: &CancelToken) -> Result<Fetched>;
}
