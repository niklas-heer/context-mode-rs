//! What survives a compaction. Pure functions over journal rows: no clock, no I/O.

use cm_core::agent::AgentProfile;
use cm_core::event::HookEvent;
use cm_core::policy::Weights;
use cm_core::store::{Event, NewEvent, UsageReport};

/// The state block (CS-1 to CS-6), framed as data. Empty when there is nothing to say.
///
/// `resume_tool` is the name the model uses for `ctx_resume`.
pub fn state_block(_events: &[Event], _weights: &Weights, _resume_tool: &str, _budget: usize) -> String {
    String::new()
}

/// Earlier rows for one prompt after a compaction (CS-8), and the `seq` of each row shown.
pub fn recall_block(
    _candidates: &[Event],
    _shown: &[i64],
    _resume_tool: &str,
    _budget: usize,
) -> (String, Vec<i64>) {
    (String::new(), Vec::new())
}

/// Journal rows for one hook event (HK-10). `last_question` is the open question of the session, if any. Text is
/// not redacted yet; the pipeline does that.
pub fn journal_rows(
    _agent: &AgentProfile,
    _event: &HookEvent,
    _last_question: Option<&Event>,
) -> Vec<NewEvent> {
    Vec::new()
}

/// The text of `ctx_stats` (ST-1).
pub fn stats_report(_report: &UsageReport) -> String {
    String::new()
}
