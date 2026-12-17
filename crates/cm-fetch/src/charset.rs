//! Content type and character set. Text leaves the fetcher as UTF-8.

use std::borrow::Cow;

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};

/// How far into a page a `<meta>` charset counts, as in browsers.
const META_WINDOW: usize = 1_024;

/// The media type in lower case, and the body, converted to UTF-8 when it is text.
///
/// The order is: byte order mark, `charset` of the header, `<meta>` or XML declaration, UTF-8.
pub fn normalize(header: Option<&str>, body: Vec<u8>) -> (String, Vec<u8>) {
    let header = header.unwrap_or_default();
    let mut content_type = header
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if !content_type.contains('/') {
        guess(&body).clone_into(&mut content_type);
    }
    if !is_text(&content_type) {
        return (content_type, body);
    }
    let start = body.get(..META_WINDOW).unwrap_or(&body);
    let encoding = parameter(header)
        .and_then(|label| Encoding::for_label(label.as_bytes()))
        .or_else(|| {
            let declared = is_markup(&content_type).then(|| declared(start)).flatten()?;
            // A page that could be read this far is not UTF-16, whatever it says.
            Some(if declared == UTF_16LE || declared == UTF_16BE {
                UTF_8
            } else {
                declared
            })
        })
        .unwrap_or(UTF_8);
    let text = match encoding.decode(&body).0 {
        Cow::Borrowed(text) if text.len() == body.len() => None,
        text => Some(text.into_owned()),
    };
    (content_type, text.map_or(body, String::into_bytes))
}

fn is_markup(content_type: &str) -> bool {
    content_type.contains("html") || content_type.contains("xml")
}

fn is_text(content_type: &str) -> bool {
    const APPLICATION: [&str; 9] = [
        "json",
        "x-ndjson",
        "javascript",
        "x-javascript",
        "ecmascript",
        "yaml",
        "x-yaml",
        "toml",
        "x-sh",
    ];
    content_type.starts_with("text/")
        || is_markup(content_type)
        || content_type.ends_with("+json")
        || content_type
            .strip_prefix("application/")
            .is_some_and(|sub| APPLICATION.contains(&sub))
}

fn guess(body: &[u8]) -> &'static str {
    let start = body.get(..META_WINDOW).unwrap_or(body);
    let lower = String::from_utf8_lossy(start).trim_start().to_ascii_lowercase();
    if lower.starts_with("<!doctype html") || lower.starts_with("<html") {
        "text/html"
    } else if std::str::from_utf8(body).is_ok() && !body.contains(&0) {
        "text/plain"
    } else {
        "application/octet-stream"
    }
}

fn parameter(header: &str) -> Option<String> {
    header.split(';').skip(1).find_map(|part| {
        let (name, value) = part.split_once('=')?;
        let value = value.trim().trim_matches(['"', '\'']);
        name.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| value.to_owned())
    })
}

/// The label after `charset=` in a `<meta>` tag, or after `encoding=` in an XML declaration.
fn declared(start: &[u8]) -> Option<&'static Encoding> {
    let text = String::from_utf8_lossy(start).to_ascii_lowercase();
    let mut labels = text.split('<').filter_map(|tag| {
        let key = if tag.starts_with("meta") {
            "charset"
        } else if tag.starts_with("?xml") {
            "encoding"
        } else {
            return None;
        };
        let (_, after) = tag.split_once(key)?;
        let value = after.trim_start().strip_prefix('=')?;
        let value = value.trim_start().trim_start_matches(['"', '\'']);
        value
            .split(['"', '\'', ';', ' ', '/', '>', '?'])
            .next()
            .map(str::to_owned)
    });
    labels.find_map(|label| Encoding::for_label(label.as_bytes()))
}
