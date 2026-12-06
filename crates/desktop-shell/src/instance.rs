//! Exclusive profile lease plus an activation-only local IPC endpoint.
use crate::{Activation, Event, Sink};
use anyhow::{Context, Result, bail, ensure};
use interprocess::local_socket::{
    ListenerOptions, Name,
    tokio::{Stream, prelude::*},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::oneshot,
    task::JoinHandle,
    time::timeout,
};

pub enum Instance {
    Primary(Primary),
    Activated,
}
/// Keep this until *after* database, bridge and download-engine shutdown.
/// This outer UI lease does not acquire or replace the engine's store lease.
pub struct Primary {
    listener: JoinHandle<()>,
    _owner: File,
}
impl Drop for Primary {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    name: String,
    request: [u8; 32],
    reply: [u8; 32],
}
fn random() -> Result<[u8; 32]> {
    let mut b = [0; 32];
    getrandom::fill(&mut b).map_err(|_| anyhow::anyhow!("system random source unavailable"))?;
    Ok(b)
}
fn local_name(dir: &Path, id: &str) -> Result<Name<'static>> {
    ensure!(
        id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid endpoint"
    );
    #[cfg(any(target_os = "linux", windows))]
    {
        let _ = dir;
        Ok(format!("ducktracker-{id}")
            .to_ns_name::<interprocess::local_socket::GenericNamespaced>()?)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Ok(dir
            .join(id)
            .to_fs_name::<interprocess::local_socket::GenericFilePath>()?)
    }
}
fn prepare(profile: &Path) -> Result<PathBuf> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(profile)?;
    let dir = profile.canonicalize()?.join(".desktop-shell");
    builder.create(&dir)?;
    let meta = fs::symlink_metadata(&dir)?;
    ensure!(meta.is_dir(), "expected a private local directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.mode() & 0o077 == 0 && meta.uid() == rustix::process::geteuid().as_raw(),
            "desktop state must be owned by this user and mode 0700"
        );
        let parent = dir.parent().unwrap().metadata()?;
        ensure!(
            parent.uid() == meta.uid() && parent.mode() & 0o022 == 0,
            "profile must be owned by this user and not writable by others"
        );
    }
    Ok(dir)
}
/// Call before opening the database or starting workers, from a Tokio runtime.
pub async fn acquire(profile: &Path, sink: Sink) -> Result<Instance> {
    let dir = prepare(profile)?;
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let owner = opts.open(dir.join("owner.lock"))?;
    let end = Instant::now() + Duration::from_secs(4);
    loop {
        match owner.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
            Err(fs::TryLockError::WouldBlock) => {
                // The winner publishes only after bind. A stale descriptor after a crash
                // is harmless: each generation has a new name and independent secrets.
                if let Ok(endpoint) = read_endpoint(&dir) {
                    let name = local_name(&dir, &endpoint.name)?;
                    if let Ok(Ok(mut stream)) =
                        timeout(Duration::from_millis(300), Stream::connect(name)).await
                    {
                        timeout(Duration::from_secs(4), async {
                            stream.write_all(&endpoint.request).await?;
                            stream.flush().await?;
                            let mut ack = [0; 32];
                            stream.read_exact(&mut ack).await?;
                            ensure!(
                                ack == endpoint.reply,
                                "primary did not acknowledge activation"
                            );
                            Ok::<_, anyhow::Error>(())
                        })
                        .await
                        .context("primary did not process activation in time")??;
                        return Ok(Instance::Activated);
                    }
                }
                if Instant::now() >= end {
                    bail!("profile is owned but activation is unavailable")
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
    }
    let endpoint = Endpoint {
        name: random()?[..16].iter().map(|b| format!("{b:02x}")).collect(),
        request: random()?,
        reply: random()?,
    };
    let listener = ListenerOptions::new()
        .name(local_name(&dir, &endpoint.name)?)
        .create_tokio()?;
    let mut f = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(&mut f, &endpoint)?;
    f.flush()?;
    f.persist(dir.join("activation.json"))?;
    let task = tokio::spawn(async move {
        while let Ok(mut stream) = listener.accept().await {
            // Fixed frame, bounded time, serial admission. No URLs, arguments, or admin commands.
            let _ = timeout(Duration::from_secs(3), async {
                let mut key = [0; 32];
                stream.read_exact(&mut key).await?;
                if key == endpoint.request {
                    let (tx, rx) = oneshot::channel();
                    sink(Event::Activate(Activation(std::sync::Arc::new(
                        Mutex::new(Some(tx)),
                    ))));
                    if rx.await.is_ok() {
                        stream.write_all(&endpoint.reply).await?;
                        stream.flush().await?;
                    }
                }
                Ok::<_, std::io::Error>(())
            })
            .await;
        }
    });
    Ok(Instance::Primary(Primary {
        listener: task,
        _owner: owner,
    }))
}
fn read_endpoint(dir: &Path) -> Result<Endpoint> {
    let mut bytes = vec![];
    File::open(dir.join("activation.json"))?
        .take(2049)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 2048, "invalid endpoint");
    Ok(serde_json::from_slice(&bytes)?)
}
