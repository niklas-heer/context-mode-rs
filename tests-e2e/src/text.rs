//! Test data that is the same on every run.

use std::fmt::Write;

const WORDS: [&str; 24] = [
    "amber", "basalt", "cedar", "dune", "ember", "fjord", "garnet", "harbor", "iris", "juniper", "kelp",
    "lagoon", "marble", "nectar", "onyx", "pebble", "quarry", "ridge", "slate", "tundra", "umber", "valley",
    "willow", "zephyr",
];

/// At least `bytes` bytes of numbered lines, each different.
pub fn log(bytes: usize) -> String {
    let mut text = String::with_capacity(bytes + 100);
    let mut n: usize = 0;
    while text.len() < bytes {
        let word = |k: usize| WORDS[(n * k + n / 24) % WORDS.len()];
        writeln!(
            text,
            "step {n:06} packed {} {} {} in {} ms",
            word(1),
            word(5),
            word(7),
            n * 37 % 911
        )
        .unwrap();
        n += 1;
    }
    text
}

/// [`log`] with `line` in the middle.
pub fn log_with(bytes: usize, line: &str) -> String {
    let mut text = log(bytes);
    let middle = text
        .lines()
        .take(text.lines().count() / 2)
        .map(|l| l.len() + 1)
        .sum();
    text.insert_str(middle, &format!("{line}\n"));
    text
}

/// A shell command that prints `text` lines without holding the text: about `bytes` bytes.
pub fn print_log(bytes: usize) -> String {
    format!(
        "i=0; while [ $i -lt {} ]; do echo \"row $i of the generated table\"; i=$((i+1)); done",
        bytes / 32
    )
}
