use super::{HistoryStore, RECORD_COLUMNS, Record};
use anyhow::{Context, Result, ensure};
use rusqlite::{
    Connection, OpenFlags,
    backup::{Backup, StepResult},
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;

const V1: &str = include_str!("v1.sql");
const V2: &str = include_str!("v2.sql");
pub(super) const PRIVATE: &str = include_str!("private.sql");
const APP_ID: i32 = 0x44544853; // DTHS; never stamp a source DB.
pub const DB_NAME: &str = "history.sqlite3";

pub fn default_profile() -> Result<PathBuf> {
    Ok(directories::ProjectDirs::from("", "", "ducktracker-rust")
        .context("No local data directory; specify --profile DIR")?
        .data_local_dir()
        .join("history"))
}

fn connect(path: &Path, flags: OpenFlags) -> Result<Connection> {
    // Do not enable URI filename interpretation on user-supplied paths.
    let db = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON")?;
    db.busy_timeout(Duration::from_millis(250))?;
    Ok(db)
}

fn prepare_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .with_context(|| format!("Creating profile {}", dir.display()))
}

// Compare the supported DDL, not just MAX(version) or column names. In
// particular, never adopt triggers, views, or altered constraints from a copy.
// The only archived difference after Electron's reindex is the quoted table
// name and the position of file_size. SQL here contains no literals.
fn tokens(sql: &str) -> Vec<String> {
    sql.trim_end_matches(';')
        .replace('(', " ( ")
        .replace(')', " ) ")
        .replace(',', " , ")
        .split_ascii_whitespace()
        .map(str::to_ascii_lowercase)
        .collect()
}

fn definition(name: &str, sql: &str) -> Vec<String> {
    let mut words = tokens(sql);
    if name == "downloads" && words.get(2).is_some_and(|s| s == "\"downloads\"") {
        words[2] = name.to_owned();
    }
    // Both archived layouts contain only comma-separated column declarations.
    // Column order differs after reindex; name, type and constraints must match.
    if name == "downloads"
        && words.get(3).is_some_and(|s| s == "(")
        && words.last().is_some_and(|s| s == ")")
    {
        let mut columns: Vec<_> = words[4..words.len() - 1]
            .split(|t| t == ",")
            .map(|col| col.join(" "))
            .collect();
        columns.sort();
        words.truncate(4);
        words.extend(columns);
        words.push(")".into());
    }
    words
}

fn schema(db: &Connection) -> Result<BTreeMap<String, Vec<String>>> {
    let mut stmt =
        db.prepare("SELECT name,sql FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*'")?;
    let mut result = BTreeMap::new();
    for entry in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (name, sql) = entry?;
        let def = definition(&name, &sql);
        ensure!(
            result.insert(name, def).is_none(),
            "Unexpected duplicate schema object"
        );
    }
    Ok(result)
}

fn validate_schema(db: &Connection, private: bool) -> Result<i32> {
    let actual = schema(db)?;
    let version = if actual.contains_key("settings") {
        2
    } else {
        1
    };
    let mut expected = BTreeMap::new();
    for migration in [V1, V2].into_iter().take(version) {
        for ddl in migration
            .split(';')
            .map(str::trim)
            .filter(|s| s.starts_with("CREATE "))
        {
            let name = &tokens(ddl)[2];
            expected.insert(name.clone(), definition(name, ddl));
        }
    }
    if private && actual.contains_key("engine_jobs") {
        for ddl in PRIVATE
            .split(';')
            .map(str::trim)
            .filter(|s| s.starts_with("CREATE "))
        {
            let name = tokens(ddl)[2].clone();
            expected.insert(name.clone(), definition(&name, ddl));
        }
        for (name, ddl) in [
            ("import_resolutions", super::recovery::RESOLUTIONS),
            ("import_tasks", super::recovery::IMPORT_TASKS),
        ] {
            if actual.contains_key(name) {
                expected.insert(name.into(), definition(name, ddl));
            }
        }
    }
    ensure!(
        actual == expected,
        "Unsupported history schema (tables, columns, constraints or indexes differ); nothing reset"
    );
    let versions = db
        .prepare("SELECT version FROM schema_version ORDER BY version LIMIT 3")?
        .query_map([], |r| r.get::<_, i32>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(
        versions == [1, 2][..version],
        "Unsupported schema versions {versions:?}; nothing reset"
    );
    Ok(version as i32)
}

impl HistoryStore {
    pub fn open(profile: &Path) -> Result<Self> {
        prepare_dir(profile)?;
        let path = profile.join(DB_NAME);
        if !path.try_exists()? {
            initialize(profile, None)?;
        }
        // Reject a misplaced Electron file before opening it for writing (even
        // crash recovery on an unrecognized DB isn't ours to perform).
        let probe = connect(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let check_owner = |conn: &Connection| -> Result<()> {
            let id: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
            ensure!(
                id == APP_ID,
                "Not a duckTracker Rust profile; use --import-electron with a new profile"
            );
            Ok(())
        };
        check_owner(&probe)?;
        drop(probe);
        let db = connect(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        check_owner(&db)?;
        ensure!(
            validate_schema(&db, true)? == 2,
            "Unsupported profile version"
        );
        Ok(Self { db })
    }

    /// Snapshot an explicitly selected v1/v2 DB. Never migrates the source or
    /// replaces an existing destination. The caller must not copy a live .db
    /// file by itself: provide an intact SQLite database, including its WAL.
    pub fn import_electron(source: &Path, profile: &Path) -> Result<()> {
        prepare_dir(profile)?;
        initialize(profile, Some(source))
    }
}

fn initialize(profile: &Path, source: Option<&Path>) -> Result<()> {
    let dest = profile.join(DB_NAME);
    ensure!(
        !dest.try_exists()?,
        "Profile already exists; select a new --profile DIR"
    );
    for suffix in ["-wal", "-shm", "-journal"] {
        ensure!(
            !profile.join(format!("{DB_NAME}{suffix}")).try_exists()?,
            "Orphaned SQLite sidecar; select a new --profile DIR"
        );
    }
    let temp = NamedTempFile::new_in(profile)?;
    {
        let mut db = connect(temp.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        if let Some(source) = source {
            let src = connect(source, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .context("Opening Electron source read-only")?;
            ensure!(
                matches!(Backup::new(&src, &mut db)?.step(-1)?, StepResult::Done),
                "Could not take a consistent SQLite snapshot; close the writer and retry"
            );
        }
        // Publish one self-contained file, never rename a DB with pending WAL.
        let mode = db.query_row("PRAGMA journal_mode=DELETE", [], |r| r.get::<_, String>(0))?;
        ensure!(mode == "delete", "Could not finalize a standalone snapshot");
        let tx = db.transaction()?;
        if source.is_some() {
            ensure!(
                tx.query_row("PRAGMA application_id", [], |r| r.get::<_, i32>(0))? == 0,
                "Not an Electron DB"
            );
            let version = validate_schema(&tx, false)?;
            let check: String = tx.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
            ensure!(check == "ok", "SQLite integrity check failed: {check}");
            // Reject unreadable records before publishing, not on a later page.
            let mut stmt = tx.prepare(&format!("SELECT {RECORD_COLUMNS} FROM downloads"))?;
            for record in stmt.query_map([], Record::read)? {
                record?;
            }
            if version == 1 {
                tx.execute_batch(V2)?;
            }
        } else {
            tx.execute_batch(V1)?;
            tx.execute_batch(V2)?;
        }
        tx.pragma_update(None, "application_id", APP_ID)?;
        tx.commit()?;
        db.close().map_err(|(_, err)| err)?;
    }
    temp.as_file().sync_all()?;
    temp.persist_noclobber(&dest)
        .context("Publishing private profile without replacing existing history")?;
    Ok(())
}
