//! Full-text index for the search across every conversation.
//!
//! It lives in its own file next to the store, so the message database keeps the schema shared with
//! Swift (ADR-006) and is only ever read here; deleting the file costs one rebuild. The index pulls
//! new rows by `rowid` ([`SearchIndex::catch_up`]) instead of being pushed to on every save, so a
//! failure here can never cost a message.

use std::path::{Path, PathBuf};

use olaz_wire::decode_stored_message;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::error::Result;
use crate::model::StoredMessage;
use crate::schema::PRAGMAS_SQL;
use crate::search_text::{SearchWord, message_search_fields, search_words, words_match};
use crate::store::{CONNECTION_TUNING_SQL, MESSAGE_COLS, read_stored_message};

const INDEX_SCHEMA_SQL: &str = "CREATE VIRTUAL TABLE IF NOT EXISTS words
    USING fts5(body, content='', contentless_delete=1, tokenize='unicode61');
CREATE TABLE IF NOT EXISTS locked (row INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS mark (id INTEGER PRIMARY KEY CHECK (id = 0), row INTEGER NOT NULL);
";
/// Rows below the mark read again on every catch-up: SQLite hands the rowid of a deleted newest row
/// to the next insert, so the newest rows can change under the mark.
/// shortcut: deleting more than this many of the newest rows and inserting others between two
/// catch-ups leaves those unindexed; delete the index file to rebuild.
const OVERLAP: i64 = 500;
const BATCH: i64 = 2000;
/// An index rowid is `ts_ms << ROW_BITS | messages.rowid`, so FTS5 walks matches newest first
/// without a sort.
/// shortcut: holds rowids below 4,194,304 and times before 2039; past either, map ids in a table.
const ROW_BITS: u32 = 22;
const ROW_MASK: i64 = (1 << ROW_BITS) - 1;

fn index_id(ts_ms: i64, row: i64) -> i64 {
    (ts_ms.clamp(0, (1 << (63 - ROW_BITS)) - 1) << ROW_BITS) | (row & ROW_MASK)
}

/// The words of everything a message can be found by; `None` for rows search skips.
fn row_words(row: &StoredMessage) -> Option<Vec<SearchWord>> {
    let message = decode_stored_message(&row.clone().into());
    let text = match &message {
        Some(m) => message_search_fields(m)?.join(" "),
        None if row.kind_tag == "recalled" => return None,
        None => row.text.clone(),
    };
    Some(search_words(&text))
}

/// The index of one store file, with that store attached for reading.
#[derive(Debug)]
pub struct SearchIndex {
    conn: Connection,
}

impl SearchIndex {
    /// Where the index of the store at `store_path` lives.
    fn file(store_path: &Path) -> PathBuf {
        let mut name = store_path.as_os_str().to_owned();
        name.push(".search-v1");
        name.into()
    }

    /// Deletes the index of `store_path`; the next [`SearchIndex::open`] starts an empty one.
    pub fn remove(store_path: impl AsRef<Path>) {
        let file = Self::file(store_path.as_ref());
        for suffix in ["", "-wal", "-shm"] {
            let mut name = file.clone().into_os_string();
            name.push(suffix);
            let _ = std::fs::remove_file(name);
        }
    }

    /// Opens (creating if needed) the index of the store file at `store_path`. An index that cannot
    /// be opened is replaced by an empty one.
    pub fn open(store_path: impl AsRef<Path>) -> Result<Self> {
        let path = store_path.as_ref();
        Self::try_open(path).or_else(|_| {
            Self::remove(path);
            Self::try_open(path)
        })
    }

    fn try_open(store_path: &Path) -> Result<Self> {
        let conn = Connection::open(Self::file(store_path))?;
        conn.execute_batch(PRAGMAS_SQL)?;
        conn.execute_batch(CONNECTION_TUNING_SQL)?;
        conn.execute_batch(INDEX_SCHEMA_SQL)?;
        conn.execute("ATTACH ?1 AS store", [store_path.to_string_lossy()])?;
        Ok(Self { conn })
    }

    /// Indexes every store row not indexed yet. The first run reads the whole store; it commits in
    /// batches, so an interrupted run goes on where it stopped.
    pub fn catch_up(&mut self) -> Result<()> {
        let top: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(rowid), 0) FROM store.messages",
            [],
            |r| r.get(0),
        )?;
        let mark: i64 = self
            .conn
            .query_row("SELECT row FROM mark", [], |r| r.get(0))
            .optional()?
            .unwrap_or(0);
        let mut from = (mark.min(top) - OVERLAP).max(0);
        while from < top {
            let tx = self.conn.transaction()?;
            let rows = select_rows(&tx, "m.rowid > ?1 ORDER BY m.rowid LIMIT ?2", from)?;
            let Some((last, _)) = rows.last() else { break };
            from = *last;
            for (row, message) in &rows {
                if message.status == "e2ee_locked" {
                    tx.prepare_cached("INSERT OR IGNORE INTO locked(row) VALUES (?1)")?
                        .execute([row])?;
                } else {
                    index_row(&tx, *row, message)?;
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO mark(id, row) VALUES (0, ?1)",
                [from],
            )?;
            tx.commit()?;
        }
        // A locked row is decrypted in place, long after the mark passed it.
        let tx = self.conn.transaction()?;
        let mut from = 0;
        loop {
            let rows = select_rows(
                &tx,
                "m.rowid IN (SELECT row FROM locked) AND m.status != 'e2ee_locked' AND m.rowid > ?1
                 ORDER BY m.rowid LIMIT ?2",
                from,
            )?;
            let Some((last, _)) = rows.last() else { break };
            from = *last;
            for (row, message) in &rows {
                index_row(&tx, *row, message)?;
            }
        }
        tx.execute(
            "DELETE FROM locked WHERE NOT EXISTS
             (SELECT 1 FROM store.messages m WHERE m.rowid = locked.row AND m.status = 'e2ee_locked')",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Messages holding, for every word of `query`, a word that starts with it, newest first. Case
    /// and accents do not matter, except that an accent typed in `query` must be there. Skips
    /// conversations in `excluded`; stops early, with what it has, once `superseded` returns true.
    pub fn search(
        &self,
        query: &str,
        excluded: &[String],
        limit: usize,
        superseded: impl Fn() -> bool,
    ) -> Result<Vec<StoredMessage>> {
        let wanted = search_words(query);
        let mut found = Vec::new();
        if wanted.is_empty() || limit == 0 {
            return Ok(found);
        }
        // Words are alphanumeric only, so quoting is enough to keep them out of the FTS5 syntax.
        let expr: Vec<String> = wanted.iter().map(|w| format!("\"{}\"*", w.base)).collect();
        let mut matches = self
            .conn
            .prepare_cached("SELECT rowid FROM words WHERE words MATCH ?1 ORDER BY rowid DESC")?;
        let mut fetch = self.conn.prepare_cached(&format!(
            "SELECT {MESSAGE_COLS} FROM store.messages
             WHERE rowid = ?1 AND kind_tag != 'recalled' AND status != 'e2ee_locked'"
        ))?;
        let mut ids = matches.query([expr.join(" ")])?;
        while found.len() < limit && !superseded() {
            let Some(hit) = ids.next()? else { break };
            let id: i64 = hit.get(0)?;
            let row = id & ROW_MASK;
            // The row may have changed since it was indexed: what it says now decides.
            let Some(message) = fetch.query_row([row], read_stored_message).optional()? else {
                continue;
            };
            if index_id(message.ts_ms, row) == id
                && !excluded.contains(&message.conv_id)
                && row_words(&message).is_some_and(|words| words_match(&words, &wanted))
            {
                found.push(message);
            }
        }
        Ok(found)
    }
}

fn select_rows(conn: &Connection, filter: &str, from: i64) -> Result<Vec<(i64, StoredMessage)>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {MESSAGE_COLS}, m.rowid FROM store.messages m WHERE {filter}"
    ))?;
    let read = |r: &Row<'_>| Ok((r.get(12)?, read_stored_message(r)?));
    let rows = stmt.query_map(params![from, BATCH], read)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn index_row(conn: &Connection, row: i64, message: &StoredMessage) -> Result<()> {
    let Some(words) = row_words(message).filter(|w| !w.is_empty()) else {
        return Ok(());
    };
    let body: Vec<&str> = words.iter().map(|w| w.base.as_str()).collect();
    conn.prepare_cached("INSERT OR REPLACE INTO words(rowid, body) VALUES (?1, ?2)")?
        .execute(params![index_id(message.ts_ms, row), body.join(" ")])?;
    Ok(())
}
