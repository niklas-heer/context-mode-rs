//! The project store: content, journal, usage and policy recordings in one SQLite file.
//!
//! Model: a **blob** is immutable text, stored and indexed once per content hash. A **source** is one occurrence
//! of a blob with a label, session, worktree and agent, and has an immutable handle (`s12`). Writing the same
//! label again adds a new source and retires the old one for label lookups; the old handle keeps working.
//! Everything that belongs together is written in one [`WriteBatch`].

use serde::{Deserialize, Serialize};

use crate::agent::AgentId;
use crate::context::{RequestCtx, SessionId};
use crate::error::Result;
use crate::policy::Recording;

/// Immutable number of a source. Shown as `s<n>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceId(pub i64);

impl std::fmt::Display for SourceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "s{}", self.0)
    }
}

/// How to cut a text into chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Markdown,
    Json,
    /// Lines of output or a plain file.
    Text,
    /// Source code: chunks break at blank lines and low indentation.
    Code,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// `ctx_index`.
    Index,
    /// `ctx_execute`, `ctx_batch`.
    Exec,
    /// A host tool result.
    HostTool,
    /// Our own reports.
    Report,
}

/// Text is already redacted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSource {
    pub label: String,
    pub text: String,
    pub format: Format,
    pub origin: Origin,
    /// Retire older sources with this label in the same worktree.
    pub replace_label: bool,
    /// Index now even when larger than `SYNC_INDEX_MAX`.
    pub index_now: bool,
    /// Command, file or tool that produced it. Used for lost bets (HK-7).
    pub key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Prompt,
    Edit,
    Command,
    /// A failed tool that is not a shell command.
    ToolError,
    Index,
    Decision,
    /// A question that the agent asked, with its options as a JSON array in `body`. Never shown. It lets the next
    /// prompt become a decision when it repeats an option.
    Question,
}

impl EventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::Edit => "edit",
            Self::Command => "command",
            Self::ToolError => "tool_error",
            Self::Index => "index",
            Self::Decision => "decision",
            Self::Question => "question",
        }
    }
}

/// Text is already redacted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEvent {
    pub kind: EventKind,
    /// What makes two rows "the same thing": canonical command, path, tool plus input, question.
    pub key: String,
    pub body: String,
    pub ok: bool,
    pub exit_code: Option<i32>,
    /// Host name of the tool.
    pub tool: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Never reused.
    pub seq: i64,
    pub session: SessionId,
    pub worktree: String,
    pub agent: AgentId,
    /// Number of prompts in the session up to and including this row.
    pub turn: i64,
    pub at_ms: i64,
    pub kind: EventKind,
    pub key: String,
    pub body: String,
    pub ok: bool,
    pub exit_code: Option<i32>,
    pub tool: Option<String>,
}

/// Bytes of one call. `produced - returned` is what stayed out of the context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub tool: String,
    pub produced: u64,
    pub returned: u64,
}

/// Rows that are committed together or not at all.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WriteBatch {
    pub sources: Vec<NewSource>,
    pub events: Vec<NewEvent>,
    /// Counted once per `call_id` of the request.
    pub usage: Vec<Usage>,
    pub recordings: Vec<Recording>,
    /// Remember that this session was compacted and the state block is due at the next prompt.
    pub set_compaction_pending: bool,
    /// Remember that this session was compacted and the block was already delivered.
    pub set_compacted: bool,
    /// Journal rows that were injected, so each is shown once.
    pub recalled: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Committed {
    pub sources: Vec<StoredSource>,
    pub events: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSource {
    pub id: SourceId,
    /// May differ from the requested label (`decision (user)`).
    pub label: String,
    pub bytes: u64,
    /// Zero while `pending`.
    pub chunks: u64,
    /// The first reader indexes it.
    pub pending: bool,
    /// The same text was stored before, so nothing new was indexed.
    pub unchanged: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Session,
    #[default]
    Worktree,
    Project,
}

impl Scope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Worktree => "worktree",
            Self::Project => "project",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Filter {
    pub scope: Scope,
    /// Handle (`s12`), label, or a reserved name (`decision`, `prompt`).
    pub source: Option<String>,
    /// Only these sources. Used by `ctx_batch` and by excerpts.
    pub only: Vec<SourceId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Stable id for deduplication across queries. A journal row has its negative `seq`.
    pub chunk: i64,
    /// `None` for a journal row.
    pub source: Option<SourceId>,
    pub label: String,
    /// Heading path, JSON path or first line.
    pub title: String,
    pub snippet: String,
    pub session: SessionId,
    pub at_ms: i64,
    /// Byte offset of the chunk in its source.
    pub offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchPage {
    pub hits: Vec<Hit>,
    pub more: bool,
    /// Sources in scope, for the reply when nothing matches.
    pub searched: u64,
    /// Words that were replaced by a close match: typed, used.
    pub corrected: Vec<(String, String)>,
}

/// A page of stored text. `text` is exact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPage {
    pub source: SourceId,
    pub label: String,
    pub text: String,
    pub offset: u64,
    pub total: u64,
}

impl TextPage {
    pub fn next_offset(&self) -> Option<u64> {
        let end = self.offset + self.text.len() as u64;
        (end < self.total).then_some(end)
    }
}

/// Position in a timeline. Text form: `<ms>` or `<ms>.<rank>`, where rank orders rows with equal time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub struct Cursor {
    pub at_ms: i64,
    pub rank: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineRow {
    pub cursor: Cursor,
    pub label: String,
    /// `#12` or `s4`, to fetch the rest.
    pub handle: String,
    pub first_line: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purge {
    Session,
    Source(SourceId),
    Project,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Purged {
    pub sources: u64,
    pub events: u64,
    pub recordings: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsageRow {
    pub agent: String,
    pub tool: String,
    pub calls: u64,
    pub produced: u64,
    pub returned: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsageReport {
    pub session: Vec<UsageRow>,
    pub project: Vec<UsageRow>,
    pub all_projects: Vec<UsageRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Health {
    pub sqlite_version: String,
    pub schema: i64,
    pub expected_schema: i64,
    /// `None` when `PRAGMA integrity_check` says ok.
    pub integrity_problem: Option<String>,
    pub sources: u64,
    pub chunks: u64,
    pub pending: u64,
    pub events: u64,
    pub bytes: u64,
    /// Last hook row of each agent, in Unix milliseconds.
    pub last_hook: Vec<(String, i64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRecording {
    pub id: i64,
    pub at_ms: i64,
    pub session: SessionId,
    pub agent: AgentId,
    pub recording: Recording,
}

/// All methods are safe to call from several threads and processes at once.
pub trait Store: Send + Sync {
    /// One transaction. Assigns session, worktree, agent, turn and time from `ctx`.
    fn commit(&self, ctx: &RequestCtx, batch: WriteBatch) -> Result<Committed>;

    /// Index waiting blobs, oldest first, until `max_bytes` are done. Returns the bytes still waiting.
    /// Each transaction covers at most `INDEX_BATCH` bytes and can be repeated after a crash.
    fn index_pending(&self, max_bytes: u64) -> Result<u64>;

    /// Ranked search. Indexes every waiting blob in scope first.
    fn search(
        &self,
        ctx: &RequestCtx,
        query: &str,
        filter: &Filter,
        offset: u64,
        limit: usize,
    ) -> Result<SearchPage>;

    /// Whole chunks of `text` that fit `query` best, in reading order, at most `budget` bytes. Never cuts a chunk,
    /// except that a first chunk larger than the budget gives a snippet. Reads and writes nothing, so it can run while
    /// the same text is stored.
    fn excerpt(&self, text: &str, format: Format, query: &str, budget: usize) -> String;

    /// Find a source by handle or label, newest first, in scope.
    fn find_source(&self, ctx: &RequestCtx, filter: &Filter) -> Result<Option<SourceId>>;

    /// Exact text from a byte offset, cut on a code-point border. Counts toward lost bets.
    fn read(&self, ctx: &RequestCtx, source: SourceId, offset: u64, max: usize) -> Result<TextPage>;

    /// The whole text, for our own processing. Does not count toward lost bets.
    fn text(&self, ctx: &RequestCtx, source: SourceId) -> Result<String> {
        self.read(ctx, source, 0, usize::MAX).map(|page| page.text)
    }

    /// Sources and journal rows after `after`, oldest first.
    fn timeline(
        &self,
        ctx: &RequestCtx,
        filter: &Filter,
        after: Option<Cursor>,
        limit: usize,
    ) -> Result<Vec<TimelineRow>>;

    fn event(&self, seq: i64) -> Result<Option<Event>>;

    /// All rows of one session in `seq` order. `session` may differ from the one in `ctx`.
    fn session_events(&self, session: &SessionId) -> Result<Vec<Event>>;

    /// The newest row of a kind in a session, optionally with one key.
    fn latest_event(&self, session: &SessionId, kind: EventKind, key: Option<&str>) -> Result<Option<Event>> {
        let rows = self.session_events(session)?;
        Ok(rows
            .into_iter()
            .rev()
            .find(|e| e.kind == kind && key.is_none_or(|k| e.key == k)))
    }

    /// The one session of the agent and worktree in `ctx` that fits a server started at `since_ms`: the only one with
    /// journal rows since then, or the only one that began since then. `None` when that is not clear.
    fn session_since(&self, ctx: &RequestCtx, since_ms: i64) -> Result<Option<SessionId>> {
        let _ = (ctx, since_ms);
        Ok(None)
    }

    /// Journal rows that fit `query`, best first.
    fn search_events(
        &self,
        ctx: &RequestCtx,
        query: &str,
        scope: Scope,
        kinds: &[EventKind],
        limit: usize,
    ) -> Result<Vec<Event>>;

    /// True once after a compaction that set the flag. Atomic across processes.
    fn take_compaction_pending(&self, session: &SessionId) -> Result<bool>;

    /// Whether the session was compacted, and which rows were injected since.
    fn recall_state(&self, session: &SessionId) -> Result<(bool, Vec<i64>)>;

    /// Whether output for `key` was replaced in this session and then read back.
    fn lost_bet(&self, session: &SessionId, key: &str) -> Result<bool>;

    fn purge(&self, ctx: &RequestCtx, what: Purge) -> Result<Purged>;

    /// Opens other project stores read only and leaves their files unchanged.
    fn usage(&self, ctx: &RequestCtx) -> Result<UsageReport>;

    /// `deep` also runs the integrity check.
    fn health(&self, deep: bool) -> Result<Health>;

    /// Newest first.
    fn recordings(&self, limit: usize) -> Result<Vec<StoredRecording>>;

    /// Checkpoint and release. Best effort.
    fn close(&self);
}

/// Opens stores. One process may serve several projects (the bridge does).
pub trait Stores: Send + Sync {
    /// Opens or returns the already open store. Creates and migrates it when needed. If the file was deleted under
    /// an open store, the error is `DB_GONE`.
    fn open(&self, project: &crate::project::Project) -> Result<std::sync::Arc<dyn Store>>;
}
