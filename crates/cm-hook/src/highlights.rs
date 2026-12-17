//! The lines of a command's output that the model must not miss (HK-6b): the last ones, and those about a problem.

use std::collections::HashMap;

/// Starts of words that speak of a problem.
const PROBLEMS: [&str; 10] = [
    "error",
    "warn",
    "fail",
    "fatal",
    "panic",
    "exception",
    "denied",
    "refused",
    "timeout",
    "timed",
];
/// Lines at the end that are always shown. Many programs close with a summary.
const LAST: usize = 2;
/// A longer line is cut.
const LINE_MAX: usize = 240;
/// Between lines that do not follow each other.
const GAP: &str = "…\n";

#[derive(Debug, Default)]
pub(crate) struct Highlights {
    pub text: String,
    /// What the text is, as a clause.
    pub about: String,
}

/// At most `budget` bytes of whole lines in their order. Of the lines about a problem, the rarest kinds come first, so
/// that a warning that repeats hundreds of times does not hide an error.
pub(crate) fn highlights(text: &str, budget: usize) -> Highlights {
    let lines: Vec<&str> = text.lines().collect();
    let filled = |at: &usize| lines.get(*at).is_some_and(|line| !line.trim().is_empty());
    let last = (0..lines.len()).rev().filter(filled).take(LAST);

    let mut kinds: HashMap<String, u32> = HashMap::new();
    let mut problems = Vec::new();
    for (at, line) in lines.iter().enumerate().filter(|(_, line)| is_problem(line)) {
        let kind = kind(line);
        let seen = kinds.entry(kind.clone()).or_default();
        *seen += 1;
        problems.push((kind, *seen, at));
    }
    // One of each kind, the rare kinds first. Then the second of each kind, and so on.
    problems.sort_by_key(|(kind, seen, at)| (*seen, kinds.get(kind).copied().unwrap_or_default(), *at));

    let total = problems.len();
    let mut taken = Vec::new();
    let mut size = 0;
    for at in last.chain(problems.into_iter().map(|(_, _, at)| at)) {
        let cost = lines.get(at).map_or(0, |line| cut(line).len() + 1 + GAP.len());
        if size + cost > budget {
            break;
        }
        if !taken.contains(&at) {
            size += cost;
            taken.push(at);
        }
    }
    taken.sort_unstable();
    let mut out = String::with_capacity(size);
    let mut next = 0;
    for at in taken {
        if at != next {
            out.push_str(GAP);
        }
        out.push_str(lines.get(at).map(|line| cut(line)).unwrap_or_default());
        out.push('\n');
        next = at + 1;
    }
    let words = "words such as error, warning or failed";
    let about = if total == 0 {
        format!("its last lines are below. No line has {words}")
    } else {
        let shown = out.lines().filter(|line| is_problem(line)).count();
        format!("its last lines and {shown} of {total} lines with {words} are below")
    };
    Highlights { text: out, about }
}

fn cut(line: &str) -> &str {
    line.get(..line.floor_char_boundary(LINE_MAX)).unwrap_or(line)
}

fn is_problem(line: &str) -> bool {
    line.split(|c: char| !c.is_ascii_alphabetic()).any(|word| {
        PROBLEMS.iter().any(|start| {
            word.get(..start.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(start))
        })
    })
}

/// The line without what differs each time, such as numbers, times and ids.
fn kind(line: &str) -> String {
    cut(line)
        .split_whitespace()
        .filter(|word| !word.bytes().any(|b| b.is_ascii_digit()))
        .collect::<Vec<_>>()
        .join(" ")
}
