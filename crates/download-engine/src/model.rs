use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use thiserror::Error;
use url::Url;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum Error {
    #[error("expected a supported YouTube content URL")]
    InvalidUrl,
    #[error("the supplied content ID does not match the URL")]
    IdMismatch,
    #[error("invalid download settings: {0}")]
    Settings(&'static str),
    #[error("download queue is full")]
    Full,
    #[error("job or attempt is no longer current")]
    Stale,
    #[error("operation is not valid for this job state")]
    State,
    #[error("engine has shut down or a previous storage/ownership operation failed")]
    Closed,
    #[error("another engine owns this store")]
    Busy,
    #[error("previous process ownership is uncertain; do not redispatch")]
    UnresolvedOwner,
    #[error("could not persist or read engine state ({0:?})")]
    Storage(std::io::ErrorKind),
    #[error("invalid engine store")]
    InvalidStore,
    #[error("process tree supervision is unavailable")]
    Unsupported,
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Storage(e.kind())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Source {
    Video(String),
    Playlist(String),
}
fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}
impl Source {
    pub fn parse(input: &str) -> Result<Self, Error> {
        if input.len() > 4096
            || input
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        {
            return Err(Error::InvalidUrl);
        }
        let u = Url::parse(input).map_err(|_| Error::InvalidUrl)?;
        if !matches!(u.scheme(), "https" | "http")
            || u.port().is_some()
            || !u.username().is_empty()
            || u.password().is_some()
        {
            return Err(Error::InvalidUrl);
        }
        let param = |key| {
            let mut values = u.query_pairs().filter(|(k, _)| k == key);
            let value = values.next().ok_or(Error::InvalidUrl)?.1.into_owned();
            if values.next().is_some() {
                return Err(Error::InvalidUrl);
            }
            Ok(value)
        };
        let seg = u
            .path()
            .trim_end_matches('/')
            .split('/')
            .skip(1)
            .collect::<Vec<_>>();
        let source = match (u.host_str(), seg.as_slice()) {
            (Some("youtu.be"), [id]) => Self::Video(id.to_string()),
            (Some("youtube.com" | "www.youtube.com" | "m.youtube.com"), path) => match path {
                ["watch"] => Self::Video(param("v")?),
                ["shorts" | "embed" | "v" | "e", id] => Self::Video(id.to_string()),
                ["playlist"] => Self::Playlist(param("list")?),
                _ => return Err(Error::InvalidUrl),
            },
            _ => return Err(Error::InvalidUrl),
        };
        source.validate()?;
        Ok(source)
    }
    pub fn id(&self) -> &str {
        match self {
            Self::Video(v) | Self::Playlist(v) => v,
        }
    }
    pub(crate) fn validate(&self) -> Result<(), Error> {
        if valid_id(self.id())
            && match self {
                Self::Video(s) => s.len() == 11,
                Self::Playlist(s) => s.len() <= 128,
            }
        {
            Ok(())
        } else {
            Err(Error::InvalidUrl)
        }
    }
    pub fn canonical_url(&self) -> String {
        match self {
            Self::Video(s) => format!("https://www.youtube.com/watch?v={s}"),
            Self::Playlist(s) => format!("https://www.youtube.com/playlist?list={s}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    Best,
    P1080,
    P720,
    P480,
}
impl std::fmt::Display for Quality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Best => "Best",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
            Self::P480 => "480p",
        })
    }
}
impl Quality {
    pub fn format(self) -> String {
        let height = match self { Self::Best => return "bv*[height>=1080][ext=webm]+ba*[ext=webm]/bv*[height>=720][ext=webm]+ba*[ext=webm]/bv*[ext=mp4]+ba*[ext=m4a]/bv*[ext=mp4]+ba*[ext=aac]/best".into(), Self::P1080=>1080, Self::P720=>720, Self::P480=>480 };
        format!(
            "bv*[height<={height}][ext=webm]+ba*[ext=webm]/bv*[height<={height}][ext=mp4]+ba*[ext=m4a]/best[height<={height}]"
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub destination: PathBuf,
    pub template: String,
    pub quality: Quality,
    pub concurrency: usize,
}
impl Settings {
    pub fn new(destination: PathBuf) -> Self {
        Self {
            destination,
            template: "[%(uploader_id)s] %(title)s [%(id)s].%(ext)s".into(),
            quality: Quality::Best,
            concurrency: 3,
        }
    }
    pub fn validate(&self) -> Result<(), Error> {
        if !self.destination.is_absolute() {
            return Err(Error::Settings("destination must be absolute"));
        }
        if !(1..=10).contains(&self.concurrency) {
            return Err(Error::Settings("concurrency must be 1–10"));
        }
        let t = self.template.as_str();
        if t.len() > 240
            || !t.ends_with(".%(ext)s")
            || t.starts_with(['.', '~', '-', ' '])
            || t.chars()
                .any(|c| c.is_control() || "\\/:*?\"<>|$".contains(c))
        {
            return Err(Error::Settings(
                "expected a flat filename ending in .%(ext)s",
            ));
        }
        let mut rest = t;
        while let Some((_, tail)) = rest.split_once('%') {
            rest = [
                "(id)s",
                "(title)s",
                "(ext)s",
                "(uploader)s",
                "(uploader_id)s",
                "(upload_date)s",
                "(playlist_index)s",
            ]
            .iter()
            .find_map(|k| tail.strip_prefix(k))
            .ok_or(Error::Settings("unsupported template field"))?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Attempt {
    pub row: u64,
    pub generation: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Pending,
    Queued,
    Launching,
    Downloading,
    Cancelling,
    Finalizing,
    Completed,
    Failed,
    Cancelled,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub video_id: String,
    pub path: PathBuf,
    pub bytes: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
pub enum Failure {
    #[error("could not start yt-dlp (OS error {0:?})")]
    Spawn(Option<i32>),
    #[error("yt-dlp exited unsuccessfully (code {0:?})")]
    Exit(Option<i32>),
    #[error("cannot prepare download destination")]
    Destination,
    #[error("invalid or missing after_move output")]
    Protocol,
    #[error("output path is outside the private stage or is an intermediate/symlink")]
    UnsafeOutput,
    #[error("final file is missing, unreadable, empty or not regular")]
    InvalidFile,
    #[error("cannot publish verified file without overwriting existing data")]
    Publish,
    #[error("process output could not be read")]
    Read,
    #[error("publication interrupted; inspect output before retry")]
    InterruptedPublish,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub attempt: Attempt,
    pub source: Source,
    pub status: Status,
    pub progress: u8,
    pub title: String,
    pub files: Vec<Artifact>,
    pub failure: Option<Failure>,
    pub started_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    /// Unix process group, observation-only on recovery; None for Windows jobs
    /// (handle ownership cannot be persisted). Store adapters must round-trip it.
    pub process_group: Option<i32>,
}
impl Job {
    pub fn queued(row: u64, source: Source) -> Self {
        Self {
            attempt: Attempt { row, generation: 1 },
            source,
            status: Status::Queued,
            progress: 0,
            title: String::new(),
            files: vec![],
            failure: None,
            started_ms: None,
            ended_ms: None,
            process_group: None,
        }
    }
    pub(crate) fn next_attempt(&self) -> Result<Self, Error> {
        let mut next = Self::queued(self.attempt.row, self.source.clone());
        next.attempt.generation = self
            .attempt
            .generation
            .checked_add(1)
            .ok_or(Error::InvalidStore)?;
        Ok(next)
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub job: Job,
    pub existing: bool,
}
/// Delta for the history/bridge/iced projections. Terminal notifications belong only to Changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Changed(Job),
    Progress {
        attempt: Attempt,
        percent: u8,
        title: String,
    },
}
