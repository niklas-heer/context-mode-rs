//! After a tool ran: journal rows, and large results into the store (HK-2, HK-6, HK-7, HK-10).

use std::io::Read as _;

use cm_core::Result;
use cm_core::agent::ReplaceScope;
use cm_core::consts::{HOOK_INPUT_MAX, OUTPUT_CAP, REPLACE_TRIGGER};
use cm_core::event::{
    HookEffects, HookEvent, Part, Payload, Route, ToolCall, ToolKind, ToolOutcome, Verdict,
};
use cm_core::files::open_regular;
use cm_core::policy::{PostContext, PostDecision};
use cm_core::store::{EventKind, NewEvent, Store, Usage, WriteBatch};

use crate::highlights::{Highlights, highlights};
use crate::{Hook, redaction, replacement, source};

/// Starting a thread costs about as much as choosing an excerpt from a text of this size.
const PARALLEL_MIN: usize = 65_536;

impl Hook<'_> {
    pub(crate) fn after_tool(&self, call: &ToolCall, result: &ToolOutcome) -> Result<HookEffects> {
        if matches!(call.kind, ToolKind::Own { .. }) {
            return Ok(HookEffects::default());
        }
        let policy = &*self.services.policy;
        let whole = whole(result);
        let result = whole.as_ref().unwrap_or(result);
        let clean = HookEvent {
            payload: Payload::PostTool {
                call: redaction::call(policy, call),
                result: redaction::outcome(policy, &call.kind, result),
            },
            ..self.event.clone()
        };
        let mut batch = WriteBatch {
            events: cm_session::journal_rows(self.agent, &clean, None),
            ..WriteBatch::default()
        };
        let Payload::PostTool { call, result } = &clean.payload else {
            return Ok(HookEffects::default());
        };
        if self.event.subagent.is_some() {
            self.keep_for_main_thread(&mut batch.events)?;
        }
        // A success closes an earlier error of the same call (CS-3). Other successes are too many to journal.
        if let Some(row) = cm_session::resolving_row(&clean) {
            let open = self
                .store()?
                .latest_event(&self.ctx.session, row.kind, Some(&row.key))?;
            if open.is_some_and(|e| !e.ok) {
                batch.events.push(row);
            }
        }
        // An edit repeats what the model wrote, and an answer belongs to the model as it is.
        let large = result.text.len() > REPLACE_TRIGGER
            && !matches!(call.kind, ToolKind::Edit { .. } | ToolKind::Question);
        if !large {
            if !batch.events.is_empty() {
                self.store()?.commit(&self.ctx, batch)?;
            }
            return Ok(HookEffects::default());
        }
        let store = self.store()?;
        match self.decide(&*store, call, result, &mut batch)? {
            PostDecision::Replace { budget, .. } => self.replace(&*store, call, result, batch, budget),
            PostDecision::Store => {
                batch
                    .sources
                    .push(source::of_result(&self.ctx.project, call, result));
                batch.usage.push(usage(call, result, result.text.len()));
                store.commit(&self.ctx, batch)?;
                Ok(HookEffects::default())
            }
            PostDecision::Keep => {
                store.commit(&self.ctx, batch)?;
                Ok(HookEffects::default())
            }
        }
    }

    /// A subagent tells the main thread what it found, and its failed attempts are its own business. What it changed
    /// and what it repaired concern the session.
    fn keep_for_main_thread(&self, rows: &mut Vec<NewEvent>) -> Result<()> {
        let mut kept = Vec::new();
        for row in rows.drain(..) {
            let repairs = row.ok
                && self
                    .store()?
                    .latest_event(&self.ctx.session, row.kind, Some(&row.key))?
                    .is_some_and(|e| !e.ok);
            if repairs || row.kind == EventKind::Edit {
                kept.push(row);
            }
        }
        *rows = kept;
        Ok(())
    }

    fn decide(
        &self,
        store: &dyn Store,
        call: &ToolCall,
        result: &ToolOutcome,
        batch: &mut WriteBatch,
    ) -> Result<PostDecision> {
        let can_replace = self.can_replace(call, result);
        let post = PostContext {
            route: self.route(),
            can_replace,
            instruction_file: can_replace && self.reads_instructions(call),
            lost_bet: can_replace && store.lost_bet(&self.ctx.session, &source::key(call))?,
        };
        let decided = self
            .services
            .policy
            .post_tool(&self.ctx, self.agent, call, result, post);
        batch.recordings.extend(decided.recording);
        let stays_whole = !can_replace || post.instruction_file || post.lost_bet;
        Ok(match decided.value {
            PostDecision::Replace { .. } if stays_whole => PostDecision::Store,
            decision => decision,
        })
    }

    /// Whether the agent takes a new result here and the caller can get the old one back.
    fn can_replace(&self, call: &ToolCall, result: &ToolOutcome) -> bool {
        let in_scope = match self.agent.capabilities.replace {
            ReplaceScope::None => false,
            ReplaceScope::McpOnly => matches!(call.kind, ToolKind::ForeignMcp { .. }),
            ReplaceScope::All => true,
        };
        let bounded = matches!(call.kind, ToolKind::Read { bounded: true, .. });
        let reachable = match self.route() {
            Route::Tools | Route::Shell => true,
            // Only a file can be read again in parts.
            Route::Read => matches!(call.kind, ToolKind::Read { .. }),
            Route::None => false,
        };
        in_scope && !bounded && reachable && result.text_only && !result.is_error && result.cut.is_none()
    }

    fn reads_instructions(&self, call: &ToolCall) -> bool {
        let paths: Vec<&str> = match &call.kind {
            ToolKind::Read { path, .. } => vec![path],
            ToolKind::Shell { command, .. } => command
                .split(|c: char| c.is_whitespace() || "'\"|;&<>()".contains(c))
                .filter(|word| word.contains(['/', '.']))
                .collect(),
            _ => return false,
        };
        if paths.iter().any(|p| source::is_instruction_name(p)) {
            return true;
        }
        let roots = self
            .services
            .adapter
            .instruction_roots(self.env, &self.ctx.project.worktree);
        paths.iter().any(|path| {
            let path = match path.strip_prefix("~/") {
                Some(rest) => self.env.home.join(rest),
                None => self.ctx.project.cwd.join(path),
            };
            let real = path.canonicalize().ok();
            roots
                .iter()
                .any(|root| path.starts_with(root) || real.as_ref().is_some_and(|r| r.starts_with(root)))
        })
    }

    fn replace(
        &self,
        store: &dyn Store,
        call: &ToolCall,
        result: &ToolOutcome,
        mut batch: WriteBatch,
        budget: usize,
    ) -> Result<HookEffects> {
        batch
            .sources
            .push(source::of_result(&self.ctx.project, call, result));
        let query = source::query(call);
        let format = source::format(&call.kind, &result.text);
        let budget = budget.min(OUTPUT_CAP);
        let choose = || {
            if matches!(call.kind, ToolKind::Shell { .. }) {
                return highlights(&result.text, budget);
            }
            let text = store.excerpt(&result.text, format, &query, budget);
            let about = format!("{} B that fit the call best are below", text.trim_end().len());
            Highlights { text, about }
        };
        // Both take a few milliseconds for a large text, and neither needs the other.
        let (committed, excerpt) = if result.text.len() > PARALLEL_MIN {
            std::thread::scope(|scope| {
                let excerpt = scope.spawn(choose);
                let committed = store.commit(&self.ctx, batch);
                (committed, excerpt.join().unwrap_or_default())
            })
        } else {
            (store.commit(&self.ctx, batch), choose())
        };
        let committed = committed?;
        let Some(stored) = committed.sources.first() else {
            return Ok(HookEffects::default());
        };
        let text = replacement::text(self.agent, self.route(), call, stored, &query, &excerpt);
        let smaller = text.len() < result.text.len();
        let returned = if smaller { text.len() } else { result.text.len() };
        // The size of the excerpt is known only after the text is stored, so this row has its own transaction. The
        // reply is right without it.
        let batch = WriteBatch {
            usage: vec![usage(call, result, returned)],
            ..WriteBatch::default()
        };
        let _ = store.commit(&self.ctx, batch);
        Ok(HookEffects {
            verdict: if smaller {
                Verdict::Replace { text }
            } else {
                Verdict::Continue
            },
            inject: None,
        })
    }
}

/// The outcome with the text that the agent left out. `None` when nothing is missing, and when the file cannot be read or
/// is not the one that the result speaks of: it needs the named size and the text that the agent showed. The result then stays as it is,
/// because nobody could get the rest back from us.
fn whole(result: &ToolOutcome) -> Option<ToolOutcome> {
    let cut = result.cut.as_ref()?;
    let file = open_regular(cut.file.as_deref()?).ok()?;
    let size = file.metadata().ok()?.len();
    if size > HOOK_INPUT_MAX as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(size + 1).read_to_end(&mut bytes).ok()?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    // Pi counts the text after decoding.
    let named = |size: u64| size == bytes.len() as u64 || size == text.len() as u64;
    // Agents leave out empty lines at the border.
    let fits = match cut.part {
        Part::Start => text.trim_start().starts_with(cut.shown.trim_start()),
        Part::End => text.trim_end().ends_with(cut.shown.trim_end()),
    };
    if !cut.size.is_none_or(named) || !fits {
        return None;
    }
    text.push_str(&cut.rest);
    Some(ToolOutcome {
        text,
        cut: None,
        ..result.clone()
    })
}

fn usage(call: &ToolCall, result: &ToolOutcome, returned: usize) -> Usage {
    Usage {
        tool: call.host_name.clone(),
        produced: result.text.len() as u64,
        returned: returned as u64,
    }
}
