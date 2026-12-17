//! The stats report (ST-1, ST-3).

use cm_core::store::{UsageReport, UsageRow};
use cm_session::stats_report;

fn row(agent: &str, tool: &str, calls: u64, produced: u64, returned: u64) -> UsageRow {
    UsageRow {
        agent: agent.to_owned(),
        tool: tool.to_owned(),
        calls,
        produced,
        returned,
    }
}

const HEAD: &str =
    "| Agent | Tool | Calls | Produced | Returned | Kept out |\n| --- | --- | ---: | ---: | ---: | ---: |\n";

#[test]
fn st1_per_scope_agent_and_tool() {
    let report = UsageReport {
        session: vec![
            row("claude-code", "Read", 2, 10_000, 500),
            row("claude-code", "Bash", 1, 90_000, 1_000),
        ],
        project: vec![row("codex", "ctx_search", 3, 100, 1_100)],
        all_projects: vec![row("codex", "a|b", 1, 5, 5), row("codex", "a|b", 2, 10, 5)],
    };
    assert_eq!(
        stats_report(&report),
        format!(
            "Bytes of tool output. Kept out = produced - returned.\n\
             \nThis session\n{HEAD}\
             | claude-code | Bash | 1 | 90,000 | 1,000 | 89,000 |\n\
             | claude-code | Read | 2 | 10,000 | 500 | 9,500 |\n\
             | all | all | 3 | 100,000 | 1,500 | 98,500 |\n\
             \nThis project\n{HEAD}\
             | codex | ctx_search | 3 | 100 | 1,100 | -1,000 |\n\
             | all | all | 3 | 100 | 1,100 | -1,000 |\n\
             \nAll projects\n{HEAD}\
             | codex | a\\|b | 3 | 15 | 10 | 5 |\n\
             | all | all | 3 | 15 | 10 | 5 |\n"
        )
    );
}

#[test]
fn st3_no_calls_yet() {
    let text = stats_report(&UsageReport::default());
    assert_eq!(text.matches("| all | all | 0 | 0 | 0 | 0 |").count(), 3, "{text}");
}

#[test]
fn st1_many_tools_stay_compact_and_the_sums_stay_right() {
    let rows: Vec<_> = (0..500)
        .map(|i| {
            row(
                "claude-code",
                &format!("mcp__server__tool_{i:03}"),
                1,
                1_000 + i,
                10,
            )
        })
        .collect();
    let report = UsageReport {
        session: rows.clone(),
        project: rows.clone(),
        all_projects: rows,
    };
    let text = stats_report(&report);
    assert!(text.len() < 8_192, "{}", text.len());
    assert!(
        text.contains("| other | 480 more | 480 | 594,960 | 4,800 | 590,160 |"),
        "{text}"
    );
    assert!(
        text.contains("| all | all | 500 | 624,750 | 5,000 | 619,750 |"),
        "{text}"
    );
    for word in ["time", "$", "cost", "token", "minute"] {
        assert!(!text.contains(word), "{word}");
    }
}

#[test]
fn st1_extreme_numbers_do_not_overflow() {
    let rows = vec![
        row("a", "x", u64::MAX, u64::MAX, 0),
        row("a", "y", 1, 0, u64::MAX),
    ];
    stats_report(&UsageReport {
        session: rows,
        ..UsageReport::default()
    });
}
