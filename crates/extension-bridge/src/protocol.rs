use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use url::Url;

/// A validated content key. No file names, paths or process options cross the bridge.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct ContentId(String);
impl ContentId {
    pub fn parse(s: &str) -> Option<Self> {
        (!s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
        .then(|| Self(s.to_owned()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl<'de> Deserialize<'de> for ContentId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        Self::parse(&String::deserialize(d)?).ok_or_else(|| serde::de::Error::custom("invalid ID"))
    }
}
#[derive(Clone, Debug)]
pub struct Download {
    pub id: ContentId,
    pub canonical_url: String,
}
impl Download {
    pub fn parse(raw: &str, id: ContentId) -> Option<Self> {
        if raw.len() > 2048 {
            return None;
        }
        let u = Url::parse(raw).ok()?;
        if u.scheme() != "https"
            || !u.username().is_empty()
            || u.password().is_some()
            || u.port().is_some()
        {
            return None;
        }
        let key = id.as_str();
        let query_matches = |k: &str| {
            let mut vs = u.query_pairs().filter(|(n, _)| n == k);
            vs.next().is_some_and(|(_, v)| v == key) && vs.next().is_none()
        };
        let base = match (u.host_str()?, u.path()) {
            ("youtu.be", p) if p.strip_prefix('/') == Some(key) => "watch?v=",
            ("www.youtube.com" | "youtube.com" | "m.youtube.com", p) => match p {
                "/playlist" if query_matches("list") => "playlist?list=",
                "/watch" if query_matches("v") => "watch?v=",
                p if p.strip_prefix("/shorts/") == Some(key)
                    || p.strip_prefix("/embed/") == Some(key) =>
                {
                    "watch?v="
                }
                _ => return None,
            },
            _ => return None,
        };
        Some(Self {
            canonical_url: format!("https://www.youtube.com/{base}{key}"),
            id,
        })
    }
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pending,
    Queued,
    Downloading,
    Completed,
    Failed,
    Cancelled,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub url_id: ContentId,
    /// Monotonic across retries of this ID. Revisions increase within an attempt.
    pub attempt: u32,
    pub revision: u32,
    pub status: Status,
    pub percent: u8,
    /// Public, user-safe reason only; never raw tool output or filesystem paths.
    pub error: Option<String>,
}
// The overview samples each status independently; absence here never means deletion.
pub const PER_STATUS: usize = 8;
pub const OVERVIEW_LIMIT: usize = 6 * PER_STATUS;
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskState {
    pub task: Option<Task>,
    /// An absent ID cannot produce a later legitimate receipt at or below this clock.
    pub through_attempt: u32,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Removal {
    pub url_id: ContentId,
    pub through_attempt: u32,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Attempt {
    pub url_id: ContentId,
    pub attempt: u32,
}
#[derive(Clone, Copy, Debug)]
pub enum Failure {
    NotFound,
    Conflict,
    Unavailable,
}
pub type Result<T> = std::result::Result<T, Failure>;
/// Implement against the desktop's ONE job owner / history store. Operations must
/// be short; never wait for a child download. Publish events after committed state.
pub trait Backend: Send + Sync + 'static {
    fn start(&self, download: Download) -> Result<Task>;
    fn stop(&self, at: Attempt) -> Result<Task>;
    fn retry(&self, at: Attempt) -> Result<Task>;
    /// Bounded overview only. Use lookup for authoritative presence or absence.
    fn current(&self) -> Result<Vec<Task>>;
    fn lookup(&self, id: &ContentId) -> Result<TaskState>;
    /// Add/remove only a `check` marker. Never remove/downgrade a download row.
    fn mark(&self, id: ContentId, marked: bool) -> Result<()>;
    /// Atomically add missing IDs as `check`, never overwrite or infer deletions.
    fn add_checks(&self, ids: &[ContentId]) -> Result<()>;
    /// Only marked or completed IDs for extension badges; never a failed or queued
    /// attempt by itself. Sorted unique IDs strictly after `after`, at most `limit` rows.
    fn history_page(&self, after: Option<&ContentId>, limit: usize) -> Result<Vec<ContentId>>;
    fn subscribe(&self) -> broadcast::Receiver<Task>;
    fn subscribe_removed(&self) -> broadcast::Receiver<Removal>;
}
