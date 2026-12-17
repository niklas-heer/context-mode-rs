//! Texts: stored once per content, indexed in steps that can be interrupted at any point.

use std::collections::HashSet;

use rusqlite::types::FromSql;
use rusqlite::{Connection, OptionalExtension as _, Transaction, params};

use cm_core::consts::TRIGRAM_MAX;
use cm_core::error::{Code, Error};
use cm_core::store::Format;
use cm_core::text::sha256_hex;

use crate::chunk::{Piece, chunk, first_text_line};
use crate::db::Sql;
use crate::schema::{TEXT_MAX, chunk_id};
use crate::words::{indexable, lexicon};

pub struct Blob {
    pub id: i64,
    /// The text was stored before this call.
    pub existed: bool,
}

/// Store `text` unless the same content is there already (IX-7). A new text waits for indexing.
pub fn put(tx: &Transaction<'_>, text: &str, format: Format) -> Sql<Blob> {
    if text.len() > TEXT_MAX {
        return Err(Error::invalid(format!("the text is larger than {TEXT_MAX} bytes. Split it")).into());
    }
    let hash = sha256_hex(text.as_bytes());
    let known = tx
        .prepare_cached("SELECT id FROM blobs WHERE hash = ?1")?
        .query_row([&hash], |r| r.get(0))
        .optional()?;
    if let Some(id) = known {
        return Ok(Blob { id, existed: true });
    }
    tx.prepare_cached("INSERT INTO blobs(hash, format, bytes, ready, head) VALUES(?1, ?2, ?3, ?4, ?5)")?
        .execute(params![
            hash,
            format_name(format),
            to_i64(text.len()),
            text.is_empty(),
            first_text_line(text),
        ])?;
    let id = tx.last_insert_rowid();
    tx.prepare_cached("INSERT INTO blob_text(id, body) VALUES(?1, ?2)")?
        .execute(params![id, text.as_bytes()])?;
    Ok(Blob { id, existed: false })
}

/// Everything needed to index one blob. Made without a write lock, because the pieces follow from the text alone.
pub struct Plan<'a> {
    blob: i64,
    text: &'a str,
    pieces: Vec<Piece>,
}

impl<'a> Plan<'a> {
    pub fn new(blob: i64, text: &'a str, format: Format) -> Self {
        Self {
            blob,
            text,
            pieces: chunk(text, format),
        }
    }

    /// Index the next pieces, at most `max` bytes but at least one piece. Returns the bytes done, or `None` when
    /// nothing is left: the blob is ready, was finished by another reader, or was purged.
    pub fn step(&self, tx: &Transaction<'_>, max: usize) -> Sql<Option<usize>> {
        let done: Option<i64> = tx
            .prepare_cached("SELECT indexed FROM blobs WHERE id = ?1 AND ready = 0")?
            .query_row([self.blob], |r| r.get(0))
            .optional()?;
        let Some(from) = done.map(to_usize) else {
            return Ok(None);
        };
        let trigrams = self.text.len() <= TRIGRAM_MAX;
        let skip = self.pieces.partition_point(|p| p.end() <= from);
        let mut at = from;
        let mut count = 0;
        for piece in self.pieces.iter().skip(skip) {
            if at > from && piece.end() - from > max {
                break;
            }
            // Progress lies on a piece border unless another version of the chunker wrote it.
            let body = self.text.get(at..piece.end()).unwrap_or_default();
            let id = chunk_id(self.blob, at);
            let title = piece.title.as_deref();
            tx.prepare_cached("INSERT INTO chunks(id, len, title) VALUES(?1, ?2, ?3)")?
                .execute(params![id, to_i64(body.len()), title])?;
            tx.prepare_cached("INSERT INTO words(rowid, title, body) VALUES(?1, ?2, ?3)")?
                .execute(params![id, indexable(title.unwrap_or_default()), indexable(body)])?;
            if trigrams {
                tx.prepare_cached("INSERT INTO trigrams(rowid, body) VALUES(?1, ?2)")?
                    .execute(params![id, body])?;
            }
            count += 1;
            at = piece.end();
        }
        let words = lexicon(self.text.get(from..at).unwrap_or_default());
        tx.prepare_cached("INSERT INTO lexicon(id, words) VALUES(?1, ?2)")?
            .execute(params![chunk_id(self.blob, from), words])?;
        for word in words.lines() {
            tx.prepare_cached("INSERT OR IGNORE INTO vocabulary(chars, word) VALUES(?1, ?2)")?
                .execute(params![chars(word), word])?;
        }
        tx.prepare_cached("UPDATE blobs SET indexed = ?2, chunks = chunks + ?3, ready = ?4 WHERE id = ?1")?
            .execute(params![self.blob, to_i64(at), count, at >= self.text.len()])?;
        Ok(Some(at - from))
    }
}

/// Load the text of a waiting blob. `None` when it is ready or gone.
pub fn waiting(conn: &Connection, blob: i64) -> Sql<Option<(String, Format)>> {
    let row = conn
        .prepare_cached(
            "SELECT t.body, b.format FROM blobs b JOIN blob_text t ON t.id = b.id WHERE b.id = ?1 AND b.ready = 0",
        )?
        .query_row([blob], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?)))
        .optional()?;
    row.map(|(body, format)| Ok((to_text(body)?, format_of(&format))))
        .transpose()
}

/// The whole text and its format.
pub fn load(conn: &Connection, blob: i64) -> Sql<(String, Format)> {
    let (body, format) = conn
        .prepare_cached(
            "SELECT t.body, b.format FROM blobs b JOIN blob_text t ON t.id = b.id WHERE b.id = ?1",
        )?
        .query_row([blob], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?)))?;
    Ok((to_text(body)?, format_of(&format)))
}

/// Bytes `start..start + len` without reading the rest of the text.
pub fn range(conn: &Connection, blob: i64, start: usize, len: usize) -> Sql<Vec<u8>> {
    let handle = conn.blob_open("main", "blob_text", "body", blob, true)?;
    let mut buffer = vec![0; len.min(handle.len().saturating_sub(start))];
    handle.read_at_exact(&mut buffer, start)?;
    Ok(buffer)
}

/// Delete those of `blobs` that no source uses any more, with their index rows.
pub fn drop_unused(tx: &Transaction<'_>, blobs: &[i64]) -> Sql<()> {
    let mut words: HashSet<String> = HashSet::new();
    for &blob in blobs {
        let used: bool = tx
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM sources WHERE blob = ?1)")?
            .query_row([blob], |r| r.get(0))?;
        if used {
            continue;
        }
        let range = [chunk_id(blob, 0), chunk_id(blob + 1, 0)];
        each(
            tx,
            "SELECT words FROM lexicon WHERE id >= ?1 AND id < ?2",
            &range,
            |list: String| {
                words.extend(list.lines().map(str::to_owned));
                Ok(())
            },
        )?;
        each(
            tx,
            "SELECT id FROM chunks WHERE id >= ?1 AND id < ?2",
            &range,
            |chunk: i64| {
                tx.prepare_cached("DELETE FROM words WHERE rowid = ?1")?
                    .execute([chunk])?;
                tx.prepare_cached("DELETE FROM trigrams WHERE rowid = ?1")?
                    .execute([chunk])?;
                Ok(())
            },
        )?;
        tx.prepare_cached("DELETE FROM chunks WHERE id >= ?1 AND id < ?2")?
            .execute(range)?;
        tx.prepare_cached("DELETE FROM lexicon WHERE id >= ?1 AND id < ?2")?
            .execute(range)?;
        tx.prepare_cached("DELETE FROM blob_text WHERE id = ?1")?
            .execute([blob])?;
        tx.prepare_cached("DELETE FROM blobs WHERE id = ?1")?
            .execute([blob])?;
    }
    forget(tx, words)
}

/// Remove `words` from the vocabulary unless another text has them.
fn forget(tx: &Transaction<'_>, mut words: HashSet<String>) -> Sql<()> {
    if words.is_empty() {
        return Ok(());
    }
    each(tx, "SELECT words FROM lexicon", &[], |list: String| {
        for word in list.lines() {
            words.remove(word);
        }
        Ok(())
    })?;
    for word in words {
        tx.prepare_cached("DELETE FROM vocabulary WHERE chars = ?1 AND word = ?2")?
            .execute(params![chars(&word), word])?;
    }
    Ok(())
}

fn each<T: FromSql>(
    tx: &Transaction<'_>,
    sql: &str,
    range: &[i64],
    mut run: impl FnMut(T) -> Sql<()>,
) -> Sql<()> {
    let mut statement = tx.prepare_cached(sql)?;
    let rows: Vec<T> = statement
        .query_map(rusqlite::params_from_iter(range), |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    rows.into_iter().try_for_each(&mut run)
}

/// Length of a word as the vocabulary sorts it.
pub fn chars(word: &str) -> i64 {
    to_i64(word.chars().count())
}

fn to_text(body: Vec<u8>) -> Result<String, Error> {
    String::from_utf8(body).map_err(|_| {
        Error::new(
            Code::DbCorrupt,
            "a stored text is damaged. Run `context-mode-rs doctor --fix`",
        )
    })
}

fn format_name(format: Format) -> &'static str {
    match format {
        Format::Markdown => "markdown",
        Format::Json => "json",
        Format::Text => "text",
        Format::Code => "code",
    }
}

fn format_of(name: &str) -> Format {
    match name {
        "markdown" => Format::Markdown,
        "json" => Format::Json,
        "code" => Format::Code,
        _ => Format::Text,
    }
}

pub fn to_i64(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Sizes and offsets in the database are never negative.
pub fn to_usize(n: i64) -> usize {
    usize::try_from(n).unwrap_or(0)
}

pub fn to_u64(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}
