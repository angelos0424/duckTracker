use super::HistoryStore;
use anyhow::{Result, ensure};
use rusqlite::params;

#[derive(Clone, Copy)]
pub enum Admission {
    Pending,
    Queued,
}
pub enum Outcome<'a> {
    Completed { file_path: &'a str, file_size: i64 },
    Failed(&'a str),
    Cancelled,
}

impl HistoryStore {
    /// Additive sync: an existing row, including a completed job, is untouched.
    pub fn mark_checked(&self, url_id: &str, url: &str) -> Result<bool> {
        ensure!(
            !url_id.is_empty() && !url.is_empty(),
            "Missing content identity"
        );
        Ok(self.db.execute(
            "INSERT INTO downloads(url_id,url,status,start_time,end_time)
             VALUES(?1,?2,'check',strftime('%Y-%m-%dT%H:%M:%fZ','now'),strftime('%Y-%m-%dT%H:%M:%fZ','now'))
             ON CONFLICT(url_id) DO NOTHING", params![url_id,url])? == 1)
    }
    /// New job or promotion of a checked-only row. Never silently retries a
    /// failed/cancelled job or re-admits an active/completed content ID.
    pub fn admit(&self, url_id: &str, url: &str, admission: Admission) -> Result<bool> {
        ensure!(
            !url_id.is_empty() && !url.is_empty(),
            "Missing content identity"
        );
        let state = match admission {
            Admission::Pending => "pending",
            Admission::Queued => "queued",
        };
        Ok(self.db.execute(
            "INSERT INTO downloads(url_id,url,status,start_time)
             VALUES(?1,?2,?3,strftime('%Y-%m-%dT%H:%M:%fZ','now'))
             ON CONFLICT(url_id) DO UPDATE SET url=excluded.url, status=excluded.status,
             start_time=excluded.start_time, end_time=NULL, progress=0 WHERE downloads.status='check'",
            params![url_id,url,state])? == 1)
    }
    pub fn begin_download(&self, id: i64) -> Result<bool> {
        Ok(self.db.execute(
            "UPDATE downloads SET status='downloading' WHERE id=? AND status IN ('pending','queued')",
            [id])? == 1)
    }
    pub fn progress(&self, id: i64, percent: f64, title: Option<&str>) -> Result<bool> {
        ensure!((0.0..=100.0).contains(&percent), "Progress outside 0..100");
        Ok(self.db.execute(
            "UPDATE downloads SET progress=?2,title=COALESCE(?3,title) WHERE id=?1 AND status='downloading'",
            params![id,percent,title])? == 1)
    }
    pub fn finish(&self, id: i64, outcome: Outcome<'_>) -> Result<bool> {
        let n = match outcome {
            Outcome::Completed {
                file_path,
                file_size,
            } => {
                ensure!(
                    !file_path.is_empty() && file_size >= 0,
                    "Invalid completion metadata"
                );
                self.db.execute(
                    "UPDATE downloads SET status='completed',progress=100,file_path=?2,file_size=?3,
                     error_message=NULL,end_time=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                     WHERE id=?1 AND status='downloading'", params![id,file_path,file_size])?
            }
            other => {
                let (state, error) = match other {
                    Outcome::Failed(reason) => ("failed", Some(reason)),
                    Outcome::Cancelled => ("cancelled", None),
                    _ => unreachable!(),
                };
                self.db.execute(
                    "UPDATE downloads SET status=?2,error_message=?3,end_time=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                     WHERE id=?1 AND status IN ('queued','pending','downloading')", params![id,state,error])?
            }
        };
        Ok(n == 1)
    }
}
