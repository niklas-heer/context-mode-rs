//! Fetches pages for `ctx_index` and turns HTML into Markdown.

mod address;
mod charset;
mod fetcher;
mod http;
mod markdown;
mod net;
mod proxy;

pub use fetcher::{HttpFetcher, Options};
pub use markdown::{html_to_markdown, html_to_markdown_at};
pub use net::{Resolve, SystemResolver};
