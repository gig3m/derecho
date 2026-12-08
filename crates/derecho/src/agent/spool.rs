use derecho_core::wire::IngestEvent;
use rusqlite::{Connection, params};
use std::path::Path;
use std::sync::Mutex;

pub struct LocalSpool {
    conn: Mutex<Connection>,
    max_bytes: u64,
}

impl LocalSpool {
    pub fn open(path: impl AsRef<Path>, max_mb: u64) -> rusqlite::Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS spool (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 bytes INTEGER NOT NULL,
                 payload TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS checkpoints (
                 path TEXT PRIMARY KEY,
                 inode INTEGER NOT NULL,
                 offset INTEGER NOT NULL
             );",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
            max_bytes: max_mb.max(1) * 1024 * 1024,
        })
    }

    pub fn push_events(&self, events: &[IngestEvent]) -> rusqlite::Result<usize> {
        if events.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock().expect("spool lock poisoned");
        let tx = conn.transaction()?;
        {
            let mut stmt =
                tx.prepare_cached("INSERT INTO spool (bytes, payload) VALUES (?1, ?2)")?;
            for ev in events {
                if let Ok(json) = serde_json::to_string(ev) {
                    stmt.execute(params![json.len() as i64, json])?;
                }
            }
        }
        // Enforce bounded spool size by dropping oldest rows if over budget.
        let total_bytes: i64 =
            tx.query_row("SELECT COALESCE(SUM(bytes), 0) FROM spool", [], |r| {
                r.get(0)
            })?;
        if total_bytes as u64 > self.max_bytes {
            let excess = (total_bytes as u64) - self.max_bytes;
            let mut dropped: u64 = 0;
            let mut cutoff_id: i64 = 0;
            {
                let mut stmt = tx.prepare("SELECT id, bytes FROM spool ORDER BY id ASC")?;
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    let id: i64 = row.get(0)?;
                    let b: i64 = row.get(1)?;
                    cutoff_id = id;
                    dropped += b.max(0) as u64;
                    if dropped >= excess {
                        break;
                    }
                }
            }
            if cutoff_id > 0 {
                tx.execute("DELETE FROM spool WHERE id <= ?1", [cutoff_id])?;
            }
        }
        tx.commit()?;
        Ok(events.len())
    }

    pub fn peek_batch(&self, limit: usize) -> rusqlite::Result<Vec<(i64, IngestEvent)>> {
        let conn = self.conn.lock().expect("spool lock poisoned");
        let mut stmt = conn.prepare("SELECT id, payload FROM spool ORDER BY id ASC LIMIT ?1")?;
        let mut rows = stmt.query([limit as i64])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let payload: String = row.get(1)?;
            if let Ok(ev) = serde_json::from_str::<IngestEvent>(&payload) {
                out.push((id, ev));
            }
        }
        Ok(out)
    }

    pub fn peek_batch_up_to(
        &self,
        max_id: i64,
        limit: usize,
    ) -> rusqlite::Result<Vec<(i64, IngestEvent)>> {
        let conn = self.conn.lock().expect("spool lock poisoned");
        let mut stmt =
            conn.prepare("SELECT id, payload FROM spool WHERE id <= ?1 ORDER BY id ASC LIMIT ?2")?;
        let mut rows = stmt.query([max_id, limit as i64])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let payload: String = row.get(1)?;
            if let Ok(ev) = serde_json::from_str::<IngestEvent>(&payload) {
                out.push((id, ev));
            }
        }
        Ok(out)
    }

    pub fn ack_up_to(&self, max_id: i64) -> rusqlite::Result<usize> {
        let conn = self.conn.lock().expect("spool lock poisoned");
        conn.execute("DELETE FROM spool WHERE id <= ?1", [max_id])
    }

    pub fn depth(&self) -> rusqlite::Result<u64> {
        let conn = self.conn.lock().expect("spool lock poisoned");
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM spool", [], |r| r.get(0))?;
        Ok(count.max(0) as u64)
    }

    /// Return current spool byte utilization as a percentage (0..=100) of `max_bytes`.
    pub fn utilization_pct(&self) -> u8 {
        if self.max_bytes == 0 {
            return 100;
        }
        let Ok(conn) = self.conn.lock() else {
            return 100;
        };
        let total: i64 = conn
            .query_row("SELECT COALESCE(SUM(bytes), 0) FROM spool", [], |r| {
                r.get(0)
            })
            .unwrap_or(0);
        ((total.max(0) as u64).saturating_mul(100) / self.max_bytes).min(100) as u8
    }

    pub fn get_checkpoint(&self, path: &str) -> rusqlite::Result<Option<(u64, u64)>> {
        let conn = self.conn.lock().expect("spool lock poisoned");
        let mut stmt = conn.prepare("SELECT inode, offset FROM checkpoints WHERE path = ?1")?;
        let mut rows = stmt.query([path])?;
        if let Some(row) = rows.next()? {
            let inode: i64 = row.get(0)?;
            let offset: i64 = row.get(1)?;
            return Ok(Some((inode as u64, offset as u64)));
        }
        Ok(None)
    }

    pub fn save_checkpoint(&self, path: &str, inode: u64, offset: u64) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("spool lock poisoned");
        conn.execute(
            "INSERT INTO checkpoints (path, inode, offset) VALUES (?1, ?2, ?3)
             ON CONFLICT(path) DO UPDATE SET inode = excluded.inode, offset = excluded.offset",
            params![path, inode as i64, offset as i64],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use derecho_core::wire::{EventSource, TrafficKind};
    use tempfile::tempdir;

    #[test]
    fn spool_push_peek_ack_and_checkpoint_roundtrip() {
        let dir = tempdir().unwrap();
        let spool = LocalSpool::open(dir.path().join("spool.db"), 5).unwrap();
        let ev = IngestEvent {
            site_id: "default".into(),
            ts: 1_733_300_000,
            visitor_hash: [3u8; 16],
            path: "/".into(),
            status: 200,
            bytes: 100,
            referrer_host: None,
            traffic_kind: TrafficKind::Human,
            bot_name: None,
            bot_verified: None,
            ai_referral: None,
            country: None,
            region: None,
            city: None,
            browser: None,
            os: None,
            device: None,
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            asn: None,
            viewport: None,
            source: EventSource::Server,
            event_name: None,
            ..Default::default()
        };
        spool.push_events(&[ev.clone(), ev]).unwrap();
        assert_eq!(spool.depth().unwrap(), 2);
        let batch = spool.peek_batch(10).unwrap();
        assert_eq!(batch.len(), 2);
        spool.ack_up_to(batch.last().unwrap().0).unwrap();
        assert_eq!(spool.depth().unwrap(), 0);

        spool
            .save_checkpoint("/var/log/caddy.log", 42, 1024)
            .unwrap();
        assert_eq!(
            spool.get_checkpoint("/var/log/caddy.log").unwrap(),
            Some((42, 1024))
        );
    }
}
