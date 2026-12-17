//! What an exit status means.

use cm_core::exec::{ExecOutcome, ExitKind, Language};

pub fn describe(exit: ExitKind) -> String {
    match exit {
        ExitKind::Code(code) => format!("exit {code}"),
        ExitKind::Signal(signal) => format!("exit {} (signal {signal})", 128 + signal),
        ExitKind::Timeout => "exit timeout".to_owned(),
        ExitKind::Cancelled => "exit cancelled".to_owned(),
        ExitKind::OutputLimit => "exit output-limit".to_owned(),
    }
}

/// Whether the model should see the run as failed (EX-5).
pub fn failed(outcome: &ExecOutcome, language: Language, code: &str) -> bool {
    match outcome.exit {
        ExitKind::Code(0) => false,
        ExitKind::Code(1) => {
            !(language == Language::Shell && outcome.stderr.trim().is_empty() && answers_with_status(code))
        }
        _ => true,
    }
}

/// Whether the last statement can end with a command that uses exit 1 for "no match" or "not equal".
///
/// This reads just enough shell for the common cases: quotes, separators and pipes. The gate does the real parsing.
fn answers_with_status(code: &str) -> bool {
    let mut last = Vec::new();
    for statement in split(code) {
        if statement.iter().any(|command| !command.trim().is_empty()) {
            last = statement;
        }
    }
    last.iter().any(|command| is_question(command))
}

fn is_question(command: &str) -> bool {
    let mut words = command
        .split_whitespace()
        .skip_while(|w| *w == "!" || (w.contains('=') && !w.starts_with(['"', '\'', '['])));
    let program = words
        .next()
        .and_then(|w| w.rsplit('/').next())
        .unwrap_or_default();
    match program {
        "grep" | "egrep" | "fgrep" | "zgrep" | "rg" | "ag" | "ack" | "pgrep" | "diff" | "cmp" | "test"
        | "[" | "[[" => true,
        "git" => words.any(|w| matches!(w, "grep" | "diff")),
        _ => false,
    }
}

/// Statements, each as the commands whose status it can return: the last part of every pipeline.
fn split(code: &str) -> Vec<Vec<String>> {
    let mut statements = vec![Vec::new()];
    let mut command = String::new();
    let mut quote = None;
    let mut chars = code.chars().peekable();
    let end_command = |statements: &mut Vec<Vec<String>>, command: &mut String| {
        if let Some(statement) = statements.last_mut() {
            statement.push(std::mem::take(command));
        }
    };
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None | Some('"'), '\\') => {
                command.push(c);
                // An escaped line break joins two lines.
                command.extend(chars.next().map(|n| if n == '\n' { ' ' } else { n }));
                continue;
            }
            (Some(q), _) if q == c => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '|' | '&') if chars.peek() == Some(&c) => {
                chars.next();
                end_command(&mut statements, &mut command);
                continue;
            }
            (None, '|') => {
                command.clear();
                continue;
            }
            (None, '\n' | ';') => {
                end_command(&mut statements, &mut command);
                statements.push(Vec::new());
                continue;
            }
            _ => {}
        }
        command.push(c);
    }
    end_command(&mut statements, &mut command);
    statements
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ex_5_only_questions_may_end_with_one() {
        for yes in [
            "grep foo src/main.rs",
            "cat a | grep -v x\n",
            "cd src && LC_ALL=C /usr/bin/grep 'a;b' f",
            r#"rg "a\|b" | sort; git grep foo"#,
            "test -f x",
            "[ -f x ]",
            "diff a b",
            "! cmp a b",
            "grep foo \\\n  file",
            "grep x f 2>&1",
        ] {
            assert!(answers_with_status(yes), "{yes}");
        }
        for no in [
            "cargo test",
            "grep foo f; cargo test",
            "grep foo f | xargs rm",
            "echo 'x; grep y'",
            "echo grep",
            "",
        ] {
            assert!(!answers_with_status(no), "{no}");
        }
    }
}
