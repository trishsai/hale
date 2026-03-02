//! Local SQLite store. Everything Backproof knows is here; nothing leaves the computer.
use crate::error::{Error, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::time::Duration;

const SCHEMA_VERSION: i64 = 1;

/// Vocabulary
/// * place    – a folder Backproof reads: the original (`source`), an ordinary copy (`mirror`),
///   or a Restic repository created by Backproof (`managed`).
/// * version  – recorded content of a file (BLAKE3 + size + time). One per file is current.
/// * copy     – what was last seen of a file in one place, including the original itself.
/// * stored   – one version of a file held inside a managed backup, spanning snapshots.
const SCHEMA: &str = r#"
CREATE TABLE drives(
  id INTEGER PRIMARY KEY, hw_key TEXT UNIQUE, name TEXT NOT NULL, kind TEXT NOT NULL,
  known INTEGER NOT NULL, first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL);
CREATE TABLE volumes(
  id TEXT PRIMARY KEY, drive_id INTEGER NOT NULL REFERENCES drives(id), label TEXT NOT NULL, fs TEXT NOT NULL,
  mount TEXT NOT NULL, connected INTEGER NOT NULL, case_sensitive INTEGER NOT NULL,
  total INTEGER NOT NULL, free INTEGER NOT NULL, last_seen INTEGER NOT NULL);
CREATE TABLE places(
  id INTEGER PRIMARY KEY, role TEXT NOT NULL CHECK(role IN('source','mirror','managed')), source_id INTEGER,
  name TEXT NOT NULL, volume_id TEXT NOT NULL REFERENCES volumes(id), rel_path TEXT NOT NULL,
  repo_id TEXT, created_at INTEGER NOT NULL,
  last_check_at INTEGER, last_full_at INTEGER, last_backup_at INTEGER, problem TEXT);
CREATE TABLE files(
  id INTEGER PRIMARY KEY, source_id INTEGER NOT NULL REFERENCES places(id) ON DELETE CASCADE,
  key TEXT NOT NULL, fold TEXT NOT NULL, path TEXT NOT NULL,
  origin TEXT NOT NULL DEFAULT 'source', version_id INTEGER, first_seen INTEGER NOT NULL,
  retired_at INTEGER, bucket TEXT NOT NULL DEFAULT 'none', issue TEXT, checked_at INTEGER, tested_at INTEGER,
  UNIQUE(source_id,key));
CREATE INDEX files_fold ON files(source_id,fold);
CREATE INDEX files_bucket ON files(source_id,bucket);
CREATE INDEX files_issue ON files(source_id,issue) WHERE issue IS NOT NULL;
CREATE TABLE versions(
  id INTEGER PRIMARY KEY, file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
  hash BLOB NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL,
  recorded_at INTEGER NOT NULL, confirmed_at INTEGER NOT NULL,
  reason TEXT NOT NULL CHECK(reason IN('first_seen','edited','accepted')));
CREATE INDEX versions_file ON versions(file_id);
CREATE INDEX versions_hash ON versions(hash);
CREATE TABLE copies(
  file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
  place_id INTEGER NOT NULL REFERENCES places(id) ON DELETE CASCADE,
  path TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN('present','missing','unreadable','changing','cloud_only','moved')),
  hash BLOB, size INTEGER NOT NULL DEFAULT 0, mtime_ns INTEGER NOT NULL DEFAULT 0,
  drift TEXT, seen_job INTEGER, seen_at INTEGER, checked_at INTEGER, tested_at INTEGER,
  stored_id INTEGER, note TEXT, verdict TEXT,
  PRIMARY KEY(file_id,place_id)) WITHOUT ROWID;
CREATE INDEX copies_place ON copies(place_id,seen_job);
CREATE INDEX copies_path ON copies(place_id,path);
CREATE TABLE snapshots(
  id TEXT PRIMARY KEY, place_id INTEGER NOT NULL REFERENCES places(id) ON DELETE CASCADE,
  time INTEGER NOT NULL, files INTEGER NOT NULL, bytes INTEGER NOT NULL);
CREATE TABLE stored(
  id INTEGER PRIMARY KEY, place_id INTEGER NOT NULL REFERENCES places(id) ON DELETE CASCADE,
  file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE, path TEXT NOT NULL,
  hash BLOB, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL,
  first_snapshot TEXT NOT NULL, last_snapshot TEXT NOT NULL, first_time INTEGER NOT NULL, last_time INTEGER NOT NULL,
  verified_at INTEGER, tested_at INTEGER, result TEXT);
CREATE INDEX stored_file ON stored(file_id,place_id,last_time);
CREATE INDEX stored_snap ON stored(place_id,last_snapshot);
CREATE TABLE jobs(
  id INTEGER PRIMARY KEY, kind TEXT NOT NULL, place_id INTEGER, source_id INTEGER,
  full INTEGER NOT NULL DEFAULT 0, by_schedule INTEGER NOT NULL DEFAULT 0, allow_battery INTEGER NOT NULL DEFAULT 0,
  params TEXT, state TEXT NOT NULL, phase TEXT, reason TEXT, message TEXT, result TEXT,
  created_at INTEGER NOT NULL, started_at INTEGER, updated_at INTEGER NOT NULL, finished_at INTEGER,
  files_total INTEGER NOT NULL DEFAULT 0, files_done INTEGER NOT NULL DEFAULT 0,
  bytes_total INTEGER NOT NULL DEFAULT 0, bytes_done INTEGER NOT NULL DEFAULT 0,
  work_ms INTEGER NOT NULL DEFAULT 0);
CREATE INDEX jobs_state ON jobs(state);
-- Durable progress journal: files still to be read by an unfinished job.
CREATE TABLE queue(
  job_id INTEGER NOT NULL REFERENCES jobs(id) ON DELETE CASCADE, seq INTEGER NOT NULL,
  file_id INTEGER, path TEXT NOT NULL, size INTEGER NOT NULL, extra TEXT, done INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(job_id,seq)) WITHOUT ROWID;
CREATE TABLE events(
  id INTEGER PRIMARY KEY, ts INTEGER NOT NULL, level TEXT NOT NULL, kind TEXT NOT NULL,
  source_id INTEGER, place_id INTEGER, file_id INTEGER, job_id INTEGER, message TEXT NOT NULL, detail TEXT);
CREATE INDEX events_file ON events(file_id) WHERE file_id IS NOT NULL;
CREATE INDEX events_ts ON events(ts);
CREATE TABLE drills(
  id INTEGER PRIMARY KEY, place_id INTEGER NOT NULL REFERENCES places(id) ON DELETE CASCADE, job_id INTEGER,
  started_at INTEGER NOT NULL, finished_at INTEGER, state TEXT NOT NULL,
  passed INTEGER NOT NULL DEFAULT 0, failed INTEGER NOT NULL DEFAULT 0, inconclusive INTEGER NOT NULL DEFAULT 0,
  bytes INTEGER NOT NULL DEFAULT 0, eligible INTEGER NOT NULL DEFAULT 0, too_large INTEGER NOT NULL DEFAULT 0, cleaned INTEGER NOT NULL DEFAULT 0);
CREATE TABLE drill_files(
  drill_id INTEGER NOT NULL REFERENCES drills(id) ON DELETE CASCADE, seq INTEGER NOT NULL,
  file_id INTEGER NOT NULL, stored_id INTEGER, path TEXT NOT NULL, size INTEGER NOT NULL, why TEXT NOT NULL,
  expected BLOB, actual BLOB, result TEXT NOT NULL, note TEXT, at INTEGER,
  PRIMARY KEY(drill_id,seq)) WITHOUT ROWID;
-- Temporary folders Backproof created. Only these are ever cleaned up.
CREATE TABLE temp_dirs(path TEXT PRIMARY KEY, job_id INTEGER, created_at INTEGER NOT NULL);
CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
"#;

fn prepare(c: &mut Connection) -> Result<()> {
    // The worker and the window use separate connections. A transaction that starts by reading
    // and then writes cannot wait its turn, so every transaction asks to write from the start.
    c.set_transaction_behavior(rusqlite::TransactionBehavior::Immediate);
    c.busy_timeout(Duration::from_secs(60))?;
    c.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY;")?;
    c.set_prepared_statement_cache_capacity(64);
    Ok(())
}

pub fn open(path: &Path) -> Result<Connection> {
    let mut c = Connection::open(path)?;
    c.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
    prepare(&mut c)?;
    migrate(&mut c)?;
    Ok(c)
}
pub fn open_memory() -> Result<Connection> {
    let mut c = Connection::open_in_memory()?;
    prepare(&mut c)?;
    migrate(&mut c)?;
    Ok(c)
}

fn migrate(c: &mut Connection) -> Result<()> {
    let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v > SCHEMA_VERSION {
        return Err(Error::failed("This history was written by a newer version of Backproof. Please update the app."));
    }
    if v < 1 {
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 1 {
            tx.execute_batch(SCHEMA)?;
            tx.pragma_update(None, "user_version", 1)?;
        }
        tx.commit()?;
    }
    Ok(())
}

pub fn get_setting(c: &Connection, key: &str) -> Result<Option<String>> {
    Ok(c.query_row("SELECT value FROM settings WHERE key=?", [key], |r| r.get(0)).optional()?)
}
pub fn set_setting(c: &Connection, key: &str, value: &str) -> Result<()> {
    c.execute("INSERT INTO settings VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, value])?;
    Ok(())
}

/// Readable history entry. `detail` holds the evidence behind the message.
#[derive(Default)]
pub struct Event<'a> {
    pub level: &'a str,
    pub kind: &'a str,
    pub source: Option<i64>,
    pub place: Option<i64>,
    pub file: Option<i64>,
    pub job: Option<i64>,
    pub msg: String,
    pub detail: Option<serde_json::Value>,
}
pub fn log(c: &Connection, e: Event) -> Result<()> {
    c.prepare_cached("INSERT INTO events(ts,level,kind,source_id,place_id,file_id,job_id,message,detail) VALUES(?,?,?,?,?,?,?,?,?)")?.execute(params![
        crate::util::now_ms(),
        e.level,
        e.kind,
        e.source,
        e.place,
        e.file,
        e.job,
        e.msg,
        e.detail.map(|d| d.to_string())
    ])?;
    Ok(())
}

pub fn hash_col(r: &rusqlite::Row, i: usize) -> rusqlite::Result<Option<[u8; 32]>> {
    Ok(r.get::<_, Option<Vec<u8>>>(i)?.and_then(|v| v.try_into().ok()))
}
