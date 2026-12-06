//! Real desktop ticker, owned process tree and production SQLite transaction.
#![cfg(target_os = "linux")]
use anyhow::{Context, Result, ensure};
use ducktracker::{
    desktop::{Change, Desktop},
    history::DB_NAME,
};
use ducktracker_download_engine::{Error, Settings};
use extension_bridge::{Attempt, Backend, Failure, Status};
use rusqlite::Connection;
use std::{
    fs::{self, File},
    io,
    os::unix::fs::{FileExt, PermissionsExt},
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};

// Keep the procfs file for the original task open across the fault. A recycled
// PID must not turn into evidence about the original worker. Never signal it.
fn state(stat: &File) -> Result<Option<(char, u32)>> {
    let mut buf = [0; 1024];
    let n = match stat.read_at(&mut buf, 0) {
        Ok(n) => n,
        Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(3) => {
            return Ok(None);
        } // Linux ESRCH
        Err(e) => return Err(e.into()),
    };
    let tail = std::str::from_utf8(&buf[..n])?
        .rsplit_once(") ")
        .context("malformed /proc stat")?
        .1;
    let mut fields = tail.split_whitespace();
    Ok(Some((
        fields.next().context("state")?.parse()?,
        fields.nth(1).context("pgrp")?.parse()?,
    )))
}

#[tokio::test]
async fn receipt_rollback_stops_owned_tree_without_shutdown_or_dispatch() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    let profile = dir.join("profile");
    let tool = dir.join("yt-dlp");
    fs::write(
        &tool,
        include_bytes!("../crates/download-engine/tests/fake_yt_dlp.py"),
    )?;
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700))?;
    let mut settings = Settings::new(dir.join("output"));
    settings.concurrency = 1;
    let mut host = Desktop::open(&profile, &tool, settings)?;
    let db = Connection::open(profile.join(DB_NAME))?;
    let adapter = host.adapter();
    let a = "AAAAAAAAAAA";
    let b = "BBBBBBBBBBB";
    let c = "CCCCCCCCCCC";
    let url = |id| format!("https://youtu.be/{id}");
    fs::write(dir.join(format!("{a}.mode")), "tree")?;
    adapter.submit(&url(a), None)?;
    let queued = adapter.submit(&url(c), None)?;
    let active = timeout(Duration::from_secs(5), async {
        loop {
            if dir.join(format!("{a}.ready")).try_exists()?
                && db.query_row(
                    "SELECT title IS NOT NULL FROM downloads WHERE url_id=?",
                    [a],
                    |r| r.get::<_, bool>(0),
                )?
                && let Some(t) = adapter.task(a)?
                && t.status == Status::Downloading
                && t.percent == 43
            {
                return Ok::<_, anyhow::Error>(t);
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    let witness = |suffix| -> Result<_> {
        let pid: u32 = fs::read_to_string(dir.join(format!("{a}.{suffix}")))?.parse()?;
        Ok((pid, File::open(format!("/proc/{pid}/stat"))?))
    };
    let (pid, leader) = witness("ready")?;
    let (child_pid, helper) = witness("child")?;
    assert_ne!(pid, child_pid);
    for file in [&leader, &helper] {
        assert!(matches!(state(file)?, Some(('R' | 'S', group)) if group == pid));
    }
    let clock = || db.query_row("SELECT value FROM engine_clock", [], |r| r.get::<_, i64>(0));
    let before = clock()?;
    // save_job has already advanced the clock and written B's history projection.
    // Leave the trigger installed through teardown: no cleanup receipt can commit.
    db.execute_batch("CREATE TRIGGER reject_receipts AFTER INSERT ON engine_jobs BEGIN SELECT RAISE(ROLLBACK,'receipt fixture'); END;
        CREATE TRIGGER reject_updates AFTER UPDATE ON engine_jobs BEGIN SELECT RAISE(ROLLBACK,'receipt fixture'); END;")?;
    let mut events = adapter.subscribe();
    let mut changes = adapter.subscribe_changes();
    let err = adapter.submit(&url(b), None).unwrap_err();
    assert_eq!(err.downcast_ref::<Error>(), Some(&Error::InvalidStore));
    assert_eq!(clock()?, before);
    assert_eq!(
        db.query_row("SELECT count(*) FROM downloads WHERE url_id=?", [b], |r| {
            r.get::<_, i64>(0)
        })?,
        0
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM engine_jobs", [], |r| r
            .get::<_, i64>(0))?,
        2
    );
    // Observe with Desktop still open; no Stop, shutdown, Drop or release gate.
    assert!(matches!(
        timeout(Duration::from_secs(2), changes.recv()).await??,
        Change::Fault(_)
    ));
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let observed = (state(&leader)?, state(&helper)?);
        if matches!(observed, (None, None | Some(('Z', _)))) {
            eprintln!(
                "after SQLite rollback: leader {pid} reaped; helper {child_pid} {:?}",
                observed.1
            );
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "owned processes after rollback: {pid}/{child_pid} {observed:?}"
        );
        sleep(Duration::from_millis(10)).await;
    }
    let stop = Attempt {
        url_id: active.url_id.clone(),
        attempt: active.attempt,
    };
    assert!(matches!(
        adapter.stop(stop.clone()),
        Err(Failure::Unavailable)
    ));
    assert!(matches!(adapter.retry(stop), Err(Failure::Unavailable)));
    // Even after SQLite is writable, this faulted lifetime cannot admit or retry.
    db.execute_batch("DROP TRIGGER reject_receipts; DROP TRIGGER reject_updates;")?;
    assert_eq!(
        adapter
            .submit(&url(b), None)
            .unwrap_err()
            .downcast_ref::<Error>(),
        Some(&Error::Closed)
    );
    assert_eq!(
        serde_json::to_value(adapter.task(a)?)?,
        serde_json::to_value(active)?
    );
    assert_eq!(
        serde_json::to_value(adapter.task(c)?)?,
        serde_json::to_value(queued)?
    );
    assert!(adapter.task(b)?.is_none());
    assert!(matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    assert_eq!(
        fs::read_to_string(dir.join(format!("{a}.runs")))?
            .lines()
            .count(),
        1
    );
    for id in [b, c] {
        assert!(!dir.join(format!("{id}.runs")).try_exists()?);
    }
    assert_eq!(
        host.shutdown().unwrap_err().downcast_ref::<Error>(),
        Some(&Error::Closed)
    );
    host.shutdown()?;
    Ok(())
}
