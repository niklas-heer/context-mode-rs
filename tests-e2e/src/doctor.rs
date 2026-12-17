//! Reads the table of `ctx_doctor`. It is also our check of the database, so the suite needs no SQLite.

use serde_json::json;

use crate::mcp::Mcp;
use crate::world::World;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub status: Status,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub rows: Vec<Row>,
    pub text: String,
}

impl Report {
    pub fn parse(text: &str) -> Self {
        let rows = text
            .lines()
            .filter_map(|line| {
                let status = line
                    .split(|c: char| !c.is_ascii_alphabetic())
                    .find_map(|w| match w {
                        "PASS" => Some(Status::Pass),
                        "WARN" => Some(Status::Warn),
                        "FAIL" => Some(Status::Fail),
                        _ => None,
                    })?;
                Some(Row {
                    status,
                    text: line.to_owned(),
                })
            })
            .collect();
        Self {
            rows,
            text: text.to_owned(),
        }
    }

    /// The first row that has all `words`, ignoring case.
    #[track_caller]
    pub fn row(&self, words: &[&str]) -> &Row {
        self.find(words)
            .unwrap_or_else(|| panic!("no row about {words:?} in:\n{}", self.text))
    }

    pub fn find(&self, words: &[&str]) -> Option<&Row> {
        self.rows.iter().find(|r| {
            let text = r.text.to_lowercase();
            words.iter().all(|w| text.contains(&w.to_lowercase()))
        })
    }

    pub fn count(&self, status: Status) -> usize {
        self.rows.iter().filter(|r| r.status == status).count()
    }
}

#[track_caller]
pub fn report(server: &mut Mcp) -> Report {
    Report::parse(&server.call("ctx_doctor", json!({})).ok().text())
}

/// `PRAGMA integrity_check` through the doctor of a new server.
#[track_caller]
pub fn assert_intact(world: &World) {
    let report = report(&mut Mcp::start(world, "claude-code"));
    assert_eq!(report.row(&["integrity"]).status, Status::Pass, "{}", report.text);
}
