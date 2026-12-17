//! What well-known commands print: HTTP clients, build tools, and filters that pass their input on.

use super::analyze::{Arg, Http};
use super::inline;
use super::options::{self, Options, Spec};

/// Commands that print nothing worth mentioning.
pub fn is_silent(name: &str) -> bool {
    matches!(
        name,
        "popd"
            | "export"
            | "set"
            | "unset"
            | "local"
            | "declare"
            | "readonly"
            | "shopt"
            | "umask"
            | "ulimit"
            | "trap"
            | "true"
            | "false"
            | ":"
            | "["
            | "test"
            | "sleep"
            | "wait"
            | "mkdir"
            | "touch"
            | "rm"
            | "cp"
            | "mv"
            | "ln"
            | "chmod"
            | "pwd"
    )
}

pub fn is_terminal(path: &str) -> bool {
    matches!(
        path,
        "/dev/stdout" | "/dev/stderr" | "/dev/tty" | "/dev/fd/1" | "/dev/fd/2"
    )
}

/// An HTTP client whose reply body goes to its standard output.
pub fn http(name: &str, args: &[Arg]) -> Option<Http> {
    match name {
        "curl" => curl(args),
        "wget" | "wget2" => wget(args),
        "http" | "https" | "xh" | "xhs" => httpie(args),
        _ => None,
    }
}

const CURL: Spec = Spec {
    short: "oHdXuAbceFmTwxKrCEyYzQtDUPh",
    long: &[
        "output",
        "header",
        "data",
        "data-raw",
        "data-binary",
        "data-ascii",
        "data-urlencode",
        "json",
        "request",
        "user",
        "user-agent",
        "cookie",
        "cookie-jar",
        "referer",
        "form",
        "form-string",
        "max-time",
        "connect-timeout",
        "upload-file",
        "write-out",
        "proxy",
        "proxy-user",
        "config",
        "range",
        "continue-at",
        "cert",
        "key",
        "cacert",
        "capath",
        "resolve",
        "connect-to",
        "retry",
        "retry-delay",
        "retry-max-time",
        "url",
        "url-query",
        "interface",
        "limit-rate",
        "max-redirs",
        "proto",
        "proto-redir",
        "dump-header",
        "output-dir",
        "oauth2-bearer",
        "aws-sigv4",
        "unix-socket",
        "noproxy",
        "stderr",
        "variable",
    ],
    stop_at_operand: false,
    assignments: false,
};

fn curl(args: &[Arg]) -> Option<Http> {
    let parsed = options::parse(args, CURL);
    let saved =
        parsed.has(&["O", "remote-name", "remote-name-all"]) || goes_to_file(parsed.value(&["o", "output"]));
    let no_body = parsed.has(&[
        "I", "head", "version", "V", "help", "h", "r", "range", "manual", "M",
    ]);
    if saved || no_body {
        return None;
    }
    let url = parsed
        .value(&["url"])
        .map(Address::new)
        .or_else(|| address(&parsed))?;
    let changed = parsed.has(&[
        "H",
        "header",
        "d",
        "data",
        "data-raw",
        "data-binary",
        "data-ascii",
        "data-urlencode",
        "json",
        "u",
        "user",
        "b",
        "cookie",
        "F",
        "form",
        "form-string",
        "T",
        "upload-file",
        "E",
        "cert",
        "oauth2-bearer",
        "aws-sigv4",
        "K",
        "config",
        "unix-socket",
        "url-query",
        "G",
        "get",
        "n",
        "netrc",
        "x",
        "proxy",
    ]);
    let method = parsed.value(&["X", "request"]).unwrap_or("GET");
    Some(request(&url, !changed && method.eq_ignore_ascii_case("get")))
}

fn wget(args: &[Arg]) -> Option<Http> {
    let spec = Spec {
        short: "OoaetTwQPUBiDARIXl",
        long: &[
            "output-document",
            "output-file",
            "append-output",
            "execute",
            "tries",
            "timeout",
            "wait",
            "directory-prefix",
            "user-agent",
            "header",
            "post-data",
            "post-file",
            "method",
            "body-data",
            "user",
            "password",
            "input-file",
            "load-cookies",
        ],
        stop_at_operand: false,
        assignments: false,
    };
    let parsed = options::parse(args, spec);
    let document = parsed.value(&["O", "output-document"])?;
    if goes_to_file(Some(document)) || parsed.has(&["spider"]) {
        return None;
    }
    let url = address(&parsed)?;
    let changed = parsed.has(&[
        "header",
        "post-data",
        "post-file",
        "method",
        "body-data",
        "user",
        "password",
        "load-cookies",
    ]);
    Some(request(&url, !changed))
}

/// HTTPie and xh: `http [METHOD] URL [ITEM…]`.
fn httpie(args: &[Arg]) -> Option<Http> {
    let spec = Spec {
        short: "oapsA",
        long: &[
            "output",
            "auth",
            "print",
            "style",
            "auth-type",
            "session",
            "timeout",
            "proxy",
            "verify",
        ],
        stop_at_operand: false,
        assignments: false,
    };
    let parsed = options::parse(args, spec);
    let no_body = parsed.has(&[
        "d", "download", "h", "headers", "m", "meta", "offline", "help", "version",
    ]);
    if no_body || goes_to_file(parsed.value(&["o", "output"])) {
        return None;
    }
    let url = address(&parsed)?;
    let plain = parsed.operands.len() == 1 && parsed.given.is_empty();
    Some(request(&url, plain))
}

fn goes_to_file(target: Option<&str>) -> bool {
    target.is_some_and(|t| t != "-" && !is_terminal(t))
}

/// The operand that is an address, or the first one whose value is not known.
fn address(parsed: &Options<'_>) -> Option<Address> {
    let operands = &parsed.operands;
    let known = operands
        .iter()
        .find(|a| a.is_literal() && looks_like_url(a.text()));
    let found = known.or_else(|| operands.iter().find(|a| !a.is_literal()))?;
    Some(Address::new(found.text()))
}

struct Address {
    text: String,
    known: bool,
}

impl Address {
    /// `?` and `[` are legal in an address and only look like a glob.
    fn new(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            known: !text.contains(['$', '`']),
        }
    }
}

fn looks_like_url(text: &str) -> bool {
    text.contains("://")
        || text.starts_with("localhost")
        || text.starts_with(':')
        || host_of(text).contains('.')
}

/// Host part of an address, without user, port and brackets.
pub fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    // Browsers read `\` as `/`.
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    if let Some(v6) = host.strip_prefix('[') {
        return v6.split(']').next().unwrap_or_default();
    }
    host.split(':').next().unwrap_or_default()
}

fn request(url: &Address, repeatable: bool) -> Http {
    Http {
        plain_get: repeatable && url.known && is_public(host_of(&url.text)),
        url: url.known.then(|| url.text.clone()),
    }
}

fn is_public(host: &str) -> bool {
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified());
    }
    let internal = [".local", ".localhost", ".internal", ".lan", ".test"];
    host.contains('.') && !internal.iter().any(|end| host.ends_with(end))
}

/// Code after `-c` or `-e`, or code on standard input, that prints an HTTP reply body.
pub fn inline_http(name: &str, args: &[Arg], input: Option<&str>) -> Option<Http> {
    let flags: &[&str] = match name {
        _ if name.starts_with("python") || name.starts_with("pypy") => &["-c"],
        "node" | "bun" | "tsx" => &["-e", "--eval", "-p", "--print", "-pe"],
        "ruby" | "perl" => &["-e", "-ne", "-E"],
        "php" => &["-r"],
        "deno" => &["eval"],
        _ => return None,
    };
    let after_flag = args.iter().position(|a| flags.contains(&a.text()));
    let code = match after_flag {
        Some(flag) => args.get(flag + 1)?.text(),
        None if args.iter().all(|a| a.text().starts_with('-')) => input?,
        None => return None,
    };
    inline::prints_http_body(code).then_some(Http {
        url: None,
        plain_get: false,
    })
}

/// A build whose log goes to standard output.
pub fn build(name: &str, args: &[Arg]) -> Option<String> {
    let tool = match name {
        "gradle" | "gradlew" | "gradlew.bat" => "Gradle",
        "mvn" | "mvnw" | "mvnd" | "mvnw.cmd" => "Maven",
        "sbt" | "sbtn" => "sbt",
        _ => return None,
    };
    let reports = [
        "-v",
        "--version",
        "-version",
        "-h",
        "--help",
        "-help",
        "--status",
        "--stop",
        "sbtVersion",
    ];
    let only_reports = args.iter().any(|a| reports.contains(&a.text()));
    (!only_reports).then(|| tool.to_owned())
}

/// A command that prints what it reads.
#[derive(Debug, Default)]
pub struct Filter<'a> {
    /// Empty: standard input.
    pub files: Vec<&'a Arg>,
    /// All of the input is printed.
    pub whole: bool,
    /// The command asks for a range of lines or bytes.
    pub range: bool,
    /// Enough of an HTTP body passes that it still counts as printed.
    pub keeps_http: bool,
}

pub fn filter<'a>(name: &str, args: &'a [Arg]) -> Option<Filter<'a>> {
    let spec = |short, long| Spec {
        short,
        long,
        stop_at_operand: false,
        assignments: false,
    };
    let whole = |files| Filter {
        files,
        whole: true,
        range: false,
        keeps_http: true,
    };
    let found = match name {
        "cat" | "nl" | "tac" | "less" | "more" | "zcat" | "gunzip" => {
            whole(options::parse(args, spec("", &[])).operands)
        }
        "bat" | "batcat" => {
            let parsed = options::parse(
                args,
                spec("rlHmA", &["line-range", "language", "theme", "style", "pager"]),
            );
            let range = parsed.has(&["r", "line-range"]);
            Filter {
                range,
                whole: !range,
                ..whole(parsed.operands)
            }
        }
        "head" | "tail" => ends(name, args),
        "sed" => sed(args),
        "jq" | "jaq" | "gojq" => jq(args),
        "tee" => whole(Vec::new()),
        _ if name.starts_with("python") && args.iter().any(|a| a.text() == "json.tool") => {
            let files = args.iter().skip_while(|a| a.text() != "json.tool").skip(1);
            whole(files.filter(|a| !a.text().starts_with('-')).collect())
        }
        "awk" | "gawk" | "mawk" => {
            let program = options::parse(args, spec("Ffv", &["file"]));
            let text = program.operands.first().map(|a| a.text()).unwrap_or_default();
            Filter {
                range: text.contains("NR") && text.contains(['<', '=']),
                files: program.operands.into_iter().skip(1).collect(),
                whole: false,
                keeps_http: true,
            }
        }
        "grep" | "egrep" | "fgrep" | "rg" => {
            let parsed = options::parse(args, spec("ABCmefgtT", &["max-count", "regexp", "glob", "type"]));
            let quiet = [
                "c",
                "q",
                "l",
                "L",
                "count",
                "quiet",
                "files-with-matches",
                "m",
                "max-count",
            ];
            Filter {
                keeps_http: !parsed.has(&quiet),
                ..Filter::default()
            }
        }
        "sort" | "uniq" | "tr" | "cut" | "fold" | "fmt" | "column" | "rev" | "xmllint" | "yq" | "xq"
        | "htmlq" | "pup" | "html2text" | "base64" | "strings" | "ts" | "tidy" => Filter {
            keeps_http: true,
            ..Filter::default()
        },
        _ => return None,
    };
    Some(found)
}

fn ends<'a>(name: &str, args: &'a [Arg]) -> Filter<'a> {
    let parsed = options::parse(
        args,
        Spec {
            short: "ncs",
            long: &["lines", "bytes", "sleep-interval", "pid"],
            stop_at_operand: false,
            assignments: false,
        },
    );
    let bytes = parsed.value(&["c", "bytes"]);
    let amount = bytes.or_else(|| parsed.value(&["n", "lines", "#"]));
    // `head -n -5` and `tail -n +5` leave out a part and print the rest.
    let by_bytes = bytes.is_some();
    let rest = if name == "head" { '-' } else { '+' };
    let open = amount.is_some_and(|n| n.starts_with(rest) || is_vast(n, by_bytes));
    Filter {
        files: parsed.operands,
        whole: open,
        range: !open,
        // A reply can be one long line, so only a byte count limits it.
        keeps_http: open || !by_bytes,
    }
}

/// The amount limits nothing in practice: `head -n 100000`, `tail -c 5M`.
fn is_vast(amount: &str, by_bytes: bool) -> bool {
    let amount = amount.trim_start_matches(['+', '-']);
    let (digits, unit) = amount.split_at(amount.bytes().take_while(u8::is_ascii_digit).count());
    let Ok(n) = digits.parse::<u64>() else {
        return false;
    };
    let scale = match unit.bytes().next() {
        None => 1,
        Some(b'b') => 512,
        Some(b'k' | b'K') => 1000,
        Some(_) => 1_000_000,
    };
    n.saturating_mul(scale) > if by_bytes { 16_384 } else { 1000 }
}

fn sed(args: &[Arg]) -> Filter<'_> {
    let parsed = options::parse(
        args,
        Spec {
            short: "efl",
            long: &["expression", "file", "line-length"],
            stop_at_operand: false,
            assignments: false,
        },
    );
    let given = parsed.value(&["e", "expression"]).map(str::to_owned);
    let mut operands = parsed.operands.iter().copied();
    let script = given
        .or_else(|| operands.next().map(|a| a.text().to_owned()))
        .unwrap_or_default();
    let in_place = parsed
        .given
        .iter()
        .any(|(name, _)| name == "i" || name == "in-place");
    let quiet = parsed.has(&["n", "quiet", "silent"]);
    let extent = if in_place {
        Extent::Part
    } else {
        sed_extent(&script, quiet)
    };
    Filter {
        files: operands.collect(),
        whole: extent == Extent::Whole,
        range: extent == Extent::Range,
        keeps_http: !in_place,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Extent {
    Whole,
    Range,
    Part,
}

/// How much of its input a `sed` script prints.
fn sed_extent(script: &str, quiet: bool) -> Extent {
    let number = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    let commands: Vec<&str> = script
        .split([';', '\n'])
        .map(|c| c.trim().trim_matches(['{', '}']).trim())
        .filter(|c| !c.is_empty())
        .collect();
    let quits = commands.iter().any(|c| c.strip_suffix('q').is_some_and(number));
    if quits {
        return Extent::Range;
    }
    if !quiet {
        let deletes = commands.iter().any(|c| c.ends_with('d'));
        return if deletes { Extent::Part } else { Extent::Whole };
    }
    let prints: Vec<&str> = commands
        .iter()
        .filter_map(|c| c.strip_suffix('p'))
        .map(str::trim)
        .collect();
    let open = |a: &&str| a.is_empty() || a.strip_suffix(",$").is_some_and(number);
    let closed = |a: &str| {
        let (from, to) = a.split_once(',').unwrap_or((a, a));
        number(from) && (number(to) || to.strip_prefix(['+', '~']).is_some_and(number))
    };
    if prints.iter().any(open) {
        Extent::Whole
    } else if !prints.is_empty() && prints.iter().all(|a| closed(a)) {
        Extent::Range
    } else {
        Extent::Part
    }
}

fn jq(args: &[Arg]) -> Filter<'_> {
    let mut files = Vec::new();
    let mut program = None;
    let mut no_input = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.text() {
            "--arg" | "--argjson" | "--slurpfile" | "--rawfile" => {
                rest.next();
                rest.next();
            }
            "--indent" | "-L" => {
                rest.next();
            }
            "-f" | "--from-file" => {
                rest.next();
                program = Some("part");
            }
            "-n" | "--null-input" => no_input = true,
            text if text.len() > 1 && text.starts_with('-') => {}
            text if program.is_none() => program = Some(text),
            _ => files.push(arg),
        }
    }
    let program = program.unwrap_or(".").trim();
    let whole = !no_input && jq_is_whole(program);
    Filter {
        files,
        whole,
        range: false,
        keeps_http: !jq_is_scalar(program),
    }
}

/// `.`, `.[]` and paths that end in `[]` print everything below them.
fn jq_is_whole(program: &str) -> bool {
    program.is_empty()
        || program == "."
        || program == ".."
        || (jq_is_path(program) && program.ends_with("[]"))
}

/// A path to one value, or a pipeline that ends in a function with a small result.
fn jq_is_scalar(program: &str) -> bool {
    let last = program.rsplit('|').next().unwrap_or_default().trim();
    let small = [
        "length",
        "type",
        "add",
        "min",
        "max",
        "any",
        "all",
        "not",
        "utf8bytelength",
    ];
    if small.contains(&last) || last.starts_with("has(") || last.starts_with("test(") {
        return !program.contains("[]|") && !program.contains("[] |");
    }
    let one_value = jq_is_path(program) && !program.contains("[]");
    one_value && program.ends_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '"'))
}

fn jq_is_path(program: &str) -> bool {
    program.starts_with('.')
        && program
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'[' | b']' | b'"' | b'-' | b'?'))
}
