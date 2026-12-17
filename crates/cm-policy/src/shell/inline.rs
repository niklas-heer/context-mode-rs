//! HTTP calls in code of other languages that a shell command holds, such as `python -c "…"`.
//!
//! This is a best effort on text. It looks for a call that sends a request and a print of the whole reply.

const REQUESTS: [&str; 22] = [
    "requests.get(",
    "requests.post(",
    "requests.request(",
    "httpx.get(",
    "httpx.post(",
    "urlopen(",
    "http.client",
    "aiohttp",
    "fetch(",
    "axios",
    "http.get(",
    "https.get(",
    "http.request(",
    "https.request(",
    "got(",
    "Net::HTTP",
    "URI.open(",
    "open-uri",
    "LWP::",
    "HTTP::Tiny",
    "file_get_contents('http",
    "file_get_contents(\"http",
];

const PRINTS: [&str; 10] = [
    "print(",
    "print ",
    "console.log(",
    "console.error(",
    "process.stdout.write(",
    "sys.stdout.write(",
    "puts ",
    "puts(",
    "echo ",
    "pprint(",
];

/// How an expression for a whole reply body ends.
const BODIES: [&str; 12] = [
    ".text",
    ".text()",
    ".content",
    ".json()",
    ".read()",
    ".read().decode()",
    ".read().decode('utf-8')",
    ".read().decode(\"utf-8\")",
    ".read().decode('utf8')",
    ".data",
    ".body",
    ".to_s",
];

pub fn prints_http_body(code: &str) -> bool {
    if !REQUESTS.iter().any(|r| code.contains(r)) {
        return false;
    }
    // `.then(console.log)` and a stream that is piped to the output.
    if [
        "then(console.log)",
        "pipe(process.stdout)",
        "echo file_get_contents(",
        "print get(",
    ]
    .iter()
    .any(|p| code.contains(p))
    {
        return true;
    }
    PRINTS.iter().any(|print| {
        code.match_indices(print).any(|(at, _)| {
            let argument = code.get(at + print.len()..).unwrap_or_default();
            is_whole_body(argument_text(argument), code)
        })
    })
}

/// The text up to the bracket that closes the call, or to the end of the statement.
fn argument_text(text: &str) -> &str {
    let mut level = 0_i32;
    for (at, c) in text.char_indices() {
        match c {
            '(' | '[' | '{' => level += 1,
            ')' | ']' | '}' if level > 0 => level -= 1,
            ')' | ']' | '}' | ';' | '\n' if level == 0 => return text.get(..at).unwrap_or_default(),
            _ => {}
        }
    }
    text
}

fn is_whole_body(argument: &str, code: &str) -> bool {
    let argument = argument.trim();
    let is_body = |t: &str| BODIES.iter().any(|b| t.ends_with(b)) && !t.starts_with("len(");
    if is_body(argument) {
        return true;
    }
    let is_name = !argument.is_empty()
        && argument
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$');
    // `data = r.json()` and then `print(data)`.
    is_name
        && code.split([';', '\n']).any(|statement| {
            statement.split_once('=').is_some_and(|(name, value)| {
                name.split_whitespace().last() == Some(argument) && is_body(value.trim())
            })
        })
}
