//! Samples, percentiles, the table and the JSON form.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::{Value, json};

#[derive(Clone, Default)]
pub struct Sample {
    pub wall_ms: f64,
    pub cpu_ms: f64,
    pub rss_mib: f64,
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Clone)]
struct Key {
    row: usize,
    /// Position in [`STORES`].
    store: usize,
    side: &'static str,
}

/// Stores in the order of the table.
const STORES: [&str; 4] = ["none", "empty", "populated", "contended"];

fn store_index(name: &str) -> usize {
    STORES.iter().position(|s| *s == name).unwrap_or(STORES.len())
}

impl Key {
    fn store_name(&self) -> &'static str {
        STORES.get(self.store).copied().unwrap_or("unknown")
    }
}

pub struct Report {
    /// Row names in the order of the table. Rows that are not named at the start are added at the end.
    rows: Vec<String>,
    cells: BTreeMap<Key, Vec<Sample>>,
    failures: BTreeMap<(usize, &'static str), Vec<String>>,
    pub notes: Vec<String>,
}

/// Nearest-rank percentile of sorted values.
pub fn percentile(sorted: &[f64], percent: usize) -> f64 {
    let rank = (sorted.len() * percent).div_ceil(100).max(1);
    sorted.get(rank - 1).copied().unwrap_or(f64::NAN)
}

fn mean(values: impl ExactSizeIterator<Item = f64>) -> f64 {
    let count = u32::try_from(values.len()).unwrap_or(u32::MAX).max(1);
    values.sum::<f64>() / f64::from(count)
}

struct Summary {
    runs: usize,
    p50: f64,
    p95: f64,
    p99: f64,
    cpu: f64,
    rss: f64,
}

fn summarize(samples: &[Sample]) -> Summary {
    let mut wall: Vec<f64> = samples.iter().map(|s| s.wall_ms).collect();
    wall.sort_by(f64::total_cmp);
    Summary {
        runs: wall.len(),
        p50: percentile(&wall, 50),
        p95: percentile(&wall, 95),
        p99: percentile(&wall, 99),
        cpu: mean(samples.iter().map(|s| s.cpu_ms)),
        rss: samples.iter().map(|s| s.rss_mib).fold(0.0, f64::max),
    }
}

impl Report {
    pub fn new(rows: &[&str]) -> Self {
        Self {
            rows: rows.iter().map(ToString::to_string).collect(),
            cells: BTreeMap::new(),
            failures: BTreeMap::new(),
            notes: Vec::new(),
        }
    }

    fn row(&mut self, name: &str) -> usize {
        self.rows.iter().position(|r| r == name).unwrap_or_else(|| {
            self.rows.push(name.to_owned());
            self.rows.len() - 1
        })
    }

    pub fn add(&mut self, row: &str, state: &str, side: &'static str, sample: Sample) {
        let key = Key {
            row: self.row(row),
            store: store_index(state),
            side,
        };
        self.cells.entry(key).or_default().push(sample);
    }

    /// A run that did not do its work. Its time is not counted.
    pub fn fail(&mut self, row: &str, side: &'static str, why: String) {
        let row = self.row(row);
        self.failures.entry((row, side)).or_default().push(why);
    }

    pub fn p95(&self, row: &str, state: &str, side: &str) -> Option<f64> {
        let row = self.rows.iter().position(|r| r == row)?;
        let (_, samples) = self
            .cells
            .iter()
            .find(|(k, _)| k.row == row && k.store == store_index(state) && k.side == side)?;
        Some(summarize(samples).p95)
    }

    pub fn failed_runs(&self, side: &str) -> usize {
        self.failures
            .iter()
            .filter(|((_, s), _)| *s == side)
            .map(|(_, f)| f.len())
            .sum()
    }

    pub fn table(&self) -> String {
        let mut out = String::from(
            "| What | Store | Program | Runs | p50 ms | p95 ms | p99 ms | CPU ms | Peak RSS MiB |\n|---|---|---|--:|--:|--:|--:|--:|--:|\n",
        );
        for (key, samples) in &self.cells {
            let s = summarize(samples);
            let row = self.rows.get(key.row).map_or("", String::as_str);
            let _ = writeln!(
                out,
                "| {row} | {} | {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.1} |",
                key.store_name(),
                key.side,
                s.runs,
                s.p50,
                s.p95,
                s.p99,
                s.cpu,
                s.rss
            );
        }
        for ((row, side), failures) in &self.failures {
            let row = self.rows.get(*row).map_or("", String::as_str);
            let first = failures.first().map_or("", String::as_str);
            let _ = writeln!(
                out,
                "\nFAILED RUNS: {side}, {row}: {} (first: {first})",
                failures.len()
            );
        }
        out.push('\n');
        for note in &self.notes {
            let _ = writeln!(out, "- {note}");
        }
        out
    }

    pub fn json(&self, machine: &Value) -> Value {
        let cells: Vec<Value> = self
            .cells
            .iter()
            .map(|(key, samples)| {
                let s = summarize(samples);
                json!({
                    "what": self.rows.get(key.row),
                    "store": key.store_name(),
                    "program": key.side,
                    "runs": s.runs,
                    "p50_ms": s.p50,
                    "p95_ms": s.p95,
                    "p99_ms": s.p99,
                    "cpu_ms_mean": s.cpu,
                    "peak_rss_mib": s.rss,
                })
            })
            .collect();
        let failures: Vec<Value> = self
            .failures
            .iter()
            .map(|((row, side), f)| {
                json!({"what": self.rows.get(*row), "program": side, "runs": f.len(), "first": f.first()})
            })
            .collect();
        json!({"machine": machine, "results": cells, "failed_runs": failures, "notes": self.notes})
    }
}
