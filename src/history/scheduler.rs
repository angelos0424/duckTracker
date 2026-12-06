//! The scheduler lease, engine receipt, public clock and the Downloads projection
//! share one private profile. No executable path or bearer token comes from SQLite.
use super::{HistoryStore, Status as HistoryStatus};
use anyhow::{Context, Result, ensure};
use ducktracker_download_engine::{Engine, Error, Job, Quality, Settings, Source, Status, Store};
use extension_bridge::{ContentId, Task};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    path::Path,
};
use tokio::sync::broadcast;

fn read_u64(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<u64> {
    let v: i64 = r.get(i)?;
    u64::try_from(v).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(i, v))
}
fn invalid(_: impl std::fmt::Display) -> Error {
    Error::InvalidStore
}
fn projected(s: Status) -> HistoryStatus {
    match s {
        Status::Queued => HistoryStatus::Queued,
        Status::Launching | Status::Pending => HistoryStatus::Pending,
        Status::Downloading | Status::Cancelling | Status::Finalizing => HistoryStatus::Downloading,
        Status::Completed => HistoryStatus::Completed,
        Status::Failed => HistoryStatus::Failed,
        Status::Cancelled => HistoryStatus::Cancelled,
    }
}
pub(super) fn public(
    url_id: ContentId,
    s: HistoryStatus,
    attempt: u32,
    revision: u32,
    percent: u8,
) -> Result<Task> {
    use extension_bridge::Status as S;
    let status = match s {
        HistoryStatus::Check | HistoryStatus::Interrupted => anyhow::bail!("not a task"),
        HistoryStatus::Completed => S::Completed,
        HistoryStatus::Failed => S::Failed,
        HistoryStatus::Cancelled => S::Cancelled,
        HistoryStatus::Downloading => S::Downloading,
        HistoryStatus::Pending => S::Pending,
        HistoryStatus::Queued => S::Queued,
    };
    Ok(Task {
        url_id,
        status,
        attempt,
        revision,
        percent,
        error: (s == HistoryStatus::Failed).then(|| "Download failed. See desktop details.".into()),
    })
}
pub(super) fn advance_clock(db: &Connection) -> rusqlite::Result<u32> {
    db.query_row(
        "UPDATE engine_clock SET value=value+1 WHERE singleton=1 RETURNING value",
        [],
        |r| r.get(0),
    )
}
#[derive(Clone, Debug)]
pub enum Change {
    Fault(String),
    Rows,
    Progress {
        row: u64,
        percent: u8,
        title: String,
        title_changed: bool,
    },
}

pub(crate) struct SqlStore {
    pub(super) h: HistoryStore,
    _lease: File,
    tasks: broadcast::Sender<Task>,
    changes: broadcast::Sender<Change>,
    defaults: Settings,
}
impl SqlStore {
    pub fn open(
        dir: &Path,
        defaults: Settings,
        tasks: broadcast::Sender<Task>,
        changes: broadcast::Sender<Change>,
    ) -> Result<Self> {
        let mut h = HistoryStore::open(dir)?;
        let lease = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("owner.lock"))?;
        lease
            .try_lock()
            .context("This profile already has an owner, or cannot be locked")?;
        if !h.db.table_exists(None, "import_tasks")? {
            let tx = h.db.transaction()?;
            if !tx.table_exists(None, "engine_jobs")? {
                tx.execute_batch(super::profile::PRIVATE)?;
            }
            tx.execute_batch(super::recovery::IMPORT_TASKS)?;
            tx.commit()?;
        }
        Ok(Self {
            h,
            _lease: lease,
            tasks,
            changes,
            defaults,
        })
    }
    fn read_legacy(&self, clause: &str, key: &dyn rusqlite::ToSql) -> Result<Option<Job>> {
        let sql = format!(
            "SELECT d.id,d.url,d.url_id,d.status,d.progress,j.receipt
            FROM downloads d LEFT JOIN engine_jobs j ON j.row_id=d.id
            WHERE {clause} AND d.status IN ('failed','completed','cancelled')"
        );
        let row = self
            .h
            .db
            .query_row(&sql, [key], |r| {
                Ok((
                    read_u64(r, 0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    HistoryStatus::read(r, 3)?,
                    r.get::<_, Option<f64>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })
            .optional()?;
        let Some((row, url, id, status, percent, receipt)) = row else {
            return Ok(None);
        };
        if let Some(receipt) = receipt {
            let j: Job = serde_json::from_str(&receipt)?;
            ensure!(
                j.attempt.row == row && j.source.id() == id && projected(j.status) == status,
                "inconsistent terminal receipt"
            );
            return Ok(Some(j));
        }
        let source = Source::parse(&url)?;
        ensure!(source.id() == id, "legacy identity mismatch");
        let mut j = Job::queued(row, source);
        j.status = match status {
            HistoryStatus::Completed => Status::Completed,
            HistoryStatus::Cancelled => Status::Cancelled,
            _ => Status::Failed,
        };
        j.progress = percent.unwrap_or_default().clamp(0., 100.) as u8;
        Ok(Some(j))
    }
    pub fn configure(
        &mut self,
        s: &Settings,
        port: u16,
        extension: Option<&str>,
        desktop: Option<crate::preferences::Preferences>,
    ) -> Result<(), Error> {
        let mut v = preferences(&self.h.db).map_err(invalid)?;
        if let Some(p) = desktop {
            v["minimizeToTray"] = json!(p.minimize_to_tray);
            v["showNotifications"] = json!(p.show_notifications);
            v["language"] = json!(p.language);
        }
        v["httpPort"] = json!(port);
        v["wsPort"] = json!(port);
        let tx = self.h.db.transaction().map_err(invalid)?;
        Self::persist(&tx, s, v)?;
        if let Some(id) = extension {
            tx.execute("INSERT OR REPLACE INTO bridge_config VALUES(1,?)", [id])
        } else {
            tx.execute("DELETE FROM bridge_config", [])
        }
        .map_err(invalid)?;
        tx.commit().map_err(invalid)
    }
    fn persist(db: &Connection, s: &Settings, mut v: Value) -> Result<(), Error> {
        v["downloadPath"] = json!(s.destination);
        v["outputTemplate"] = json!(s.template);
        v["maxConcurrentDownloads"] = json!(s.concurrency);
        v["videoQuality"] = json!(match s.quality {
            Quality::Best => "best",
            Quality::P1080 => "1080p",
            Quality::P720 => "720p",
            Quality::P480 => "480p",
        });
        db.execute("INSERT INTO settings(key,value) VALUES('app_settings',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=CURRENT_TIMESTAMP",[v.to_string()]).map_err(invalid)?;
        Ok(())
    }
    fn save_job(&mut self, j: &Job) -> Result<()> {
        let row = i64::try_from(j.attempt.row)?;
        let status = projected(j.status);
        let generation = i64::try_from(j.attempt.generation)?;
        let tx = self.h.db.transaction()?;
        struct Prior {
            id: String,
            state: String,
            generation: Option<i64>,
            attempt: Option<u32>,
            revision: Option<u32>,
            title: Option<String>,
        }
        let old = tx
            .query_row(
                "SELECT d.url_id,d.status,e.generation,e.public_attempt,e.revision,d.title
             FROM downloads d LEFT JOIN engine_jobs e ON e.row_id=d.id WHERE d.id=?",
                [row],
                |r| {
                    Ok(Prior {
                        id: r.get(0)?,
                        state: r.get(1)?,
                        generation: r.get(2)?,
                        attempt: r.get(3)?,
                        revision: r.get(4)?,
                        title: r.get(5)?,
                    })
                },
            )
            .optional()?;
        ensure!(
            old.as_ref().is_none_or(|o| o.id == j.source.id()),
            "row identity changed"
        );
        if old.as_ref().is_some_and(|o| o.state == "check") {
            tx.execute("INSERT OR IGNORE INTO bridge_marks VALUES(?)", [row])?;
        }
        let same = old.as_ref().filter(|o| o.generation == Some(generation));
        let (attempt, revision) = if let Some(o) = same {
            (
                o.attempt.context("missing attempt")?,
                o.revision
                    .and_then(|n| n.checked_add(1))
                    .context("revision exhausted")?,
            )
        } else {
            (advance_clock(&tx)?, 1)
        };
        let progress_only =
            same.is_some_and(|o| o.state == "downloading" && j.status == Status::Downloading);
        let title_changed = same.is_some_and(|o| o.title.as_deref().unwrap_or_default() != j.title);
        let task = public(
            ContentId::parse(j.source.id()).context("invalid ID")?,
            status,
            attempt,
            revision,
            j.progress,
        )?;
        let path = j
            .files
            .first()
            .map(|a| a.path.to_str().context("non-UTF8 output path"))
            .transpose()?;
        let bytes = j
            .files
            .iter()
            .try_fold(0i64, |a, f| a.checked_add(i64::try_from(f.bytes).ok()?))
            .context("output size overflow")?;
        tx.execute("INSERT INTO downloads(id,url_id,url,status,title,progress,start_time,end_time,file_path,file_size,error_message)
            VALUES(?1,?2,?3,?4,NULLIF(?5,''),?6,coalesce(strftime('%Y-%m-%dT%H:%M:%fZ',?7/1000.0,'unixepoch'),strftime('%Y-%m-%dT%H:%M:%fZ','now')),strftime('%Y-%m-%dT%H:%M:%fZ',?8/1000.0,'unixepoch'),?9,?10,?11)
            ON CONFLICT(id) DO UPDATE SET url=excluded.url,status=excluded.status,title=excluded.title,progress=excluded.progress,start_time=excluded.start_time,end_time=excluded.end_time,file_path=excluded.file_path,file_size=excluded.file_size,error_message=excluded.error_message",
            params![row,j.source.id(),j.source.canonical_url(),status.key(),j.title,j.progress,j.started_ms.map(i64::try_from).transpose()?,j.ended_ms.map(i64::try_from).transpose()?,path,bytes,j.failure.as_ref().map(ToString::to_string)])?;
        tx.execute("INSERT INTO engine_jobs(row_id,receipt,generation,public_attempt,revision) VALUES(?,?,?,?,?) ON CONFLICT(row_id) DO UPDATE SET receipt=excluded.receipt,generation=excluded.generation,public_attempt=excluded.public_attempt,revision=excluded.revision",params![row,serde_json::to_string(j)?,generation,attempt,revision])?;
        tx.commit()?;
        let _ = self.tasks.send(task);
        let _ = self.changes.send(if progress_only {
            Change::Progress {
                row: j.attempt.row,
                percent: j.progress,
                title: j.title.clone(),
                title_changed,
            }
        } else {
            Change::Rows
        });
        Ok(())
    }
}
impl Store for SqlStore {
    fn pages_terminals(&self) -> bool {
        true
    }
    fn terminal_by_id(&self, key: &str) -> Result<Option<Job>, Error> {
        self.read_legacy("d.url_id=?", &key).map_err(invalid)
    }
    fn terminal_by_row(&self, key: u64) -> Result<Option<Job>, Error> {
        self.read_legacy("d.id=?", &i64::try_from(key).map_err(invalid)?)
            .map_err(invalid)
    }
    fn load(&mut self) -> Result<Vec<Job>, Error> {
        // Only a Rust receipt confers scheduler ownership. Even queued/pending
        // Electron projections are history, not permission to start a child.
        let mut st=self.h.db.prepare("SELECT d.id,d.url_id,d.status,e.receipt FROM downloads d JOIN engine_jobs e ON e.row_id=d.id WHERE d.status IN ('queued','pending','downloading')").map_err(invalid)?;
        let mut jobs = vec![];
        let mut rows = st.query([]).map_err(invalid)?;
        while let Some(r) = rows.next().map_err(invalid)? {
            let row = read_u64(r, 0).map_err(invalid)?;
            let id: String = r.get(1).map_err(invalid)?;
            let status: String = r.get(2).map_err(invalid)?;
            let receipt: String = r.get(3).map_err(invalid)?;
            let j: Job = serde_json::from_str(&receipt).map_err(invalid)?;
            if j.attempt.row != row || j.source.id() != id || projected(j.status).key() != status {
                return Err(Error::InvalidStore);
            }
            jobs.push(j);
        }
        Ok(jobs)
    }
    fn allocate_row(&mut self, src: &Source, _suggested: u64) -> Result<u64, Error> {
        let old = self
            .h
            .db
            .query_row(
                "SELECT id,status FROM downloads WHERE url_id=?",
                [src.id()],
                |r| Ok((read_u64(r, 0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(invalid)?;
        match old {
            Some((id, s)) if s == "check" => Ok(id),
            Some(_) => Err(Error::State),
            None => self
                .h
                .db
                .query_row(
                    "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name='downloads'),0)+1",
                    [],
                    |r| read_u64(r, 0),
                )
                .map_err(invalid),
        }
    }
    fn save(&mut self, j: &Job) -> Result<(), Error> {
        self.save_job(j).map_err(invalid)
    }
    fn load_settings(&mut self) -> Result<Option<Settings>, Error> {
        let v = preferences(&self.h.db).map_err(invalid)?;
        Ok(Some(decode_settings(&v, &self.defaults)?))
    }
    fn save_settings(&mut self, s: &Settings) -> Result<(), Error> {
        Self::persist(&self.h.db, s, preferences(&self.h.db).map_err(invalid)?)
    }
}
pub(super) fn decode_settings(v: &Value, defaults: &Settings) -> Result<Settings, Error> {
    let mut s = defaults.clone();
    if let Some(path) = v.get("downloadPath") {
        s.destination = path
            .as_str()
            .ok_or(Error::Settings("invalid download path"))?
            .into()
    }
    if let Some(t) = v.get("outputTemplate") {
        s.template = t
            .as_str()
            .ok_or(Error::Settings("invalid template"))?
            .into()
    }
    if let Some(n) = v.get("maxConcurrentDownloads") {
        s.concurrency = n
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or(Error::Settings("invalid concurrency"))?
    }
    if let Some(q) = v.get("videoQuality") {
        s.quality = match q.as_str() {
            Some("best") => Quality::Best,
            Some("1080p") => Quality::P1080,
            Some("720p") => Quality::P720,
            Some("480p") => Quality::P480,
            _ => return Err(Error::Settings("invalid quality")),
        }
    }
    Ok(s)
}
pub(super) fn preferences(db: &Connection) -> Result<Value> {
    let raw: Option<String> = db
        .query_row(
            "SELECT value FROM settings WHERE key='app_settings'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let v = raw
        .map(|s| serde_json::from_str(&s))
        .transpose()?
        .unwrap_or_else(|| json!({}));
    ensure!(v.is_object(), "invalid app settings");
    Ok(v)
}
pub(crate) type Scheduler = Engine<SqlStore>;
impl HistoryStore {
    pub(crate) fn published_media(&self, row: i64) -> Result<Option<std::path::PathBuf>> {
        let raw=self.db.query_row("SELECT receipt FROM engine_jobs JOIN downloads ON id=row_id WHERE row_id=? AND status='completed'",[row],|r|r.get::<_,String>(0)).optional()?;
        let Some(raw) = raw else { return Ok(None) };
        let job: Job = serde_json::from_str(&raw)?;
        Ok(job.files.first().map(|a| a.path.clone()))
    }
    pub(crate) fn trusted_extension(&self) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT extension_id FROM bridge_config WHERE singleton=1",
                [],
                |r| r.get(0),
            )
            .optional()?)
    }
    pub fn desktop_preferences(&self) -> Result<crate::preferences::Preferences> {
        Ok(serde_json::from_value(preferences(&self.db)?)?)
    }
    pub(crate) fn port(&self) -> Result<u16> {
        let v = preferences(&self.db)?;
        match v.get("httpPort") {
            None => Ok(8080),
            Some(v) => Ok(u16::try_from(v.as_u64().context("invalid port")?)?),
        }
    }
    pub(crate) fn task(
        &self,
        id: &str,
    ) -> Result<Option<(Task, ducktracker_download_engine::Attempt)>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT d.id,d.status,d.progress,coalesce(e.generation,1),
                    coalesce(e.public_attempt,i.public_attempt,1),coalesce(e.revision,1)
             FROM downloads d LEFT JOIN engine_jobs e ON e.row_id=d.id
             LEFT JOIN import_tasks i ON i.row_id=d.id
             WHERE d.url_id=? AND (e.row_id IS NOT NULL OR d.status IN ('cancelled','completed','failed'))",
        )?;
        stmt.query_row([id], |r| {
            Ok((
                read_u64(r, 0)?,
                HistoryStatus::read(r, 1)?,
                r.get(2)?,
                read_u64(r, 3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .optional()?
        .map(|(row, status, progress, generation, attempt, revision)| {
            let task = public(
                ContentId::parse(id).context("invalid ID")?,
                status,
                attempt,
                revision,
                super::percent(progress),
            )?;
            Ok((
                task,
                ducktracker_download_engine::Attempt { row, generation },
            ))
        })
        .transpose()
    }
    pub(crate) fn attempt_clock(&self) -> Result<u32> {
        Ok(self.db.query_row(
            "SELECT value FROM engine_clock WHERE singleton=1",
            [],
            |r| r.get(0),
        )?)
    }
    pub(crate) fn task_state(&self, id: &ContentId) -> Result<extension_bridge::TaskState> {
        // Legacy terminal receipts can be returned by start/retry too. Do not
        // invent a running worker for an imported unfinished or check-only row.
        let mut stmt = self.db.prepare_cached(
            "SELECT d.url_id,d.status,coalesce(d.progress,0),
                    coalesce(e.public_attempt,i.public_attempt,1),coalesce(e.revision,1)
             FROM downloads d LEFT JOIN engine_jobs e ON e.row_id=d.id
             LEFT JOIN import_tasks i ON i.row_id=d.id
             WHERE d.url_id=? AND (e.row_id IS NOT NULL OR d.status IN ('cancelled','completed','failed'))",
        )?;
        let mut rows = stmt.query([id.as_str()])?;
        Ok(extension_bridge::TaskState {
            task: rows.next()?.map(Self::read_public).transpose()?,
            through_attempt: self.attempt_clock()?,
        })
    }
    fn read_public(r: &rusqlite::Row<'_>) -> Result<Task> {
        public(
            ContentId::parse(&r.get::<_, String>(0)?).context("invalid ID")?,
            HistoryStatus::read(r, 1)?,
            r.get(3)?,
            r.get(4)?,
            super::percent(Some(r.get(2)?)),
        )
    }
    pub(crate) fn current_tasks(&self) -> Result<Vec<Task>> {
        // Seek the status index six times. Limit *before* looking up the engine
        // projection, so even a large imported queue cannot turn this into a scan.
        let mut stmt = self.db.prepare_cached("SELECT d.url_id,d.status,d.progress,e.public_attempt,e.revision
            FROM (SELECT id,url_id,status,progress FROM downloads WHERE status=? ORDER BY id DESC LIMIT ?) d
            JOIN engine_jobs e ON e.row_id=d.id ORDER BY d.id DESC")?;
        let mut out = Vec::new();
        for status in [
            "downloading",
            "pending",
            "queued",
            "failed",
            "cancelled",
            "completed",
        ] {
            let mut rows = stmt.query(params![status, extension_bridge::PER_STATUS as i64])?;
            while let Some(r) = rows.next()? {
                out.push(Self::read_public(r)?);
            }
        }
        Ok(out)
    }
    pub(crate) fn marks(&mut self, ids: &[ContentId], marked: bool) -> Result<bool> {
        let tx = self.db.transaction()?;
        let mut changed = false;
        for id in ids {
            let id = id.as_str();
            if marked {
                let url = if id.len() == 11 {
                    Source::Video(id.into())
                } else {
                    Source::Playlist(id.into())
                }
                .canonical_url();
                changed|=tx.execute("INSERT INTO downloads(url_id,url,status,start_time,end_time) VALUES(?,?,'check',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP) ON CONFLICT(url_id) DO NOTHING",params![id,url])?!=0;
                changed |= tx.execute(
                    "INSERT OR IGNORE INTO bridge_marks SELECT id FROM downloads WHERE url_id=?",
                    [id],
                )? != 0;
            } else {
                changed|=tx.execute("DELETE FROM bridge_marks WHERE row_id=(SELECT id FROM downloads WHERE url_id=?)",[id])?!=0;
                changed |= tx.execute(
                    "DELETE FROM downloads WHERE url_id=? AND status='check'",
                    [id],
                )? != 0;
            }
        }
        tx.commit()?;
        Ok(changed)
    }
    pub(crate) fn badges(&self, after: &str, limit: usize) -> Result<Vec<ContentId>> {
        let mut st=self.db.prepare("SELECT url_id FROM downloads d WHERE url_id>? AND length(url_id) BETWEEN 1 AND 128 AND url_id NOT GLOB '*[^A-Za-z0-9_-]*' AND (status IN ('check','completed') OR EXISTS(SELECT 1 FROM bridge_marks m WHERE m.row_id=d.id)) ORDER BY url_id LIMIT ?")?;
        st.query_map(params![after, i64::try_from(limit)?], |r| {
            r.get::<_, String>(0)
        })?
        .map(|v| ContentId::parse(&v?).context("invalid stored content ID"))
        .collect()
    }
}
