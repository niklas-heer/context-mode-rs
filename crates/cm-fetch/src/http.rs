//! One HTTP/1.1 GET on an open connection. The connection is closed afterwards.

use std::io::{self, BufRead, BufReader, Read, Write};

use flate2::bufread::MultiGzDecoder;

/// Most bytes of a response head, and of all interim responses before it.
const HEAD_MAX: usize = 65_536;
const HEADERS_MAX: usize = 128;
/// Longest chunk size line, with extensions.
const CHUNK_LINE_MAX: usize = 4_096;

pub trait Stream: Read + Write + Send {}

impl<T: Read + Write + Send> Stream for T {}

#[derive(Debug)]
pub struct Head {
    pub status: u16,
    headers: Vec<(String, Vec<u8>)>,
}

impl Head {
    fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a [u8]> {
        self.headers
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_slice())
    }

    pub fn text(&self, name: &str) -> Option<String> {
        let value = self.values(name).next()?;
        Some(String::from_utf8_lossy(value).trim().to_owned())
    }

    /// The elements of a list header such as `Content-Encoding`, in lower case.
    fn list(&self, name: &str) -> Vec<String> {
        self.values(name)
            .flat_map(|v| {
                String::from_utf8_lossy(v)
                    .split(',')
                    .map(|part| part.trim().to_ascii_lowercase())
                    .collect::<Vec<_>>()
            })
            .filter(|part| !part.is_empty())
            .collect()
    }
}

fn broken(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// Sends a request head. `lines` are complete header lines without line breaks.
pub fn send(stream: &mut impl Write, request_line: &str, lines: &[String]) -> io::Result<()> {
    let mut head = format!("{request_line}\r\n");
    for line in lines {
        head.push_str(line);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.flush()
}

/// Reads the final response head and skips interim ones (1xx).
pub fn read_head(reader: &mut impl BufRead) -> io::Result<Head> {
    let mut budget = HEAD_MAX;
    loop {
        let head = read_one_head(reader, &mut budget)?;
        if head.status >= 200 || head.status == 101 {
            return Ok(head);
        }
    }
}

fn read_one_head(reader: &mut impl BufRead, budget: &mut usize) -> io::Result<Head> {
    let mut raw = Vec::new();
    loop {
        let line_start = raw.len();
        let n = reader.take(*budget as u64).read_until(b'\n', &mut raw)?;
        if n == 0 && *budget > 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        *budget = budget.saturating_sub(n);
        if *budget == 0 {
            return Err(broken("the response headers are larger than 64 KiB"));
        }
        if !raw.ends_with(b"\n") {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if matches!(raw.get(line_start..), Some(b"\r\n" | b"\n")) && line_start > 0 {
            break;
        }
    }
    let mut slots = [httparse::EMPTY_HEADER; HEADERS_MAX];
    let mut response = httparse::Response::new(&mut slots);
    match response.parse(&raw) {
        Ok(httparse::Status::Complete(_)) => {}
        Ok(httparse::Status::Partial) => return Err(broken("the response headers are incomplete")),
        Err(e) => return Err(broken(format!("this is not an HTTP response ({e})"))),
    }
    Ok(Head {
        status: response.code.unwrap_or(0),
        headers: response
            .headers
            .iter()
            .map(|h| (h.name.to_owned(), h.value.to_vec()))
            .collect(),
    })
}

/// Reads and decompresses the body. Fails when it is larger than `max` bytes or ends early.
pub fn read_body(reader: BufReader<Box<dyn Stream>>, head: &Head, max: usize) -> io::Result<Vec<u8>> {
    if matches!(head.status, 204 | 304) {
        return Ok(Vec::new());
    }
    let gzip = match head.list("content-encoding").as_slice() {
        [] => false,
        [one] if one == "identity" => false,
        [one] if one == "gzip" || one == "x-gzip" => true,
        other => {
            let names = other.join(", ");
            return Err(broken(format!("the encoding `{names}` is not supported")));
        }
    };
    let framed: Box<dyn Read> = match head.list("transfer-encoding").as_slice() {
        [] => match content_length(head)? {
            Some(length) if !gzip && length > max as u64 => return Err(too_large(max)),
            Some(length) => Box::new(Sized {
                inner: reader,
                left: length,
            }),
            None => Box::new(reader),
        },
        [one] if one == "chunked" => Box::new(Chunked {
            inner: reader,
            left: 0,
            state: ChunkState::Size,
        }),
        other => {
            let names = other.join(", ");
            return Err(broken(format!(
                "the transfer encoding `{names}` is not supported"
            )));
        }
    };
    let mut body = Vec::new();
    let limit = max as u64 + 1;
    if gzip {
        let mut framed = BufReader::new(framed);
        // Some servers label an empty body as gzip.
        if !framed.fill_buf()?.is_empty() {
            MultiGzDecoder::new(framed).take(limit).read_to_end(&mut body)?;
        }
    } else {
        framed.take(limit).read_to_end(&mut body)?;
    }
    if body.len() > max {
        Err(too_large(max))
    } else {
        Ok(body)
    }
}

fn too_large(max: usize) -> io::Error {
    broken(format!("the page is larger than {} MB", max / 1_000_000))
}

fn content_length(head: &Head) -> io::Result<Option<u64>> {
    let mut length = None;
    for value in head.list("content-length") {
        let parsed = value
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| value.parse::<u64>().ok())
            .flatten()
            .ok_or_else(|| broken("the Content-Length header is not a number"))?;
        if length.replace(parsed).is_some_and(|earlier| earlier != parsed) {
            return Err(broken("the Content-Length headers contradict each other"));
        }
    }
    Ok(length)
}

/// A body of known length. An early end is an error.
struct Sized<R> {
    inner: R,
    left: u64,
}

impl<R: Read> Read for Sized<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let want = usize::try_from(self.left).unwrap_or(usize::MAX).min(buf.len());
        let n = match buf.get_mut(..want) {
            Some(part) if want > 0 => self.inner.read(part)?,
            _ => return Ok(0),
        };
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left = self.left.saturating_sub(n as u64);
        Ok(n)
    }
}

enum ChunkState {
    Size,
    Data,
    End,
}

struct Chunked<R> {
    inner: R,
    left: u64,
    state: ChunkState,
}

impl<R: BufRead> Chunked<R> {
    /// Skips the fields behind the last chunk up to the empty line that ends the body.
    fn trailers(&mut self) -> io::Result<()> {
        for _ in 0..=HEADERS_MAX {
            if self.line()? == b"\r\n" {
                return Ok(());
            }
        }
        Err(broken("the chunked body has too many trailers"))
    }

    fn line(&mut self) -> io::Result<Vec<u8>> {
        let mut line = Vec::new();
        (&mut self.inner)
            .take(CHUNK_LINE_MAX as u64)
            .read_until(b'\n', &mut line)?;
        if line.is_empty() {
            Err(io::ErrorKind::UnexpectedEof.into())
        } else if line.ends_with(b"\r\n") {
            Ok(line)
        } else {
            Err(broken("the chunked body is malformed"))
        }
    }
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.state {
                ChunkState::End => return Ok(0),
                ChunkState::Size => {
                    let line = self.line()?;
                    self.left = match httparse::parse_chunk_size(&line) {
                        Ok(httparse::Status::Complete((_, size))) => size,
                        _ => return Err(broken("the chunked body is malformed")),
                    };
                    self.state = if self.left == 0 {
                        self.trailers()?;
                        ChunkState::End
                    } else {
                        ChunkState::Data
                    };
                }
                ChunkState::Data if self.left > 0 => {
                    let mut part = Sized {
                        inner: &mut self.inner,
                        left: self.left,
                    };
                    let n = part.read(buf)?;
                    self.left = part.left;
                    return Ok(n);
                }
                ChunkState::Data => {
                    if self.line()? != b"\r\n" {
                        return Err(broken("the chunked body is malformed"));
                    }
                    self.state = ChunkState::Size;
                }
            }
        }
    }
}
