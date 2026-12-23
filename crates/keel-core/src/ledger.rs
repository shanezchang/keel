use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerEvent {
    pub id: i64,
    pub ts: String,
    pub kind: String,
    pub severity: String,
    pub summary: String,
    pub details_json: Option<String>,
}

pub struct Ledger {
    conn: Connection,
}

impl Ledger {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open SQLite ledger at {}", path.display()))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts TEXT NOT NULL,
                kind TEXT NOT NULL,
                severity TEXT NOT NULL,
                summary TEXT NOT NULL,
                details_json TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_events_ts ON events(ts DESC);
            ",
        )?;
        Ok(Self { conn })
    }

    pub fn record(
        &self,
        kind: &str,
        severity: &str,
        summary: &str,
        details_json: Option<&str>,
    ) -> Result<()> {
        let ts = Utc::now().to_rfc3339();
        self.conn.execute(
            "INSERT INTO events (ts, kind, severity, summary, details_json) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![ts, kind, severity, summary, details_json],
        )?;
        Ok(())
    }

    pub fn recent(&self, limit: usize) -> Result<Vec<LedgerEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, ts, kind, severity, summary, details_json
             FROM events ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(LedgerEvent {
                id: row.get(0)?,
                ts: row.get(1)?,
                kind: row.get(2)?,
                severity: row.get(3)?,
                summary: row.get(4)?,
                details_json: row.get(5)?,
            })
        })?;

        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_queries_events() {
        let tmp =
            std::env::temp_dir().join(format!("keel_ledger_test_{}.db", uuid::Uuid::new_v4()));
        let ledger = Ledger::open(&tmp).expect("open");
        ledger
            .record(
                "failover",
                "warn",
                "Switched Select to Backup-Auto",
                Some("{\"ms\":120}"),
            )
            .expect("record");
        let events = ledger.recent(5).expect("query");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "failover");
        let _ = std::fs::remove_file(&tmp);
    }
}
