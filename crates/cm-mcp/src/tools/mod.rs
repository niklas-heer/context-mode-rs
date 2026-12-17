//! The nine tools. Each module parses its arguments, does the work and formats one reply of at most `OUTPUT_CAP`
//! bytes.

mod admin;
mod batch;
mod execute;
mod exit;
mod index;
pub mod jobs;
mod resume;
mod search;
mod timeline;

use std::sync::Arc;

use cm_core::adapter::Env;
use cm_core::consts::TOOLS;
use cm_core::error::Code;
use cm_core::services::Services;
use cm_core::store::{Filter, Scope, SourceId, Store, Usage, WriteBatch};
use cm_core::{Error, RequestCtx, Result};
use serde_json::{Value, json};

use crate::ToolReply;
use crate::args::Args;
use jobs::Jobs;

/// Largest label or title in a reply.
const LABEL_MAX: usize = 120;

/// One call with everything it may use.
#[derive(Clone, Copy)]
pub struct Call<'a> {
    pub services: &'a Services,
    pub ctx: &'a RequestCtx,
    /// Absent outside a server, where a background job would outlive its owner.
    pub jobs: Option<&'a Jobs>,
    /// Environment of the server, which tells where the agent keeps its memory files.
    pub env: Option<&'a Env>,
}

impl Call<'_> {
    fn store(&self) -> Result<Arc<dyn Store>> {
        self.services.stores.open(&self.ctx.project)
    }

    fn redact(&self, text: &str) -> String {
        self.services.policy.redact(text).text
    }

    /// One redacted line for a label.
    fn label(&self, text: &str, max: usize) -> String {
        crate::text::line(&self.redact(text), max)
    }

    /// The name the model uses for one of our tools.
    fn tool(&self, tool: &str) -> String {
        self.services.adapter.profile().tool_name(tool)
    }

    /// A call that the model can copy.
    fn next(&self, tool: &str, args: &Value) -> String {
        format!("{}({args})", self.tool(tool))
    }

    fn read_call(&self, source: SourceId, offset: u64) -> String {
        let args = json!({ "queries": [""], "source": source.to_string(), "offset": offset });
        self.next("ctx_search", &args)
    }

    fn check_cancel(&self) -> Result<()> {
        if self.ctx.cancel.is_cancelled() {
            return Err(Error::new(Code::Cancelled, "the call was cancelled"));
        }
        Ok(())
    }

    /// Find a stored text by handle or label. A label is looked up in the worktree before the rest of the project.
    /// Returns the filter that found it.
    fn find(&self, store: &dyn Store, source: &str, scope: Option<Scope>) -> Result<(SourceId, Filter)> {
        let is_handle = source
            .strip_prefix('s')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let scopes = match scope {
            Some(scope) => vec![scope],
            None if is_handle => vec![Scope::Project],
            None => vec![Scope::Worktree, Scope::Project],
        };
        // Asked before the search: a job leaves this list only after its output was stored.
        let running = self.jobs.is_some_and(|j| j.is_running(source));
        for scope in scopes {
            let filter = Filter {
                scope,
                source: Some(source.to_owned()),
                only: Vec::new(),
            };
            if let Some(id) = store.find_source(self.ctx, &filter)? {
                return Ok((id, filter));
            }
        }
        let shown = crate::text::line(source, LABEL_MAX);
        if running {
            return Err(Error::new(
                Code::NotFound,
                format!("{shown} is still running. Its output can be read when the job ends"),
            ));
        }
        let list = self.next("ctx_search", &json!({ "queries": [], "sort": "timeline" }));
        Err(Error::new(
            Code::NotFound,
            format!("no stored text is called `{shown}`. List what is stored: {list}"),
        ))
    }
}

fn usage(tool: &str, produced: u64, returned: u64) -> Vec<Usage> {
    vec![Usage {
        tool: tool.to_owned(),
        produced,
        returned,
    }]
}

/// Run one tool. Never fails: an error becomes a reply with one line.
pub fn run(call: &Call<'_>, name: &str, args: &Value) -> ToolReply {
    let Some(name) = TOOLS.into_iter().find(|t| *t == name) else {
        let e = Error::new(
            Code::UnknownTool,
            format!(
                "no tool `{}`. Tools: {}",
                crate::text::line(name, 80),
                TOOLS.join(", ")
            ),
        );
        return ToolReply::error(&e);
    };
    let result = call.check_cancel().and_then(|()| {
        let args = Args::new(name, args)?;
        match name {
            "ctx_execute" => execute::run(call, &args),
            "ctx_batch" => batch::run(call, &args),
            "ctx_index" => index::run(call, &args),
            "ctx_search" => search::run(call, &args),
            "ctx_resume" => resume::run(call, &args),
            "ctx_stats" => admin::stats(call),
            "ctx_doctor" => Ok(admin::doctor(call)),
            "ctx_upgrade" => admin::upgrade(call, &args),
            _ => admin::purge(call, &args),
        }
    });
    match result {
        Ok(reply) => {
            if matches!(name, "ctx_search" | "ctx_resume") {
                // These store nothing else. All they return stays in the context, so nothing counts as saved.
                let batch = WriteBatch {
                    usage: usage(name, reply.len(), reply.len()),
                    ..WriteBatch::default()
                };
                let _ = call.store().and_then(|s| s.commit(call.ctx, batch));
            }
            reply
        }
        Err(e) => ToolReply::error(&Error::new(e.code, call.redact(e.message()))),
    }
}

/// The reply when the project is not known. Doctor still answers (MC-9).
pub fn without_project(name: &str, error: &Error) -> ToolReply {
    if name == "ctx_doctor" {
        admin::doctor_without_project(error)
    } else {
        ToolReply::error(error)
    }
}

/// Tools that write text, whose index may still be due after the reply.
pub fn stores_text(name: &str) -> bool {
    matches!(name, "ctx_execute" | "ctx_batch" | "ctx_index")
}

/// Tools that make no sense when the worktree was deleted (EX-9).
pub fn needs_worktree(name: &str) -> bool {
    stores_text(name)
}
