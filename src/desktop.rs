//! Production application services. The window owns `Desktop`; listeners borrow
//! its adapter. Retiring a listener never drops or restarts the scheduler.
pub use crate::history::scheduler::Change;
use crate::history::{
    HistoryStore,
    scheduler::{Scheduler, SqlStore},
};
use anyhow::{Context, Result, ensure};
use ducktracker_download_engine::{Error, Settings, Source};
use extension_bridge::{self as wire, Backend, Bridge, ContentId, Task};
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, mpsc},
    thread,
    time::Duration,
};
use tokio::sync::broadcast;

struct Owner {
    engine: Option<Scheduler>,
    history: HistoryStore,
}
pub struct Adapter {
    owner: Mutex<Owner>,
    tasks: broadcast::Sender<Task>,
    changes: broadcast::Sender<Change>,
}
impl Adapter {
    fn lock(&self) -> Result<MutexGuard<'_, Owner>> {
        let owner = self
            .owner
            .lock()
            .map_err(|_| anyhow::anyhow!("scheduler unavailable"))?;
        ensure!(owner.engine.is_some(), "scheduler has shut down");
        Ok(owner)
    }
    pub fn subscribe_changes(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }
    pub fn submit(&self, url: &str, claimed: Option<&str>) -> Result<Task> {
        let mut o = self.lock()?;
        let receipt = o.engine.as_mut().unwrap().submit(url, claimed)?;
        Ok(o.history
            .task(receipt.job.source.id())?
            .context("committed task missing")?
            .0)
    }
    pub fn task(&self, id: &str) -> Result<Option<Task>> {
        Ok(self.lock()?.history.task(id)?.map(|p| p.0))
    }
    fn action(&self, at: wire::Attempt, retry: bool) -> wire::Result<Task> {
        let mut o = self.lock().map_err(|_| wire::Failure::Unavailable)?;
        let (public, token) = o
            .history
            .task(at.url_id.as_str())
            .map_err(|_| wire::Failure::Unavailable)?
            .ok_or(wire::Failure::NotFound)?;
        if public.attempt != at.attempt {
            return Err(wire::Failure::Conflict);
        }
        if retry {
            o.engine
                .as_mut()
                .unwrap()
                .retry(token)
                .map_err(wire_error)?;
        } else if public.status != wire::Status::Cancelled {
            o.engine
                .as_mut()
                .unwrap()
                .cancel(token)
                .map_err(wire_error)?;
        }
        Ok(o.history
            .task(at.url_id.as_str())
            .map_err(|_| wire::Failure::Unavailable)?
            .ok_or(wire::Failure::NotFound)?
            .0)
    }
    pub fn delete(&self, row: i64, id: &str) -> Result<bool> {
        let o = self.lock()?;
        let changed = o.history.delete_finished(row, id)?;
        if changed {
            let _ = self.changes.send(Change::Rows);
        }
        Ok(changed)
    }
    pub fn trusted_extension(&self) -> Result<Option<String>> {
        self.lock()?.history.trusted_extension()
    }
    pub fn settings(&self) -> Result<(Settings, u16)> {
        let o = self.lock()?;
        Ok((
            o.engine.as_ref().unwrap().settings().clone(),
            o.history.port()?,
        ))
    }
    fn marks(&self, ids: &[ContentId], marked: bool) -> wire::Result<()> {
        let mut o = self.lock().map_err(|_| wire::Failure::Unavailable)?;
        if o.history
            .marks(ids, marked)
            .map_err(|_| wire::Failure::Unavailable)?
        {
            let _ = self.changes.send(Change::Rows);
        }
        Ok(())
    }
}
fn wire_error(e: Error) -> wire::Failure {
    match e {
        Error::InvalidUrl | Error::IdMismatch | Error::State | Error::Stale => {
            wire::Failure::Conflict
        }
        _ => wire::Failure::Unavailable,
    }
}
impl Backend for Adapter {
    fn start(&self, d: wire::Download) -> wire::Result<Task> {
        self.submit(&d.canonical_url, Some(d.id.as_str()))
            .map_err(|e| {
                e.downcast::<Error>()
                    .map(wire_error)
                    .unwrap_or(wire::Failure::Unavailable)
            })
    }
    fn stop(&self, a: wire::Attempt) -> wire::Result<Task> {
        self.action(a, false)
    }
    fn retry(&self, a: wire::Attempt) -> wire::Result<Task> {
        self.action(a, true)
    }
    fn current(&self) -> wire::Result<Vec<Task>> {
        self.lock()
            .and_then(|o| o.history.current_tasks())
            .map_err(|_| wire::Failure::Unavailable)
    }
    fn mark(&self, id: ContentId, marked: bool) -> wire::Result<()> {
        self.marks(&[id], marked)
    }
    fn add_checks(&self, ids: &[ContentId]) -> wire::Result<()> {
        self.marks(ids, true)
    }
    fn history_page(
        &self,
        after: Option<&ContentId>,
        limit: usize,
    ) -> wire::Result<Vec<ContentId>> {
        self.lock()
            .and_then(|o| o.history.badges(after.map_or("", ContentId::as_str), limit))
            .map_err(|_| wire::Failure::Unavailable)
    }
    fn subscribe(&self) -> broadcast::Receiver<Task> {
        self.tasks.subscribe()
    }
}
pub struct Desktop {
    adapter: Arc<Adapter>,
    bridge: Option<(String, Bridge)>,
    stop: Option<mpsc::Sender<()>>,
    ticker: Option<thread::JoinHandle<Result<()>>>,
    tool: PathBuf,
}
impl Desktop {
    pub fn open(profile: &Path, tool: &Path, defaults: Settings) -> Result<Self> {
        let tasks = broadcast::channel(256).0;
        let changes = broadcast::channel(256).0;
        let store = SqlStore::open(profile, defaults.clone(), tasks.clone(), changes.clone())?;
        let engine = Scheduler::open(store, tool, defaults, |_| {})?;
        let adapter = Arc::new(Adapter {
            owner: Mutex::new(Owner {
                engine: Some(engine),
                history: HistoryStore::open(profile)?,
            }),
            tasks,
            changes,
        });
        let (tx, rx) = mpsc::channel();
        let a = adapter.clone();
        let ticker = thread::Builder::new()
            .name("download-scheduler".into())
            .spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) =
                    rx.recv_timeout(Duration::from_millis(35))
                {
                    if let Err(e) = a.lock()?.engine.as_mut().unwrap().tick() {
                        let _ = a.changes.send(Change::Fault(e.to_string()));
                        return Err(e.into());
                    }
                }
                Ok(())
            })?;
        Ok(Self {
            adapter,
            bridge: None,
            stop: Some(tx),
            ticker: Some(ticker),
            tool: tool.to_owned(),
        })
    }
    pub fn adapter(&self) -> Arc<Adapter> {
        self.adapter.clone()
    }
    pub fn addr(&self) -> Option<SocketAddr> {
        self.bridge.as_ref().map(|(_, b)| b.addr())
    }
    pub fn tool(&self) -> &Path {
        &self.tool
    }
    pub async fn restore_listener(&mut self) -> Result<()> {
        if let Some(id) = self.adapter.trusted_extension()? {
            let (_, port) = self.adapter.settings()?;
            self.bridge = Some((
                id.clone(),
                Bridge::bind(
                    (Ipv4Addr::LOCALHOST, port).into(),
                    &id,
                    self.adapter.clone(),
                )
                .await?,
            ));
        }
        Ok(())
    }
    pub fn approve(&self) -> Result<String> {
        Ok(self
            .bridge
            .as_ref()
            .context("Enable the paired bridge first")?
            .1
            .approve_pairing())
    }
    pub fn revoke(&self) {
        if let Some((_, b)) = &self.bridge {
            b.revoke()
        }
    }
    /// Prepare the replacement first, persist all preferences in one SQLite write,
    /// then swap. Neither a bind failure nor a DB failure retires the old credential.
    pub async fn configure(
        &mut self,
        s: Settings,
        port: u16,
        extension: Option<&str>,
    ) -> Result<u16> {
        s.validate()?;
        let replace = extension.is_some_and(|id| {
            !self
                .bridge
                .as_ref()
                .is_some_and(|(old, b)| old == id && b.addr().port() == port)
        });
        let next = if replace {
            let id = extension.unwrap();
            Some((
                id.to_owned(),
                Bridge::bind((Ipv4Addr::LOCALHOST, port).into(), id, self.adapter.clone()).await?,
            ))
        } else {
            None
        };
        let active = next.as_ref().map_or(port, |(_, b)| b.addr().port());
        let ext = extension.map(str::to_owned);
        let a = self.adapter.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            a.lock()?
                .engine
                .as_mut()
                .unwrap()
                .configure(s, |store, s| store.configure(s, active, ext.as_deref()))?;
            Ok(())
        })
        .await??;
        if next.is_some() || extension.is_none() {
            self.bridge = next;
        }
        Ok(active)
    }
    pub fn shutdown(&mut self) -> Result<()> {
        self.bridge.take();
        self.stop.take();
        let tick = self
            .ticker
            .take()
            .map(|t| t.join().map_err(|_| anyhow::anyhow!("scheduler panicked")))
            .transpose()?;
        // Retired HTTP/WS tasks and UI futures can still hold an Arc<Adapter>.
        // Fence those handles and release the lease before reporting shutdown.
        let mut owner = self
            .adapter
            .owner
            .lock()
            .map_err(|_| anyhow::anyhow!("scheduler unavailable"))?;
        if let Some(mut engine) = owner.engine.take() {
            engine.shutdown()?;
        }
        tick.transpose()?;
        Ok(())
    }
}
impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

pub fn default_settings(profile: &Path) -> Settings {
    Settings::new(
        directories::UserDirs::new()
            .and_then(|u| u.download_dir().map(|p| p.join("YouTube")))
            .unwrap_or_else(|| {
                std::path::absolute(profile)
                    .unwrap_or_else(|_| profile.to_owned())
                    .join("output")
            }),
    )
}
pub fn trusted_tool() -> PathBuf {
    if let Some(p) = std::env::var_os("DUCKTRACKER_YT_DLP") {
        return p.into();
    }
    let name = if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    };
    std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(name))
                .find(|p| p.is_file())
        })
        .unwrap_or_else(|| {
            if cfg!(windows) {
                PathBuf::from(r"C:\Program Files\yt-dlp\yt-dlp.exe")
            } else {
                PathBuf::from("/usr/bin/yt-dlp")
            }
        })
}
/// Never pass an imported URL, a shell command, or an arbitrary historical path
/// to the OS. Only canonical YouTube URLs and verified app-published media.
impl Adapter {
    pub fn open_target(&self, row: i64, media: bool) -> Result<String> {
        let o = self.lock()?;
        let h = &o.history;
        let r = h.by_id(row)?.context("Record no longer exists")?;
        if !media {
            let s = Source::parse(&r.url)?;
            ensure!(s.id() == r.url_id, "content ID mismatch");
            return Ok(s.canonical_url());
        }
        let path = h
            .published_media(row)?
            .context("Only media verified by this app may be opened")?;
        let canonical = path.canonicalize()?;
        ensure!(
            canonical == path
                && path.is_file()
                && canonical
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| [
                        "mp4", "mkv", "webm", "m4a", "mp3", "opus", "ogg", "mov", "flac", "wav"
                    ]
                    .contains(&e.to_ascii_lowercase().as_str())),
            "Not a supported media file"
        );
        canonical
            .into_os_string()
            .into_string()
            .map_err(|_| anyhow::anyhow!("unrepresentable media path"))
    }
}
