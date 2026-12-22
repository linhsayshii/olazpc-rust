//! Full-text index for the search across every conversation and the search inside one.
//!
//! It lives in its own file next to the store, so the message database keeps the schema shared with
//! Swift (ADR-006) and is only ever read here; deleting the file costs one rebuild. The index pulls
//! new rows by `rowid` ([`SearchIndex::catch_up`]) instead of being pushed to on every save, so a
//! failure here can never cost a message.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use olaz_wire::decode_stored_message;
use rusqlite::{Connection, OptionalExtension, Row, ToSql, params};

use crate::error::Result;
use crate::model::StoredMessage;
use crate::schema::PRAGMAS_SQL;
use crate::search_text::{message_search_fields, search_words, words_match};
use crate::store::{CONNECTION_TUNING_SQL, MEMORY_PATH, MESSAGE_COLS, read_stored_message};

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

/// Everything a stored message can be found by; `None` for rows search skips.
pub(crate) fn row_search_text(row: &StoredMessage) -> Option<String> {
    match decode_stored_message(&row.clone().into()) {
        Some(m) => Some(message_search_fields(&m)?.join(" ")),
        None if row.kind_tag == "recalled" => None,
        None => Some(row.text.clone()),
    }
}

/// The [`SearchIndex`] of one store, opened on first use, for all who search it.
#[derive(Debug, Clone)]
pub struct SharedSearchIndex {
    path: String,
    slot: Arc<Mutex<Option<SearchIndex>>>,
}

impl SharedSearchIndex {
    pub(crate) fn new(store_path: &str) -> Self {
        Self {
            path: store_path.to_owned(),
            slot: Arc::default(),
        }
    }

    /// Runs `work` on the index. `None` for an in-memory store, which has none.
    pub fn with<T>(&self, work: impl FnOnce(&mut SearchIndex) -> Result<T>) -> Result<Option<T>> {
        if self.path == MEMORY_PATH {
            return Ok(None);
        }
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        self.run(&mut slot, work).map(Some)
    }

    fn run<T>(
        &self,
        slot: &mut Option<SearchIndex>,
        work: impl FnOnce(&mut SearchIndex) -> Result<T>,
    ) -> Result<T> {
        let mut index = match slot.take() {
            Some(index) => index,
            None => SearchIndex::open(&self.path)?,
        };
        let result = work(&mut index);
        match &result {
            Ok(_) => *slot = Some(index),
            Err(e) => {
                drop(index);
                if e.is_corrupt() {
                    SearchIndex::remove(&self.path);
                }
            }
        }
        result
    }

    /// A page of the messages of `conv_id` matching `query`, newest first, older than the message
    /// `before` (time, id). `None` when the index cannot answer now (no word in the query, not
    /// built yet, busy, broken) and the conversation has to be scanned.
    #[must_use]
    pub fn search_chat(
        &self,
        conv_id: &str,
        query: &str,
        before: Option<(i64, &str)>,
        limit: usize,
        superseded: impl Fn() -> bool,
    ) -> Option<Vec<StoredMessage>> {
        if search_words(query).is_empty() {
            return None;
        }
        let mut slot = self.slot.try_lock().ok()?;
        // Someone else opens and fills it: the first build takes seconds.
        slot.as_ref()?;
        self.run(&mut slot, |index| {
            index.catch_up()?;
            index.search_chat(conv_id, query, before, limit, superseded)
        })
        .ok()
    }
}

/// The index of one store file, with that store attached for reading.
#[derive(Debug)]
pub struct SearchIndex {
    conn: Connection,
    /// The store's `data_version` at the last [`SearchIndex::catch_up`].
    caught_up: Option<i64>,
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
        Ok(Self {
            conn,
            caught_up: None,
        })
    }

    /// Indexes every store row not indexed yet. The first run reads the whole store; it commits in
    /// batches, so an interrupted run goes on where it stopped.
    pub fn catch_up(&mut self) -> Result<()> {
        // Changes with every commit of another connection, so an untouched store costs nothing.
        let version = self
            .conn
            .query_row("PRAGMA store.data_version", [], |r| r.get(0))?;
        if self.caught_up == Some(version) {
            return Ok(());
        }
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
        self.caught_up = Some(version);
        Ok(())
    }

    /// Messages matching `query` ([`words_match`]), newest first. Skips conversations in `excluded`;
    /// stops early, with what it has, once `superseded` returns true.
    pub fn search(
        &self,
        query: &str,
        excluded: &[String],
        limit: usize,
        superseded: impl Fn() -> bool,
    ) -> Result<Vec<StoredMessage>> {
        let sql = "SELECT rowid FROM words WHERE words MATCH ?1 ORDER BY rowid DESC";
        let keep = |m: &StoredMessage| !excluded.contains(&m.conv_id);
        self.find(query, sql, &[], limit, keep, superseded)
    }

    /// [`SearchIndex::search`] in one conversation, older than the message `before` (time, id).
    fn search_chat(
        &self,
        conv_id: &str,
        query: &str,
        before: Option<(i64, &str)>,
        limit: usize,
        superseded: impl Fn() -> bool,
    ) -> Result<Vec<StoredMessage>> {
        let end = match before {
            None => i64::MAX,
            Some((ts_ms, id)) => {
                let row = self
                    .conn
                    .prepare_cached(
                        "SELECT rowid FROM store.messages WHERE conv_id = ?1 AND id = ?2",
                    )?
                    .query_row([conv_id, id], |r| r.get(0))
                    .optional()?;
                index_id(ts_ms, row.unwrap_or(0))
            }
        };
        // `+` keeps FTS5 from being asked once per message of the conversation, which takes minutes.
        let sql = format!(
            "SELECT rowid FROM words WHERE words MATCH ?1 AND rowid < ?2
               AND +rowid IN (SELECT (ts_ms << {ROW_BITS}) | rowid FROM store.messages WHERE conv_id = ?3)
             ORDER BY rowid DESC"
        );
        self.find(query, &sql, &[&end, &conv_id], limit, |_| true, superseded)
    }

    /// Reads the matches that `ids_sql` lists for the FTS5 expression `?1` until `limit` are kept.
    fn find(
        &self,
        query: &str,
        ids_sql: &str,
        args: &[&dyn ToSql],
        limit: usize,
        keep: impl Fn(&StoredMessage) -> bool,
        superseded: impl Fn() -> bool,
    ) -> Result<Vec<StoredMessage>> {
        let wanted = search_words(query);
        let mut found = Vec::new();
        if wanted.is_empty() || limit == 0 {
            return Ok(found);
        }
        // Words are alphanumeric only, so quoting is enough to keep them out of the FTS5 syntax.
        let expr: Vec<String> = wanted.iter().map(|w| format!("\"{}\"*", w.base)).collect();
        let expr = expr.join(" ");
        let args: Vec<&dyn ToSql> = std::iter::once(&expr as &dyn ToSql)
            .chain(args.iter().copied())
            .collect();
        let mut matches = self.conn.prepare_cached(ids_sql)?;
        let mut fetch = self.conn.prepare_cached(&format!(
            "SELECT {MESSAGE_COLS} FROM store.messages
             WHERE rowid = ?1 AND kind_tag != 'recalled' AND status != 'e2ee_locked'"
        ))?;
        let mut ids = matches.query(args.as_slice())?;
        while found.len() < limit && !superseded() {
            let Some(hit) = ids.next()? else { break };
            let id: i64 = hit.get(0)?;
            let row = id & ROW_MASK;
            // The row may have changed since it was indexed: what it says now decides.
            let Some(message) = fetch.query_row([row], read_stored_message).optional()? else {
                continue;
            };
            if index_id(message.ts_ms, row) == id
                && keep(&message)
                && row_search_text(&message)
                    .is_some_and(|t| words_match(&search_words(&t), &wanted))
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
    let words = row_search_text(message).map_or_else(Vec::new, |text| search_words(&text));
    if words.is_empty() {
        return Ok(());
    }
    let body: Vec<&str> = words.iter().map(|w| w.base.as_str()).collect();
    conn.prepare_cached("INSERT OR REPLACE INTO words(rowid, body) VALUES (?1, ?2)")?
        .execute(params![index_id(message.ts_ms, row), body.join(" ")])?;
    Ok(())
}
