//! Before a tool runs: the user's rules on the original input, then the policy on redacted facts (HK-1b, HK-3).

use cm_core::Result;
use cm_core::event::{HookEffects, HookEvent, Payload, Route, ToolCall, ToolKind, Verdict};
use cm_core::policy::{GateVerdict, PreDecision};
use cm_core::store::WriteBatch;

use crate::{Hook, redaction};

impl Hook<'_> {
    pub(crate) fn before_tool(&self, call: &ToolCall) -> Result<HookEffects> {
        let can_ask = self.agent.capabilities.ask;
        if let ToolKind::Own { tool } = &call.kind {
            let destructive = matches!(tool.as_str(), "ctx_purge" | "ctx_upgrade");
            // Without a way to ask, the agent's own confirmation of MCP tools has to do.
            return Ok(if destructive && can_ask {
                verdict(Verdict::Ask {
                    reason: format!("{tool} deletes data or changes the agent's configuration."),
                })
            } else {
                HookEffects::default()
            });
        }
        match self.services.policy.check_call(&self.ctx, call)? {
            GateVerdict::Deny { reason } => return Ok(verdict(Verdict::Deny { reason })),
            GateVerdict::Ask { reason } if can_ask => return Ok(verdict(Verdict::Ask { reason })),
            // The agent asks by itself for its own tools. An `Ask` from us would become a denial here.
            GateVerdict::Ask { .. } | GateVerdict::Pass => {}
        }
        let call = redaction::call(&*self.services.policy, call);
        if call.kind == ToolKind::Question {
            return self.ask_user(call);
        }
        let decided = self
            .services
            .policy
            .pre_tool(&self.ctx, self.agent, self.route(), &call);
        if let Some(recording) = decided.recording {
            let batch = WriteBatch {
                recordings: vec![recording],
                ..WriteBatch::default()
            };
            // The decision stands without its recording.
            let _ = self.store().and_then(|store| store.commit(&self.ctx, batch));
        }
        Ok(verdict(match decided.value {
            PreDecision::Allow => Verdict::Continue,
            PreDecision::Deny { reason, .. } => Verdict::Deny { reason },
            PreDecision::Ask { reason, .. } => Verdict::Ask { reason },
        }))
    }

    /// Remember the options, so that the next prompt can be recognised as the answer (HK-10).
    ///
    /// The next prompt answers the main thread and not a subagent.
    fn ask_user(&self, call: ToolCall) -> Result<HookEffects> {
        if self.event.subagent.is_some() {
            return Ok(HookEffects::default());
        }
        let clean = HookEvent {
            payload: Payload::PreTool { call },
            ..self.event.clone()
        };
        let batch = WriteBatch {
            events: cm_session::journal_rows(self.agent, &clean, None),
            ..WriteBatch::default()
        };
        if !batch.events.is_empty() {
            self.store()?.commit(&self.ctx, batch)?;
        }
        Ok(HookEffects::default())
    }

    /// How the caller can get stored text back (HK-8).
    pub(crate) fn route(&self) -> Route {
        self.event.subagent.as_ref().map_or(Route::Tools, |s| s.route)
    }

    pub(crate) fn store(&self) -> Result<std::sync::Arc<dyn cm_core::store::Store>> {
        self.services.stores.open(&self.ctx.project)
    }
}

fn verdict(verdict: Verdict) -> HookEffects {
    HookEffects {
        verdict,
        inject: None,
    }
}
