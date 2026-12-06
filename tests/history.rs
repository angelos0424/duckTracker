use anyhow::Result;
use ducktracker::history::*;
use rusqlite::{Connection, params};
use std::{fs, path::Path};
use tempfile::tempdir;

const V1: &str = include_str!("../src/history/v1.sql");
const V2: &str = include_str!("../src/history/v2.sql");

#[test]
fn wal_snapshot_preserves_gaps_settings_paths_and_source_across_two_opens() -> Result<()> {
    let t = tempdir()?;
    let source = t.path().join("app.db");
    let profile = t.path().join("rust");
    let media = t.path().join("sample file.webm");
    fs::write(&media, b"synthetic media sentinel")?;
    let db = Connection::open(&source)?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")?;
    db.execute_batch(V1)?;
    db.execute_batch(V2)?;
    db.execute_batch("INSERT INTO settings VALUES('app_settings','{ \"language\": \"ko\" }','2020-01-01'); PRAGMA wal_checkpoint(TRUNCATE);")?;
    db.execute_batch("INSERT INTO downloads(id,url_id,url,status,start_time,end_time,title,progress) VALUES(2,'checked','u2','check','2025-01-01',NULL,NULL,NULL)")?;
    db.execute("INSERT INTO downloads(id,url_id,url,status,start_time,end_time,title,progress,file_path,file_size,created_at) VALUES(9,'finished','u9','completed','2025-01-02T00:00:00Z','2025-01-02T00:01:07Z','한글',100,?,420,'fixed')",[media.to_str().unwrap()])?;
    let source_bytes = fs::read(&source)?;
    let wal = source.with_extension("db-wal");
    let wal_bytes = fs::read(&wal)?;
    assert!(wal_bytes.len() > 32);
    HistoryStore::import_electron(&source, &profile)?;
    let path = profile.join(DB_NAME);
    let initial = fs::read(&path)?;
    for _ in 0..2 {
        let mut h = HistoryStore::open(&profile)?;
        let page = h.page(PageQuery::default())?;
        assert_eq!(
            page.rows
                .iter()
                .map(|r| (r.id, r.url_id.as_str()))
                .collect::<Vec<_>>(),
            [(9, "finished"), (2, "checked")]
        );
        assert_eq!(page.counts[&Status::Check], 1);
        assert_eq!(page.counts[&Status::Completed], 1);
        let r = &page.rows[0];
        assert_eq!(r.title.as_deref(), Some("한글"));
        assert_eq!(r.file_path.as_deref(), media.to_str());
        assert_eq!(r.file_size, Some(420));
        assert_eq!(r.created_at.as_deref(), Some("fixed"));
        assert_eq!(r.duration_seconds, Some(67));
        assert_eq!(page.rows[1].progress, None);
        assert_eq!(h.by_id(2)?.unwrap(), h.by_url_id("checked")?.unwrap());
        let cfg = Connection::open(&path)?.query_row(
            "SELECT value,updated_at FROM settings WHERE key='app_settings'",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )?;
        assert_eq!(
            cfg,
            ("{ \"language\": \"ko\" }".into(), "2020-01-01".into())
        );
        drop(h);
        assert_eq!(
            fs::read(&path)?,
            initial,
            "normal open must not write/reindex"
        );
    }
    let h = HistoryStore::open(&profile)?;
    let target = h.by_id(9)?.unwrap().delete_target().unwrap();
    let mut wrong = target.clone();
    wrong.url_id = "other".into();
    assert!(!h.delete_finished(&wrong)?);
    assert!(h.delete_finished(&target)?);
    assert!(h.by_url_id("finished")?.is_none());
    assert_eq!(fs::read(media)?, b"synthetic media sentinel");
    assert_eq!(fs::read(&source)?, source_bytes);
    assert_eq!(fs::read(&wal)?, wal_bytes);
    assert_eq!(
        db.query_row("SELECT count(*) FROM downloads", [], |r| r.get::<_, i64>(0))?,
        2
    );
    Ok(())
}

#[test]
fn archived_reindexed_layout_and_v1_migrate_only_in_private_copy() -> Result<()> {
    let t = tempdir()?;
    let source = t.path().join("app.db");
    let db = Connection::open(&source)?;
    let size = "    file_size     INTEGER  DEFAULT 0,\n";
    let ddl = V1
        .replace(size, "")
        .replace("    error_message", &format!("{size}    error_message"))
        .replace("CREATE TABLE downloads", "CREATE TABLE \"downloads\"");
    db.execute_batch(&ddl)?;
    db.execute_batch("INSERT INTO downloads(id,url,url_id,status,start_time,error_message,progress) VALUES(22,'u','key','failed','2026-01-01','reason',12.5)")?;
    drop(db);
    let before = fs::read(&source)?;
    let profile = t.path().join("rust");
    HistoryStore::import_electron(&source, &profile)?;
    for _ in 0..2 {
        let h = HistoryStore::open(&profile)?;
        let r = h.by_url_id("key")?.unwrap();
        assert_eq!(
            (r.id, r.status, r.progress, r.error_message.as_deref()),
            (22, Status::Failed, Some(12.5), Some("reason"))
        );
    }
    let target = Connection::open(profile.join(DB_NAME))?;
    assert_eq!(
        target.query_row(
            "SELECT group_concat(version) FROM schema_version",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "1,2"
    );
    assert_eq!(fs::read(source)?, before);
    Ok(())
}

#[test]
fn refused_imports_leave_source_and_destination_untouched() -> Result<()> {
    let t = tempdir()?;
    for (i,change) in ["INSERT INTO schema_version(version) VALUES(3)","DROP INDEX idx_downloads_status","CREATE TRIGGER extra AFTER DELETE ON downloads BEGIN DELETE FROM settings; END", "INSERT INTO downloads(url,url_id,status,start_time) VALUES('u','v','bad','t')", "INSERT INTO downloads(url,url_id,status,start_time,progress) VALUES('u','v','failed','t','not numeric')"].iter().enumerate(){
        let source=t.path().join(format!("s{i}"));let profile=t.path().join(format!("p{i}"));let db=Connection::open(&source)?;db.execute_batch(V1)?;db.execute_batch(V2)?;db.execute_batch(change)?;drop(db);
        let bytes=fs::read(&source)?;assert!(HistoryStore::import_electron(&source,&profile).is_err(),"accepted {change}");assert_eq!(fs::read(source)?,bytes);assert_eq!(fs::read_dir(profile)?.count(),0);
    }
    let missing = t.path().join("missing.db");
    let p = t.path().join("p");
    assert!(HistoryStore::import_electron(&missing, &p).is_err());
    assert!(!missing.exists());
    let broken = t.path().join("bad.db");
    fs::write(&broken, b"not a SQLite file")?;
    assert!(HistoryStore::import_electron(&broken, &p).is_err());
    assert!(!p.join(DB_NAME).exists());
    fs::write(p.join(DB_NAME), b"original target")?;
    assert!(HistoryStore::open(&p).is_err());
    assert!(HistoryStore::import_electron(&broken, &p).is_err());
    assert_eq!(fs::read(p.join(DB_NAME))?, b"original target");
    Ok(())
}

fn seed_ties(path: &Path) -> Result<()> {
    let mut db = Connection::open(path)?;
    let tx = db.transaction()?;
    {
        let mut insert=tx.prepare("INSERT INTO downloads(id,url,url_id,status,title,start_time) VALUES(?1,'https://example.invalid',?2,?3,?2,'2026-01-01T00:00:00Z')")?;
        for id in 1..=10000 {
            insert.execute(params![
                id,
                format!("fixture-{id:05}"),
                Status::ALL[(id % 7) as usize].key()
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[test]
fn ten_thousand_tied_rows_have_exact_counts_bounded_pages_and_stable_edges() -> Result<()> {
    let t = tempdir()?;
    let mut h = HistoryStore::open(t.path())?;
    seed_ties(&t.path().join(DB_NAME))?;
    let q = PageQuery::default();
    let p = h.page(q)?;
    assert_eq!((p.total, p.rows.len(), p.pages), (10000, 10, 1000));
    assert_eq!(p.counts.values().sum::<u64>(), 10000);
    for size in PAGE_SIZES {
        let page = h.page(PageQuery { size, ..q })?;
        assert_eq!(page.rows.len(), size as usize);
        assert_eq!(page.rows[0].id, 10000);
        assert_eq!(page.rows.last().unwrap().id, 10001 - i64::from(size));
        let next = h.page(PageQuery {
            size,
            index: 1,
            ..q
        })?;
        assert_eq!(next.rows[0].id, 10000 - i64::from(size));
    }
    for status in Status::ALL {
        let expected: Vec<_> = (1..=10000)
            .rev()
            .filter(|id| Status::ALL[(id % 7) as usize] == status)
            .collect();
        let mut got = Vec::new();
        let mut index = 0;
        loop {
            let p = h.page(PageQuery {
                size: 50,
                index,
                status: Some(status),
                ..q
            })?;
            assert_eq!(p.counts[&status], expected.len() as u64);
            assert_eq!(p.total, 10000);
            got.extend(p.rows.iter().map(|r| r.id));
            index += 1;
            if index == p.pages {
                break;
            }
        }
        assert_eq!(got, expected);
    }
    let last = h.page(PageQuery {
        index: u64::MAX,
        sort: Sort::Oldest,
        ..q
    })?;
    assert_eq!(last.index, 999);
    assert_eq!(last.rows.last().unwrap().id, 10000);
    assert!(h.page(PageQuery { size: 51, ..q }).is_err());
    Ok(())
}

#[test]
fn page_does_not_decode_off_page_details_and_sorts_are_stable() -> Result<()> {
    let dir = tempdir()?;
    let mut h = HistoryStore::open(dir.path())?;
    let db = Connection::open(dir.path().join(DB_NAME))?;
    for i in 1..=12 {
        db.execute(
            "INSERT INTO downloads(id,url,url_id,title,status,start_time,file_size)
                    VALUES(?1,'url',?2,?3,'completed','2025-01-01',?4)",
            params![
                i,
                format!("k{i}"),
                if i % 2 == 0 { "A" } else { "b" },
                i % 3
            ],
        )?;
    }
    let ids = |p: Page| p.rows.into_iter().map(|r| r.id).collect::<Vec<_>>();
    assert_eq!(
        ids(h.page(PageQuery {
            size: 5,
            sort: Sort::Title,
            ..Default::default()
        })?),
        [2, 4, 6, 8, 10]
    );
    assert_eq!(
        ids(h.page(PageQuery {
            size: 5,
            sort: Sort::Size,
            ..Default::default()
        })?),
        [11, 8, 5, 2, 10]
    );
    // Unreadable off-page detail must count, but isn't decoded until requested.
    db.execute("UPDATE downloads SET url=x'FF' WHERE id=1", [])?;
    let page = h.page(PageQuery::default())?;
    assert_eq!((page.total, page.rows.len()), (12, 10));
    assert!(
        h.page(PageQuery {
            index: 1,
            ..Default::default()
        })
        .is_err()
    );
    Ok(())
}

#[test]
fn admissions_and_guarded_outcomes_do_not_confuse_checks_with_downloads() -> Result<()> {
    let t = tempdir()?;
    let h = HistoryStore::open(t.path())?;
    let writer = HistoryStore::open(t.path())?;
    let rev = h.revision()?;
    assert!(writer.mark_checked("x", "u")?);
    assert_ne!(h.revision()?, rev);
    let checked = h.by_url_id("x")?.unwrap();
    let id = checked.id;
    assert!(writer.admit("x", "u", Admission::Queued)?);
    assert!(!writer.admit("x", "u", Admission::Pending)?);
    assert!(!writer.mark_checked("x", "u")?);
    assert!(!writer.delete_finished(&checked.delete_target().unwrap())?);
    assert!(!writer.progress(id, 15., None)?);
    assert!(writer.begin_download(id)?);
    assert!(writer.progress(id, 33.3, Some("result"))?);
    assert!(writer.progress(id, 45., None)?);
    assert!(writer.progress(id, f64::NAN, None).is_err());
    assert!(writer.finish(
        id,
        Outcome::Completed {
            file_path: "not-opened",
            file_size: 2147483649
        }
    )?);
    assert!(!writer.finish(id, Outcome::Failed("late"))?);
    assert!(!writer.admit("x", "u", Admission::Pending)?);
    assert!(!writer.progress(id, 50., None)?);
    let r = h.by_id(id)?.unwrap();
    assert_eq!(
        (
            r.status,
            r.title.as_deref(),
            r.file_path.as_deref(),
            r.file_size
        ),
        (
            Status::Completed,
            Some("result"),
            Some("not-opened"),
            Some(2147483649)
        )
    );
    for (key, outcome, state) in [
        ("f", Outcome::Failed("fixture error"), Status::Failed),
        ("c", Outcome::Cancelled, Status::Cancelled),
    ] {
        assert!(writer.admit(key, "u", Admission::Pending)?);
        let id = h.by_url_id(key)?.unwrap().id;
        assert!(writer.finish(id, outcome)?);
        assert_eq!(h.by_id(id)?.unwrap().status, state);
    }
    Ok(())
}
