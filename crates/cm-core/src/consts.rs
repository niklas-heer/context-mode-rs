//! Fixed limits. See section 2 of `docs/behavior.md`.

/// Name of the binary, the MCP server key and the plugin.
pub const NAME: &str = "context-mode-rs";
/// Environment variable that moves the data directory.
pub const HOME_ENV: &str = "CONTEXT_MODE_RS_HOME";

/// Largest tool reply, and the size above which an unbounded file read is denied.
pub const OUTPUT_CAP: usize = 16_384;
/// A host tool result larger than this may be replaced by an excerpt.
pub const REPLACE_TRIGGER: usize = 4_096;
/// Default excerpt in a replacement. The policy may lower or raise it, up to [`OUTPUT_CAP`].
pub const REPLACE_BUDGET: usize = 1_024;
/// Budget of the compaction state block and of `ctx_resume`.
pub const STATE_BUDGET: usize = 2_048;
/// Budget of earlier rows added to a prompt after a compaction.
pub const RECALL_BUDGET: usize = 1_024;
/// A journal row larger than this appears as a pointer.
pub const POINTER_MIN: usize = 640;
/// Largest `ctx_doctor` reply.
pub const REPORT_CAP: usize = 4_096;
/// Default and maximum run time of `ctx_execute` and `ctx_batch`, in milliseconds.
pub const EXEC_TIMEOUT_MS: u64 = 600_000;
/// Largest index chunk.
pub const CHUNK_MAX: usize = 4_096;
/// Largest search snippet.
pub const SNIPPET_MAX: usize = 800;
/// Hits per query in one reply.
pub const SEARCH_HITS: usize = 5;
/// Constant of reciprocal rank fusion.
pub const RRF_K: u32 = 60;
/// Larger hook payloads are stored at once and indexed by the next reader.
pub const SYNC_INDEX_MAX: usize = 16_384;
/// Most text indexed in one write transaction.
pub const INDEX_BATCH: usize = 1_048_576;
/// Larger texts get no trigram index.
pub const TRIGRAM_MAX: usize = 8 * 1_048_576;
/// Most output kept from one run. A run that prints more is stopped and says so.
pub const CAPTURE_MAX: usize = 67_108_864;
/// Largest hook event read from stdin.
pub const HOOK_INPUT_MAX: usize = 67_108_864;
/// A project store with no live owner and no access for this many days may be deleted.
pub const RETENTION_DAYS: u32 = 14;
/// `ctx_batch` runs at most this many commands at a time.
pub const BATCH_CONCURRENCY: usize = 4;
/// Most background jobs of one server.
pub const BACKGROUND_MAX: usize = 8;

/// The nine tools, in the order `tools/list` returns them.
pub const TOOLS: [&str; 9] = [
    "ctx_execute",
    "ctx_batch",
    "ctx_index",
    "ctx_search",
    "ctx_resume",
    "ctx_stats",
    "ctx_doctor",
    "ctx_upgrade",
    "ctx_purge",
];
