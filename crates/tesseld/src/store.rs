//! sqlite. one connection, on one thread, fed by a channel: writes never
//! contend and callers never block on disk.
//!
//! what's in here is a cache. the per-session raw logs are the truth and the
//! tables can be rebuilt from them, which is why changing the event model
//! never needs a data migration.
//!
//! schema note: a session row is a bag of independent nullable columns.
//! there is no `kind` column and there must never be one.

use crate::reducer::{Meta, Persisted};
use anyhow::Context;
use tessel_proto::task::{TaskEvent, TaskEventKind, TaskState};
use tessel_proto::{Attention, AttentionReason, Item, Said, SessionId, WorktreeInfo};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::sync::mpsc;
use tokio::sync::oneshot;

const SCHEMA_VERSION: i64 = 12;

enum Job {
    Save { session: Box<Persisted>, items: Vec<Item> },
    Delete { id: SessionId },
    MarkDeleted { id: SessionId, row: DeletedRow },
    Undelete { id: SessionId },
    LoadDeleted { reply: oneshot::Sender<anyhow::Result<Vec<(Persisted, DeletedRow)>>> },
    LoadSession { id: SessionId, reply: oneshot::Sender<anyhow::Result<Option<Persisted>>> },
    SaveRun { table: &'static str, id: SessionId, body: String },
    LoadRuns { table: &'static str, reply: oneshot::Sender<anyhow::Result<Vec<(SessionId, String)>>> },
    SaveTask { id: String, body: String, events: Vec<EventRow> },
    LoadEvents { since: Option<i64>, task: Option<String>, limit: u32, reply: oneshot::Sender<anyhow::Result<Vec<TaskEvent>>> },
    EventMarks { reply: oneshot::Sender<anyhow::Result<EventMarks>> },
    LoadTasks { reply: oneshot::Sender<anyhow::Result<Vec<String>>> },
    LoadSessions { reply: oneshot::Sender<anyhow::Result<Vec<Persisted>>> },
    LoadItems { id: SessionId, reply: oneshot::Sender<anyhow::Result<Vec<Item>>> },
    Find { text: String, limit: u32, reply: oneshot::Sender<anyhow::Result<Vec<Said>>> },
    Spend { since: u64, reply: oneshot::Sender<anyhow::Result<Vec<(u64, f64)>>> },
    /// resolves once everything queued before it is on disk.
    Flush { reply: oneshot::Sender<()> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct EventRow {
    pub event: TaskEvent,
    pub build: String,
    pub extra: serde_json::Value,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventMarks {
    pub last_id: i64,
    pub seqs: std::collections::HashMap<String, i64>,
    pub moved: std::collections::HashMap<String, u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeletedRow {
    pub deleted_ms: u64,
    pub workspace_removed: bool,
    pub kept: Option<String>,
}

#[derive(Clone)]
pub struct Store {
    tx: mpsc::Sender<Job>,
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        migrate(&conn)?;
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new().name("tessel-store".into()).spawn(move || run(conn, rx))?;
        Ok(Self { tx })
    }

    /// queue a session row and the items that changed. returns immediately.
    pub fn save(&self, session: Persisted, items: Vec<Item>) {
        let _ = self.tx.send(Job::Save { session: Box::new(session), items });
    }

    pub fn delete(&self, id: SessionId) {
        let _ = self.tx.send(Job::Delete { id });
    }

    pub fn mark_deleted(&self, id: SessionId, row: DeletedRow) {
        let _ = self.tx.send(Job::MarkDeleted { id, row });
    }

    pub fn undelete(&self, id: SessionId) {
        let _ = self.tx.send(Job::Undelete { id });
    }

    pub async fn load_deleted(&self) -> anyhow::Result<Vec<(Persisted, DeletedRow)>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Job::LoadDeleted { reply }).ok().context("store thread is gone")?;
        rx.await.context("store thread is gone")?
    }

    pub async fn load_session(&self, id: SessionId) -> anyhow::Result<Option<Persisted>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Job::LoadSession { id, reply }).ok().context("store thread is gone")?;
        rx.await.context("store thread is gone")?
    }

    pub fn save_run(&self, id: SessionId, body: String) {
        let _ = self.tx.send(Job::SaveRun { table: "runs", id, body });
    }

    pub async fn load_runs(&self) -> anyhow::Result<Vec<(SessionId, String)>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Job::LoadRuns { table: "runs", reply }).ok().context("store thread is gone")?;
        rx.await.context("store thread is gone")?
    }

    pub fn save_task(&self, id: &str, body: String, events: Vec<EventRow>) {
        let _ = self.tx.send(Job::SaveTask { id: id.to_owned(), body, events });
    }

    pub async fn task_events(&self, since: Option<i64>, task: Option<String>, limit: u32) -> anyhow::Result<Vec<TaskEvent>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Job::LoadEvents { since, task, limit, reply }).ok().context("store thread is gone")?;
        rx.await.context("store thread is gone")?
    }

    pub async fn event_marks(&self) -> anyhow::Result<EventMarks> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Job::EventMarks { reply }).ok().context("store thread is gone")?;
        rx.await.context("store thread is gone")?
    }

    pub async fn load_tasks(&self) -> anyhow::Result<Vec<String>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Job::LoadTasks { reply }).ok().context("store thread is gone")?;
        rx.await.context("store thread is gone")?
    }

    pub fn save_proof(&self, id: SessionId, body: String) {
        let _ = self.tx.send(Job::SaveRun { table: "proofs", id, body });
    }

    pub async fn find(&self, text: String, limit: u32) -> anyhow::Result<Vec<Said>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Job::Find { text, limit, reply }).ok().context("store thread is gone")?;
        rx.await.context("store thread is gone")?
    }

    pub async fn spend_by_hour(&self, since: u64) -> anyhow::Result<Vec<(u64, f64)>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Job::Spend { since, reply }).ok().context("store thread is gone")?;
        rx.await.context("store thread is gone")?
    }

    pub async fn load_proofs(&self) -> anyhow::Result<Vec<(SessionId, String)>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Job::LoadRuns { table: "proofs", reply }).ok().context("store thread is gone")?;
        rx.await.context("store thread is gone")?
    }

    pub async fn load_sessions(&self) -> anyhow::Result<Vec<Persisted>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Job::LoadSessions { reply }).ok().context("store thread is gone")?;
        rx.await.context("store thread is gone")?
    }

    pub async fn load_items(&self, id: SessionId) -> anyhow::Result<Vec<Item>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Job::LoadItems { id, reply }).ok().context("store thread is gone")?;
        rx.await.context("store thread is gone")?
    }

    pub async fn flush(&self) {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(Job::Flush { reply }).is_ok() {
            let _ = rx.await;
        }
    }
}

fn migrate(conn: &Connection) -> anyhow::Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    anyhow::ensure!(
        version <= SCHEMA_VERSION,
        "this database was written by a newer tessel (schema {version}, this build knows {SCHEMA_VERSION})"
    );
    if version < 1 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE sessions (
                 id               TEXT PRIMARY KEY,
                 goal             TEXT NOT NULL,
                 cwd              TEXT NOT NULL,
                 worktree_repo    TEXT,
                 worktree_branch  TEXT,
                 parent           TEXT,
                 created_ms       INTEGER NOT NULL,
                 updated_ms       INTEGER NOT NULL,
                 seq              INTEGER NOT NULL,
                 attention_reason TEXT,
                 attention_since  INTEGER,
                 attention_seq    INTEGER,
                 model            TEXT,
                 agent_session_id TEXT,
                 cost_usd         REAL NOT NULL DEFAULT 0,
                 turn_open        INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE items (
                 session TEXT NOT NULL,
                 id      TEXT NOT NULL,
                 ord     INTEGER NOT NULL,
                 body    TEXT NOT NULL,
                 PRIMARY KEY (session, id)
             );
             CREATE INDEX items_by_order ON items (session, ord);
             PRAGMA user_version = 1;
             COMMIT;",
        )?;
    }
    if version < 2 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE sessions ADD COLUMN permission_mode TEXT;
             ALTER TABLE sessions ADD COLUMN context_used INTEGER;
             ALTER TABLE sessions ADD COLUMN context_window INTEGER;
             ALTER TABLE sessions ADD COLUMN linked_dirs TEXT;
             PRAGMA user_version = 2;
             COMMIT;",
        )?;
    }
    if version < 3 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE sessions ADD COLUMN effort TEXT;
             ALTER TABLE sessions ADD COLUMN fast INTEGER NOT NULL DEFAULT 0;
             PRAGMA user_version = 3;
             COMMIT;",
        )?;
    }
    if version < 4 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE sessions ADD COLUMN mcp TEXT;
             PRAGMA user_version = 4;
             COMMIT;",
        )?;
    }
    if version < 5 {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE sessions ADD COLUMN visual INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE sessions ADD COLUMN visual_bash INTEGER NOT NULL DEFAULT 0;
             PRAGMA user_version = 5;
             COMMIT;",
        )?;
    }
    if version < 6 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE deleted (
                 id                TEXT PRIMARY KEY,
                 deleted_ms        INTEGER NOT NULL,
                 workspace_removed INTEGER NOT NULL DEFAULT 0,
                 kept              TEXT
             );
             PRAGMA user_version = 6;
             COMMIT;",
        )?;
    }
    if version < 7 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE runs (
                 id   TEXT PRIMARY KEY,
                 body TEXT NOT NULL
             );
             PRAGMA user_version = 7;
             COMMIT;",
        )?;
    }
    if version < 8 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE proofs (
                 id   TEXT PRIMARY KEY,
                 body TEXT NOT NULL
             );
             PRAGMA user_version = 8;
             COMMIT;",
        )?;
    }
    if version < 9 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE tasks (
                 id   TEXT PRIMARY KEY,
                 body TEXT NOT NULL
             );
             PRAGMA user_version = 9;
             COMMIT;",
        )?;
    }
    if version < 10 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE task_events (
                 id         INTEGER PRIMARY KEY,
                 task_id    TEXT NOT NULL,
                 seq        INTEGER NOT NULL,
                 at_ms      INTEGER NOT NULL,
                 kind       TEXT NOT NULL,
                 from_state TEXT,
                 to_state   TEXT NOT NULL,
                 detail     TEXT NOT NULL,
                 cost_usd   REAL,
                 build      TEXT NOT NULL,
                 UNIQUE (task_id, seq)
             );
             PRAGMA user_version = 10;
             COMMIT;",
        )?;
    }
    if version < 11 {
        let has: bool = conn.prepare("SELECT 1 FROM pragma_table_info('sessions') WHERE name = 'attention_note'")?.exists([])?;
        conn.execute_batch(if has { "PRAGMA user_version = 11;" } else { "BEGIN; ALTER TABLE sessions ADD COLUMN attention_note TEXT; PRAGMA user_version = 11; COMMIT;" })?;
    }
    if version < 12 {
        let has: bool = conn.prepare("SELECT 1 FROM pragma_table_info('sessions') WHERE name = 'team'")?.exists([])?;
        conn.execute_batch(if has { "PRAGMA user_version = 12;" } else { "BEGIN; ALTER TABLE sessions ADD COLUMN team TEXT; PRAGMA user_version = 12; COMMIT;" })?;
    }
    Ok(())
}

fn run(mut conn: Connection, rx: mpsc::Receiver<Job>) {
    while let Ok(job) = rx.recv() {
        match job {
            Job::Save { session, items } => {
                if let Err(e) = save(&mut conn, &session, &items) {
                    eprintln!("tesseld: store: saving session {}: {e:#}", session.meta.id);
                }
            }
            Job::Delete { id } => {
                let id = id.to_string();
                let r = conn
                    .execute("DELETE FROM items WHERE session = ?1", params![id])
                    .and_then(|_| conn.execute("DELETE FROM sessions WHERE id = ?1", params![id]))
                    .and_then(|_| conn.execute("DELETE FROM deleted WHERE id = ?1", params![id]))
                    .and_then(|_| conn.execute("DELETE FROM runs WHERE id = ?1", params![id]))
                    .and_then(|_| conn.execute("DELETE FROM proofs WHERE id = ?1", params![id]));
                if let Err(e) = r {
                    eprintln!("tesseld: store: deleting session {id}: {e:#}");
                }
            }
            Job::MarkDeleted { id, row } => {
                let r = conn.execute(
                    "INSERT INTO deleted (id, deleted_ms, workspace_removed, kept) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(id) DO UPDATE SET deleted_ms = excluded.deleted_ms, workspace_removed = excluded.workspace_removed, kept = excluded.kept",
                    params![id.to_string(), row.deleted_ms as i64, row.workspace_removed, row.kept],
                );
                if let Err(e) = r {
                    eprintln!("tesseld: store: marking {id} deleted: {e:#}");
                }
            }
            Job::Undelete { id } => {
                if let Err(e) = conn.execute("DELETE FROM deleted WHERE id = ?1", params![id.to_string()]) {
                    eprintln!("tesseld: store: bringing {id} back: {e:#}");
                }
            }
            Job::LoadDeleted { reply } => {
                let _ = reply.send(load_deleted(&conn));
            }
            Job::LoadSession { id, reply } => {
                let _ = reply.send(load_rows(&conn, &format!("WHERE id = '{id}'")).map(|mut v| v.pop()));
            }
            Job::SaveRun { table, id, body } => {
                let r = conn.execute(&format!("INSERT INTO {table} (id, body) VALUES (?1, ?2) ON CONFLICT(id) DO UPDATE SET body = excluded.body"), params![id.to_string(), body]);
                if let Err(e) = r {
                    eprintln!("tesseld: store: saving run {id}: {e:#}");
                }
            }
            Job::SaveTask { id, body, events } => {
                if let Err(e) = save_task(&mut conn, &id, &body, &events) {
                    eprintln!("tesseld: store: saving task {id}: {e:#}");
                }
            }
            Job::LoadEvents { since, task, limit, reply } => {
                let _ = reply.send(load_events(&conn, since, task.as_deref(), limit));
            }
            Job::EventMarks { reply } => {
                let _ = reply.send(event_marks(&conn));
            }
            Job::LoadTasks { reply } => {
                let load = || -> anyhow::Result<Vec<String>> {
                    let mut stmt = conn.prepare("SELECT body FROM tasks")?;
                    let rows: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
                    Ok(rows)
                };
                let _ = reply.send(load());
            }
            Job::LoadRuns { table, reply } => {
                let load = || -> anyhow::Result<Vec<(SessionId, String)>> {
                    let mut stmt = conn.prepare(&format!("SELECT id, body FROM {table}"))?;
                    let rows: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
                    Ok(rows.into_iter().filter_map(|(id, body)| id.parse().ok().map(|id| (id, body))).collect())
                };
                let _ = reply.send(load());
            }
            Job::LoadSessions { reply } => {
                let _ = reply.send(load_sessions(&conn));
            }
            Job::Find { text, limit, reply } => {
                let _ = reply.send(find(&conn, &text, limit as usize));
            }
            Job::Spend { since, reply } => {
                let load = || -> anyhow::Result<Vec<(u64, f64)>> {
                    let mut stmt = conn.prepare(
                        "SELECT (CAST(json_extract(body, '$.finished_ms') AS INTEGER) / 3600000) * 3600000 AS hour, SUM(json_extract(body, '$.cost_usd')) \
                         FROM items WHERE body LIKE '%\"kind\":\"turn\"%' AND json_extract(body, '$.finished_ms') >= ?1 AND json_extract(body, '$.cost_usd') IS NOT NULL \
                         GROUP BY hour ORDER BY hour",
                    )?;
                    let rows = stmt.query_map([since as i64], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, f64>(1)?)))?.collect::<Result<_, _>>()?;
                    Ok(rows)
                };
                let _ = reply.send(load());
            }
            Job::LoadItems { id, reply } => {
                let _ = reply.send(load_items(&conn, id));
            }
            Job::Flush { reply } => {
                let _ = reply.send(());
            }
        }
    }
}

fn save(conn: &mut Connection, p: &Persisted, items: &[Item]) -> anyhow::Result<()> {
    let tx = conn.transaction()?;
    let reason = p.attention.as_ref().map(|a| serde_json::to_value(a.reason)).transpose()?;
    let reason = reason.as_ref().and_then(|v| v.as_str());
    tx.execute(
        "INSERT INTO sessions (id, goal, cwd, worktree_repo, worktree_branch, parent, created_ms, updated_ms, seq,
                               attention_reason, attention_since, attention_seq, model, agent_session_id, cost_usd, turn_open,
                               permission_mode, context_used, context_window, linked_dirs, effort, fast, mcp, visual, attention_note, team)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)
         ON CONFLICT(id) DO UPDATE SET
             goal = excluded.goal, cwd = excluded.cwd, worktree_repo = excluded.worktree_repo,
             worktree_branch = excluded.worktree_branch, parent = excluded.parent, updated_ms = excluded.updated_ms,
             seq = excluded.seq, attention_reason = excluded.attention_reason, attention_since = excluded.attention_since,
             attention_seq = excluded.attention_seq, model = excluded.model, agent_session_id = excluded.agent_session_id,
             cost_usd = excluded.cost_usd, turn_open = excluded.turn_open, permission_mode = excluded.permission_mode,
             context_used = excluded.context_used, context_window = excluded.context_window, linked_dirs = excluded.linked_dirs,
             effort = excluded.effort, fast = excluded.fast, mcp = excluded.mcp, visual = excluded.visual, attention_note = excluded.attention_note",
        params![
            p.meta.id.to_string(),
            p.meta.goal,
            p.meta.cwd,
            p.meta.worktree.as_ref().map(|w| w.repo.as_str()),
            p.meta.worktree.as_ref().map(|w| w.branch.as_str()),
            p.meta.parent.map(|s| s.to_string()),
            p.meta.created_ms as i64,
            p.updated_ms as i64,
            p.seq as i64,
            reason,
            p.attention.as_ref().map(|a| a.since_ms as i64),
            p.attention.as_ref().map(|a| a.seq as i64),
            p.model,
            p.agent_session_id,
            p.cost_usd,
            p.turn_open,
            p.permission_mode,
            p.context_used.map(|n| n as i64),
            p.context_window.map(|n| n as i64),
            (!p.meta.linked_dirs.is_empty()).then(|| serde_json::to_string(&p.meta.linked_dirs)).transpose()?,
            p.effort,
            p.fast,
            (!p.mcp.is_empty()).then(|| serde_json::to_string(&p.mcp)).transpose()?,
            p.visual,
            p.attention.as_ref().and_then(|a| a.note.as_deref()),
            p.meta.team,
        ],
    )?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO items (session, id, ord, body) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(session, id) DO UPDATE SET body = excluded.body",
        )?;
        let sid = p.meta.id.to_string();
        for item in items {
            stmt.execute(params![sid, item.id.as_str(), item.order as i64, serde_json::to_string(item)?])?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn save_task(conn: &mut Connection, id: &str, body: &str, events: &[EventRow]) -> anyhow::Result<()> {
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO task_events (id, task_id, seq, at_ms, kind, from_state, to_state, detail, cost_usd, build) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?;
        for r in events {
            let e = &r.event;
            let mut detail = match &r.extra {
                serde_json::Value::Object(o) => o.clone(),
                _ => serde_json::Map::new(),
            };
            detail.insert("say".into(), serde_json::Value::String(e.detail.clone()));
            if let Some(f) = e.failure {
                detail.insert("failure".into(), serde_json::to_value(f)?);
            }
            stmt.execute(params![
                e.id,
                e.task_id,
                e.seq,
                e.at_ms as i64,
                e.kind.word(),
                e.from.map(TaskState::word),
                e.to.word(),
                serde_json::Value::Object(detail).to_string(),
                e.cost_usd,
                r.build,
            ])?;
        }
    }
    tx.execute("INSERT INTO tasks (id, body) VALUES (?1, ?2) ON CONFLICT(id) DO UPDATE SET body = excluded.body", params![id, body])?;
    tx.commit()?;
    Ok(())
}

fn word<T: serde::de::DeserializeOwned>(w: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(w.to_owned())).ok()
}

fn load_events(conn: &Connection, since: Option<i64>, task: Option<&str>, limit: u32) -> anyhow::Result<Vec<TaskEvent>> {
    let limit = limit.clamp(1, 10_000) as i64;
    let newest = since.is_none();
    let sql = format!(
        "SELECT id, task_id, seq, at_ms, kind, from_state, to_state, detail, cost_usd FROM task_events WHERE id > ?1 AND (?2 IS NULL OR task_id = ?2) ORDER BY id {} LIMIT ?3",
        if newest { "DESC" } else { "ASC" }
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![since.unwrap_or(0), task, limit], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, Option<f64>>(8)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, task_id, seq, at_ms, kind, from, to, detail, cost_usd) = row?;
        let detail: serde_json::Value = serde_json::from_str(&detail).unwrap_or_default();
        out.push(TaskEvent {
            id,
            task_id,
            seq,
            at_ms: at_ms as u64,
            kind: word(&kind).unwrap_or(TaskEventKind::Unknown),
            from: from.and_then(|f| word(&f)),
            to: word(&to).unwrap_or(TaskState::Unknown),
            detail: detail.get("say").and_then(|s| s.as_str()).unwrap_or_default().to_owned(),
            cost_usd,
            failure: detail.get("failure").and_then(|f| serde_json::from_value(f.clone()).ok()),
        });
    }
    if newest {
        out.reverse();
    }
    Ok(out)
}

fn event_marks(conn: &Connection) -> anyhow::Result<EventMarks> {
    let last_id: i64 = conn.query_row("SELECT COALESCE(MAX(id), 0) FROM task_events", [], |r| r.get(0))?;
    let mut stmt = conn.prepare("SELECT task_id, MAX(seq) FROM task_events GROUP BY task_id")?;
    let seqs = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?.collect::<Result<_, _>>()?;
    let mut stmt = conn.prepare("SELECT task_id, MAX(at_ms) FROM task_events WHERE from_state IS NOT to_state GROUP BY task_id")?;
    let moved = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)))?.collect::<Result<_, _>>()?;
    Ok(EventMarks { last_id, seqs, moved })
}

fn load_sessions(conn: &Connection) -> anyhow::Result<Vec<Persisted>> {
    load_rows(conn, "WHERE id NOT IN (SELECT id FROM deleted)")
}

fn load_deleted(conn: &Connection) -> anyhow::Result<Vec<(Persisted, DeletedRow)>> {
    let mut stmt = conn.prepare("SELECT id, deleted_ms, workspace_removed, kept FROM deleted")?;
    let rows: Vec<(String, i64, bool, Option<String>)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<_, _>>()?;
    let mut by_id: std::collections::HashMap<String, DeletedRow> =
        rows.into_iter().map(|(id, deleted_ms, workspace_removed, kept)| (id, DeletedRow { deleted_ms: deleted_ms as u64, workspace_removed, kept })).collect();
    let sessions = load_rows(conn, "WHERE id IN (SELECT id FROM deleted)")?;
    Ok(sessions.into_iter().filter_map(|p| by_id.remove(&p.meta.id.to_string()).map(|d| (p, d))).collect())
}

fn load_rows(conn: &Connection, filter: &str) -> anyhow::Result<Vec<Persisted>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT id, goal, cwd, worktree_repo, worktree_branch, parent, created_ms, updated_ms, seq,
                attention_reason, attention_since, attention_seq, model, agent_session_id, cost_usd, turn_open,
                permission_mode, context_used, context_window, linked_dirs, effort, fast, mcp, visual, attention_note, team
         FROM sessions {filter} ORDER BY created_ms"
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, i64>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, i64>(8)?,
            r.get::<_, Option<String>>(9)?,
            r.get::<_, Option<i64>>(10)?,
            r.get::<_, Option<i64>>(11)?,
            r.get::<_, Option<String>>(12)?,
            r.get::<_, Option<String>>(13)?,
            r.get::<_, f64>(14)?,
            r.get::<_, bool>(15)?,
            r.get::<_, Option<String>>(16)?,
            r.get::<_, Option<i64>>(17)?,
            r.get::<_, Option<i64>>(18)?,
            r.get::<_, Option<String>>(19)?,
            r.get::<_, Option<String>>(20)?,
            r.get::<_, bool>(21)?,
            r.get::<_, Option<String>>(22)?,
            r.get::<_, bool>(23)?,
            r.get::<_, Option<String>>(24)?,
            r.get::<_, Option<String>>(25)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, goal, cwd, wt_repo, wt_branch, parent, created, updated, seq, reason, since, aseq, model, agent_sid, cost, turn_open, mode, used, window, linked, effort, fast, mcp, visual, note, team) = row?;
        // a row we can't make sense of is skipped, not fatal: one bad session must not take the rest down.
        let Ok(id) = id.parse::<SessionId>() else {
            eprintln!("tesseld: store: skipping session with unreadable id {id:?}");
            continue;
        };
        let attention = match (reason, since, aseq) {
            (Some(reason), Some(since), Some(aseq)) => {
                let reason: AttentionReason = serde_json::from_value(serde_json::Value::String(reason)).unwrap_or(AttentionReason::Unknown);
                Some(Attention { reason, since_ms: since as u64, seq: aseq as u64, note })
            }
            _ => None,
        };
        let worktree = match (wt_repo, wt_branch) {
            (Some(repo), Some(branch)) => Some(WorktreeInfo { repo, branch }),
            _ => None,
        };
        out.push(Persisted {
            meta: Meta {
                id,
                goal,
                cwd,
                worktree,
                parent: parent.and_then(|p| p.parse().ok()),
                created_ms: created as u64,
                linked_dirs: linked.and_then(|l| serde_json::from_str(&l).ok()).unwrap_or_default(),
                team,
            },
            seq: seq as u64,
            attention,
            model,
            permission_mode: mode,
            effort,
            fast,
            context_used: used.map(|n| n as u64),
            context_window: window.map(|n| n as u64),
            agent_session_id: agent_sid,
            cost_usd: cost,
            turn_open,
            updated_ms: updated as u64,
            mcp: mcp.and_then(|m| serde_json::from_str(&m).ok()).unwrap_or_default(),
            visual,
        });
    }
    Ok(out)
}

const FROM_ONE_CHAT: usize = 3;

fn find(conn: &Connection, text: &str, limit: usize) -> anyhow::Result<Vec<Said>> {
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    if words.iter().all(|w| w.chars().count() < 2) {
        return Ok(Vec::new());
    }
    let like = |w: &str| -> String {
        let inner: String = w
            .chars()
            .map(|c| match c {
                '%' | '_' | '!' => format!("!{c}"),
                '"' | '\\' | '\0'..='\x1f' => "%".into(),
                c if c.is_ascii() => c.to_string(),
                _ => "%".into(),
            })
            .collect();
        format!("%{inner}%")
    };
    let holds = (0..words.len()).map(|i| format!("AND i.body LIKE ?{} ESCAPE '!'", i + 1)).collect::<Vec<_>>().join(" ");
    let mut stmt = conn.prepare(&format!(
        "SELECT i.session, i.body FROM items i JOIN sessions s ON s.id = i.session \
         WHERE i.session NOT IN (SELECT id FROM deleted) AND (i.body LIKE '%\"kind\":\"user\"%' OR i.body LIKE '%\"kind\":\"text\"%') {holds} \
         ORDER BY s.updated_ms DESC, i.session, i.ord DESC"
    ))?;
    let mut rows = stmt.query(rusqlite::params_from_iter(words.iter().map(|w| like(w))))?;
    let mut out: Vec<Said> = Vec::new();
    while let Some(r) = rows.next()? {
        if out.len() >= limit {
            break;
        }
        let (id, body): (String, String) = (r.get(0)?, r.get(1)?);
        let (Ok(session), Ok(item)) = (id.parse::<SessionId>(), serde_json::from_str::<Item>(&body)) else { continue };
        let (by_you, said) = match &item.body {
            tessel_proto::ItemBody::User { text, .. } => (true, text),
            tessel_proto::ItemBody::Text { text, .. } => (false, text),
            _ => continue,
        };
        if item.parent.is_some() || out.iter().rev().take_while(|s| s.session == session).count() >= FROM_ONE_CHAT {
            continue;
        }
        if let Some(part) = part_with(said, &words) {
            out.push(Said { session, item: item.id, at_ms: item.created_ms, by_you, part });
        }
    }
    Ok(out)
}

fn part_with(said: &str, words: &[String]) -> Option<String> {
    let flat: Vec<char> = said.split_whitespace().collect::<Vec<_>>().join(" ").chars().collect();
    let low: Vec<char> = flat.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let at = |w: &String| {
        let w: Vec<char> = w.chars().collect();
        low.windows(w.len()).position(|x| x == w)
    };
    let first = words.iter().map(at).collect::<Option<Vec<_>>>()?.into_iter().min()?;
    let mut from = first.saturating_sub(40);
    while from > 0 && from < first && flat[from - 1] != ' ' {
        from += 1;
    }
    let to = (from + 180).min(flat.len());
    let cut: String = flat[from..to].iter().collect();
    Some(format!("{}{}{}", if from > 0 { "…" } else { "" }, cut.trim(), if to < flat.len() { "…" } else { "" }))
}

fn load_items(conn: &Connection, id: SessionId) -> anyhow::Result<Vec<Item>> {
    let mut stmt = conn.prepare("SELECT body FROM items WHERE session = ?1 ORDER BY ord")?;
    let rows = stmt.query_map(params![id.to_string()], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for body in rows {
        match serde_json::from_str::<Item>(&body?) {
            Ok(item) => out.push(item),
            Err(e) => eprintln!("tesseld: store: skipping unreadable item in {id}: {e}"),
        }
    }
    Ok(out)
}

/// for tests and tools: is there a row for this session?
pub fn session_exists(path: &Path, id: SessionId) -> anyhow::Result<bool> {
    let conn = Connection::open(path)?;
    let found: Option<i64> = conn
        .query_row("SELECT 1 FROM sessions WHERE id = ?1", params![id.to_string()], |r| r.get(0))
        .optional()?;
    Ok(found.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessel_proto::{ItemBody, ItemId};

    fn persisted(id: SessionId) -> Persisted {
        Persisted {
            meta: Meta {
                id,
                goal: "ship it".into(),
                cwd: "/work/repo".into(),
                worktree: Some(WorktreeInfo { repo: "/work/repo".into(), branch: "tessel/x".into() }),
                parent: Some(SessionId::new()),
                created_ms: 10,
                linked_dirs: vec!["/work/other".into()],
                team: Some("gdpr/Reader".into()),
            },
            seq: 7,
            attention: Some(Attention { reason: AttentionReason::Finished, since_ms: 99, seq: 6, note: None }),
            model: Some("m".into()),
            permission_mode: Some("plan".into()),
            effort: Some("xhigh".into()),
            fast: true,
            context_used: Some(41_000),
            context_window: Some(1_000_000),
            agent_session_id: Some("agent-1".into()),
            cost_usd: 1.25,
            turn_open: true,
            updated_ms: 100,
            mcp: vec![tessel_proto::McpServer { name: "tessel".into(), status: "connected".into(), scope: None }],
            visual: true,
        }
    }

    fn item(id: &str, order: u64, text: &str) -> Item {
        Item { id: ItemId::from(id), parent: None, seq: order, order, created_ms: 1, body: ItemBody::Text { text: text.into(), streaming: false } }
    }

    #[tokio::test]
    async fn what_was_said_is_found_by_any_words_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("p.db")).unwrap();
        let (old, new, gone) = (SessionId::new(), SessionId::new(), SessionId::new());
        let you = |id: &str, order: u64, text: &str| Item { body: ItemBody::User { text: text.into(), attachments: vec![] }, ..item(id, order, "") };
        store.save(Persisted { updated_ms: 1, ..persisted(old) }, vec![you("a", 1, "the \"Webhook\" secret\nis 100% wrong"), item("b", 2, "Rotated the webhook secret.")]);
        let many = (0..9).map(|i| item(&format!("m{i}"), i, &format!("{} webhook secret café {i}", "word ".repeat(60)))).collect();
        store.save(Persisted { updated_ms: 2, ..persisted(new) }, many);
        store.save(persisted(gone), vec![item("g", 1, "webhook secret")]);
        store.mark_deleted(gone, DeletedRow { deleted_ms: 1, workspace_removed: false, kept: None });
        let found = store.find("SECRET webhook".into(), 30).await.unwrap();
        assert_eq!(found.iter().map(|f| f.session).collect::<Vec<_>>(), [new, new, new, old, old], "the chat used last first, three from each at most, and none that was deleted");
        assert!(found[0].part.starts_with("…word") && found[0].part.contains("webhook secret café 8"), "{}", found[0].part);
        let quoted = store.find("\"webhook\" 100%".into(), 30).await.unwrap();
        assert_eq!(quoted.iter().map(|f| (f.by_you, f.part.as_str())).collect::<Vec<_>>(), [(true, "the \"Webhook\" secret is 100% wrong")]);
        assert_eq!(store.find("CAFÉ".into(), 1).await.unwrap().len(), 1);
        assert!(store.find("kind".into(), 30).await.unwrap().is_empty(), "only what was said, not how it's kept");
        assert!(store.find(" w ".into(), 30).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn what_was_spent_is_counted_by_the_hour_each_turn_finished_in_not_by_the_chat() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("p.db")).unwrap();
        let hour = 3_600_000u64;
        let turn = |id: &str, at: u64, cost: Option<f64>| -> Item {
            let mut v = serde_json::json!({"id": id, "seq": 1, "order": 1, "created_ms": at, "kind": "turn", "started_ms": at - 10, "finished_ms": at});
            if let Some(c) = cost {
                v["cost_usd"] = serde_json::json!(c);
            }
            serde_json::from_value(v).unwrap()
        };
        let old = SessionId::new();
        let mut p = persisted(old);
        p.cost_usd = 900.0;
        store.save(p, vec![turn("a", 100 * hour + 5, Some(800.0)), turn("b", 200 * hour + 5, Some(1.5)), turn("c", 200 * hour + 900, Some(0.5)), turn("d", 201 * hour, None)]);
        store.save(persisted(SessionId::new()), vec![item("x", 1, "hello"), turn("e", 201 * hour + 1, Some(0.25))]);
        store.flush().await;
        assert_eq!(store.spend_by_hour(150 * hour).await.unwrap(), vec![(200 * hour, 2.0), (201 * hour, 0.25)], "a chat's old turns don't count today, however much it cost over its life");
    }

    #[tokio::test]
    async fn a_session_and_its_items_survive_a_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        let id = SessionId::new();
        let p = persisted(id);
        {
            let store = Store::open(&path).unwrap();
            store.save(p.clone(), vec![item("b", 2, "second"), item("a", 1, "first")]);
            // an upsert replaces the item, it does not duplicate it.
            store.save(p.clone(), vec![item("a", 1, "first, edited")]);
            store.flush().await;
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.load_sessions().await.unwrap(), vec![p]);
        let items = store.load_items(id).await.unwrap();
        assert_eq!(items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["a", "b"], "in transcript order");
        assert!(matches!(&items[0].body, ItemBody::Text { text, .. } if text == "first, edited"));
    }

    #[tokio::test]
    async fn every_optional_attribute_is_independently_absent() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("p.db")).unwrap();
        let mut p = persisted(SessionId::new());
        p.meta.worktree = None;
        p.meta.parent = None;
        p.attention = None;
        p.model = None;
        p.agent_session_id = None;
        p.turn_open = false;
        store.save(p.clone(), vec![]);
        assert_eq!(store.load_sessions().await.unwrap(), vec![p]);
    }

    #[tokio::test]
    async fn delete_removes_the_session_and_its_items() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        let store = Store::open(&path).unwrap();
        let (keep, gone) = (SessionId::new(), SessionId::new());
        store.save(persisted(keep), vec![item("a", 1, "x")]);
        store.save(persisted(gone), vec![item("a", 1, "y")]);
        store.delete(gone);
        store.flush().await;
        assert!(session_exists(&path, keep).unwrap());
        assert!(!session_exists(&path, gone).unwrap());
        assert!(store.load_items(gone).await.unwrap().is_empty());
        assert_eq!(store.load_items(keep).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_item_from_a_newer_build_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        let store = Store::open(&path).unwrap();
        let id = SessionId::new();
        store.save(persisted(id), vec![item("a", 1, "x")]);
        store.flush().await;
        let conn = Connection::open(&path).unwrap();
        conn.execute(
            "INSERT INTO items (session, id, ord, body) VALUES (?1, 'future', 2, ?2)",
            params![id.to_string(), r#"{"id":"future","seq":2,"order":2,"created_ms":1,"kind":"hologram","beam":true}"#],
        )
        .unwrap();
        conn.execute("INSERT INTO items (session, id, ord, body) VALUES (?1, 'junk', 3, 'not json')", params![id.to_string()]).unwrap();
        let items = store.load_items(id).await.unwrap();
        assert_eq!(items.len(), 2, "the unknown kind loads, the corrupt row is skipped");
        assert_eq!(items[1].body, ItemBody::Unknown);
    }

    #[test]
    fn a_database_from_an_older_tessel_is_brought_up_to_date_with_its_sessions_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        // exactly what version 1 wrote.
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, goal TEXT NOT NULL, cwd TEXT NOT NULL, worktree_repo TEXT, worktree_branch TEXT,
                 parent TEXT, created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL, seq INTEGER NOT NULL, attention_reason TEXT,
                 attention_since INTEGER, attention_seq INTEGER, model TEXT, agent_session_id TEXT, cost_usd REAL NOT NULL DEFAULT 0,
                 turn_open INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE items (session TEXT NOT NULL, id TEXT NOT NULL, ord INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY (session, id));
             CREATE INDEX items_by_order ON items (session, ord);
             INSERT INTO sessions (id, goal, cwd, created_ms, updated_ms, seq, model, cost_usd)
                 VALUES ('00000000-0000-4000-8000-000000000001', 'old one', '/w', 1, 2, 3, 'm', 0.5);
             PRAGMA user_version = 1;",
        )
        .unwrap();
        drop(conn);
        drop(Store::open(&path).unwrap());
        let sessions = load_sessions(&Connection::open(&path).unwrap()).unwrap();
        assert_eq!(sessions.len(), 1);
        let p = &sessions[0];
        assert_eq!((p.meta.goal.as_str(), p.seq, p.model.as_deref(), p.cost_usd), ("old one", 3, Some("m"), 0.5));
        assert_eq!((p.permission_mode.clone(), p.context_used, p.context_window), (None, None, None));
    }

    fn logged(id: i64, task: &str, seq: i64, kind: TaskEventKind, from: Option<TaskState>, to: TaskState) -> EventRow {
        let event = TaskEvent { id, task_id: task.into(), seq, at_ms: 1000 * id as u64, kind, from, to, detail: format!("{} {seq}", kind.word()), cost_usd: (id == 2).then_some(0.25), failure: (id == 3).then_some(tessel_proto::task::FailureClass::VerifyFailed) };
        EventRow { event, build: "0.1.0".into(), extra: serde_json::json!({"sha": "abc"}) }
    }

    #[tokio::test]
    async fn a_task_and_what_happened_to_it_are_written_together_and_read_back_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        let rows = [
            logged(1, "a", 1, TaskEventKind::Created, None, TaskState::Ready),
            logged(2, "a", 2, TaskEventKind::Dispatched, Some(TaskState::Ready), TaskState::Running),
            logged(3, "b", 1, TaskEventKind::Created, None, TaskState::Draft),
            logged(4, "a", 3, TaskEventKind::Watchdog, Some(TaskState::Running), TaskState::Running),
        ];
        {
            let store = Store::open(&path).unwrap();
            store.save_task("a", "{\"id\":\"a\"}".into(), rows[..2].to_vec());
            store.save_task("b", "{\"id\":\"b\"}".into(), vec![rows[2].clone()]);
            store.save_task("a", "{\"id\":\"a\",\"v\":2}".into(), vec![rows[3].clone()]);
            store.flush().await;
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.load_tasks().await.unwrap().len(), 2);
        let all = store.task_events(None, None, 100).await.unwrap();
        assert_eq!(all, rows.iter().map(|r| r.event.clone()).collect::<Vec<_>>(), "everything about each event survives, failure and cost too");
        assert_eq!(store.task_events(None, Some("a".into()), 100).await.unwrap().iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(store.task_events(Some(2), None, 100).await.unwrap().iter().map(|e| e.id).collect::<Vec<_>>(), [3, 4], "on from an event");
        assert_eq!(store.task_events(None, None, 2).await.unwrap().iter().map(|e| e.id).collect::<Vec<_>>(), [3, 4], "without a start, the newest, oldest first");
        assert_eq!(store.task_events(Some(0), None, 2).await.unwrap().iter().map(|e| e.id).collect::<Vec<_>>(), [1, 2], "from the start, the oldest");
        let marks = store.event_marks().await.unwrap();
        assert_eq!(marks.last_id, 4);
        assert_eq!((marks.seqs["a"], marks.seqs["b"]), (3, 1));
        assert_eq!((marks.moved["a"], marks.moved["b"]), (2000, 3000), "when each last changed state, not when it was last touched");
        let detail: String = Connection::open(&path).unwrap().query_row("SELECT detail FROM task_events WHERE id = 3", [], |r| r.get(0)).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&detail).unwrap(), serde_json::json!({"say": "created 1", "failure": "verify_failed", "sha": "abc"}));
    }

    #[tokio::test]
    async fn a_second_event_with_the_same_place_in_a_task_s_log_is_refused_and_takes_the_task_row_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        let store = Store::open(&path).unwrap();
        store.save_task("a", "{\"v\":1}".into(), vec![logged(1, "a", 1, TaskEventKind::Created, None, TaskState::Ready)]);
        store.save_task("a", "{\"v\":2}".into(), vec![logged(2, "a", 1, TaskEventKind::Ready, Some(TaskState::Ready), TaskState::Ready)]);
        store.flush().await;
        assert_eq!(store.load_tasks().await.unwrap(), vec!["{\"v\":1}".to_owned()], "the row and its events are one write");
        assert_eq!(store.task_events(None, None, 10).await.unwrap().len(), 1);
    }

    #[test]
    fn a_database_from_before_the_task_log_gets_one_and_keeps_its_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        drop(Store::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("DROP TABLE task_events; PRAGMA user_version = 9; INSERT INTO tasks (id, body) VALUES ('old', '{}');").unwrap();
        drop(conn);
        drop(Store::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
        let tasks: i64 = conn.query_row("SELECT COUNT(*) FROM tasks", [], |r| r.get(0)).unwrap();
        let events: i64 = conn.query_row("SELECT COUNT(*) FROM task_events", [], |r| r.get(0)).unwrap();
        assert_eq!((version, tasks, events), (SCHEMA_VERSION, 1, 0));
    }

    #[test]
    fn a_database_from_the_future_is_refused_not_mangled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        drop(Store::open(&path).unwrap());
        Connection::open(&path).unwrap().pragma_update(None, "user_version", 99).unwrap();
        let err = Store::open(&path).err().unwrap().to_string();
        assert!(err.contains("newer tessel"), "{err}");
    }
}
