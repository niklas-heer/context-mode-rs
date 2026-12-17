//! The text of `ctx_stats` (ST-1).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use cm_core::store::{UsageReport, UsageRow};
use cm_core::text::group_digits;

/// More rows of one table are added up in a last row.
const ROWS_MAX: usize = 20;

#[derive(Default, Clone, Copy)]
struct Sum {
    calls: u64,
    produced: u64,
    returned: u64,
}

impl Sum {
    const fn add(self, calls: u64, produced: u64, returned: u64) -> Self {
        Self {
            calls: self.calls.saturating_add(calls),
            produced: self.produced.saturating_add(produced),
            returned: self.returned.saturating_add(returned),
        }
    }

    const fn plus(self, other: Self) -> Self {
        self.add(other.calls, other.produced, other.returned)
    }

    /// Negative when the replies were larger than the output itself.
    fn kept_out(self) -> i128 {
        i128::from(self.produced) - i128::from(self.returned)
    }

    fn cells(self) -> String {
        let kept = self.kept_out();
        let sign = if kept < 0 { "-" } else { "" };
        let kept = u64::try_from(kept.unsigned_abs()).unwrap_or(u64::MAX);
        format!(
            "{} | {} | {} | {sign}{}",
            group_digits(self.calls),
            group_digits(self.produced),
            group_digits(self.returned),
            group_digits(kept)
        )
    }
}

/// Bytes produced, returned and kept out of the context, per session, project and all projects.
pub fn stats_report(report: &UsageReport) -> String {
    let mut out = "Bytes of tool output. Kept out = produced - returned.\n".to_owned();
    for (title, rows) in [
        ("This session", &report.session),
        ("This project", &report.project),
        ("All projects", &report.all_projects),
    ] {
        table(&mut out, title, rows);
    }
    out
}

fn table(out: &mut String, title: &str, rows: &[UsageRow]) {
    let mut sums: BTreeMap<(&str, &str), Sum> = BTreeMap::new();
    for row in rows {
        let sum = sums.entry((&row.agent, &row.tool)).or_default();
        *sum = sum.add(row.calls, row.produced, row.returned);
    }
    let total = sums.values().fold(Sum::default(), |all, sum| all.plus(*sum));
    let mut sums: Vec<_> = sums.into_iter().collect();
    sums.sort_by_key(|(_, sum)| std::cmp::Reverse(sum.kept_out()));
    let rest = sums.split_off(sums.len().min(ROWS_MAX));

    let _ = write!(
        out,
        "\n{title}\n| Agent | Tool | Calls | Produced | Returned | Kept out |\n| --- | --- | ---: | ---: | ---: | ---: |\n"
    );
    for ((agent, tool), sum) in &sums {
        let _ = writeln!(out, "| {} | {} | {} |", cell(agent), cell(tool), sum.cells());
    }
    if !rest.is_empty() {
        let sum = rest.iter().fold(Sum::default(), |all, (_, sum)| all.plus(*sum));
        let _ = writeln!(out, "| other | {} more | {} |", rest.len(), sum.cells());
    }
    let _ = writeln!(out, "| all | all | {} |", total.cells());
}

fn cell(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.join(" ").replace('|', "\\|")
}
