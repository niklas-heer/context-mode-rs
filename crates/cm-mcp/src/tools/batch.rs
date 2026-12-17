//! `ctx_batch`: several shell commands, then answers from their output (BA-1 to BA-3).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use cm_core::consts::{BATCH_CONCURRENCY, EXEC_TIMEOUT_MS, OUTPUT_CAP, SEARCH_HITS, SNIPPET_MAX};
use cm_core::error::Code;
use cm_core::exec::{ExecRequest, Language};
use cm_core::store::{Filter, Scope, SourceId, Store, WriteBatch};
use cm_core::text::prefix;
use cm_core::{Error, RequestCtx, Result};
use serde_json::json;

use super::execute::{Finished, label};
use super::search::{Hits, check_queries};
use super::{Call, LABEL_MAX, usage};
use crate::ToolReply;
use crate::args::Args;
use crate::catalog::{MAX_COMMANDS, MAX_QUERIES};
use crate::text::{code_line, line, push_line};

const TOOL: &str = "ctx_batch";
/// Longest remark of one command in the footer. With 32 commands the footer stays under half of a reply.
const REMARK_MAX: usize = 160;

struct Grants {
    network: bool,
    write: bool,
}

pub fn run(call: &Call<'_>, args: &Args<'_>) -> Result<ToolReply> {
    let commands = args.list("commands", MAX_COMMANDS)?;
    if commands.is_empty() || commands.iter().any(|c| c.trim().is_empty()) {
        return Err(Error::invalid(
            "`commands` needs at least one command, and none may be empty",
        ));
    }
    let queries = args.list("queries", MAX_QUERIES)?;
    check_queries(&queries)?;
    if queries.iter().any(|q| q.trim().is_empty()) {
        return Err(Error::invalid(
            "a query is empty. Say what you want to find in the output",
        ));
    }
    let grants = Grants {
        network: args.flag("network")?,
        write: args.flag("write")?,
    };

    let mut results = run_all(call, &commands, &grants);
    call.check_cancel()?;

    let produced: usize = results.iter().flatten().map(|f| f.bytes).sum();
    let mut batch = WriteBatch::default();
    // Position of each command's source in the batch.
    let mut places = Vec::new();
    for (command, result) in commands.iter().zip(&mut results) {
        if let Ok(done) = result {
            batch.events.extend(done.event(TOOL, &call.redact(command)));
            batch.recordings.append(&mut done.recordings);
        }
        let text = result.as_ref().ok().filter(|f| !f.text.trim().is_empty());
        places.push(text.map(|f| {
            batch
                .sources
                .push(f.source(label(call, TOOL, None, command), call.redact(command)));
            batch.sources.len() - 1
        }));
    }
    if let [Err(first), rest @ ..] = results.as_slice()
        && rest.iter().all(|r| r.as_ref().is_err_and(|e| e == first))
    {
        return Err(first.clone());
    }
    let widest = footer(
        call,
        &commands,
        &results,
        &vec![Some(SourceId(0)); commands.len()],
    );
    // What the answers will take is known only after the output is stored. This is the most it can be, and
    // statistics must not claim more than was saved.
    let answers = queries.len() * SEARCH_HITS * (SNIPPET_MAX + 2 * LABEL_MAX);
    let returned = (widest.len() + answers.min(produced)).min(OUTPUT_CAP);
    batch.usage = usage(TOOL, produced as u64, returned as u64);

    let stored = call
        .store()
        .and_then(|store| store.commit(call.ctx, batch).map(|done| (store, done)));
    let mut reply = match stored {
        Ok((store, done)) => {
            let ids: Vec<_> = places
                .iter()
                .map(|place| done.sources.get((*place)?).map(|s| s.id))
                .collect();
            let footer = footer(call, &commands, &results, &ids);
            let only: Vec<_> = ids.into_iter().flatten().collect();
            let mut out = answer(call, store.as_ref(), &queries, &only, OUTPUT_CAP - footer.len())?;
            push_line(&mut out, &footer);
            ToolReply::text(out)
        }
        Err(e) => unstored(&commands, &results, &widest, &e),
    };
    reply.is_error |= results.iter().all(Result::is_err);
    Ok(reply)
}

/// Results in the order of the commands. One deadline covers all of them.
fn run_all(call: &Call<'_>, commands: &[&str], grants: &Grants) -> Vec<Result<Finished>> {
    let deadline = Instant::now() + Duration::from_millis(EXEC_TIMEOUT_MS);
    let ctx = RequestCtx {
        deadline: Some(deadline),
        ..call.ctx.clone()
    };
    let call = Call { ctx: &ctx, ..*call };
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(commands.len()));
    std::thread::scope(|scope| {
        for _ in 0..commands.len().min(BATCH_CONCURRENCY) {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(command) = commands.get(at) else {
                        return;
                    };
                    let result = run_one(&call, command, grants, deadline);
                    done.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push((at, result));
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(PoisonError::into_inner);
    done.sort_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, result)| result).collect()
}

fn run_one(call: &Call<'_>, command: &str, grants: &Grants, deadline: Instant) -> Result<Finished> {
    call.check_cancel()?;
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(Error::new(
            Code::Timeout,
            "not started, because the time of the call was used up",
        ));
    }
    let request = ExecRequest {
        language: Language::Shell,
        code: command.to_owned(),
        file: None,
        source: None,
        timeout: left,
        network: grants.network,
        write: grants.write,
    };
    let (approved, recordings) = super::execute::approve(call, request)?;
    let outcome = call.services.runner.run(call.ctx, &approved, &call.ctx.cancel)?;
    let mut done = Finished::new(call, Language::Shell, command, &outcome);
    done.recordings = recordings;
    Ok(done)
}

/// One line per command: status, size, handle, command (BA-3).
fn footer(
    call: &Call<'_>,
    commands: &[&str],
    results: &[Result<Finished>],
    ids: &[Option<SourceId>],
) -> String {
    let mut out = format!("Commands: {}", commands.len());
    for (at, ((command, result), id)) in commands.iter().zip(results).zip(ids).enumerate() {
        let command = code_line(&call.redact(command), LABEL_MAX / 2);
        let status = match result {
            Ok(done) => done.head.clone(),
            Err(e) => call.label(&e.to_string(), REMARK_MAX),
        };
        let handle = id.map_or_else(String::new, |id| format!(" · {id}"));
        push_line(&mut out, &format!("{}. {status}{handle} · {command}", at + 1));
        for note in result.iter().flat_map(|f| &f.notes).take(1) {
            push_line(&mut out, &format!("   note: {}", line(note, REMARK_MAX)));
        }
    }
    if let Some(id) = ids.iter().flatten().next() {
        push_line(
            &mut out,
            &format!("Read one output in order: {}", call.read_call(*id, 0)),
        );
    }
    out.trim_end().to_owned()
}

/// Passages for each query: first from this call, then from the session. A chunk appears once (BA-2).
fn answer(
    call: &Call<'_>,
    store: &dyn Store,
    queries: &[&str],
    only: &[SourceId],
    budget: usize,
) -> Result<String> {
    let mut out = String::new();
    let mut seen = BTreeSet::new();
    for (at, query) in queries.iter().enumerate() {
        let left = budget.saturating_sub(out.len() + 1);
        let share = left / (queries.len() - at);
        let here = Filter {
            scope: Scope::Project,
            source: None,
            only: only.to_vec(),
        };
        let mut page = if only.is_empty() {
            cm_core::store::SearchPage::default()
        } else {
            store.search(call.ctx, query, &here, 0, SEARCH_HITS)?
        };
        let (scope, place) = if call.ctx.session.is_known() {
            (Scope::Session, "session")
        } else {
            (Scope::Worktree, "worktree")
        };
        let wanted = SEARCH_HITS.saturating_sub(page.hits.len());
        if wanted > 0 {
            let filter = Filter {
                scope,
                ..Filter::default()
            };
            // The scope also holds this call's output, so ask for enough to fill the page without it.
            let more = store.search(call.ctx, query, &filter, 0, SEARCH_HITS)?;
            let known: BTreeSet<_> = page.hits.iter().map(|h| h.chunk).collect();
            page.more |= more.more;
            page.searched += more.searched;
            let fresh = more.hits.into_iter().filter(|h| !known.contains(&h.chunk));
            page.hits.extend(fresh.take(wanted));
        }
        let more = call.next(
            "ctx_search",
            &json!({ "queries": [query], "scope": scope.as_str() }),
        );
        let hits = Hits {
            query,
            page: &page,
            heading: true,
            none: format!("No match in the output of these commands or in this {place}."),
        };
        hits.write(&mut out, &mut seen, share, |_| more.clone());
    }
    Ok(out)
}

/// The commands ran and must not run twice, so the reply shows what fits.
fn unstored(commands: &[&str], results: &[Result<Finished>], footer: &str, e: &Error) -> ToolReply {
    let mut out = format!(
        "{}. The outputs could not be stored, so only their beginnings are shown.\n",
        line(&e.to_string(), 300)
    );
    let share = (OUTPUT_CAP - footer.len()).saturating_sub(out.len() + 1) / commands.len();
    for (at, done) in results.iter().enumerate() {
        if let Ok(done) = done {
            push_line(&mut out, &format!("## {}", at + 1));
            push_line(&mut out, prefix(&done.text, share.saturating_sub(16)));
        }
    }
    push_line(&mut out, footer);
    ToolReply {
        is_error: true,
        ..ToolReply::text(out)
    }
}
