//! Real v2 snapshots, leased production desktop and fixture children; no external media.
#![cfg(unix)]
use anyhow::{Context, Result, bail};
use ducktracker::{
    desktop::{Desktop, Startup},
    history::{DB_NAME, HistoryStore, PageQuery, Status},
};
use ducktracker_download_engine::Settings;
use extension_bridge::{Attempt, Backend, ContentId};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
const INVALID: &str = "%(channel)s - %(title)s.%(ext)s";
const ID: &str = "AAAAAAAAAAA";
struct Fixture {
    tmp: tempfile::TempDir,
    profile: PathBuf,
    tool: PathBuf,
    source: PathBuf,
    before: Vec<u8>,
    raw: String,
}
impl Fixture {
    fn new(bad: bool) -> Result<Self> {
        let tmp = tempfile::tempdir()?;
        let h = tmp.path();
        let source = h.join("Electron.db");
        let profile = h.join("private");
        let media = h.join("original.mp4");
        fs::write(&media, b"keep")?;
        let db = Connection::open(&source)?;
        db.execute_batch(include_str!("../src/history/v1.sql"))?;
        db.execute_batch(include_str!("../src/history/v2.sql"))?;
        let raw = serde_json::to_string_pretty(
            &json!({"outputTemplate":if bad{INVALID}else{"%(id)s.%(ext)s"},"downloadPath":h.join("output"),"videoQuality":"720p","maxConcurrentDownloads":2,"httpPort":38871,"wsPort":38872,"language":"ko","showNotifications":false,"minimizeToTray":false,"unknown":{"key":[null,3,"keep"]}}),
        )?;
        db.execute(
            "INSERT INTO settings VALUES('app_settings',?,'old')",
            [&raw],
        )?;
        for (row, key, status) in [
            (2, "BBBBBBBBBBB", "check"),
            (9, ID, "downloading"),
            (14, "CCCCCCCCCCC", "pending"),
            (31, "DDDDDDDDDDD", "queued"),
            (43, "EEEEEEEEEEE", "completed"),
        ] {
            db.execute("INSERT INTO downloads(id,url_id,url,status,title,progress,file_path,file_size,start_time,error_message,created_at) VALUES(?,?,?,?, 'Original',47,?,23,'2020-01-01','historical text','2019-01-01')",params![row,key,format!("https://youtu.be/{key}"),status,media.to_str()])?;
        }
        drop(db);
        let before = fs::read(&source)?;
        HistoryStore::import_electron(&source, &profile)?;
        let tool = h.join("yt-dlp");
        fs::write(
            &tool,
            include_bytes!("../crates/download-engine/tests/fake_yt_dlp.py"),
        )?;
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700))?;
        Ok(Self {
            tmp,
            profile,
            tool,
            source,
            before,
            raw,
        })
    }
    fn db(&self) -> Result<Connection> {
        Ok(Connection::open(self.profile.join(DB_NAME))?)
    }
    fn prepare(&self) -> Result<Startup> {
        Desktop::prepare(
            &self.profile,
            &self.tool,
            Settings::new(self.tmp.path().join("default")),
            |_, _| {},
        )
    }
    fn cfg(&self) -> Result<String> {
        Ok(self.db()?.query_row(
            "SELECT value FROM settings WHERE key='app_settings'",
            [],
            |r| r.get(0),
        )?)
    }
    fn unchanged(&self) -> Result<()> {
        assert_eq!(fs::read(&self.source)?, self.before);
        assert_eq!(fs::read(self.tmp.path().join("original.mp4"))?, b"keep");
        Ok(())
    }
    fn no_child(&self) -> Result<()> {
        assert!(
            !fs::read_dir(self.tmp.path())?.any(|e| e
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "runs"))
        );
        Ok(())
    }
}
fn wait_for(f: impl Fn() -> bool) -> Result<()> {
    let start = Instant::now();
    while !f() {
        if start.elapsed() > Duration::from_secs(8) {
            bail!("timed out waiting for child or committed receipt")
        }
        thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}
#[test]
fn only_valid_confirmed_repair_changes_private_fields_and_requires_reopen() -> Result<()> {
    let f = Fixture::new(true)?;
    let Startup::Repair(mut repair) = f.prepare()? else {
        bail!("repair expected")
    };
    assert!(f.prepare().is_err(), "exclusive owner even during repair");
    assert!(repair.reason().contains("template"));
    let mut draft = repair.original().clone();
    assert_eq!(draft.template, INVALID);
    assert!(repair.save(&draft).is_err());
    assert_eq!(f.cfg()?, f.raw);
    draft.template = "%(id)s.%(ext)s".into();
    let db = f.db()?;
    db.execute_batch("CREATE TRIGGER abort_repair BEFORE UPDATE ON settings BEGIN SELECT RAISE(ABORT,'fixture'); END")?;
    assert!(repair.save(&draft).is_err());
    assert_eq!(f.cfg()?, f.raw);
    db.execute_batch("DROP TRIGGER abort_repair")?;
    repair.save(&draft)?;
    let mut expected: Value = serde_json::from_str(&f.raw)?;
    expected["outputTemplate"] = json!(draft.template);
    assert_eq!(serde_json::from_str::<Value>(&f.cfg()?)?, expected);
    assert!(f.prepare().is_err());
    f.no_child()?;
    drop(repair);
    let Startup::Ready(mut host) = f.prepare()? else {
        bail!("should reopen")
    };
    assert_eq!(host.adapter().settings()?.0, draft);
    assert!(host.addr().is_none());
    assert!(host.adapter().current().unwrap().is_empty());
    host.shutdown()?;
    f.no_child()?;
    f.unchanged()
}
#[test]
fn stale_repair_and_unrelated_open_errors_never_authorize_a_write() -> Result<()> {
    let f = Fixture::new(true)?;
    let Startup::Repair(mut r) = f.prepare()? else {
        bail!("expected repair")
    };
    let mut draft = r.original().clone();
    draft.template = "%(id)s.%(ext)s".into();
    let db = f.db()?;
    db.execute("UPDATE settings SET value=value||' '", [])?;
    assert!(r.save(&draft).is_err());
    drop(r);
    let before = f.cfg()?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    assert!(f.prepare().is_err());
    db.execute_batch("ROLLBACK")?;
    fs::set_permissions(f.profile.join(DB_NAME), fs::Permissions::from_mode(0o400))?;
    // A privileged CI runner can legitimately write a mode-0400 file.
    if fs::OpenOptions::new()
        .write(true)
        .open(f.profile.join(DB_NAME))
        .is_err()
    {
        assert!(f.prepare().is_err());
    }
    fs::set_permissions(f.profile.join(DB_NAME), fs::Permissions::from_mode(0o600))?;
    db.execute_batch("CREATE TABLE unexpected(x)")?;
    assert!(f.prepare().is_err());
    db.execute_batch("DROP TABLE unexpected")?;
    assert_eq!(f.cfg()?, before);
    db.execute("UPDATE settings SET value='not JSON'", [])?;
    assert!(f.prepare().is_err());
    assert_eq!(f.cfg()?, "not JSON");
    f.no_child()?;
    f.unchanged()
}
#[test]
fn resolve_is_identity_and_receipt_guarded_then_explicit_retry_owns_one_fresh_attempt() -> Result<()>
{
    let f = Fixture::new(false)?;
    let Startup::Ready(mut host) = f.prepare()? else {
        bail!("unexpected repair")
    };
    let a = host.adapter();
    let mut h = HistoryStore::open(&f.profile)?;
    let orig = h.by_id(9)?.unwrap();
    let page = h.desktop_page(PageQuery {
        status: Some(Status::Interrupted),
        ..Default::default()
    })?;
    assert_eq!(page.total, 5);
    assert_eq!(page.counts[&Status::Interrupted], 3);
    assert!(page.rows.iter().all(|r| r.interrupted));
    assert_eq!(
        page.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
        [31, 14, 9]
    );
    assert!(
        h.desktop_page(PageQuery {
            status: Some(Status::Downloading),
            ..Default::default()
        })?
        .rows
        .is_empty()
    );
    let url_id = ContentId::parse(ID).unwrap();
    let missing = a.lookup(&url_id).unwrap();
    assert!(missing.task.is_none());
    let at = Attempt {
        url_id: url_id.clone(),
        attempt: missing.through_attempt,
    };
    assert!(a.task(ID)?.is_none());
    assert!(a.stop(at.clone()).is_err());
    assert!(a.retry(at.clone()).is_err());
    assert!(a.submit(&orig.url, None).is_err());
    assert!(page.rows.iter().all(|row| row.delete_target().is_none()));
    assert!(a.resolve_import(9, ID, Status::Pending).is_err());
    assert!(a.resolve_import(2, ID, Status::Downloading).is_err());
    assert!(
        a.resolve_import(43, "EEEEEEEEEEE", Status::Completed)
            .is_err()
    );
    assert!(a.resolve_import(2, "BBBBBBBBBBB", Status::Check).is_err());
    let db = f.db()?;
    let mut events = a.subscribe();
    db.execute_batch("CREATE TRIGGER abort_resolve BEFORE INSERT ON import_tasks BEGIN SELECT RAISE(ABORT,'fixture'); END")?;
    assert!(a.resolve_import(9, ID, Status::Downloading).is_err());
    assert_eq!(h.by_id(9)?, Some(orig.clone()));
    assert!(h.original_import(9)?.is_none());
    assert_eq!(
        a.lookup(&url_id).unwrap().through_attempt,
        missing.through_attempt
    );
    assert!(events.try_recv().is_err());
    db.execute_batch("DROP TRIGGER abort_resolve")?;
    a.resolve_import(9, ID, Status::Downloading)?;
    assert!(a.resolve_import(9, ID, Status::Downloading).is_err());
    assert_eq!(h.original_import(9)?, Some(orig.clone()));
    let mut resolved = orig.clone();
    resolved.status = Status::Cancelled;
    assert_eq!(
        serde_json::to_value(h.by_id(9)?.unwrap())?,
        serde_json::to_value(resolved)?
    );
    let cancelled = events.try_recv()?;
    assert_eq!(cancelled.status, extension_bridge::Status::Cancelled);
    assert_eq!(cancelled.revision, 1);
    assert!(cancelled.attempt > missing.through_attempt);
    let resolved_attempt = Attempt {
        url_id: url_id.clone(),
        attempt: cancelled.attempt,
    };
    assert_eq!(
        a.lookup(&url_id).unwrap().task.unwrap().attempt,
        cancelled.attempt
    );
    assert!(a.retry(at.clone()).is_err());
    assert_eq!(a.submit(&orig.url, None)?.attempt, cancelled.attempt);
    assert!(a.current().unwrap().is_empty());
    assert!(!db.query_row(
        "SELECT EXISTS(SELECT 1 FROM engine_jobs WHERE row_id=9)",
        [],
        |r| r.get::<_, bool>(0),
    )?);
    host.shutdown()?;
    f.no_child()?;
    let Startup::Ready(mut host) = f.prepare()? else {
        bail!("should reopen")
    };
    let a = host.adapter();
    assert_eq!(
        a.lookup(&url_id).unwrap().task.unwrap().attempt,
        cancelled.attempt
    );
    assert_eq!(
        a.submit(&orig.url, None)?.status,
        extension_bridge::Status::Cancelled
    );
    f.no_child()?;
    let hpath = f.tmp.path();
    fs::write(hpath.join(format!("{ID}.mode")), "hold")?;
    let next = a
        .retry(resolved_attempt.clone())
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    assert!(next.attempt > resolved_attempt.attempt);
    wait_for(|| hpath.join(format!("{ID}.ready")).exists())?;
    assert!(a.stop(resolved_attempt.clone()).is_err());
    assert!(a.retry(resolved_attempt).is_err());
    assert!(a.resolve_import(9, ID, Status::Downloading).is_err());
    let p = h.desktop_page(PageQuery {
        status: Some(Status::Downloading),
        ..Default::default()
    })?;
    assert_eq!(p.rows.len(), 1);
    assert!(!p.rows[0].interrupted);
    assert_eq!(p.counts[&Status::Interrupted], 2);
    fs::write(hpath.join(format!("{ID}.release")), b"")?;
    wait_for(|| h.by_id(9).unwrap().unwrap().status == Status::Completed)?;
    let finished = h.by_id(9)?.unwrap();
    assert_eq!(
        fs::read(Path::new(&finished.file_path.context("missing file")?))?,
        b"synthetic merged fixture"
    );
    assert_eq!(h.original_import(9)?, Some(orig));
    assert_eq!(
        fs::read_to_string(hpath.join(format!("{ID}.runs")))?
            .lines()
            .count(),
        1
    );
    assert!(!hpath.join("CCCCCCCCCCC.runs").exists() && !hpath.join("DDDDDDDDDDD.runs").exists());
    host.shutdown()?;
    f.unchanged()
}
