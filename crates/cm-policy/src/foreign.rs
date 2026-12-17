//! Shell commands and file names in code that is not shell (EX-11).
//!
//! This is a best effort. It reads string literals near well-known calls such as `subprocess.run`. Code that builds a
//! command at run time is not seen here. The sandbox is what limits such code.

use cm_core::exec::Language;

/// How far the arguments of one call are read.
const MAX_ARGUMENTS: usize = 4_096;

const CALLS: [&str; 27] = [
    "os.system",
    "os.popen",
    "os.exec",
    "os.spawn",
    "subprocess.run",
    "subprocess.call",
    "subprocess.check_call",
    "subprocess.check_output",
    "subprocess.getoutput",
    "subprocess.getstatusoutput",
    "subprocess.Popen",
    "create_subprocess_shell",
    "create_subprocess_exec",
    "Popen",
    "check_output",
    "exec",
    "spawn",
    "system",
    "shell_exec",
    "popen",
    "passthru",
    "proc_open",
    "Bun.$",
    "Deno.Command",
    "IO.popen",
    "Open3.",
    "%x",
];

struct Literal {
    start: usize,
    text: String,
    quote: u8,
}

/// Command lines that `code` passes to a shell or starts as a program.
pub fn shell_commands(language: Language, code: &str) -> Vec<String> {
    let literals = literals(code);
    let mut out = Vec::new();
    for call in CALLS {
        for (at, _) in code.match_indices(call) {
            let joined_to_name = at > 0
                && code
                    .as_bytes()
                    .get(at - 1)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
            if joined_to_name {
                continue;
            }
            let end = end_of_call(code, at + call.len());
            let arguments: Vec<&str> = literals
                .iter()
                .filter(|l| l.start >= at && l.start < end)
                .map(|l| l.text.as_str())
                .collect();
            if let Some(first) = arguments.first() {
                out.push((*first).to_owned());
            }
            if arguments.len() > 1 {
                out.push(arguments.join(" "));
            }
        }
    }
    let backticks_run = match language {
        Language::Ruby | Language::Perl | Language::Php => |_: Option<u8>| true,
        // `$` in zx and Bun.
        Language::Javascript | Language::Typescript => |before: Option<u8>| before == Some(b'$'),
        _ => |_: Option<u8>| false,
    };
    for literal in literals.iter().filter(|l| l.quote == b'`') {
        let before = literal
            .start
            .checked_sub(1)
            .and_then(|i| code.as_bytes().get(i))
            .copied();
        if backticks_run(before) {
            out.push(literal.text.clone());
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Every string literal that can be a path.
pub fn path_literals(code: &str) -> Vec<String> {
    literals(code)
        .into_iter()
        .map(|l| l.text)
        .filter(|t| !t.is_empty() && t.len() < 1_024 && !t.contains('\n'))
        .collect()
}

/// The end of the argument list that starts near `from`, or of the statement when there are no brackets.
fn end_of_call(code: &str, from: usize) -> usize {
    let mut level = 0_i32;
    let bytes = code.as_bytes().iter().enumerate().skip(from).take(MAX_ARGUMENTS);
    for (at, b) in bytes {
        match b {
            b'(' | b'[' | b'{' => level += 1,
            b')' | b']' | b'}' => {
                level -= 1;
                if level <= 0 {
                    return at;
                }
            }
            b'\n' | b';' if level == 0 => return at,
            _ => {}
        }
    }
    code.len().min(from + MAX_ARGUMENTS)
}

/// String literals of C-like and scripting languages. A `'` or `"` string ends at the end of its line, so an
/// apostrophe in a comment does no lasting harm.
fn literals(code: &str) -> Vec<Literal> {
    let bytes = code.as_bytes();
    let mut out: Vec<Literal> = Vec::new();
    let mut at = 0;
    while let Some(&quote) = bytes.get(at) {
        if !matches!(quote, b'\'' | b'"' | b'`') {
            at += 1;
            continue;
        }
        let triple = quote != b'`' && bytes.get(at..at + 3) == Some(&[quote; 3]);
        let width = if triple { 3 } else { 1 };
        let start = at;
        at += width;
        let mut text = Vec::new();
        let mut closed = false;
        while let Some(&b) = bytes.get(at) {
            if b == quote && (!triple || bytes.get(at..at + 3) == Some(&[quote; 3])) {
                at += width;
                closed = true;
                break;
            }
            if b == b'\n' && !triple && quote != b'`' {
                break;
            }
            if b == b'\\' {
                at += 1;
                text.extend(bytes.get(at));
            } else {
                text.push(b);
            }
            at += 1;
        }
        if closed {
            out.push(Literal {
                start,
                text: String::from_utf8_lossy(&text).into_owned(),
                quote,
            });
        } else {
            // Not a string after all.
            at = start + 1;
        }
    }
    out
}
