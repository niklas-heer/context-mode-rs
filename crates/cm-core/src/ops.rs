//! Doctor, upgrade and uninstall, as the MCP tools see them.

use serde::Serialize;

use crate::context::RequestCtx;
use crate::error::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Status {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    /// Stable id, such as `sandbox` or `hook-registered`.
    pub id: &'static str,
    pub status: Status,
    pub detail: String,
    /// One line. Required for `Fail`.
    pub fix: Option<String>,
}

impl Check {
    pub fn pass(id: &'static str, detail: impl Into<String>) -> Self {
        Self {
            id,
            status: Status::Pass,
            detail: detail.into(),
            fix: None,
        }
    }

    pub fn warn(id: &'static str, detail: impl Into<String>) -> Self {
        Self {
            id,
            status: Status::Warn,
            detail: detail.into(),
            fix: None,
        }
    }

    pub fn fail(id: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            id,
            status: Status::Fail,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub target: String,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpsReport {
    pub changes: Vec<Change>,
    pub notes: Vec<String>,
    pub restart_needed: bool,
    /// The server must answer, then exit and release its owner file.
    pub stop_server: bool,
}

pub trait Ops: Send + Sync {
    /// Never fails: a problem is a row.
    fn doctor(&self, ctx: &RequestCtx) -> Vec<Check>;
    fn upgrade(&self, ctx: &RequestCtx) -> Result<OpsReport>;
    fn uninstall(&self, ctx: &RequestCtx, delete_data: bool) -> Result<OpsReport>;
}
