//! SQLite persistence: the job queue (survives restarts), uploads, token hashes, metadata.

use std::path::Path;
use std::sync::Mutex;

use meshbridge_protocol::{JobInfo, JobRequest, JobState, OutputFile};
use rusqlite::{params, Connection, OptionalExtension};

pub const RESTART_REASON: &str = "generator restarted";

pub struct Db {
    conn: Mutex<Connection>,
}

/// A job as stored. Live progress is kept in memory, not here.
#[derive(Debug, Clone)]
pub struct JobRow {
    pub id: String,
    pub client_id: String,
    pub client_name: Option<String>,
    pub label: Option<String>,
    pub state: JobState,
    pub position: Option<u32>,
    pub request: JobRequest,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub error: Option<String>,
    pub outputs: Vec<OutputFile>,
    pub outputs_expired: bool,
    pub fetched_at: Option<i64>,
}

impl JobRow {
    pub fn to_info(&self) -> JobInfo {
        JobInfo {
            id: self.id.clone(),
            client_id: self.client_id.clone(),
            client_name: self.client_name.clone(),
            label: self.label.clone(),
            state: self.state,
            request: self.request.clone(),
            created_at: self.created_at,
            started_at: self.started_at,
            finished_at: self.finished_at,
            position: self.position,
            progress: None,
            error: self.error.clone(),
            outputs: self.outputs.clone(),
            outputs_expired: self.outputs_expired,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UploadRow {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub received: u64,
    pub complete: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct TokenRow {
    pub client_id: String,
    pub client_name: Option<String>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS jobs (
    id TEXT PRIMARY KEY,
    client_id TEXT NOT NULL,
    client_name TEXT,
    label TEXT,
    state TEXT NOT NULL,
    position INTEGER,
    request TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER,
    error TEXT,
    outputs TEXT NOT NULL DEFAULT '[]',
    outputs_expired INTEGER NOT NULL DEFAULT 0,
    fetched_at INTEGER
);
CREATE INDEX IF NOT EXISTS jobs_state ON jobs(state);
CREATE TABLE IF NOT EXISTS uploads (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    size INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    received INTEGER NOT NULL,
    complete INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS tokens (
    hash TEXT PRIMARY KEY,
    client_id TEXT NOT NULL,
    client_name TEXT,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER
);
";

const JOB_COLUMNS: &str = "id, client_id, client_name, label, state, position, request, created_at, started_at, \
     finished_at, error, outputs, outputs_expired, fetched_at";

fn row_to_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<JobRow> {
    let state: String = row.get(4)?;
    let request: String = row.get(6)?;
    let outputs: String = row.get(11)?;
    let bad = |e: serde_json::Error| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e));
    Ok(JobRow {
        id: row.get(0)?,
        client_id: row.get(1)?,
        client_name: row.get(2)?,
        label: row.get(3)?,
        state: JobState::parse(&state).unwrap_or(JobState::Failed),
        position: row.get::<_, Option<i64>>(5)?.map(|p| p as u32),
        request: serde_json::from_str(&request).map_err(bad)?,
        created_at: row.get(7)?,
        started_at: row.get(8)?,
        finished_at: row.get(9)?,
        error: row.get(10)?,
        outputs: serde_json::from_str(&outputs).map_err(bad)?,
        outputs_expired: row.get::<_, i64>(12)? != 0,
        fetched_at: row.get(13)?,
    })
}

impl Db {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    pub fn open_in_memory() -> rusqlite::Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A panic while holding the lock must not brick the queue.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ------------------------------------------------------------ meta

    pub fn meta(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.conn().query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    // ------------------------------------------------------------ jobs

    /// Marks jobs that were running when the generator stopped as failed. Returns their ids.
    pub fn recover_after_restart(&self, now: i64) -> rusqlite::Result<Vec<String>> {
        let conn = self.conn();
        let ids: Vec<String> = conn
            .prepare("SELECT id FROM jobs WHERE state IN ('running', 'postprocessing')")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        conn.execute(
            "UPDATE jobs SET state = 'failed', error = ?1, finished_at = ?2, position = NULL \
             WHERE state IN ('running', 'postprocessing')",
            params![RESTART_REASON, now],
        )?;
        Ok(ids)
    }

    pub fn insert_job(&self, job: &JobRow) -> rusqlite::Result<()> {
        let conn = self.conn();
        let next_pos: i64 =
            conn.query_row("SELECT COALESCE(MAX(position) + 1, 0) FROM jobs WHERE state = 'queued'", [], |r| r.get(0))?;
        conn.execute(
            &format!("INSERT INTO jobs ({JOB_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"),
            params![
                job.id,
                job.client_id,
                job.client_name,
                job.label,
                job.state.as_str(),
                if job.state == JobState::Queued { Some(next_pos) } else { None },
                serde_json::to_string(&job.request).unwrap_or_default(),
                job.created_at,
                job.started_at,
                job.finished_at,
                job.error,
                serde_json::to_string(&job.outputs).unwrap_or_else(|_| "[]".into()),
                job.outputs_expired as i64,
                job.fetched_at,
            ],
        )?;
        Ok(())
    }

    pub fn job(&self, id: &str) -> rusqlite::Result<Option<JobRow>> {
        self.conn()
            .query_row(&format!("SELECT {JOB_COLUMNS} FROM jobs WHERE id = ?1"), [id], row_to_job)
            .optional()
    }

    /// Every job: queued ones first in run order, then the rest newest first.
    pub fn jobs(&self) -> rusqlite::Result<Vec<JobRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {JOB_COLUMNS} FROM jobs ORDER BY \
             CASE state WHEN 'running' THEN 0 WHEN 'postprocessing' THEN 0 WHEN 'queued' THEN 1 ELSE 2 END, \
             position ASC, created_at DESC"
        ))?;
        let rows = stmt.query_map([], row_to_job)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Queued job ids in run order.
    pub fn queued_ids(&self) -> rusqlite::Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id FROM jobs WHERE state = 'queued' ORDER BY position ASC, created_at ASC")?;
        let ids = stmt.query_map([], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?;
        Ok(ids)
    }

    /// Rewrites queue positions to 0..n in the given order.
    pub fn set_queue_order(&self, ids: &[String]) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for (i, id) in ids.iter().enumerate() {
            tx.execute("UPDATE jobs SET position = ?1 WHERE id = ?2 AND state = 'queued'", params![i as i64, id])?;
        }
        tx.commit()
    }

    pub fn set_state(&self, id: &str, state: JobState, error: Option<&str>, now: i64) -> rusqlite::Result<()> {
        let conn = self.conn();
        match state {
            JobState::Running | JobState::Postprocessing => conn.execute(
                "UPDATE jobs SET state = ?1, position = NULL, started_at = COALESCE(started_at, ?2) WHERE id = ?3",
                params![state.as_str(), now, id],
            )?,
            JobState::Queued => conn.execute("UPDATE jobs SET state = ?1 WHERE id = ?2", params![state.as_str(), id])?,
            _ => conn.execute(
                "UPDATE jobs SET state = ?1, position = NULL, finished_at = ?2, error = ?3 WHERE id = ?4",
                params![state.as_str(), now, error, id],
            )?,
        };
        Ok(())
    }

    pub fn set_outputs(&self, id: &str, outputs: &[OutputFile]) -> rusqlite::Result<()> {
        self.conn().execute(
            "UPDATE jobs SET outputs = ?1 WHERE id = ?2",
            params![serde_json::to_string(outputs).unwrap_or_else(|_| "[]".into()), id],
        )?;
        Ok(())
    }

    pub fn mark_fetched(&self, id: &str, now: i64) -> rusqlite::Result<()> {
        self.conn().execute("UPDATE jobs SET fetched_at = ?1 WHERE id = ?2", params![now, id])?;
        Ok(())
    }

    pub fn mark_outputs_expired(&self, id: &str) -> rusqlite::Result<()> {
        self.conn().execute("UPDATE jobs SET outputs_expired = 1 WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Finished jobs whose outputs are older than `cutoff` and not yet expired.
    pub fn jobs_past_retention(&self, cutoff: i64) -> rusqlite::Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id FROM jobs WHERE state IN ('done', 'failed', 'cancelled') AND outputs_expired = 0 \
             AND finished_at IS NOT NULL AND finished_at < ?1",
        )?;
        let ids = stmt.query_map([cutoff], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?;
        Ok(ids)
    }

    pub fn delete_job(&self, id: &str) -> rusqlite::Result<bool> {
        Ok(self.conn().execute("DELETE FROM jobs WHERE id = ?1", [id])? > 0)
    }

    // ------------------------------------------------------------ uploads

    pub fn upload(&self, id: &str) -> rusqlite::Result<Option<UploadRow>> {
        self.conn()
            .query_row(
                "SELECT id, name, size, sha256, received, complete, created_at FROM uploads WHERE id = ?1",
                [id],
                |r| {
                    Ok(UploadRow {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        size: r.get::<_, i64>(2)? as u64,
                        sha256: r.get(3)?,
                        received: r.get::<_, i64>(4)? as u64,
                        complete: r.get::<_, i64>(5)? != 0,
                        created_at: r.get(6)?,
                    })
                },
            )
            .optional()
    }

    pub fn put_upload(&self, u: &UploadRow) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT INTO uploads (id, name, size, sha256, received, complete, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, size = excluded.size, sha256 = excluded.sha256, \
             received = excluded.received, complete = excluded.complete",
            params![u.id, u.name, u.size as i64, u.sha256, u.received as i64, u.complete as i64, u.created_at],
        )?;
        Ok(())
    }

    pub fn delete_upload(&self, id: &str) -> rusqlite::Result<()> {
        self.conn().execute("DELETE FROM uploads WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn uploads_older_than(&self, cutoff: i64) -> rusqlite::Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id FROM uploads WHERE created_at < ?1")?;
        let ids = stmt.query_map([cutoff], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?;
        Ok(ids)
    }

    // ------------------------------------------------------------ tokens

    pub fn insert_token(&self, hash: &str, client_id: &str, client_name: Option<&str>, now: i64) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO tokens (hash, client_id, client_name, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![hash, client_id, client_name, now],
        )?;
        Ok(())
    }

    /// The client a token hash belongs to; also records when it was last used.
    pub fn check_token(&self, hash: &str, now: i64) -> rusqlite::Result<Option<String>> {
        let conn = self.conn();
        let client: Option<String> =
            conn.query_row("SELECT client_id FROM tokens WHERE hash = ?1", [hash], |r| r.get(0)).optional()?;
        if client.is_some() {
            conn.execute("UPDATE tokens SET last_used_at = ?1 WHERE hash = ?2", params![now, hash])?;
        }
        Ok(client)
    }

    pub fn tokens(&self) -> rusqlite::Result<Vec<TokenRow>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT client_id, client_name, created_at, last_used_at FROM tokens ORDER BY created_at DESC")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(TokenRow { client_id: r.get(0)?, client_name: r.get(1)?, created_at: r.get(2)?, last_used_at: r.get(3)? })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn revoke_all_tokens(&self) -> rusqlite::Result<usize> {
        self.conn().execute("DELETE FROM tokens", [])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meshbridge_protocol::{InputKind, JobInput, StageKind, StageSpec};

    fn job(id: &str, state: JobState) -> JobRow {
        JobRow {
            id: id.into(),
            client_id: "c".into(),
            client_name: None,
            label: Some(id.into()),
            state,
            position: None,
            request: JobRequest {
                label: None,
                inputs: vec![JobInput { kind: InputKind::Text, name: "prompt".into(), upload_id: None, text: Some("x".into()) }],
                stages: vec![StageSpec { kind: StageKind::Generate, adapter_id: "mock".into(), params: Default::default() }],
            },
            created_at: 1,
            started_at: None,
            finished_at: None,
            error: None,
            outputs: vec![],
            outputs_expired: false,
            fetched_at: None,
        }
    }

    #[test]
    fn queue_positions_and_reorder() {
        let db = Db::open_in_memory().unwrap();
        for id in ["a", "b", "c"] {
            db.insert_job(&job(id, JobState::Queued)).unwrap();
        }
        assert_eq!(db.queued_ids().unwrap(), ["a", "b", "c"]);
        db.set_queue_order(&["c".into(), "a".into(), "b".into()]).unwrap();
        assert_eq!(db.queued_ids().unwrap(), ["c", "a", "b"]);
        db.set_state("c", JobState::Running, None, 5).unwrap();
        assert_eq!(db.queued_ids().unwrap(), ["a", "b"]);
        let c = db.job("c").unwrap().unwrap();
        assert_eq!(c.position, None);
        assert_eq!(c.started_at, Some(5));
        db.insert_job(&job("d", JobState::Queued)).unwrap();
        assert_eq!(db.queued_ids().unwrap(), ["a", "b", "d"]);
    }

    #[test]
    fn running_jobs_fail_after_restart() {
        let dir = std::env::temp_dir().join(format!("mb-db-{}", crate::util::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("q ü.sqlite3");
        {
            let db = Db::open(&path).unwrap();
            db.insert_job(&job("r", JobState::Queued)).unwrap();
            db.set_state("r", JobState::Running, None, 2).unwrap();
            db.insert_job(&job("q", JobState::Queued)).unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.recover_after_restart(9).unwrap(), ["r"]);
        let r = db.job("r").unwrap().unwrap();
        assert_eq!(r.state, JobState::Failed);
        assert_eq!(r.error.as_deref(), Some(RESTART_REASON));
        assert_eq!(db.job("q").unwrap().unwrap().state, JobState::Queued);
        drop(db);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn tokens_and_uploads() {
        let db = Db::open_in_memory().unwrap();
        db.insert_token("h1", "client", Some("Mac"), 1).unwrap();
        assert_eq!(db.check_token("h1", 2).unwrap().as_deref(), Some("client"));
        assert_eq!(db.check_token("nope", 2).unwrap(), None);
        assert_eq!(db.tokens().unwrap()[0].last_used_at, Some(2));
        assert_eq!(db.revoke_all_tokens().unwrap(), 1);
        assert_eq!(db.check_token("h1", 3).unwrap(), None);

        let u = UploadRow { id: "u".into(), name: "a.png".into(), size: 3, sha256: "x".into(), received: 1, complete: false, created_at: 1 };
        db.put_upload(&u).unwrap();
        let mut u2 = u.clone();
        u2.received = 3;
        u2.complete = true;
        db.put_upload(&u2).unwrap();
        assert_eq!(db.upload("u").unwrap(), Some(u2));
        assert_eq!(db.uploads_older_than(5).unwrap(), ["u"]);
    }
}
