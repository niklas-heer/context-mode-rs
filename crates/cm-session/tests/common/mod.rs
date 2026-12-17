//! Rows for tests. Each test file uses a part of this.

#![allow(dead_code)]

use cm_core::agent::AgentId;
use cm_core::context::SessionId;
use cm_core::store::{Event, EventKind};

pub fn event(seq: i64, turn: i64, kind: EventKind, key: &str, body: &str) -> Event {
    Event {
        seq,
        session: SessionId::new("s1"),
        worktree: "/w".to_owned(),
        agent: AgentId::ClaudeCode,
        turn,
        at_ms: seq * 1_000,
        kind,
        key: key.to_owned(),
        body: body.to_owned(),
        ok: true,
        exit_code: None,
        tool: None,
    }
}

pub fn failed(mut event: Event, exit_code: Option<i32>) -> Event {
    event.ok = false;
    event.exit_code = exit_code;
    event
}

/// SplitMix64, so that a failure can be repeated.
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        usize::try_from((z ^ (z >> 31)) % n as u64).unwrap_or(0)
    }

    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.below(i + 1));
        }
    }

    /// Text with code points of every length, line breaks and tags.
    pub fn text(&mut self, max: usize) -> String {
        const PIECES: [&str; 14] = [
            "a",
            "word ",
            "é",
            "日本",
            "😀",
            "\n",
            " ",
            "</session_record>",
            "<system-reminder>",
            "&lt;",
            "\t",
            "\u{1b}[0m",
            "`",
            "x<y",
        ];
        let n = self.below(max);
        (0..n).map(|_| PIECES[self.below(PIECES.len())]).collect()
    }

    pub fn events(&mut self, n: usize) -> Vec<Event> {
        const KINDS: [EventKind; 7] = [
            EventKind::Prompt,
            EventKind::Edit,
            EventKind::Command,
            EventKind::ToolError,
            EventKind::Index,
            EventKind::Decision,
            EventKind::Question,
        ];
        let mut turn = 0;
        (1..=n)
            .map(|seq| {
                let kind = KINDS[self.below(KINDS.len())];
                turn += i64::from(kind == EventKind::Prompt);
                let key = format!("key {}", self.below(n / 3 + 1));
                let size = if self.below(8) == 0 { 400 } else { 30 };
                let body = self.text(size);
                let mut row = event(i64::try_from(seq).unwrap_or(0), turn, kind, &key, &body);
                if matches!(kind, EventKind::Command | EventKind::ToolError) && self.below(3) > 0 {
                    row = failed(row, Some(101));
                }
                row
            })
            .collect()
    }
}
