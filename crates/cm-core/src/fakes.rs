//! In-memory implementations of the traits, for tests of other crates. Simple on purpose: search is by substring,
//! the policy allows everything unless told otherwise, and nothing is executed.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::agent::AgentProfile;
use crate::consts::{CHUNK_MAX, SNIPPET_MAX};
use crate::context::{CancelToken, RequestCtx, SessionId};
use crate::error::{Code, Error, Result};
use crate::event::{Route, ToolCall, ToolOutcome};
use crate::exec::{
    ApprovedExec, ExecOutcome, ExecRequest, ExitKind, Grant, Language, Runner, SandboxStatus, Tier,
};
use crate::fetch::{Fetched, Fetcher};
use crate::ops::{Check, Ops, OpsReport};
use crate::policy::{
    Decided, Gate, GateVerdict, PolicyEngine, PolicyStatus, PostContext, PostDecision, PreDecision, Redacted,
    Weights,
};
use crate::project::Project;
use crate::store::{
    Committed, Cursor, Event, EventKind, Filter, Health, Hit, NewSource, Purge, Purged, Scope, SearchPage,
    SourceId, Store, StoredRecording, StoredSource, Stores, TextPage, TimelineRow, Usage, UsageReport,
    UsageRow, WriteBatch,
};
use crate::text::{first_line, prefix};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Row {
    id: i64,
    active: bool,
    session: SessionId,
    worktree: PathBuf,
    at_ms: i64,
    new: NewSource,
}

#[derive(Default)]
struct State {
    next_source: i64,
    next_event: i64,
    sources: Vec<Row>,
    events: Vec<Event>,
    usage: Vec<(RequestCtx, Usage)>,
    recordings: Vec<StoredRecording>,
    pending: BTreeSet<SessionId>,
    compacted: BTreeSet<SessionId>,
    recalled: BTreeMap<SessionId, Vec<i64>>,
}

/// A [`Store`] in memory.
#[derive(Default)]
pub struct MemStore(Mutex<State>);

fn in_scope(ctx: &RequestCtx, scope: Scope, session: &SessionId, worktree: &Path) -> bool {
    match scope {
        Scope::Session => *session == ctx.session,
        Scope::Worktree => worktree == ctx.project.worktree,
        Scope::Project => true,
    }
}

fn selected(ctx: &RequestCtx, filter: &Filter, row: &Row) -> bool {
    let handle = format!("s{}", row.id);
    let by_name = filter
        .source
        .as_ref()
        .is_none_or(|s| *s == handle || (row.active && *s == row.new.label));
    let by_id = filter.only.is_empty() || filter.only.contains(&SourceId(row.id));
    let visible = row.active || filter.source.as_deref() == Some(&handle) || !filter.only.is_empty();
    by_name && by_id && visible && in_scope(ctx, filter.scope, &row.session, &row.worktree)
}

impl Store for MemStore {
    fn commit(&self, ctx: &RequestCtx, batch: WriteBatch) -> Result<Committed> {
        let mut s = lock(&self.0);
        let mut out = Committed::default();
        for mut new in batch.sources {
            if matches!(new.label.as_str(), "decision" | "prompt") {
                new.label.push_str(" (user)");
            }
            let unchanged = s.sources.iter().any(|r| r.new.text == new.text);
            if new.replace_label {
                let old = s.sources.iter_mut().filter(|r| r.new.label == new.label);
                old.filter(|r| r.worktree == ctx.project.worktree)
                    .for_each(|r| r.active = false);
            }
            s.next_source += 1;
            let id = s.next_source;
            out.sources.push(StoredSource {
                id: SourceId(id),
                label: new.label.clone(),
                bytes: new.text.len() as u64,
                chunks: new.text.len().div_ceil(CHUNK_MAX) as u64,
                pending: false,
                unchanged,
            });
            s.sources.push(Row {
                id,
                active: true,
                session: ctx.session.clone(),
                worktree: ctx.project.worktree.clone(),
                at_ms: ctx.now_ms,
                new,
            });
        }
        for new in batch.events {
            s.next_event += 1;
            let seq = s.next_event;
            let prompts = s
                .events
                .iter()
                .filter(|e| e.session == ctx.session && e.kind == EventKind::Prompt)
                .count();
            let turn = i64::try_from(prompts).unwrap_or(0) + i64::from(new.kind == EventKind::Prompt);
            out.events.push(seq);
            s.events.push(Event {
                seq,
                session: ctx.session.clone(),
                worktree: ctx.project.worktree.display().to_string(),
                agent: ctx.agent,
                turn,
                at_ms: ctx.now_ms,
                kind: new.kind,
                key: new.key,
                body: new.body,
                ok: new.ok,
                exit_code: new.exit_code,
                tool: new.tool,
            });
        }
        let seen = ctx.call_id.is_some()
            && s.usage
                .iter()
                .any(|(c, _)| c.call_id == ctx.call_id && c.session == ctx.session);
        if !seen {
            s.usage.extend(batch.usage.into_iter().map(|u| (ctx.clone(), u)));
        }
        for recording in batch.recordings {
            let id = i64::try_from(s.recordings.len()).unwrap_or(0) + 1;
            s.recordings.push(StoredRecording {
                id,
                at_ms: ctx.now_ms,
                session: ctx.session.clone(),
                agent: ctx.agent,
                recording,
            });
        }
        if batch.set_compaction_pending {
            s.pending.insert(ctx.session.clone());
        }
        if batch.set_compaction_pending || batch.set_compacted {
            s.compacted.insert(ctx.session.clone());
            s.recalled.remove(&ctx.session);
        }
        s.recalled
            .entry(ctx.session.clone())
            .or_default()
            .extend(batch.recalled);
        Ok(out)
    }

    fn index_pending(&self, _max_bytes: u64) -> Result<u64> {
        Ok(0)
    }

    fn search(
        &self,
        ctx: &RequestCtx,
        query: &str,
        filter: &Filter,
        offset: u64,
        limit: usize,
    ) -> Result<SearchPage> {
        let s = lock(&self.0);
        let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        let rows: Vec<_> = s
            .sources
            .iter()
            .rev()
            .filter(|r| selected(ctx, filter, r))
            .collect();
        let all: Vec<_> = rows
            .iter()
            .filter(|r| {
                let text = r.new.text.to_lowercase();
                words.iter().any(|w| text.contains(w))
            })
            .collect();
        let skip = usize::try_from(offset).unwrap_or(usize::MAX);
        let hits = all.iter().skip(skip).take(limit).map(|r| Hit {
            chunk: r.id,
            source: Some(SourceId(r.id)),
            label: r.new.label.clone(),
            title: prefix(first_line(&r.new.text), 80).to_owned(),
            snippet: prefix(&r.new.text, SNIPPET_MAX).to_owned(),
            session: r.session.clone(),
            at_ms: r.at_ms,
            offset: 0,
        });
        Ok(SearchPage {
            hits: hits.collect(),
            more: all.len() > skip.saturating_add(limit),
            searched: rows.len() as u64,
            corrected: Vec::new(),
        })
    }

    fn excerpt(&self, sources: &[SourceId], query: &str, budget: usize) -> Result<String> {
        let s = lock(&self.0);
        let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        let mut out = String::new();
        for row in s.sources.iter().filter(|r| sources.contains(&SourceId(r.id))) {
            for line in row.new.text.lines() {
                let wanted = words.is_empty() || words.iter().any(|w| line.to_lowercase().contains(w));
                if wanted && out.len() + line.len() < budget {
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
        Ok(out)
    }

    fn find_source(&self, ctx: &RequestCtx, filter: &Filter) -> Result<Option<SourceId>> {
        let s = lock(&self.0);
        Ok(s.sources
            .iter()
            .rev()
            .find(|r| selected(ctx, filter, r))
            .map(|r| SourceId(r.id)))
    }

    fn read(&self, _ctx: &RequestCtx, source: SourceId, offset: u64, max: usize) -> Result<TextPage> {
        let s = lock(&self.0);
        let row = s.sources.iter().find(|r| r.id == source.0);
        let row = row.ok_or_else(|| Error::new(Code::NotFound, format!("no source {source}")))?;
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        let rest = row
            .new
            .text
            .get(start..)
            .ok_or_else(|| Error::invalid("offset is not in the text"))?;
        Ok(TextPage {
            source,
            label: row.new.label.clone(),
            text: prefix(rest, max).to_owned(),
            offset,
            total: row.new.text.len() as u64,
        })
    }

    fn timeline(
        &self,
        ctx: &RequestCtx,
        filter: &Filter,
        after: Option<Cursor>,
        limit: usize,
    ) -> Result<Vec<TimelineRow>> {
        let s = lock(&self.0);
        let sources = s
            .sources
            .iter()
            .filter(|r| selected(ctx, filter, r))
            .map(|r| TimelineRow {
                cursor: Cursor {
                    at_ms: r.at_ms,
                    rank: r.id * 2,
                },
                label: r.new.label.clone(),
                handle: format!("s{}", r.id),
                first_line: first_line(&r.new.text).to_owned(),
            });
        let events = s
            .events
            .iter()
            .filter(|e| filter.source.as_deref().is_none_or(|k| k == e.kind.as_str()))
            .filter(|e| in_scope(ctx, filter.scope, &e.session, Path::new(&e.worktree)))
            .map(|e| TimelineRow {
                cursor: Cursor {
                    at_ms: e.at_ms,
                    rank: e.seq * 2 + 1,
                },
                label: e.kind.as_str().to_owned(),
                handle: format!("#{}", e.seq),
                first_line: first_line(&e.body).to_owned(),
            });
        let mut rows: Vec<_> = sources
            .chain(events)
            .filter(|r| after.is_none_or(|a| r.cursor > a))
            .collect();
        rows.sort_by_key(|r| r.cursor);
        rows.truncate(limit);
        Ok(rows)
    }

    fn event(&self, seq: i64) -> Result<Option<Event>> {
        Ok(lock(&self.0).events.iter().find(|e| e.seq == seq).cloned())
    }

    fn session_events(&self, session: &SessionId) -> Result<Vec<Event>> {
        Ok(lock(&self.0)
            .events
            .iter()
            .filter(|e| e.session == *session)
            .cloned()
            .collect())
    }

    fn search_events(
        &self,
        ctx: &RequestCtx,
        query: &str,
        scope: Scope,
        kinds: &[EventKind],
        limit: usize,
    ) -> Result<Vec<Event>> {
        let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        let s = lock(&self.0);
        let found = s.events.iter().rev().filter(|e| {
            let body = e.body.to_lowercase();
            (kinds.is_empty() || kinds.contains(&e.kind))
                && in_scope(ctx, scope, &e.session, Path::new(&e.worktree))
                && words.iter().any(|w| body.contains(w))
        });
        Ok(found.take(limit).cloned().collect())
    }

    fn take_compaction_pending(&self, session: &SessionId) -> Result<bool> {
        Ok(lock(&self.0).pending.remove(session))
    }

    fn recall_state(&self, session: &SessionId) -> Result<(bool, Vec<i64>)> {
        let s = lock(&self.0);
        Ok((
            s.compacted.contains(session),
            s.recalled.get(session).cloned().unwrap_or_default(),
        ))
    }

    fn lost_bet(&self, _session: &SessionId, _key: &str) -> Result<bool> {
        Ok(false)
    }

    fn purge(&self, ctx: &RequestCtx, what: Purge) -> Result<Purged> {
        let mut s = lock(&self.0);
        let before = (s.sources.len(), s.events.len());
        match what {
            Purge::Session => {
                s.sources.retain(|r| r.session != ctx.session);
                s.events.retain(|e| e.session != ctx.session);
            }
            Purge::Source(id) => s.sources.retain(|r| r.id != id.0),
            Purge::Project => {
                s.sources.clear();
                s.events.clear();
            }
        }
        Ok(Purged {
            sources: (before.0 - s.sources.len()) as u64,
            events: (before.1 - s.events.len()) as u64,
            recordings: 0,
        })
    }

    fn usage(&self, ctx: &RequestCtx) -> Result<UsageReport> {
        let s = lock(&self.0);
        let rows = |only_session: bool| {
            let mut sums: BTreeMap<(String, String), UsageRow> = BTreeMap::new();
            for (c, u) in s
                .usage
                .iter()
                .filter(|(c, _)| !only_session || c.session == ctx.session)
            {
                let row = sums
                    .entry((c.agent.to_string(), u.tool.clone()))
                    .or_insert_with(|| UsageRow {
                        agent: c.agent.to_string(),
                        tool: u.tool.clone(),
                        ..UsageRow::default()
                    });
                row.calls += 1;
                row.produced += u.produced;
                row.returned += u.returned;
            }
            sums.into_values().collect::<Vec<_>>()
        };
        Ok(UsageReport {
            session: rows(true),
            project: rows(false),
            all_projects: rows(false),
        })
    }

    fn health(&self, _deep: bool) -> Result<Health> {
        let s = lock(&self.0);
        Ok(Health {
            sources: s.sources.len() as u64,
            events: s.events.len() as u64,
            ..Health::default()
        })
    }

    fn recordings(&self, limit: usize) -> Result<Vec<StoredRecording>> {
        Ok(lock(&self.0)
            .recordings
            .iter()
            .rev()
            .take(limit)
            .cloned()
            .collect())
    }

    fn close(&self) {}
}

/// One [`MemStore`] per project key.
#[derive(Default)]
pub struct MemStores(Mutex<BTreeMap<String, Arc<MemStore>>>);

impl MemStores {
    pub fn get(&self, project: &Project) -> Arc<MemStore> {
        Arc::clone(lock(&self.0).entry(project.key.clone()).or_default())
    }
}

impl Stores for MemStores {
    fn open(&self, project: &Project) -> Result<Arc<dyn Store>> {
        Ok(self.get(project))
    }
}

/// A policy with fixed answers. Redacts the word `SECRET`.
#[derive(Debug, Clone)]
pub struct FakePolicy {
    pub gate: GateVerdict,
    pub pre: PreDecision,
    pub post: PostDecision,
}

impl Default for FakePolicy {
    fn default() -> Self {
        Self {
            gate: GateVerdict::Pass,
            pre: PreDecision::Allow,
            post: PostDecision::Keep,
        }
    }
}

impl Gate for FakePolicy {
    fn check_call(&self, _ctx: &RequestCtx, _call: &ToolCall) -> Result<GateVerdict> {
        Ok(self.gate.clone())
    }

    fn approve_exec(&self, _ctx: &RequestCtx, request: ExecRequest) -> Decided<Result<ApprovedExec>> {
        Decided::unrecorded(match &self.gate {
            GateVerdict::Pass => {
                let grant = Grant {
                    network: request.network,
                    write: request.write,
                };
                Ok(ApprovedExec::from_gate(request, grant))
            }
            GateVerdict::Deny { reason } | GateVerdict::Ask { reason } => {
                Err(Error::new(Code::Denied, reason))
            }
        })
    }

    fn redact(&self, text: &str) -> Redacted {
        Redacted {
            text: text.replace("SECRET", "[redacted:test]"),
            hits: text.matches("SECRET").count(),
        }
    }
}

impl PolicyEngine for FakePolicy {
    fn pre_tool(
        &self,
        _ctx: &RequestCtx,
        _agent: &AgentProfile,
        _route: Route,
        _call: &ToolCall,
    ) -> Decided<PreDecision> {
        Decided {
            value: self.pre.clone(),
            recording: None,
        }
    }

    fn post_tool(
        &self,
        _ctx: &RequestCtx,
        _agent: &AgentProfile,
        _call: &ToolCall,
        _result: &ToolOutcome,
        _post: PostContext,
    ) -> Decided<PostDecision> {
        Decided {
            value: self.post.clone(),
            recording: None,
        }
    }

    fn weights(&self) -> Weights {
        Weights::default()
    }

    fn status(&self) -> PolicyStatus {
        PolicyStatus {
            active: "default".to_owned(),
            problem: None,
        }
    }
}

/// Returns queued outcomes in order and remembers the requests. With an empty queue it echoes the code.
#[derive(Default)]
pub struct FakeRunner {
    pub outcomes: Mutex<VecDeque<ExecOutcome>>,
    pub seen: Mutex<Vec<ApprovedExec>>,
}

impl FakeRunner {
    pub fn outcome(code: i32, stdout: &str, stderr: &str) -> ExecOutcome {
        ExecOutcome {
            exit: ExitKind::Code(code),
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
            tier: Tier::Bwrap,
            grant: Grant::default(),
            elapsed: Duration::from_millis(1),
            notes: Vec::new(),
        }
    }

    pub fn push(&self, outcome: ExecOutcome) {
        lock(&self.outcomes).push_back(outcome);
    }
}

impl Runner for FakeRunner {
    fn run(&self, _ctx: &RequestCtx, exec: &ApprovedExec, cancel: &CancelToken) -> Result<ExecOutcome> {
        lock(&self.seen).push(exec.clone());
        let mut outcome = lock(&self.outcomes)
            .pop_front()
            .unwrap_or_else(|| Self::outcome(0, &format!("{}\n", exec.request().code), ""));
        if cancel.is_cancelled() {
            outcome.exit = ExitKind::Cancelled;
        }
        Ok(outcome)
    }

    fn probe(&self, _ctx: &RequestCtx) -> SandboxStatus {
        SandboxStatus {
            tier: Some(Tier::Bwrap),
            details: BTreeMap::new(),
            problem: None,
        }
    }

    fn runtime(&self, _language: Language) -> Option<PathBuf> {
        Some(PathBuf::from("/usr/bin/true"))
    }
}

/// Serves fixed pages by URL.
#[derive(Default)]
pub struct FakeFetcher(pub BTreeMap<String, Fetched>);

impl Fetcher for FakeFetcher {
    fn fetch(&self, url: &str, _cancel: &CancelToken) -> Result<Fetched> {
        self.0
            .get(url)
            .cloned()
            .ok_or_else(|| Error::new(Code::Fetch, format!("{url} answered 404")))
    }
}

#[derive(Default)]
pub struct FakeOps(pub Vec<Check>);

impl Ops for FakeOps {
    fn doctor(&self, _ctx: &RequestCtx) -> Vec<Check> {
        self.0.clone()
    }

    fn upgrade(&self, _ctx: &RequestCtx) -> Result<OpsReport> {
        Ok(OpsReport {
            changes: Vec::new(),
            notes: Vec::new(),
            restart_needed: false,
            stop_server: false,
        })
    }

    fn uninstall(&self, _ctx: &RequestCtx, _delete_data: bool) -> Result<OpsReport> {
        Ok(OpsReport {
            changes: Vec::new(),
            notes: Vec::new(),
            restart_needed: true,
            stop_server: true,
        })
    }
}

/// A project in a temporary place that has no git directory.
pub fn project(dir: &Path) -> Result<Project> {
    Project::resolve(dir, &dir.join(".cm-home"))
}
