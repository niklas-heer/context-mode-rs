//! How journal text is shown to a model: as a record, in a frame that the text cannot leave (CS-9).

use cm_core::consts::POINTER_MIN;
use cm_core::store::Event;

const OPEN: &str = "<session_record>\n";
const CLOSE: &str = "</session_record>";

/// Bytes that the frame adds to `note` and the lines.
pub const fn overhead(note: &str) -> usize {
    OPEN.len() + note.len() + 1 + CLOSE.len()
}

/// `lines` ends with a line break.
pub fn wrap(note: &str, lines: &str) -> String {
    format!("{OPEN}{note}\n{lines}{CLOSE}")
}

/// Appends `c` the way it is shown. `next` is the character after it.
///
/// The start of anything that looks like a tag is escaped, so text from the journal can neither close the frame nor
/// imitate the markup of a host. Control characters are dropped.
pub fn push_shown(out: &mut String, c: char, next: Option<char>) {
    match c {
        '<' if next.is_some_and(|n| n.is_ascii_alphabetic() || matches!(n, '/' | '!' | '?')) => {
            out.push_str("&lt;");
        }
        c if c.is_control() => {}
        c => out.push(c),
    }
}

/// `text` on one line, with white space collapsed.
pub fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        let length = out.len();
        if length > 0 {
            out.push(' ');
        }
        // Most words need no change. `0xc2` starts the control characters beyond ASCII.
        if !word.bytes().any(|b| matches!(b, b'<' | 0..=31 | 127 | 0xc2)) {
            out.push_str(word);
            continue;
        }
        let start = out.len();
        let mut chars = word.chars().peekable();
        while let Some(c) = chars.next() {
            push_shown(&mut out, c, chars.peek().copied());
        }
        // A word of control characters leaves no gap.
        if out.len() == start {
            out.truncate(length);
        }
    }
    out
}

/// How a row that is too large is shown (CS-5).
pub fn pointer(event: &Event, resume_tool: &str) -> String {
    let (seq, bytes) = (event.seq, event.body.len());
    format!("#{seq} ({bytes} B) {resume_tool}(seq: {seq})")
}

/// The body on one line, or a pointer to it.
pub fn body(event: &Event, resume_tool: &str) -> String {
    if event.body.len() > POINTER_MIN {
        pointer(event, resume_tool)
    } else if event.body.trim().is_empty() {
        one_line(&event.key)
    } else {
        one_line(&event.body)
    }
}

/// How a command ended, in front of its text.
pub fn exit(event: &Event) -> String {
    match event.exit_code {
        Some(code) => format!("exit {code}: "),
        None if event.ok => String::new(),
        None => "failed: ".to_owned(),
    }
}
