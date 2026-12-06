//! Electron-compatible history in a private, independently owned SQLite profile.
mod profile;
mod recovery;
pub use recovery::SettingsRepair;
pub(crate) mod scheduler;
mod writes;
pub use profile::{DB_NAME, default_profile};
pub use writes::{Admission, Outcome};

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::{collections::BTreeMap, fmt};

pub struct HistoryStore {
    db: Connection,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum Status {
    /// Desktop-only facet; never accepted in the Electron status column.
    Interrupted,
    Pending,
    Queued,
    Downloading,
    Completed,
    Failed,
    Cancelled,
    Check,
}
impl Status {
    pub const ALL: [Self; 7] = [
        Self::Pending,
        Self::Queued,
        Self::Downloading,
        Self::Completed,
        Self::Failed,
        Self::Cancelled,
        Self::Check,
    ];
    pub fn key(self) -> &'static str {
        match self {
            Self::Interrupted => "interrupted",
            Self::Pending => "pending",
            Self::Queued => "queued",
            Self::Downloading => "downloading",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Check => "check",
        }
    }
    pub fn active(self) -> bool {
        matches!(self, Self::Pending | Self::Queued | Self::Downloading)
    }
    fn read(row: &Row<'_>, idx: usize) -> rusqlite::Result<Self> {
        let key: String = row.get(idx)?;
        Self::ALL
            .into_iter()
            .find(|s| s.key() == key)
            .ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    idx,
                    rusqlite::types::Type::Text,
                    format!("Unknown history status: {key}").into(),
                )
            })
    }
}
impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Interrupted => "Interrupted",
            Self::Pending => "Pending",
            Self::Queued => "Queued",
            Self::Downloading => "Downloading",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::Check => "Checked only",
        })
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Record {
    /// Derived from an absent Rust receipt on a desktop page; not a disk status.
    #[serde(skip)]
    pub interrupted: bool,
    #[serde(skip)]
    public_attempt: Option<u32>,
    pub id: i64,
    pub url_id: String,
    pub url: String,
    pub title: Option<String>,
    pub status: Status,
    pub progress: Option<f64>,
    pub start_time: String,
    pub end_time: Option<String>,
    pub file_path: Option<String>,
    pub file_size: Option<i64>,
    pub error_message: Option<String>,
    pub created_at: Option<String>,
    pub duration_seconds: Option<i64>,
}
const UNOWNED: &str = "status IN ('queued','pending','downloading') AND NOT EXISTS (SELECT 1 FROM engine_jobs WHERE row_id=downloads.id)";
const RECORD_COLUMNS: &str = "id,url_id,url,title,status,progress,start_time,end_time,file_path,file_size,error_message,created_at,unixepoch(end_time)-unixepoch(start_time)";
// Legacy rows have no persisted public attempt, even when the bridge presents
// their terminal status with a default attempt of 1.
fn attempt_column(db: &Connection) -> Result<&'static str> {
    Ok(if db.table_exists(None, "import_tasks")? {
        "coalesce((SELECT public_attempt FROM engine_jobs WHERE row_id=downloads.id),
                  (SELECT public_attempt FROM import_tasks WHERE row_id=downloads.id))"
    } else if db.table_exists(None, "engine_jobs")? {
        "(SELECT public_attempt FROM engine_jobs WHERE row_id=downloads.id)"
    } else {
        "NULL"
    })
}
fn percent(progress: Option<f64>) -> u8 {
    progress.unwrap_or_default().clamp(0., 100.) as u8
}

#[derive(Clone, Debug)]
pub struct DeleteTarget {
    pub row: i64,
    pub url_id: String,
    status: Status,
    public_attempt: Option<u32>,
}

impl Record {
    fn read(r: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            interrupted: false,
            public_attempt: None,
            id: r.get(0)?,
            url_id: r.get(1)?,
            url: r.get(2)?,
            title: r.get(3)?,
            status: Status::read(r, 4)?,
            progress: r.get(5)?,
            start_time: r.get(6)?,
            end_time: r.get(7)?,
            file_path: r.get(8)?,
            file_size: r.get(9)?,
            error_message: r.get(10)?,
            created_at: r.get(11)?,
            duration_seconds: r.get(12)?,
        })
    }
    fn read_with_attempt(r: &Row<'_>) -> rusqlite::Result<Self> {
        let mut record = Self::read(r)?;
        record.public_attempt = r.get(13)?;
        Ok(record)
    }
    pub fn delete_target(&self) -> Option<DeleteTarget> {
        matches!(
            self.status,
            Status::Check | Status::Completed | Status::Failed | Status::Cancelled
        )
        .then(|| DeleteTarget {
            row: self.id,
            url_id: self.url_id.clone(),
            status: self.status,
            public_attempt: self.public_attempt,
        })
    }
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Newest,
    Oldest,
    Title,
    Size,
}
impl fmt::Display for Sort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Newest => "Newest first",
            Self::Oldest => "Oldest first",
            Self::Title => "Title A–Z",
            Self::Size => "Largest first",
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageQuery {
    pub status: Option<Status>,
    pub sort: Sort,
    pub index: u64,
    pub size: u32,
}
impl Default for PageQuery {
    fn default() -> Self {
        Self {
            status: None,
            sort: Sort::Newest,
            index: 0,
            size: 10,
        }
    }
}
pub const PAGE_SIZES: [u32; 4] = [5, 10, 25, 50];
#[derive(Debug)]
pub struct Page {
    pub rows: Vec<Record>,
    pub counts: BTreeMap<Status, u64>,
    pub total: u64,
    pub index: u64,
    pub pages: u64,
    pub revision: i64,
}
impl HistoryStore {
    pub fn by_id(&self, id: i64) -> Result<Option<Record>> {
        let attempt = attempt_column(&self.db)?;
        Ok(self
            .db
            .query_row(
                &format!("SELECT {RECORD_COLUMNS},{attempt} FROM downloads WHERE id=?1"),
                [id],
                Record::read_with_attempt,
            )
            .optional()?)
    }
    pub fn by_url_id(&self, url_id: &str) -> Result<Option<Record>> {
        let attempt = attempt_column(&self.db)?;
        Ok(self
            .db
            .query_row(
                &format!("SELECT {RECORD_COLUMNS},{attempt} FROM downloads WHERE url_id=?1"),
                [url_id],
                Record::read_with_attempt,
            )
            .optional()?)
    }
    /// Changes committed on *other* connections since the previous observation.
    /// Same-connection mutations explicitly invalidate their caller's page.
    pub fn revision(&self) -> Result<i64> {
        Ok(self.db.query_row("PRAGMA data_version", [], |r| r.get(0))?)
    }
    pub fn page(&mut self, query: PageQuery) -> Result<Page> {
        self.query_page(query, false)
    }
    /// Read missing receipt + original row in one snapshot. Never infer live work from
    /// an imported status. Keep the stored status available for details and guarded writes.
    pub fn desktop_page(&mut self, query: PageQuery) -> Result<Page> {
        let receipts = self.db.table_exists(None, "engine_jobs")?;
        self.query_page(query, receipts)
    }
    fn query_page(&mut self, query: PageQuery, receipts: bool) -> Result<Page> {
        ensure!(PAGE_SIZES.contains(&query.size), "Unsupported page size");
        let tx = self.db.transaction()?;
        let revision = tx.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        let mut counts = tx
            .prepare("SELECT status,COUNT(*) FROM downloads GROUP BY status")?
            .query_map([], |r| {
                Ok((Status::read(r, 0)?, r.get::<_, i64>(1)? as u64))
            })?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
        if receipts {
            let sql =
                format!("SELECT status,COUNT(*) FROM downloads WHERE {UNOWNED} GROUP BY status");
            for item in tx.prepare(&sql)?.query_map([], |r| {
                Ok((Status::read(r, 0)?, r.get::<_, i64>(1)? as u64))
            })? {
                let (status, n) = item?;
                *counts.get_mut(&status).expect("same read transaction") -= n;
                *counts.entry(Status::Interrupted).or_default() += n;
            }
        }
        let total = counts.values().sum();
        let matches = query
            .status
            .map_or(total, |s| *counts.get(&s).unwrap_or(&0));
        let pages = matches.div_ceil(u64::from(query.size)).max(1);
        let index = query.index.min(pages - 1);
        let clause = match query.status {
            Some(Status::Interrupted) if receipts => format!("WHERE {UNOWNED}"),
            Some(status) if receipts && status.active() => {
                format!("WHERE status=?3 AND NOT ({UNOWNED})")
            }
            Some(_) => "WHERE status=?3".into(),
            None => String::new(),
        };
        let interrupted = if receipts { UNOWNED } else { "0" };
        let attempt = attempt_column(&tx)?;

        let order = match query.sort {
            Sort::Newest => "start_time DESC,id DESC",
            Sort::Oldest => "start_time ASC,id ASC",
            Sort::Title => "title COLLATE NOCASE ASC,id ASC",
            Sort::Size => "file_size DESC,id DESC",
        };
        let rows = {
            // Sort/page narrow keys first. Even for a non-indexed sort, SQLite
            // need not load off-page URL, path or error payloads into its sorter.
            let mut stmt = tx.prepare_cached(&format!(
                "WITH page_ids AS MATERIALIZED (
                    SELECT id FROM downloads {clause} ORDER BY {order} LIMIT ?1 OFFSET ?2
                 ) SELECT {RECORD_COLUMNS},{attempt},{interrupted} FROM downloads WHERE id IN (SELECT id FROM page_ids) ORDER BY {order}"
            ))?;
            let offset = i64::try_from(index * u64::from(query.size))?;
            let read = |r: &Row<'_>| {
                let mut record = Record::read_with_attempt(r)?;
                record.interrupted = r.get(14)?;
                Ok(record)
            };
            if let Some(s) = query
                .status
                .filter(|s| !receipts || *s != Status::Interrupted)
            {
                stmt.query_map(params![query.size, offset, s.key()], read)?
            } else {
                stmt.query_map(params![query.size, offset], read)?
            }
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        tx.commit()?;
        Ok(Page {
            rows,
            counts,
            total,
            index,
            pages,
            revision,
        })
    }
    /// Never touches a file path. An active or changed identity isn't deletable.
    pub fn delete_finished(&self, target: &DeleteTarget) -> Result<bool> {
        let attempt = attempt_column(&self.db)?;
        Ok(self.db.execute(
            &format!(
                "DELETE FROM downloads WHERE id=?1 AND url_id=?2 AND status=?3 AND {attempt} IS ?4"
            ),
            params![
                target.row,
                target.url_id,
                target.status.key(),
                target.public_attempt
            ],
        )? == 1)
    }
}
