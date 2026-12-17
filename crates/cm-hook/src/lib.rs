//! One hook event from stdin to reply: decode, gate, redact, policy, store, encode.

use cm_core::Result;
use cm_core::adapter::Env;
use cm_core::event::{HookEffects, HookEvent, HostReply};
use cm_core::services::Services;

/// Never fails. Any internal problem gives the agent's "continue" reply (HK-1).
pub fn run(_services: &Services, _env: &Env, _stdin: &[u8], _now_ms: i64) -> HostReply {
    HostReply::default()
}

/// The pipeline on a decoded event. The bridge uses it for agents that run in process.
pub fn handle(_services: &Services, _env: &Env, _event: &HookEvent, _now_ms: i64) -> Result<HookEffects> {
    Ok(HookEffects::default())
}
