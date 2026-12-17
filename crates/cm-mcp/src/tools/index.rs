//! `ctx_index`: a file, a folder, a page or a text becomes searchable.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use cm_core::consts::{CAPTURE_MAX, INDEX_BATCH};
use cm_core::error::Code;
use cm_core::event::{ToolCall, ToolKind};
use cm_core::files::open_resolved;
use cm_core::policy::GateVerdict;
use cm_core::store::{EventKind, Format, NewEvent, NewSource, Origin, StoredSource, WriteBatch};
use cm_core::{Error, Result};
use serde_json::{Value, json};

use super::{Call, LABEL_MAX, usage};
use crate::ToolReply;
use crate::args::Args;
use crate::text::{code_line, line, push_line};

const TOOL: &str = "ctx_index";
/// Bytes at the start of a file that decide whether it is binary.
const SNIFF: usize = 8_192;
/// Longest label. Paths are cut only in replies.
const SOURCE_MAX: usize = 1_024;

pub fn run(call: &Call<'_>, args: &Args<'_>) -> Result<ToolReply> {
    let given = ["path", "content", "url"].map(|f| args.get(f).is_some());
    if given.iter().filter(|g| **g).count() != 1 {
        return Err(Error::invalid("give exactly one of `path`, `content` and `url`"));
    }
    let label = args.filled("source")?.map(|s| call.label(s, SOURCE_MAX));
    if let Some(content) = args.text("content")? {
        if content.trim().is_empty() {
            return Err(Error::invalid("`content` is empty"));
        }
        let label = label.unwrap_or_else(|| code_line(&call.redact(content), LABEL_MAX));
        return single(call, label, content, None);
    }
    if let Some(url) = args.text("url")? {
        return page(call, url.trim(), label);
    }
    let path = args
        .filled("path")?
        .ok_or_else(|| Error::invalid("`path` is empty"))?;
    let real = resolve(call, path)?;
    if real.is_dir() {
        return folder(call, &real, label.as_deref());
    }
    allow(call, &read_call(call, &real))?;
    let bytes = read_file(&real)?;
    if is_binary(&bytes) {
        return Err(Error::invalid(format!(
            "{path} is a binary file. Use ctx_execute with `file` to take text out of it"
        )));
    }
    let name = call.ctx.project.display_path(&real);
    let label = label.unwrap_or_else(|| call.label(&name, SOURCE_MAX));
    single(call, label, &decode(&bytes), by_extension(&name))
}

/// The user's own rules for reading and fetching also hold for us. An ask rule refuses, because a call of ours
/// cannot ask.
pub(super) fn allow(call: &Call<'_>, tool: &ToolCall) -> Result<()> {
    match call.services.policy.check_call(call.ctx, tool)? {
        GateVerdict::Pass => Ok(()),
        GateVerdict::Deny { reason } => Err(Error::new(Code::Denied, reason)),
        GateVerdict::Ask { reason } => Err(Error::new(
            Code::Denied,
            format!("{reason}. Use your own tool {}, which can ask", tool.host_name),
        )),
    }
}

/// The real path of a file or directory of the project. A rule may name a link or what is behind it, so the link is
/// checked here, and the caller checks the rest.
pub(super) fn resolve(call: &Call<'_>, path: &str) -> Result<PathBuf> {
    let project = &call.ctx.project;
    let real = project.contain(Path::new(path))?;
    let named = project.cwd.join(path);
    if named != real {
        allow(call, &read_call(call, &named))?;
    }
    Ok(real)
}

pub(super) fn read_call(call: &Call<'_>, path: &Path) -> ToolCall {
    let tools = call.services.adapter.profile().read_tools;
    let path = path.display().to_string();
    ToolCall {
        host_name: (*tools.first().unwrap_or(&"Read")).to_owned(),
        input: json!({ "file_path": path }),
        kind: ToolKind::Read { path, bounded: false },
    }
}

fn fetch_call(call: &Call<'_>, url: &str) -> ToolCall {
    let tools = call.services.adapter.profile().fetch_tools;
    ToolCall {
        host_name: (*tools.first().unwrap_or(&"WebFetch")).to_owned(),
        input: json!({ "url": url }),
        kind: ToolKind::Fetch { url: url.to_owned() },
    }
}

fn page(call: &Call<'_>, url: &str, label: Option<String>) -> Result<ToolReply> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(Error::invalid("`url` must start with http:// or https://"));
    }
    let may_open = |url: &str| allow(call, &fetch_call(call, url));
    may_open(url)?;
    let fetched = call.services.fetcher.fetch(url, &may_open, &call.ctx.cancel)?;
    call.check_cancel()?;
    let text = decode(&fetched.body);
    let kind = fetched.content_type.as_str();
    let (text, format) = match kind {
        "text/html" | "application/xhtml+xml" => (
            cm_fetch::html_to_markdown_at(&text, &fetched.url),
            Some(Format::Markdown),
        ),
        "text/markdown" => (text, Some(Format::Markdown)),
        _ if kind == "application/json" || kind.ends_with("+json") => (text, Some(Format::Json)),
        _ if is_binary(&fetched.body) => {
            return Err(Error::new(
                Code::Fetch,
                format!("{url} is {kind} and not text. Download it with your own tool"),
            ));
        }
        _ => (text, by_extension(url)),
    };
    if text.trim().is_empty() {
        return Err(Error::new(
            Code::Fetch,
            format!("{url} has no text. The page may be built by a script"),
        ));
    }
    let label = label.unwrap_or_else(|| call.label(url, SOURCE_MAX));
    single(call, label, &text, format)
}

fn single(call: &Call<'_>, label: String, text: &str, format: Option<Format>) -> Result<ToolReply> {
    let source = source(call, label, text, format);
    let label = source.label.clone();
    let bytes = source.text.len();
    let show = |stored: &StoredSource| {
        let state = if stored.unchanged {
            "unchanged, nothing to index".to_owned()
        } else if stored.pending {
            "the index is built before the first search".to_owned()
        } else {
            format!("{} chunks", stored.chunks)
        };
        let search = json!({ "queries": ["what you look for"], "source": stored.id.to_string() });
        format!(
            "Stored {} as {}: {} B, {state}.\nSearch it: {}\nRead it in order: {}",
            line(&stored.label, LABEL_MAX),
            stored.id,
            stored.bytes,
            call.next("ctx_search", &search),
            call.read_call(stored.id, 0)
        )
    };
    // The handle and the chunk count are not known before the commit. They change the size by a few bytes.
    let expected = show(&StoredSource {
        id: cm_core::store::SourceId(0),
        label: label.clone(),
        bytes: bytes as u64,
        chunks: 0,
        pending: false,
        unchanged: false,
    });
    let batch = WriteBatch {
        sources: vec![source],
        events: vec![event(call, &label, format!("{label} ({bytes} B)"))],
        usage: usage(TOOL, bytes as u64, expected.len() as u64),
        ..WriteBatch::default()
    };
    let done = call.store()?.commit(call.ctx, batch)?;
    let stored = done
        .sources
        .first()
        .ok_or_else(|| Error::internal("the store returned no handle"))?;
    Ok(ToolReply::text(show(stored)))
}

fn source(call: &Call<'_>, label: String, text: &str, format: Option<Format>) -> NewSource {
    let page = (format.is_none() && is_html(text)).then(|| cm_fetch::html_to_markdown(text));
    let page = page.filter(|p| !p.trim().is_empty());
    let format = if page.is_some() {
        Some(Format::Markdown)
    } else {
        format
    };
    let text = call.redact(page.as_deref().unwrap_or(text));
    NewSource {
        label,
        format: format.unwrap_or_else(|| by_content(&text)),
        index_now: text.len() <= INDEX_BATCH,
        text,
        origin: Origin::Index,
        replace_label: true,
        key: None,
    }
}

fn event(call: &Call<'_>, key: &str, body: String) -> NewEvent {
    NewEvent {
        kind: EventKind::Index,
        key: key.to_owned(),
        body,
        ok: true,
        exit_code: None,
        tool: Some(call.tool(TOOL)),
    }
}

#[derive(Default)]
struct Walked {
    files: usize,
    bytes: usize,
    unchanged: usize,
    binary: usize,
    denied: usize,
    unreadable: usize,
    first: Option<StoredSource>,
}

/// Index a folder (IX-1). A transaction covers about `INDEX_BATCH` bytes, so that a large folder does not block
/// other writers. The last one has the journal row and the usage.
fn folder(call: &Call<'_>, root: &Path, label: Option<&str>) -> Result<ToolReply> {
    let store = call.store()?;
    let project = &call.ctx.project;
    let shown_root = match project.display_path(root) {
        path if path.is_empty() => ".".to_owned(),
        path => path,
    };
    let mut walked = Walked::default();
    let mut sources = Vec::new();
    let mut waiting = 0;
    for path in text_files(root, &mut walked.unreadable) {
        call.check_cancel()?;
        if call
            .services
            .policy
            .check_call(call.ctx, &read_call(call, &path))?
            != GateVerdict::Pass
        {
            walked.denied += 1;
            continue;
        }
        let Ok(bytes) = read_file(&path) else {
            walked.unreadable += 1;
            continue;
        };
        if is_binary(&bytes) {
            walked.binary += 1;
            continue;
        }
        let text = decode(&bytes);
        if text.trim().is_empty() {
            continue;
        }
        let name = match label {
            Some(label) => format!("{label}/{}", relative(root, &path)),
            None => project.display_path(&path),
        };
        let new = source(call, call.label(&name, SOURCE_MAX), &text, by_extension(&name));
        walked.files += 1;
        walked.bytes += new.text.len();
        waiting += new.text.len();
        sources.push(new);
        if waiting >= INDEX_BATCH {
            let batch = WriteBatch {
                sources: std::mem::take(&mut sources),
                ..WriteBatch::default()
            };
            count(&mut walked, store.commit(call.ctx, batch)?.sources);
            waiting = 0;
        }
    }
    let name = label.unwrap_or(&shown_root);
    if walked.files == 0 {
        return Err(Error::new(
            Code::NotFound,
            format!("no text files in {shown_root}.{}", skipped(&walked)),
        ));
    }
    let body = format!("{name} ({} files, {} B)", walked.files, walked.bytes);
    let expected = folder_text(call, name, &walked).len() as u64;
    let batch = WriteBatch {
        sources,
        events: vec![event(call, name, body)],
        usage: usage(TOOL, walked.bytes as u64, expected),
        ..WriteBatch::default()
    };
    count(&mut walked, store.commit(call.ctx, batch)?.sources);
    Ok(ToolReply::text(folder_text(call, name, &walked)))
}

fn count(walked: &mut Walked, stored: Vec<StoredSource>) {
    walked.unchanged += stored.iter().filter(|s| s.unchanged).count();
    if walked.first.is_none() {
        walked.first = stored.into_iter().next();
    }
}

fn folder_text(call: &Call<'_>, name: &str, walked: &Walked) -> String {
    let mut out = format!(
        "Stored {} files of {}: {} B, {} unchanged.{}",
        walked.files,
        line(name, LABEL_MAX),
        walked.bytes,
        walked.unchanged,
        skipped(walked)
    );
    if let Some(first) = &walked.first {
        push_line(
            &mut out,
            &format!(
                "Each file is its own source. The first one is {} {}.",
                first.id,
                line(&first.label, LABEL_MAX)
            ),
        );
    }
    let search = call.next("ctx_search", &json!({ "queries": ["what you look for"] }));
    push_line(&mut out, &format!("Search them: {search}"));
    out.trim_end().to_owned()
}

fn skipped(walked: &Walked) -> String {
    let parts: Vec<_> = [
        (walked.binary, "binary"),
        (walked.denied, "closed by the user's rules"),
        (walked.unreadable, "not readable"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, why)| format!("{n} {why}"))
    .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!(" Skipped: {}.", parts.join(", "))
    }
}

/// Regular files that no `.gitignore` excludes, in path order. Links are not followed.
fn text_files(root: &Path, unreadable: &mut usize) -> Vec<PathBuf> {
    let walk = ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .git_ignore(true)
        .git_exclude(true)
        .parents(true)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|e| e.file_name() != ".git")
        .sort_by_file_path(Ord::cmp)
        .build();
    let mut files = Vec::new();
    for entry in walk {
        match entry {
            Ok(e) if e.file_type().is_some_and(|t| t.is_file()) => files.push(e.into_path()),
            Ok(_) => {}
            Err(_) => *unreadable += 1,
        }
    }
    files
}

fn relative(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let parts: Vec<_> = rel.iter().map(|p| p.to_string_lossy()).collect();
    parts.join("/")
}

/// Read a file whose path was already resolved. A link that appeared there since is not followed.
fn read_file(path: &Path) -> Result<Vec<u8>> {
    let file = open_resolved(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::InvalidInput => Error::invalid(format!("{} cannot be read: {e}", path.display())),
        _ => e.into(),
    })?;
    let mut bytes = Vec::new();
    file.take(CAPTURE_MAX as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > CAPTURE_MAX {
        return Err(Error::invalid(format!(
            "{} is larger than 64 MiB. Use ctx_execute with `file` to read parts of it",
            path.display()
        )));
    }
    Ok(bytes)
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(SNIFF).any(|b| *b == 0)
}

fn decode(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned()
}

/// `None` when the name says nothing.
fn by_extension(name: &str) -> Option<Format> {
    let name = name.split(['?', '#']).next()?;
    let extension = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "md" | "markdown" | "mdx" => Some(Format::Markdown),
        "json" => Some(Format::Json),
        "txt" | "log" | "csv" | "tsv" | "out" => Some(Format::Text),
        "rs" | "py" | "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" | "go" | "rb" | "php"
        | "pl" | "lua" | "java" | "kt" | "kts" | "scala" | "c" | "h" | "cc" | "cpp" | "hpp" | "cs"
        | "swift" | "sh" | "bash" | "zsh" | "fish" | "ps1" | "sql" | "ex" | "exs" | "erl" | "hs" | "ml"
        | "zig" | "nix" | "css" | "scss" | "vue" | "svelte" | "toml" | "yaml" | "yml" | "ini" | "xml"
        | "proto" | "graphql" | "tf" | "mr" => Some(Format::Code),
        _ => None,
    }
}

fn is_html(text: &str) -> bool {
    let start = cm_core::text::prefix(text.trim_start(), 16).to_ascii_lowercase();
    start.starts_with("<!doctype html") || start.starts_with("<html")
}

fn by_content(text: &str) -> Format {
    let start = text.trim_start();
    if start.starts_with(['{', '[']) && serde_json::from_str::<Value>(text).is_ok() {
        return Format::Json;
    }
    let is_heading = |l: &str| {
        let level = l.bytes().take_while(|b| *b == b'#').count();
        (1..=6).contains(&level) && l.get(level..).is_some_and(|r| r.starts_with(' '))
    };
    if text.lines().any(is_heading) {
        Format::Markdown
    } else {
        Format::Text
    }
}
