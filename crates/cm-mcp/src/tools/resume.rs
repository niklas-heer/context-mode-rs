//! `ctx_resume`: the state block, or one journal row in full (RE-1).

use cm_core::consts::STATE_BUDGET;
use cm_core::error::Code;
use cm_core::store::EventKind;
use cm_core::text::prefix;
use cm_core::{Error, Result, SessionId};
use serde_json::json;

use super::search::{PAGE, with_page};
use super::{Call, LABEL_MAX};
use crate::ToolReply;
use crate::args::Args;
use crate::text::{line, push_line};

pub fn run(call: &Call<'_>, args: &Args<'_>) -> Result<ToolReply> {
    let named = args.filled("session")?.map(SessionId::new);
    let offset = args.number("offset")?.unwrap_or(0);
    let Some(seq) = args.number("seq")? else {
        if offset > 0 {
            return Err(Error::invalid("`offset` needs `seq`"));
        }
        return state(call, &named.unwrap_or_else(|| call.ctx.session.clone()));
    };
    row(call, seq, offset, named.as_ref())
}

fn state(call: &Call<'_>, session: &SessionId) -> Result<ToolReply> {
    if !session.is_known() {
        return Err(Error::invalid(
            "the agent did not tell us its session id. Send `session`",
        ));
    }
    let events = call.store()?.session_events(session)?;
    let weights = call.services.policy.weights();
    let block = cm_session::state_block(&events, &weights, &call.tool("ctx_resume"), STATE_BUDGET);
    Ok(ToolReply::text(if block.is_empty() {
        format!("Nothing is recorded for session {session}.")
    } else {
        block
    }))
}

fn row(call: &Call<'_>, seq: u64, offset: u64, session: Option<&SessionId>) -> Result<ToolReply> {
    let found = i64::try_from(seq).ok().map(|seq| call.store()?.event(seq));
    let event = found
        .transpose()?
        .flatten()
        .filter(|e| e.kind != EventKind::Question && session.is_none_or(|s| e.session == *s))
        .ok_or_else(|| Error::new(Code::NotFound, format!("no journal row #{seq}")))?;
    let body = &event.body;
    let rest = usize::try_from(offset)
        .ok()
        .and_then(|at| body.get(at..))
        .ok_or_else(|| {
            Error::invalid(format!(
                "`offset` {offset} is not a position in row #{seq}, which has {} bytes. Use the offset of a `More:` \
                 line",
                body.len()
            ))
        })?;
    let page = prefix(rest, PAGE);
    let end = body.len() - rest.len() + page.len();
    let exit = event
        .exit_code
        .map_or_else(String::new, |c| format!(" · exit {c}"));
    let mut header = String::new();
    push_line(
        &mut header,
        &format!(
            "#{seq} {} · {}{exit} · bytes {offset} to {end} of {}",
            event.kind.as_str(),
            line(&event.key, LABEL_MAX),
            body.len()
        ),
    );
    if end < body.len() {
        let next = call.next("ctx_resume", &json!({ "seq": seq, "offset": end }));
        push_line(&mut header, &format!("More: {next}"));
    }
    Ok(with_page(&header, page.to_owned()))
}
