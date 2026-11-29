//! SQLite store: profiles, sessions, tabs, action log, takeovers.
use anyhow::Result;
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

#[derive(Debug, Clone)]
pub struct SessionRow {
    pub id: String,
    pub profile: String,
    pub incognito: bool,
    pub label: Option<String>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let c = Connection::open(path)?;
        c.execute_batch(
            r#"
            PRAGMA journal_mode=WAL;
            PRAGMA synchronous=NORMAL;
            CREATE TABLE IF NOT EXISTS profiles(
                name TEXT PRIMARY KEY, created_at INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS sessions(
                id TEXT PRIMARY KEY, profile TEXT NOT NULL, incognito INTEGER NOT NULL,
                label TEXT, status TEXT NOT NULL, created_at INTEGER NOT NULL, closed_at INTEGER);
            CREATE TABLE IF NOT EXISTS tabs(
                target_id TEXT PRIMARY KEY, session_id TEXT NOT NULL, window_id INTEGER,
                url TEXT, title TEXT, opened_at INTEGER NOT NULL, closed_at INTEGER);
            CREATE TABLE IF NOT EXISTS actions(
                id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, session_id TEXT,
                tab_id TEXT, actor TEXT NOT NULL, tool TEXT NOT NULL, args TEXT, result TEXT,
                ok INTEGER NOT NULL, ms INTEGER);
            CREATE TABLE IF NOT EXISTS takeovers(
                id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL,
                started_at INTEGER NOT NULL, ended_at INTEGER, summary TEXT);
            CREATE INDEX IF NOT EXISTS actions_ts ON actions(ts);
            CREATE TABLE IF NOT EXISTS extensions(
                profile TEXT NOT NULL, ext_id TEXT NOT NULL, path TEXT NOT NULL, name TEXT,
                version TEXT, source TEXT, enabled INTEGER NOT NULL DEFAULT 1, created_at INTEGER NOT NULL,
                PRIMARY KEY(profile, ext_id));
            "#,
        )?;
        Ok(Self(Arc::new(Mutex::new(c))))
    }

    pub fn upsert_profile(&self, name: &str) -> Result<()> {
        self.0.lock().execute(
            "INSERT OR IGNORE INTO profiles(name, created_at) VALUES(?1, ?2)",
            params![name, now_ms()],
        )?;
        Ok(())
    }
    pub fn delete_profile(&self, name: &str) -> Result<()> {
        self.0.lock().execute("DELETE FROM profiles WHERE name=?1", params![name])?;
        Ok(())
    }
    pub fn profiles(&self) -> Result<Vec<String>> {
        let c = self.0.lock();
        let mut s = c.prepare("SELECT name FROM profiles ORDER BY name")?;
        let v = s.query_map([], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?;
        Ok(v)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_extension(&self, profile: &str, id: &str, path: &str, name: &str, version: &str, source: &str) -> Result<()> {
        self.0.lock().execute(
            "INSERT OR REPLACE INTO extensions(profile, ext_id, path, name, version, source, enabled, created_at)
             VALUES(?1,?2,?3,?4,?5,?6,1,?7)",
            params![profile, id, path, name, version, source, now_ms()],
        )?;
        Ok(())
    }
    pub fn remove_extension(&self, profile: &str, id: &str) -> Result<Option<String>> {
        let c = self.0.lock();
        let path: Option<String> = c
            .query_row("SELECT path FROM extensions WHERE profile=?1 AND ext_id=?2", params![profile, id], |r| r.get(0))
            .optional()?;
        c.execute("DELETE FROM extensions WHERE profile=?1 AND ext_id=?2", params![profile, id])?;
        Ok(path)
    }
    pub fn set_extension_enabled(&self, profile: &str, id: &str, on: bool) -> Result<usize> {
        Ok(self.0.lock().execute(
            "UPDATE extensions SET enabled=?3 WHERE profile=?1 AND ext_id=?2",
            params![profile, id, on as i64],
        )?)
    }
    pub fn list_extensions(&self, profile: &str) -> Result<Vec<Value>> {
        let c = self.0.lock();
        let mut s = c.prepare(
            "SELECT ext_id, name, version, path, source, enabled FROM extensions WHERE profile=?1 ORDER BY created_at",
        )?;
        let v = s
            .query_map(params![profile], |r| {
                Ok(json!({ "id": r.get::<_, String>(0)?, "name": r.get::<_, Option<String>>(1)?,
                    "version": r.get::<_, Option<String>>(2)?, "path": r.get::<_, String>(3)?,
                    "source": r.get::<_, Option<String>>(4)?, "enabled": r.get::<_, i64>(5)? != 0 }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(v)
    }
    /// Paths of enabled extensions to pass to --load-extension.
    pub fn extensions(&self, profile: &str) -> Result<Vec<String>> {
        let c = self.0.lock();
        let mut s = c.prepare("SELECT path FROM extensions WHERE profile=?1 AND enabled=1 ORDER BY created_at")?;
        let v = s.query_map(params![profile], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?;
        Ok(v)
    }

    pub fn insert_session(&self, r: &SessionRow) -> Result<()> {
        self.0.lock().execute(
            "INSERT OR REPLACE INTO sessions(id, profile, incognito, label, status, created_at)
             VALUES(?1, ?2, ?3, ?4, 'open', COALESCE((SELECT created_at FROM sessions WHERE id=?1), ?5))",
            params![r.id, r.profile, r.incognito as i64, r.label, now_ms()],
        )?;
        Ok(())
    }
    pub fn close_session(&self, id: &str) -> Result<()> {
        let c = self.0.lock();
        c.execute("UPDATE sessions SET status='closed', closed_at=?2 WHERE id=?1", params![id, now_ms()])?;
        c.execute("UPDATE tabs SET closed_at=?2 WHERE session_id=?1 AND closed_at IS NULL", params![id, now_ms()])?;
        Ok(())
    }
    pub fn open_sessions(&self) -> Result<Vec<SessionRow>> {
        let c = self.0.lock();
        let mut s = c.prepare("SELECT id, profile, incognito, label FROM sessions WHERE status='open' ORDER BY created_at")?;
        let v = s
            .query_map([], |r| {
                Ok(SessionRow { id: r.get(0)?, profile: r.get(1)?, incognito: r.get::<_, i64>(2)? != 0, label: r.get(3)? })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(v)
    }

    pub fn insert_tab(&self, id: &str, session: &str, window: Option<i64>, url: &str) -> Result<()> {
        self.0.lock().execute(
            "INSERT OR REPLACE INTO tabs(target_id, session_id, window_id, url, opened_at) VALUES(?1,?2,?3,?4,?5)",
            params![id, session, window, url, now_ms()],
        )?;
        Ok(())
    }
    pub fn update_tab(&self, id: &str, url: &str, title: &str) -> Result<()> {
        self.0.lock().execute("UPDATE tabs SET url=?2, title=?3 WHERE target_id=?1", params![id, url, title])?;
        Ok(())
    }
    pub fn close_tab(&self, id: &str) -> Result<()> {
        self.0.lock().execute("UPDATE tabs SET closed_at=?2 WHERE target_id=?1", params![id, now_ms()])?;
        Ok(())
    }
    /// Open tabs of a session from the previous run (urls), then mark them closed.
    pub fn take_open_tab_urls(&self, session: &str) -> Result<Vec<String>> {
        let c = self.0.lock();
        let mut s = c.prepare("SELECT url FROM tabs WHERE session_id=?1 AND closed_at IS NULL ORDER BY opened_at")?;
        let v = s.query_map(params![session], |r| r.get::<_, Option<String>>(0))?.flatten().flatten().collect();
        c.execute("UPDATE tabs SET closed_at=?2 WHERE session_id=?1 AND closed_at IS NULL", params![session, now_ms()])?;
        Ok(v)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_action(
        &self,
        ts: i64,
        session: Option<&str>,
        tab: Option<&str>,
        actor: &str,
        tool: &str,
        args: &Value,
        result: &str,
        ok: bool,
        ms: i64,
    ) -> Result<i64> {
        let c = self.0.lock();
        c.execute(
            "INSERT INTO actions(ts, session_id, tab_id, actor, tool, args, result, ok, ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![ts, session, tab, actor, tool, args.to_string(), result, ok as i64, ms],
        )?;
        Ok(c.last_insert_rowid())
    }
    pub fn recent_actions(&self, limit: i64) -> Result<Vec<Value>> {
        let c = self.0.lock();
        let mut s = c.prepare(
            "SELECT id, ts, session_id, tab_id, actor, tool, args, result, ok, ms FROM actions ORDER BY id DESC LIMIT ?1",
        )?;
        let v = s
            .query_map(params![limit], |r| {
                let args: Option<String> = r.get(6)?;
                Ok(json!({
                    "t": "action", "phase": "end", "id": r.get::<_, i64>(0)?, "ts": r.get::<_, i64>(1)?,
                    "session": r.get::<_, Option<String>>(2)?, "tab": r.get::<_, Option<String>>(3)?,
                    "actor": r.get::<_, String>(4)?, "tool": r.get::<_, String>(5)?,
                    "args": args.and_then(|a| serde_json::from_str::<Value>(&a).ok()),
                    "summary": r.get::<_, Option<String>>(7)?, "ok": r.get::<_, i64>(8)? != 0,
                    "ms": r.get::<_, Option<i64>>(9)?,
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(v)
    }

    pub fn takeover_start(&self, session: &str) -> Result<i64> {
        let c = self.0.lock();
        c.execute("INSERT INTO takeovers(session_id, started_at) VALUES(?1, ?2)", params![session, now_ms()])?;
        Ok(c.last_insert_rowid())
    }
    pub fn takeover_end(&self, id: i64, summary: &str) -> Result<()> {
        self.0.lock().execute(
            "UPDATE takeovers SET ended_at=?2, summary=?3 WHERE id=?1",
            params![id, now_ms(), summary],
        )?;
        Ok(())
    }
    #[allow(dead_code)]
    pub fn session_exists(&self, id: &str) -> Result<bool> {
        Ok(self
            .0
            .lock()
            .query_row("SELECT 1 FROM sessions WHERE id=?1", params![id], |_| Ok(()))
            .optional()?
            .is_some())
    }
}
