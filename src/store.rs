//! Sessions and shaped calls in `<home>/ztk.db` (SQLite, WAL). Written by hooks, read by the TUI at the same time.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use rusqlite::types::{Type, Value};
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::config;
use crate::platform::{Private, make_private};
use crate::shape::state::ShapeState;
use crate::types::{CallContext, Message, Rank, Reason, Stats};

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: i64,
    /// `pi`, `omp`, `claude`, `opencode`, `codebuddy` or `trae`.
    pub host: String,
    /// The host's own session id, with the subagent id appended when there is one.
    pub host_session: String,
    pub cwd: String,
    pub task: String,
    /// Milliseconds since the epoch.
    pub started_at: i64,
    pub updated_at: i64,
}

/// What became of the original's lines (omp's `details.spotlight.original`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Trace {
    /// Archive path of the original and of the text the model got.
    pub original: String,
    pub shaped: String,
    /// Line number of the original's first line.
    pub start: usize,
    pub lines: usize,
    pub path: Option<String>,
    /// One digit or `-` per line.
    pub heat: String,
    pub kept: Vec<[usize; 2]>,
    pub why: Vec<Reason>,
    pub rank: Option<Rank>,
}

/// One shaped or passed-through result: omp's `spotlight:shape` journal entry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CallRecord {
    /// Set by the store.
    pub id: i64,
    pub session: i64,
    pub call_id: String,
    pub tool: String,
    pub ctx: CallContext,
    pub at: i64,
    pub steps: Vec<String>,
    pub stats: Stats,
    pub in_chars: usize,
    pub out_chars: usize,
    pub in_tokens: usize,
    pub out_tokens: usize,
    pub plain_tokens: usize,
    /// Against the plain text; 0 when nothing was cut.
    pub saved_tokens: i64,
    /// Total time and the part spent waiting for the service.
    pub ms: u64,
    pub score_ms: u64,
    pub score_requests: u32,
    pub score_failures: u32,
    pub holdout: bool,
    pub score_free: bool,
    /// This call read an archived original back: its tokens count against the savings.
    pub page_back: bool,
    pub error: Option<String>,
    pub trace: Option<Trace>,
}

impl CallRecord {
    /// Part of the plain text that was saved; `None` when nothing was cut.
    pub fn saved_share(&self) -> Option<f64> {
        (self.saved_tokens != 0 && self.plain_tokens > 0).then_some(self.saved_tokens as f64 / self.plain_tokens as f64)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub calls: u64,
    pub cut: u64,
    pub in_tokens: u64,
    /// By applied cuts. `fetched_tokens` is not taken off.
    pub saved_tokens: i64,
    /// Tokens of originals the agent read back.
    pub fetched_tokens: u64,
    pub score_requests: u64,
    pub score_failures: u64,
    /// Over the calls that asked the service.
    pub score_ms_p50: u64,
    pub score_ms_p95: u64,
}

/// Which calls a listing or a total covers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub session: Option<i64>,
    pub host: Option<String>,
    pub tool: Option<String>,
    /// Only calls at or after this time.
    pub since: Option<i64>,
    /// Only calls whose cut reached the model.
    pub cut: bool,
}

pub struct Store {
    pub db: Connection,
    pub home: PathBuf,
}

/// Serialises the calls of one session across processes; released on drop.
pub struct SessionLock {
    pub file: File,
}

const SCHEMA_VERSION: i64 = 1;

/// `trace` is the last column, so a listing never reads the pages it overflows to.
const SCHEMA: &str = "
CREATE TABLE sessions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    host TEXT NOT NULL,
    host_session TEXT NOT NULL,
    cwd TEXT NOT NULL,
    task TEXT NOT NULL DEFAULT '',
    started_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (host, host_session)
);
CREATE TABLE states (
    session INTEGER PRIMARY KEY REFERENCES sessions (id) ON DELETE CASCADE,
    json TEXT NOT NULL
);
CREATE TABLE messages (
    id INTEGER PRIMARY KEY,
    session INTEGER NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    json TEXT NOT NULL
);
CREATE INDEX messages_session ON messages (session);
CREATE TABLE calls (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session INTEGER NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    at INTEGER NOT NULL,
    call_id TEXT NOT NULL,
    tool TEXT NOT NULL,
    cut INTEGER NOT NULL,
    holdout INTEGER NOT NULL,
    score_free INTEGER NOT NULL,
    page_back INTEGER NOT NULL,
    in_chars INTEGER NOT NULL,
    out_chars INTEGER NOT NULL,
    in_tokens INTEGER NOT NULL,
    out_tokens INTEGER NOT NULL,
    plain_tokens INTEGER NOT NULL,
    saved_tokens INTEGER NOT NULL,
    ms INTEGER NOT NULL,
    score_ms INTEGER NOT NULL,
    score_requests INTEGER NOT NULL,
    score_failures INTEGER NOT NULL,
    error TEXT,
    steps TEXT NOT NULL,
    stats TEXT NOT NULL,
    ctx TEXT NOT NULL,
    trace TEXT
);
CREATE INDEX calls_session ON calls (session);
CREATE INDEX calls_totals ON calls (
    at, session, tool, cut, holdout, page_back, in_tokens, saved_tokens, score_requests, score_failures, score_ms
);
";

const SESSION_COLUMNS: &str = "id, host, host_session, cwd, task, started_at, updated_at";

const CALL_COLUMNS: &str = "id, session, at, call_id, tool, holdout, score_free, page_back, in_chars, out_chars, \
    in_tokens, out_tokens, plain_tokens, saved_tokens, ms, score_ms, score_requests, score_failures, error, steps, \
    stats, ctx";

pub(crate) fn millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

pub(crate) fn days_ago(days: u32) -> i64 {
    millis(SystemTime::now()) - i64::from(days) * 86_400_000
}

fn lock_file(path: &Path) -> anyhow::Result<File> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .private()
        .open(path)
        .with_context(|| format!("cannot open {}", path.display()))
}

/// Two processes may open a new database at once: a file lock lets one of them create the tables.
fn create_schema(db: &Connection, path: &Path, locks: &Path) -> anyhow::Result<()> {
    let setup = lock_file(&locks.join("setup"))?;
    setup.lock().context("cannot lock the database setup")?;
    match schema_version(db)? {
        0 => {}
        SCHEMA_VERSION => return Ok(()),
        other => bail!("{} has schema {other}, this ztk knows {SCHEMA_VERSION}", path.display()),
    }
    // SQLite gives its side files the mode of the database.
    make_private(path)?;
    db.execute_batch(&format!(
        "PRAGMA journal_mode = WAL; BEGIN IMMEDIATE; {SCHEMA} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
    ))?;
    Ok(())
}

fn schema_version(db: &Connection) -> rusqlite::Result<i64> {
    db.pragma_query_value(None, "user_version", |row| row.get(0))
}

fn session_from(row: &Row) -> rusqlite::Result<Session> {
    Ok(Session {
        id: row.get("id")?,
        host: row.get("host")?,
        host_session: row.get("host_session")?,
        cwd: row.get("cwd")?,
        task: row.get("task")?,
        started_at: row.get("started_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn call_from(row: &Row) -> rusqlite::Result<CallRecord> {
    Ok(CallRecord {
        id: row.get("id")?,
        session: row.get("session")?,
        call_id: row.get("call_id")?,
        tool: row.get("tool")?,
        ctx: json(row, "ctx")?,
        at: row.get("at")?,
        steps: json(row, "steps")?,
        stats: json(row, "stats")?,
        in_chars: count(row, "in_chars")? as usize,
        out_chars: count(row, "out_chars")? as usize,
        in_tokens: count(row, "in_tokens")? as usize,
        out_tokens: count(row, "out_tokens")? as usize,
        plain_tokens: count(row, "plain_tokens")? as usize,
        saved_tokens: row.get("saved_tokens")?,
        ms: count(row, "ms")?,
        score_ms: count(row, "score_ms")?,
        score_requests: row.get("score_requests")?,
        score_failures: row.get("score_failures")?,
        holdout: row.get("holdout")?,
        score_free: row.get("score_free")?,
        page_back: row.get("page_back")?,
        error: row.get("error")?,
        trace: None,
    })
}

fn json<T: DeserializeOwned>(row: &Row, column: &str) -> rusqlite::Result<T> {
    let statement: &rusqlite::Statement = row.as_ref();
    let index = statement.column_index(column)?;
    serde_json::from_str(row.get_ref(index)?.as_str()?)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(index, Type::Text, Box::new(e)))
}

/// SQLite integers are signed; the counts stored here never are.
fn count(row: &Row, column: &str) -> rusqlite::Result<u64> {
    Ok(row.get::<_, i64>(column)?.max(0) as u64)
}

fn int(n: impl TryInto<i64>) -> i64 {
    n.try_into().unwrap_or(i64::MAX)
}

impl Filter {
    /// Conditions for a `WHERE` over `calls`, with their values in order.
    fn conditions(&self) -> (String, Vec<Value>) {
        let mut sql = String::from("1");
        let mut values = Vec::new();
        if let Some(session) = self.session {
            sql.push_str(" AND session = ?");
            values.push(Value::Integer(session));
        }
        if let Some(host) = &self.host {
            sql.push_str(" AND session IN (SELECT id FROM sessions WHERE host = ?)");
            values.push(Value::Text(host.clone()));
        }
        if let Some(tool) = &self.tool {
            sql.push_str(" AND tool = ?");
            values.push(Value::Text(tool.clone()));
        }
        if let Some(since) = self.since {
            sql.push_str(" AND at >= ?");
            values.push(Value::Integer(since));
        }
        if self.cut {
            sql.push_str(" AND cut");
        }
        (sql, values)
    }
}

/// Nearest rank in ascending `sorted`.
fn percentile(sorted: &[u64], percent: usize) -> u64 {
    let rank = (sorted.len() * percent).div_ceil(100);
    sorted.get(rank.saturating_sub(1)).copied().unwrap_or(0)
}

impl Store {
    pub fn open() -> anyhow::Result<Store> {
        Store::open_in(&config::home())
    }

    /// Creates the folder and the database when missing.
    pub fn open_in(home: &Path) -> anyhow::Result<Store> {
        config::private_dir(home)?;
        let locks = home.join("locks");
        config::private_dir(&locks)?;
        let path = home.join("ztk.db");
        let open = || -> anyhow::Result<Connection> {
            let db = Connection::open(&path)?;
            db.busy_timeout(Duration::from_secs(5))?;
            if schema_version(&db)? != SCHEMA_VERSION {
                create_schema(&db, &path, &locks)?;
            }
            // In WAL mode NORMAL cannot corrupt the file; a power cut may lose the last calls.
            db.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;")?;
            Ok(db)
        };
        let db = open().with_context(|| format!("cannot open {}", path.display()))?;
        Ok(Store { db, home: home.to_path_buf() })
    }

    /// Finds or creates.
    pub fn session(&self, host: &str, host_session: &str, cwd: &str) -> anyhow::Result<Session> {
        let sql = format!(
            "INSERT INTO sessions (host, host_session, cwd, started_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT (host, host_session) DO UPDATE SET cwd = excluded.cwd, updated_at = excluded.updated_at
             RETURNING {SESSION_COLUMNS}"
        );
        let now = millis(SystemTime::now());
        Ok(self.db.query_row(&sql, params![host, host_session, cwd, now], session_from)?)
    }

    pub(crate) fn updated_at(&self, session: i64) -> anyhow::Result<Option<i64>> {
        let mut query = self.db.prepare_cached("SELECT updated_at FROM sessions WHERE id = ?1")?;
        Ok(query.query_row([session], |row| row.get(0)).optional()?)
    }

    pub fn set_task(&self, session: i64, task: &str) -> anyhow::Result<()> {
        self.db.execute("UPDATE sessions SET task = ?2 WHERE id = ?1", params![session, task])?;
        Ok(())
    }

    fn lock_path(&self, session: i64) -> PathBuf {
        self.home.join("locks").join(session.to_string())
    }

    /// `None` when another process holds the lock past `wait_ms`.
    pub fn lock(&self, session: i64, wait_ms: u64) -> anyhow::Result<Option<SessionLock>> {
        let file = lock_file(&self.lock_path(session))?;
        let started = Instant::now();
        let wait = Duration::from_millis(wait_ms);
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(SessionLock { file })),
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(e)) => return Err(e).context("cannot lock the session"),
            }
            let left = wait.saturating_sub(started.elapsed());
            if left.is_zero() {
                return Ok(None);
            }
            std::thread::sleep(left.min(Duration::from_millis(3)));
        }
    }

    pub fn load_state(&self, session: i64) -> anyhow::Result<ShapeState> {
        let mut query = self.db.prepare_cached("SELECT json FROM states WHERE session = ?1")?;
        let mut rows = query.query([session])?;
        let Some(row) = rows.next()? else {
            return Ok(ShapeState::default());
        };
        // Written by a ztk with other fields: start afresh, as after a compaction.
        Ok(serde_json::from_str(row.get_ref(0)?.as_str()?).unwrap_or_default())
    }

    pub fn save_state(&self, session: i64, state: &ShapeState) -> anyhow::Result<()> {
        let json = serde_json::to_string(state)?;
        self.db
            .prepare_cached(
                "INSERT INTO states (session, json) VALUES (?1, ?2) ON CONFLICT DO UPDATE SET json = excluded.json",
            )?
            .execute(params![session, json])?;
        Ok(())
    }

    /// Messages a one-shot host recorded, oldest first. Hosts that send their own context do not use these.
    pub fn messages(&self, session: i64) -> anyhow::Result<Vec<Message>> {
        let mut query = self.db.prepare_cached("SELECT json FROM messages WHERE session = ?1 ORDER BY id")?;
        let messages = query.query_map([session], |row| json(row, "json"))?.collect::<rusqlite::Result<_>>()?;
        Ok(messages)
    }

    pub fn add_message(&self, session: i64, message: &Message) -> anyhow::Result<()> {
        let json = serde_json::to_string(message)?;
        self.db
            .prepare_cached("INSERT INTO messages (session, json) VALUES (?1, ?2)")?
            .execute(params![session, json])?;
        Ok(())
    }

    /// The host compacted, cleared or rewound its context: forgets messages and shaping state.
    pub fn reset_context(&self, session: i64) -> anyhow::Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute("DELETE FROM messages WHERE session = ?1", [session])?;
        tx.execute("DELETE FROM states WHERE session = ?1", [session])?;
        tx.commit()?;
        Ok(())
    }

    pub fn add_call(&self, record: &CallRecord) -> anyhow::Result<i64> {
        let trace = record.trace.as_ref().map(serde_json::to_string).transpose()?;
        let steps = serde_json::to_string(&record.steps)?;
        let stats = serde_json::to_string(&record.stats)?;
        let ctx = serde_json::to_string(&record.ctx)?;
        let tx = self.db.unchecked_transaction()?;
        tx.prepare_cached(
            "INSERT INTO calls (session, at, call_id, tool, cut, holdout, score_free, page_back, in_chars, out_chars,
                in_tokens, out_tokens, plain_tokens, saved_tokens, ms, score_ms, score_requests, score_failures,
                error, steps, stats, ctx, trace)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )?
        .execute(params![
            record.session,
            record.at,
            record.call_id,
            record.tool,
            // An applied cut may be longer than the plain text, so its saving may be negative.
            record.saved_tokens != 0 && !record.holdout,
            record.holdout,
            record.score_free,
            record.page_back,
            int(record.in_chars),
            int(record.out_chars),
            int(record.in_tokens),
            int(record.out_tokens),
            int(record.plain_tokens),
            record.saved_tokens,
            int(record.ms),
            int(record.score_ms),
            record.score_requests,
            record.score_failures,
            record.error,
            steps,
            stats,
            ctx,
            trace,
        ])?;
        let id = tx.last_insert_rowid();
        tx.prepare_cached("UPDATE sessions SET updated_at = max(updated_at, ?2) WHERE id = ?1")?
            .execute([record.session, record.at])?;
        tx.commit()?;
        Ok(id)
    }

    /// Newest first, traces left out.
    pub fn calls(&self, filter: &Filter, limit: usize) -> anyhow::Result<Vec<CallRecord>> {
        let (conditions, mut values) = filter.conditions();
        values.push(Value::Integer(int(limit)));
        let mut query = self
            .db
            .prepare_cached(&format!("SELECT {CALL_COLUMNS} FROM calls WHERE {conditions} ORDER BY id DESC LIMIT ?"))?;
        let calls = query.query_map(params_from_iter(values), call_from)?.collect::<rusqlite::Result<_>>()?;
        Ok(calls)
    }

    /// With its trace.
    pub fn call(&self, id: i64) -> anyhow::Result<Option<CallRecord>> {
        let mut query = self.db.prepare_cached(&format!("SELECT {CALL_COLUMNS}, trace FROM calls WHERE id = ?1"))?;
        let call = query
            .query_row([id], |row| {
                let mut call = call_from(row)?;
                if row.get_ref("trace")? != rusqlite::types::ValueRef::Null {
                    call.trace = Some(json(row, "trace")?);
                }
                Ok(call)
            })
            .optional()?;
        Ok(call)
    }

    /// Most recently used first.
    pub fn sessions(&self, limit: usize) -> anyhow::Result<Vec<Session>> {
        let mut query = self.db.prepare_cached(&format!(
            "SELECT {SESSION_COLUMNS} FROM sessions ORDER BY updated_at DESC, id DESC LIMIT ?1"
        ))?;
        let sessions = query.query_map([int(limit)], session_from)?.collect::<rusqlite::Result<_>>()?;
        Ok(sessions)
    }

    pub fn totals(&self, filter: &Filter) -> anyhow::Result<Totals> {
        let all = self.grouped_totals(filter, "''")?.pop();
        Ok(all.map(|(_, totals)| totals).unwrap_or_default())
    }

    /// Totals per tool, largest net saving first.
    pub fn totals_by_tool(&self, filter: &Filter) -> anyhow::Result<Vec<(String, Totals)>> {
        self.grouped_totals(filter, "tool")
    }

    fn grouped_totals(&self, filter: &Filter, key: &str) -> anyhow::Result<Vec<(String, Totals)>> {
        let (conditions, values) = filter.conditions();
        // One snapshot for both queries.
        let tx = self.db.unchecked_transaction()?;
        let mut waits: HashMap<String, Vec<u64>> = HashMap::new();
        let mut query = tx.prepare_cached(&format!(
            "SELECT {key} AS key, score_ms FROM calls WHERE {conditions} AND score_requests > 0 ORDER BY score_ms"
        ))?;
        let mut rows = query.query(params_from_iter(&values))?;
        while let Some(row) = rows.next()? {
            let key = row.get_ref(0)?.as_str()?;
            let ms = count(row, "score_ms")?;
            match waits.get_mut(key) {
                Some(group) => group.push(ms),
                None => {
                    waits.insert(key.to_owned(), vec![ms]);
                }
            }
        }
        let mut query = tx.prepare_cached(&format!(
            "SELECT {key} AS key, count(*) AS calls, sum(cut) AS cut, sum(in_tokens) AS in_tokens,
                sum(iif(holdout, 0, saved_tokens)) AS saved, sum(iif(page_back, in_tokens, 0)) AS fetched,
                sum(score_requests) AS requests, sum(score_failures) AS failures
             FROM calls WHERE {conditions} GROUP BY 1 ORDER BY saved - fetched DESC, key"
        ))?;
        let totals = query
            .query_map(params_from_iter(&values), |row| {
                let key: String = row.get("key")?;
                let waits = waits.get(&key).map_or(&[][..], Vec::as_slice);
                let totals = Totals {
                    calls: count(row, "calls")?,
                    cut: count(row, "cut")?,
                    in_tokens: count(row, "in_tokens")?,
                    saved_tokens: row.get("saved")?,
                    fetched_tokens: count(row, "fetched")?,
                    score_requests: count(row, "requests")?,
                    score_failures: count(row, "failures")?,
                    score_ms_p50: percentile(waits, 50),
                    score_ms_p95: percentile(waits, 95),
                };
                Ok((key, totals))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(totals)
    }

    /// Input and saved tokens per local day, oldest first: `(YYYY-MM-DD, input, saved)`. Covers `days` days up to
    /// today; a day without calls is left out.
    pub fn daily(&self, filter: &Filter, days: u32) -> anyhow::Result<Vec<(String, u64, i64)>> {
        let (conditions, mut values) = filter.conditions();
        values.push(Value::Text(format!("-{} days", days.saturating_sub(1))));
        let mut query = self.db.prepare_cached(&format!(
            "SELECT date(at / 1000, 'unixepoch', 'localtime') AS day, sum(in_tokens) AS input,
                sum(iif(holdout, 0, saved_tokens)) AS saved
             FROM calls
             WHERE {conditions}
                AND at >= 1000 * CAST(strftime('%s', 'now', 'localtime', 'start of day', ?, 'utc') AS INTEGER)
             GROUP BY day ORDER BY day"
        ))?;
        let daily = query
            .query_map(params_from_iter(values), |row| Ok((row.get("day")?, count(row, "input")?, row.get("saved")?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(daily)
    }

    /// Changes whenever another process writes; for live refresh.
    pub fn data_version(&self) -> anyhow::Result<i64> {
        Ok(self.db.pragma_query_value(None, "data_version", |row| row.get(0))?)
    }

    /// Deletes sessions not updated for `days`, with everything recorded for them; returns how many.
    pub fn prune(&self, days: u32) -> anyhow::Result<usize> {
        let mut query = self.db.prepare("DELETE FROM sessions WHERE updated_at < ?1 RETURNING id")?;
        let deleted: Vec<i64> =
            query.query_map([days_ago(days)], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        for &session in &deleted {
            // Ids are never reused, so nobody waits for this lock.
            let _ = fs::remove_file(self.lock_path(session));
        }
        Ok(deleted.len())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::*;
    use crate::types::{Block, Content};

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in(dir.path()).unwrap();
        (dir, store)
    }

    fn call(session: i64, tool: &str, in_tokens: usize, saved_tokens: i64) -> CallRecord {
        CallRecord {
            session,
            tool: tool.into(),
            at: millis(SystemTime::now()),
            in_tokens,
            saved_tokens,
            ..CallRecord::default()
        }
    }

    #[test]
    fn a_session_is_found_again_by_host_and_id() {
        let (_dir, store) = store();
        let first = store.session("pi", "s", "/a").unwrap();
        store.set_task(first.id, "fix it").unwrap();
        let again = store.session("pi", "s", "/b").unwrap();
        assert_eq!((again.id, again.cwd.as_str(), again.task.as_str()), (first.id, "/b", "fix it"));
        assert_ne!(store.session("omp", "s", "/a").unwrap().id, first.id);
        assert_eq!(store.sessions(10).unwrap().len(), 2);
    }

    #[test]
    fn reset_forgets_messages_and_state_of_one_session() {
        let (_dir, store) = store();
        let ids = ["a", "b"].map(|name| store.session("codebuddy", name, "/w").unwrap().id);
        let message = Message {
            role: "assistant".into(),
            content: Content::Blocks(vec![Block::Text { text: "hi".into() }]),
            tool_call_id: Some("c1".into()),
            synthetic: false,
        };
        let second = Message { role: "user".into(), content: Content::Text("next".into()), ..message.clone() };
        let state = ShapeState { task: "t".into(), calls: 3, ..ShapeState::default() };
        for id in ids {
            store.add_message(id, &message).unwrap();
            store.add_message(id, &second).unwrap();
            store.save_state(id, &ShapeState::default()).unwrap();
            store.save_state(id, &state).unwrap();
        }
        store.reset_context(ids[0]).unwrap();
        assert!(store.messages(ids[0]).unwrap().is_empty());
        assert_eq!(store.load_state(ids[0]).unwrap().calls, 0);
        assert_eq!(store.messages(ids[1]).unwrap(), [message, second]);
        let kept = store.load_state(ids[1]).unwrap();
        assert_eq!((kept.task.as_str(), kept.calls), ("t", 3));
    }

    #[test]
    fn a_call_comes_back_whole_and_a_listing_leaves_its_trace_out() {
        let (_dir, store) = store();
        let session = store.session("pi", "s", "/w").unwrap().id;
        let mut record = CallRecord {
            call_id: "c".into(),
            ctx: CallContext { task: "t".into(), commands: vec!["ls".into()], ..CallContext::default() },
            steps: vec!["lines".into()],
            stats: Stats::from([("cut".to_string(), 4)]),
            score_requests: 2,
            error: Some("late".into()),
            trace: Some(Trace {
                original: "/o".into(),
                start: 1,
                lines: 2,
                heat: "9-".into(),
                kept: vec![[1, 1]],
                why: vec![Reason::Score, Reason::Budget],
                ..Trace::default()
            }),
            ..call(session, "bash", 100, 60)
        };
        record.id = store.add_call(&record).unwrap();
        assert_eq!(store.call(record.id).unwrap().unwrap(), record);
        assert_eq!(store.call(record.id + 1).unwrap(), None);
        let newer = store.add_call(&call(session, "read", 5, 0)).unwrap();
        let listed = store.calls(&Filter::default(), 10).unwrap();
        assert_eq!(listed.iter().map(|c| c.id).collect::<Vec<_>>(), [newer, record.id]);
        assert_eq!(listed[1], CallRecord { trace: None, ..record });
        assert_eq!(store.calls(&Filter::default(), 1).unwrap().len(), 1);
    }

    #[test]
    fn totals_leave_out_held_out_savings_and_count_page_backs() {
        let (_dir, store) = store();
        let session = store.session("pi", "s", "/w").unwrap().id;
        let other = store.session("omp", "s", "/w").unwrap().id;
        let scored = |ms, record| CallRecord { score_requests: 1, score_ms: ms, ..record };
        for record in [
            scored(10, call(session, "bash", 1_000, 700)),
            scored(30, call(session, "read", 400, -20)),
            scored(20, CallRecord { holdout: true, ..call(session, "bash", 500, 300) }),
            CallRecord { page_back: true, ..call(session, "read", 90, 0) },
            CallRecord { score_failures: 1, ..scored(900, call(other, "bash", 50, 0)) },
        ] {
            store.add_call(&record).unwrap();
        }
        let pi = Filter { host: Some("pi".into()), ..Filter::default() };
        let expected = Totals {
            calls: 4,
            cut: 2,
            in_tokens: 1_990,
            saved_tokens: 680,
            fetched_tokens: 90,
            score_requests: 3,
            score_failures: 0,
            score_ms_p50: 20,
            score_ms_p95: 30,
        };
        assert_eq!(store.totals(&pi).unwrap(), expected);
        assert_eq!(store.totals(&Filter { session: Some(other), ..Filter::default() }).unwrap().score_failures, 1);
        assert_eq!(store.totals(&Filter { session: Some(999), ..Filter::default() }).unwrap(), Totals::default());
        let tools = store.totals_by_tool(&pi).unwrap();
        let savings: Vec<_> = tools.iter().map(|(tool, t)| (tool.as_str(), t.saved_tokens, t.score_ms_p95)).collect();
        assert_eq!(savings, [("bash", 700, 20), ("read", -20, 30)]);
        assert_eq!(store.calls(&Filter { cut: true, ..Filter::default() }, 10).unwrap().len(), 2);
        let daily = store.daily(&Filter::default(), 2).unwrap();
        assert_eq!(daily.iter().map(|d| (d.1, d.2)).fold((0, 0), |a, d| (a.0 + d.0, a.1 + d.1)), (2_040, 680));
    }

    #[test]
    fn daily_covers_only_the_asked_days() {
        let (_dir, store) = store();
        let session = store.session("pi", "s", "/w").unwrap().id;
        for days in [40, 3, 0] {
            store.add_call(&CallRecord { at: days_ago(days), ..call(session, "bash", 10, 5) }).unwrap();
        }
        let days = store.daily(&Filter::default(), 30).unwrap();
        assert_eq!(days.len(), 2);
        assert!(days[0].0 < days[1].0);
    }

    #[test]
    fn a_lock_excludes_other_handles_until_dropped() {
        let (dir, store) = store();
        let other = Store::open_in(dir.path()).unwrap();
        let held = store.lock(1, 0).unwrap().unwrap();
        assert!(other.lock(1, 20).unwrap().is_none());
        assert!(other.lock(2, 0).unwrap().is_some());
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| {
                let other = Store::open_in(dir.path()).unwrap();
                other.lock(1, 10_000).unwrap().is_some()
            });
            drop(held);
            assert!(waiting.join().unwrap());
        });
    }

    #[test]
    fn a_new_database_can_be_opened_by_many_at_once() {
        for _ in 0..10 {
            let dir = tempfile::tempdir().unwrap();
            let start = Barrier::new(4);
            std::thread::scope(|scope| {
                for i in 0..4 {
                    let (dir, start) = (dir.path(), &start);
                    scope.spawn(move || {
                        start.wait();
                        let store = Store::open_in(dir).unwrap();
                        store.session("pi", &i.to_string(), "/w").unwrap();
                    });
                }
            });
            let store = Store::open_in(dir.path()).unwrap();
            assert_eq!(store.sessions(10).unwrap().len(), 4);
            #[cfg(unix)]
            {
                let database = fs::metadata(dir.path().join("ztk.db")).unwrap();
                assert_eq!(std::os::unix::fs::PermissionsExt::mode(&database.permissions()) & 0o777, 0o600);
            }
        }
    }

    #[test]
    fn an_open_read_does_not_block_a_writer() {
        let (dir, store) = store();
        let session = store.session("pi", "s", "/w").unwrap().id;
        let reader = Store::open_in(dir.path()).unwrap();
        let version = reader.data_version().unwrap();
        let tx = reader.db.unchecked_transaction().unwrap();
        assert!(reader.calls(&Filter::default(), 10).unwrap().is_empty());
        store.db.busy_timeout(Duration::ZERO).unwrap();
        store.add_call(&call(session, "bash", 1, 0)).unwrap();
        assert!(reader.calls(&Filter::default(), 10).unwrap().is_empty());
        drop(tx);
        assert_eq!(reader.calls(&Filter::default(), 10).unwrap().len(), 1);
        assert_ne!(reader.data_version().unwrap(), version);
    }

    #[test]
    fn prune_deletes_idle_sessions_with_their_records() {
        let (_dir, store) = store();
        let [idle, live] = ["idle", "live"].map(|name| store.session("pi", name, "/w").unwrap().id);
        for id in [idle, live] {
            store.add_call(&call(id, "bash", 1, 0)).unwrap();
            store.lock(id, 0).unwrap().unwrap();
        }
        store.db.execute("UPDATE sessions SET updated_at = 0 WHERE id = ?1", [idle]).unwrap();
        assert_eq!(store.prune(14).unwrap(), 1);
        let calls = store.calls(&Filter::default(), 10).unwrap();
        assert_eq!(calls.iter().map(|c| c.session).collect::<Vec<_>>(), [live]);
        assert_eq!((store.lock_path(idle).exists(), store.lock_path(live).exists()), (false, true));
    }
}
