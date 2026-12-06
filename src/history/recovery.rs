//! Explicit private-copy operations. Neither path can call the worker or a listener.
use super::{
    HistoryStore, Record, Status, UNOWNED,
    scheduler::{SqlStore, advance_clock, decode_settings, public},
};
use anyhow::{Context, Result, ensure};
use ducktracker_download_engine::Settings;
use rusqlite::{OptionalExtension, params};
use serde_json::Value;

pub(super) const RESOLUTIONS: &str = "CREATE TABLE import_resolutions (row_id INTEGER PRIMARY KEY REFERENCES downloads(id) ON DELETE CASCADE, original_record TEXT NOT NULL)";
pub(super) const IMPORT_TASKS: &str = "CREATE TABLE import_tasks (row_id INTEGER PRIMARY KEY REFERENCES downloads(id) ON DELETE CASCADE, public_attempt INTEGER NOT NULL)";

impl HistoryStore {
    pub(crate) fn resolve_import(
        &mut self,
        id: i64,
        key: &str,
        status: Status,
    ) -> Result<Option<extension_bridge::Task>> {
        ensure!(status.active(), "Not an active history status");
        let tx = self.db.transaction()?;
        let record = tx
            .query_row(
                &format!(
                    "SELECT {} FROM downloads WHERE id=?1 AND url_id=?2 AND status=?3 AND {UNOWNED}",
                    super::RECORD_COLUMNS
                ),
                params![id, key, status.key()],
                Record::read,
            )
            .optional()?
            .context("Record changed or is owned; nothing resolved")?;
        if !tx.table_exists(None, "import_resolutions")? {
            tx.execute_batch(RESOLUTIONS)?;
        }
        tx.execute(
            "INSERT INTO import_resolutions VALUES(?,?)",
            params![id, serde_json::to_string(&record)?],
        )?;
        ensure!(tx.execute(&format!("UPDATE downloads SET status='cancelled' WHERE id=?1 AND url_id=?2 AND status=?3 AND {UNOWNED}"),params![id,key,status.key()])? == 1,"Record changed");
        // A point lookup could already have observed this ID as absent. Give
        // the resolution a public attempt without creating an engine receipt.
        let attempt = advance_clock(&tx)?;
        tx.execute("INSERT INTO import_tasks VALUES(?,?)", params![id, attempt])?;
        let task = extension_bridge::ContentId::parse(key)
            .map(|id| {
                public(
                    id,
                    Status::Cancelled,
                    attempt,
                    1,
                    super::percent(record.progress),
                )
            })
            .transpose()?;
        tx.commit()?;
        Ok(task)
    }
    /// Only hydrate an archived snapshot for an open detail, never an entire page.
    pub fn original_import(&self, id: i64) -> Result<Option<Record>> {
        // Query sqlite_schema, not cached table metadata: another connection can
        // have created the archive since this long-lived reader opened.
        if !self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='import_resolutions')", [],|r|r.get::<_,bool>(0))? {
            return Ok(None);
        }
        let json: Option<String> = self
            .db
            .query_row(
                "SELECT original_record FROM import_resolutions WHERE row_id=?",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(json.map(|s| serde_json::from_str(&s)).transpose()?)
    }
}

/// Holds the same exclusive profile lease as the scheduler, but no engine exists.
pub struct SettingsRepair {
    store: SqlStore,
    raw: String,
    original: Settings,
    reason: String,
}
impl SettingsRepair {
    pub(crate) fn inspect(
        mut store: SqlStore,
        defaults: &Settings,
    ) -> Result<Result<SqlStore, Self>> {
        defaults.validate()?;
        let raw: Option<String> = store
            .h
            .db
            .query_row(
                "SELECT value FROM settings WHERE key='app_settings'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(raw) = raw {
            let v: Value = serde_json::from_str(&raw)?;
            ensure!(v.is_object(), "Invalid app settings document");
            let original = decode_settings(&v, defaults)?;
            if let Err(reason) = original.validate() {
                // A valid settings document with unsupported values is recoverable. A
                // broken DB, unreadable row, or malformed JSON is not a settings repair.
                // SQLite may have fallen back to a read-only handle, or another writer
                // may be busy. Probe write authority without changing either profile.
                ensure!(!store.h.db.is_readonly("main")?, "Profile is read-only");
                let tx = store
                    .h
                    .db
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                ensure!(
                    tx.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? == "ok",
                    "Profile integrity check failed"
                );
                ensure!(
                    tx.prepare("PRAGMA foreign_key_check")?
                        .query([])?
                        .next()?
                        .is_none(),
                    "Profile contains broken references"
                );
                tx.rollback()?;
                return Ok(Err(Self {
                    store,
                    raw,
                    original,
                    reason: reason.to_string(),
                }));
            }
        }
        Ok(Ok(store))
    }
    pub fn original(&self) -> &Settings {
        &self.original
    }
    pub fn reason(&self) -> &str {
        &self.reason
    }
    /// Only edit fields offered by the repair form. Do not normalize other keys,
    /// initialize missing settings, authorize a listener or resume queued work.
    pub fn save(&mut self, draft: &Settings) -> Result<()> {
        draft.validate()?;
        ensure!(
            draft.quality == self.original.quality,
            "Unexpected quality change"
        );
        let tx = self.store.h.db.transaction()?;
        let mut raw = self.raw.clone();
        for (key, value, changed) in [
            (
                "$.outputTemplate",
                serde_json::to_string(&draft.template)?,
                draft.template != self.original.template,
            ),
            (
                "$.downloadPath",
                serde_json::to_string(&draft.destination)?,
                draft.destination != self.original.destination,
            ),
            (
                "$.maxConcurrentDownloads",
                draft.concurrency.to_string(),
                draft.concurrency != self.original.concurrency,
            ),
        ] {
            if changed {
                raw = tx.query_row(
                    "SELECT json_set(?, ?, json(?))",
                    params![raw, key, value],
                    |r| r.get(0),
                )?;
            }
        }
        ensure!(
            decode_settings(&serde_json::from_str(&raw)?, &self.original)? == *draft,
            "Could not round-trip repaired settings"
        );
        ensure!(tx.execute("UPDATE settings SET value=?,updated_at=CURRENT_TIMESTAMP WHERE key='app_settings' AND value=?",params![raw,self.raw])? == 1,"Settings changed since opening; reopen before repairing");
        tx.commit()?;
        Ok(())
    }
}
