//! Printing. A reader that closes the pipe early is not an error.

use std::io::{ErrorKind, Write as _};

use cm_core::{Error, Result};

pub fn say(text: &str) -> Result<()> {
    let mut out = std::io::stdout().lock();
    let written = out.write_all(text.as_bytes()).and_then(|()| out.flush());
    match written {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}

/// For people and logs. Nothing can be done when it fails.
pub fn warn(text: &str) {
    let _ = writeln!(std::io::stderr().lock(), "{text}");
}

pub fn fail(e: &Error) {
    warn(&format!("error: {e}"));
}
