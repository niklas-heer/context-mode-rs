//! Session start, prompts and compaction (CS-7, CS-8, HK-10, HK-10b).

use cm_core::Result;
use cm_core::agent::CompactionDelivery;
use cm_core::consts::{RECALL_BUDGET, STATE_BUDGET};
use cm_core::event::{HookEffects, HookEvent, Payload, StartSource, Verdict};
use cm_core::store::{Committed, Event, EventKind, Format, NewSource, Origin, Scope, Store, WriteBatch};
use cm_core::text::{first_line, prefix};

use crate::{Hook, redaction};

/// Rows that are worth a look for one prompt. The block has room for a few of them.
const CANDIDATES: usize = 20;

impl Hook<'_> {
    pub(crate) fn session_start(&self, source: StartSource) -> Result<HookEffects> {
        let delivers = self.agent.capabilities.compaction == CompactionDelivery::SessionStart;
        if source != StartSource::Compact || !delivers || !self.may_inject() {
            return Ok(HookEffects::default());
        }
        let store = self.store()?;
        let state = self.state_block(&store.session_events(&self.ctx.session)?);
        let batch = WriteBatch {
            set_compacted: true,
            ..WriteBatch::default()
        };
        deliver(store.commit(&self.ctx, batch), [state])
    }

    pub(crate) fn before_compaction(&self) -> Result<HookEffects> {
        let due_at_prompt = self.agent.capabilities.compaction == CompactionDelivery::NextPrompt;
        if due_at_prompt && self.may_inject() {
            let batch = WriteBatch {
                set_compaction_pending: true,
                ..WriteBatch::default()
            };
            self.store()?.commit(&self.ctx, batch)?;
        }
        Ok(HookEffects::default())
    }

    pub(crate) fn prompt(&self, text: &str) -> Result<HookEffects> {
        if text.trim().is_empty() {
            return Ok(HookEffects::default());
        }
        let text = redaction::text(&*self.services.policy, text);
        let store = self.store()?;
        if cm_session::is_agent_prompt(&text) {
            let batch = WriteBatch {
                sources: vec![notice(text)],
                ..WriteBatch::default()
            };
            store.commit(&self.ctx, batch)?;
            return Ok(HookEffects::default());
        }

        // Everything is read before the prompt gets its own row, so that the prompt does not find itself.
        let question = store.latest_event(&self.ctx.session, EventKind::Question, None)?;
        let mut state = String::new();
        let mut recall = (String::new(), Vec::new());
        if self.may_inject() {
            let at_prompt = self.agent.capabilities.compaction == CompactionDelivery::NextPrompt;
            if at_prompt && store.take_compaction_pending(&self.ctx.session)? {
                state = self.state_block(&store.session_events(&self.ctx.session)?);
            }
            recall = self.recall(&*store, &text, &state)?;
        }
        let clean = HookEvent {
            payload: Payload::Prompt { text },
            ..self.event.clone()
        };
        let batch = WriteBatch {
            events: cm_session::journal_rows(self.agent, &clean, question.as_ref()),
            recalled: recall.1,
            ..WriteBatch::default()
        };
        deliver(store.commit(&self.ctx, batch), [state, recall.0])
    }

    /// Nothing is added for a session that we cannot name, or to the context of a subagent.
    fn may_inject(&self) -> bool {
        self.ctx.session.is_known() && self.event.subagent.is_none() && self.agent.capabilities.inject
    }

    fn state_block(&self, rows: &[Event]) -> String {
        let weights = self.services.policy.weights();
        let resume = self.agent.tool_name("ctx_resume");
        cm_session::state_block(rows, &weights, &resume, STATE_BUDGET)
    }

    /// Rows that match the prompt and are not in `state`, which the agent gets at the same time.
    fn recall(&self, store: &dyn Store, prompt: &str, state: &str) -> Result<(String, Vec<i64>)> {
        const KINDS: [EventKind; 6] = [
            EventKind::Prompt,
            EventKind::Edit,
            EventKind::Command,
            EventKind::ToolError,
            EventKind::Index,
            EventKind::Decision,
        ];
        let (compacted, shown) = store.recall_state(&self.ctx.session)?;
        if !compacted {
            return Ok((String::new(), Vec::new()));
        }
        let mut candidates = store.search_events(&self.ctx, prompt, Scope::Session, &KINDS, CANDIDATES)?;
        let resume = self.agent.tool_name("ctx_resume");
        candidates.retain(|row| !cm_session::shows(state, row, &resume));
        Ok(cm_session::recall_block(
            &candidates,
            &shown,
            &resume,
            RECALL_BUDGET,
        ))
    }
}

/// The state block is due once, so a failed write does not hold it back.
fn deliver<const N: usize>(written: Result<Committed>, blocks: [String; N]) -> Result<HookEffects> {
    let blocks: Vec<_> = blocks.into_iter().filter(|b| !b.is_empty()).collect();
    if blocks.is_empty() {
        return written.map(|_| HookEffects::default());
    }
    Ok(HookEffects {
        verdict: Verdict::Continue,
        inject: Some(blocks.join("\n")),
    })
}

/// The source for a prompt that the agent wrote, such as a notice of finished background work (HK-10b).
fn notice(text: String) -> NewSource {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('<'));
    let label = format!(
        "notice: {}",
        prefix(line.unwrap_or_else(|| first_line(&text)), 100)
    );
    NewSource {
        label,
        text,
        format: Format::Text,
        origin: Origin::HostTool,
        replace_label: false,
        index_now: false,
        key: None,
    }
}
