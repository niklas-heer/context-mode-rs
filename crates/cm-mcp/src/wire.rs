//! One JSON message per line, in both directions.

use std::io::{BufRead, ErrorKind, Write};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;

use crate::core::End;

pub enum Line {
    Message(Vec<u8>),
    /// Longer than the limit. Its bytes were skipped.
    TooLong,
}

/// The next line with at most `max` bytes. `None` at the end of the input or when it breaks.
pub fn read_line(input: &mut impl BufRead, max: usize) -> Option<Line> {
    let mut line = Vec::new();
    let mut too_long = false;
    let mut any = false;
    loop {
        let chunk = match input.fill_buf() {
            Ok(chunk) => chunk,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        let end = chunk.iter().position(|b| *b == b'\n');
        let part = chunk.get(..end.unwrap_or(chunk.len())).unwrap_or_default();
        any |= !chunk.is_empty();
        if line.len() + part.len() > max {
            too_long = true;
            line = Vec::new();
        }
        if !too_long {
            line.extend_from_slice(part);
        }
        let (used, last) = (part.len() + usize::from(end.is_some()), chunk.is_empty());
        input.consume(used);
        if end.is_some() || last {
            return match (any, too_long) {
                (false, _) => None,
                (true, true) => Some(Line::TooLong),
                (true, false) => Some(Line::Message(line)),
            };
        }
    }
}

/// Writes whole frames. Shared by all threads.
#[derive(Clone)]
pub struct Frames {
    output: Arc<Mutex<Box<dyn Write + Send>>>,
    end: Sender<End>,
}

impl Frames {
    pub fn new(output: impl Write + Send + 'static, end: Sender<End>) -> Self {
        Self {
            output: Arc::new(Mutex::new(Box::new(output))),
            end,
        }
    }

    /// Returns after the frame was flushed. A closed output ends the server.
    pub fn send(&self, message: &Value) {
        let mut frame = message.to_string();
        frame.push('\n');
        let mut output = self.output.lock().unwrap_or_else(PoisonError::into_inner);
        if output
            .write_all(frame.as_bytes())
            .and_then(|()| output.flush())
            .is_err()
        {
            let _ = self.end.send(End::OutputClosed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_are_skipped_and_the_next_one_is_read() {
        let mut input = std::io::BufReader::with_capacity(3, &b"abcdefgh\nok\n\nlast"[..]);
        assert!(matches!(read_line(&mut input, 4), Some(Line::TooLong)));
        for want in ["ok", "", "last"] {
            match read_line(&mut input, 4) {
                Some(Line::Message(m)) => assert_eq!(m, want.as_bytes()),
                _ => panic!("expected {want}"),
            }
        }
        assert!(read_line(&mut input, 4).is_none());
    }
}
