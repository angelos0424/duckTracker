//! Real application assembly and paired wire protocol. Only the external executable
//! and its media are fixtures; no fake Backend, scheduler, manual tick or fake clock.
#![cfg(unix)]
use anyhow::{Context, Result, ensure};
use ducktracker::{
    desktop::{Adapter, Desktop},
    history::{DB_NAME, HistoryStore, Status},
};
use ducktracker_download_engine::{Quality, Settings};
use extension_bridge::{Backend, ContentId};
use futures_util::{SinkExt, StreamExt};
use reqwest::Client;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    fs,
    net::SocketAddr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};
const EXT: &str = "abcdefghijklmnopabcdefghijklmnop";
const ORIGIN: &str = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
const A: &str = "AAAAAAAAAAA";
const B: &str = "BBBBBBBBBBB";
const C: &str = "CCCCCCCCCCC";
const L: &str = "PL-list-boundary";
fn vid(id: &str) -> String {
    format!("https://youtu.be/{id}")
}
struct Rig {
    temp: tempfile::TempDir,
    profile: PathBuf,
    tool: PathBuf,
    defaults: Settings,
}
impl Rig {
    fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let profile = temp.path().join("profile");
        let tool = temp.path().join("yt-dlp");
        fs::write(
            &tool,
            include_bytes!("../crates/download-engine/tests/fake_yt_dlp.py"),
        )?;
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700))?;
        let mut defaults = Settings::new(temp.path().join("한글 output"));
        defaults.concurrency = 1;
        defaults.template = "old %(title)s %(id)s.%(ext)s".into();
        Ok(Self {
            temp,
            profile,
            tool,
            defaults,
        })
    }
    fn open(&self) -> Result<Desktop> {
        Desktop::open(&self.profile, &self.tool, self.defaults.clone())
    }
    fn ctl(&self, id: &str, ext: &str) -> PathBuf {
        self.temp.path().join(format!("{id}.{ext}"))
    }
    fn mode(&self, id: &str, mode: &str) -> Result<()> {
        Ok(fs::write(self.ctl(id, "mode"), mode)?)
    }
    fn runs(&self, id: &str) -> Result<Vec<Vec<String>>> {
        if !self.ctl(id, "runs").exists() {
            return Ok(vec![]);
        }
        fs::read_to_string(self.ctl(id, "runs"))?
            .lines()
            .map(|s| Ok(serde_json::from_str(s)?))
            .collect()
    }
    fn row(&self, id: &str) -> Result<ducktracker::history::Record> {
        HistoryStore::open(&self.profile)?
            .by_url_id(id)?
            .context("missing row")
    }
}
struct Wire {
    addr: SocketAddr,
    http: Client,
    token: String,
}
impl Wire {
    async fn pair(host: &Desktop) -> Result<Self> {
        let mut w = Self {
            addr: host.addr().context("listener unavailable")?,
            http: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(4))
                .build()?,
            token: String::new(),
        };
        let reply = w.ok("pair", json!({"code":host.approve()?})).await?;
        w.token = reply["token"]
            .as_str()
            .context("missing credential")?
            .into();
        Ok(w)
    }
    fn req(&self, path: &str, v: Value) -> reqwest::RequestBuilder {
        self.http
            .post(format!("http://{}/{path}", self.addr))
            .header("origin", ORIGIN)
            .header("x-ducktracker-client", ORIGIN)
            .bearer_auth(&self.token)
            .json(&v)
    }
    async fn ok(&self, path: &str, v: Value) -> Result<Value> {
        Ok(self
            .req(path, v)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }
    async fn ws(&self) -> Result<Socket> {
        let t = self.ok("ticket", json!({})).await?;
        let mut req = format!("ws://{}/events", self.addr).into_client_request()?;
        req.headers_mut().insert("origin", ORIGIN.parse()?);
        req.headers_mut().insert(
            "sec-websocket-protocol",
            format!(
                "ducktracker.v1, ticket.{}",
                t["ticket"].as_str().context("missing ticket")?
            )
            .parse()?,
        );
        let (mut ws, _) = connect_async(req).await?;
        assert_eq!(recv(&mut ws).await?["type"], "ready");
        Ok(ws)
    }
}
type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
async fn recv(ws: &mut Socket) -> Result<Value> {
    let m = timeout(Duration::from_secs(5), ws.next())
        .await?
        .context("socket closed")??;
    Ok(serde_json::from_str(m.to_text()?)?)
}
async fn send(ws: &mut Socket, v: Value) -> Result<()> {
    ws.send(Message::Text(v.to_string().into())).await?;
    Ok(())
}
async fn wait(
    a: &Adapter,
    id: &str,
    status: extension_bridge::Status,
    p: impl Fn(u8) -> bool,
) -> Result<extension_bridge::Task> {
    timeout(Duration::from_secs(8), async {
        loop {
            if let Some(t) = a.task(id)?
                && t.status == status
                && p(t.percent)
            {
                return Ok(t);
            }
            sleep(Duration::from_millis(10)).await
        }
    })
    .await?
}
fn key(t: &extension_bridge::Task) -> Value {
    json!({"urlId":t.url_id.as_str(),"attempt":t.attempt})
}
async fn process_ready(p: &Path) -> Result<()> {
    timeout(Duration::from_secs(6), async {
        while !p.exists() {
            sleep(Duration::from_millis(10)).await
        }
    })
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_owner_checked_row_watch_parity_live_wire_rebind_and_verified_file() -> Result<()> {
    use extension_bridge::Status as S;
    let r = Rig::new()?;
    r.mode(A, "hold")?;
    let source = r.temp.path().join("electron.db");
    let db = Connection::open(&source)?;
    db.execute_batch(include_str!("../src/history/v1.sql"))?;
    db.execute_batch(include_str!("../src/history/v2.sql"))?;
    db.execute("INSERT INTO downloads(id,url_id,url,status,start_time)VALUES(2,?1,?2,'check','2000-01-01'),(9,?3,?4,'completed','2000-01-02')",params![A,vid(A),C,vid(C)])?;
    db.execute(
        "INSERT INTO settings(key,value)VALUES('app_settings',?)",
        [json!({"language":"ko","preserved":true,"maxConcurrentDownloads":1}).to_string()],
    )?;
    drop(db);
    let bytes = fs::read(&source)?;
    HistoryStore::import_electron(&source, &r.profile)?;
    let mut host = r.open()?;
    let a = host.adapter();
    assert!(host.addr().is_none());
    assert!(r.open().is_err());
    host.configure(r.defaults.clone(), 0, Some(EXT)).await?;
    let w = Wire::pair(&host).await?;
    let mut ws = w.ws().await?;
    assert_eq!(w.ok("downloads", json!({})).await?, json!([]));
    let legacy = a.submit(&vid(C), None)?;
    assert_eq!(legacy.status, S::Completed);
    assert_eq!(r.row(C)?.id, 9);
    assert!(r.runs(C)?.is_empty());
    send(
        &mut ws,
        json!({"type":"sync-history","data":{"data":["Z-mark","Z-mark"]}}),
    )
    .await?;
    assert_eq!(recv(&mut ws).await?["type"], "synced");
    send(&mut ws, json!({"type":"history-page","after":null})).await?;
    assert_eq!(recv(&mut ws).await?["data"], json!([A, C, "Z-mark"]));
    assert_eq!(r.row("Z-mark")?.status, Status::Check);
    let watch = format!("https://www.youtube.com/watch?v={A}&list={L}");
    let wrong = json!({"url":watch,"urlId":L});
    assert_eq!(w.req("download", wrong).send().await?.status(), 400);
    assert!(a.submit(&watch, Some(L)).is_err());
    assert!(r.runs(L)?.is_empty());
    let submitted = a.submit(&watch, None)?;
    assert_eq!(submitted.url_id.as_str(), A);
    assert_eq!(
        recv(&mut ws).await?["payload"],
        serde_json::to_value(&submitted)?
    );
    let active = wait(&a, A, S::Downloading, |p| p > 0).await?;
    process_ready(&r.ctl(A, "ready")).await?;
    let start = json!({"urlId":A,"url":vid(A)});
    assert_eq!(
        w.ok("download", json!({"urlId":A,"url":watch})).await?,
        serde_json::to_value(&active)?
    );
    let duplicate = w.ok("download", start.clone()).await?;
    assert_eq!(duplicate, serde_json::to_value(&active)?);
    assert_eq!(r.row(A)?.id, 2);
    assert_eq!(r.runs(A)?.len(), 1);
    assert!(r.runs(A)?[0].contains(&"--no-playlist".into()));
    let old = host.addr().unwrap();
    let taken = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let mut changed = r.defaults.clone();
    changed.quality = Quality::P480;
    changed.template = "new %(title)s %(id)s.%(ext)s".into();
    assert!(
        host.configure(changed.clone(), taken.local_addr()?.port(), Some(EXT))
            .await
            .is_err()
    );
    assert_eq!(host.addr(), Some(old));
    assert_eq!(a.settings()?, (r.defaults.clone(), old.port()));
    assert_eq!(w.ok("downloads", json!({})).await?, json!([duplicate]));
    host.configure(changed.clone(), 0, Some(EXT)).await?;
    assert_ne!(old, host.addr().unwrap());
    assert_eq!(
        a.settings()?,
        (changed.clone(), host.addr().unwrap().port())
    );
    let w = Wire::pair(&host).await?;
    let mut ws = w.ws().await?;
    let done_once = w.ok("downloads", json!({})).await?;
    assert_eq!(done_once, json!([duplicate]));
    fs::write(r.ctl(A, "release"), "")?;
    let done = loop {
        let event = recv(&mut ws).await?;
        if event["payload"]["status"] == "completed" {
            break event["payload"].clone();
        }
    };
    assert_eq!(done["attempt"], duplicate["attempt"]);
    assert!(done["revision"].as_u64() > duplicate["revision"].as_u64());
    assert_eq!(done, w.ok("download", start).await?);
    let row = r.row(A)?;
    assert_eq!(
        (row.id, row.status, row.progress),
        (2, Status::Completed, Some(100.0))
    );
    let path = r
        .defaults
        .destination
        .join(format!("old 한글 제목 {A}.mp4"));
    assert_eq!(row.file_path.as_deref(), path.to_str());
    assert_eq!(fs::read(&path)?, b"synthetic merged fixture");
    assert_eq!(row.file_size, Some(fs::metadata(&path)?.len() as i64));
    assert_eq!(r.runs(A)?.len(), 1);
    let snapshot = w.ok("downloads", json!({})).await?;
    assert_eq!(snapshot, json!([done]));
    assert_eq!(done.as_object().unwrap().len(), 6);
    let playlist = w
        .ok(
            "download",
            json!({"urlId":L,"url":format!("https://www.youtube.com/playlist?list={L}")}),
        )
        .await?;
    assert_eq!(playlist["urlId"], L);
    wait(&a, L, S::Completed, |_| true).await?;
    let runs = r.runs(L)?;
    assert_eq!(runs.len(), 1);
    assert!(
        runs[0].contains(&"--yes-playlist".into())
            && runs[0].contains(&changed.template)
            && runs[0].contains(&changed.quality.format())
    );
    assert_eq!(fs::read(&source)?, bytes);
    let db = Connection::open(r.profile.join(DB_NAME))?;
    let cfg: Value = serde_json::from_str(&db.query_row::<String, _, _>(
        "SELECT value FROM settings WHERE key='app_settings'",
        [],
        |r| r.get(0),
    )?)?;
    assert_eq!(cfg["language"], "ko");
    assert_eq!(cfg["preserved"], true);
    host.revoke();
    assert_eq!(w.req("downloads", json!({})).send().await?.status(), 401);
    drop(ws);
    drop(a);
    host.shutdown()?;
    drop(host);
    let host = r.open()?;
    let a = host.adapter();
    assert_eq!(a.settings()?.0, changed);
    assert_eq!(serde_json::to_value(a.submit(&vid(A), None)?)?, done);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_file_fifo_retry_restart_cancel_and_deleted_attempt_is_never_reused() -> Result<()>
{
    use extension_bridge::Status as S;
    let r = Rig::new()?;
    r.mode(A, "hold")?;
    r.mode(B, "missing")?;
    r.mode(C, "hold")?;
    let mut host = r.open()?;
    host.configure(r.defaults.clone(), 0, Some(EXT)).await?;
    let a = host.adapter();
    let w = Wire::pair(&host).await?;
    let a0 = a.submit(&vid(A), None)?;
    wait(&a, A, S::Downloading, |p| p > 0).await?;
    w.ok("download", json!({"urlId":B,"url":vid(B)})).await?;
    a.submit(&vid(C), None)?;
    assert!(r.runs(B)?.is_empty());
    assert!(r.runs(C)?.is_empty());
    assert_eq!(
        w.ok("stop_download", key(&a0)).await?["status"],
        "cancelled"
    );
    let failed = wait(&a, B, S::Failed, |_| true).await?;
    let held = wait(&a, C, S::Downloading, |p| p > 0).await?;
    assert_eq!(r.runs(B)?.len(), 1);
    assert_eq!(r.runs(C)?.len(), 1);
    assert!(r.row(B)?.file_path.is_none());
    assert!(a.history_page(None, 128).unwrap().is_empty());
    let failed_dup = a.submit(&vid(B), None)?;
    assert_eq!(failed_dup.attempt, failed.attempt);
    assert_eq!(failed_dup.status, S::Failed);
    r.mode(B, "ok")?;
    let retry = w.ok("retry", key(&failed)).await?;
    assert!(retry["attempt"].as_u64().unwrap() > u64::from(failed.attempt));
    assert_eq!(
        w.req("stop_download", key(&failed)).send().await?.status(),
        409
    );
    let old_pid = fs::read_to_string(r.ctl(C, "ready"))?;
    host.shutdown()?;
    drop(host);
    assert!(a.submit(&vid(A), None).is_err());
    assert!(
        a.mark(ContentId::parse("stale-mark").unwrap(), true)
            .is_err()
    );
    #[cfg(target_os = "linux")]
    assert!(!Path::new(&format!("/proc/{old_pid}")).exists());
    let mut host = r.open()?;
    host.restore_listener().await?;
    let a = host.adapter();
    let w = Wire::pair(&host).await?;
    let done = wait(&a, B, S::Completed, |_| true).await?;
    let resumed = wait(&a, C, S::Downloading, |p| p > 0).await?;
    assert!(resumed.attempt > held.attempt);
    assert_eq!(r.runs(C)?.len(), 2);
    assert_eq!(r.runs(A)?.len(), 1);
    assert_eq!(r.row(A)?.status, Status::Cancelled);
    assert_eq!(
        w.req("stop_download", key(&held)).send().await?.status(),
        409
    );
    assert_eq!(
        w.ok("stop_download", key(&resumed)).await?["status"],
        "cancelled"
    );
    let row = r.row(B)?;
    let delete = row.delete_target().unwrap();
    let final_path = row.file_path.unwrap();
    assert_eq!(r.runs(B)?.len(), 2);
    assert!(a.delete(&delete)?);
    assert_eq!(fs::read(&final_path)?, b"synthetic merged fixture");
    assert!(a.task(B)?.is_none());
    assert!(!a.current().unwrap().iter().any(|t| t.url_id.as_str() == B));
    // Restart after deletion, keep the new incarnation running while replaying the old command.
    drop(a);
    host.shutdown()?;
    drop(host);
    r.mode(B, "hold")?;
    let mut host = r.open()?;
    host.restore_listener().await?;
    let a = host.adapter();
    let w = Wire::pair(&host).await?;
    let new = a.submit(&vid(B), None)?;
    assert!(new.attempt > done.attempt);
    assert_ne!(r.row(B)?.id, row.id);
    wait(&a, B, S::Downloading, |p| p > 0).await?;
    assert_eq!(
        w.req("stop_download", key(&done)).send().await?.status(),
        409
    );
    assert_eq!(w.req("retry", key(&done)).send().await?.status(), 409);
    assert_eq!(a.task(B)?.unwrap().status, S::Downloading);
    assert_eq!(
        w.ok("stop_download", key(&new)).await?["status"],
        "cancelled"
    );
    assert_eq!(r.runs(B)?.len(), 3);
    Ok(())
}
#[tokio::test]
async fn missing_tool_keeps_history_and_additive_marks_available() -> Result<()> {
    let r = Rig::new()?;
    fs::remove_file(&r.tool)?;
    let host = r.open()?;
    let a = host.adapter();
    let ids: Vec<_> = (0..260)
        .map(|i| ContentId::parse(&format!("mark{i:03}")).unwrap())
        .collect();
    a.add_checks(&ids).unwrap();
    a.add_checks(&ids).unwrap();
    let mut cursor = None;
    let mut got = vec![];
    loop {
        let page = a.history_page(cursor.as_ref(), 128).unwrap();
        if page.is_empty() {
            break;
        }
        cursor = page.last().cloned();
        got.extend(page);
    }
    assert_eq!(got, ids);
    ensure!(a.current().unwrap().is_empty());
    a.submit(&vid(A), None)?;
    wait(&a, A, extension_bridge::Status::Failed, |_| true).await?;
    let id = ContentId::parse(A).unwrap();
    a.mark(id.clone(), true).unwrap();
    assert_eq!(r.row(A)?.status, Status::Failed);
    assert_eq!(a.history_page(None, 1).unwrap(), vec![id.clone()]);
    a.mark(id, false).unwrap();
    assert_eq!(r.row(A)?.status, Status::Failed);
    assert_eq!(a.history_page(None, 1).unwrap(), vec![ids[0].clone()]);
    Ok(())
}

#[tokio::test]
async fn receipt_write_failure_rolls_back_history_and_port_failure_keeps_old_session() -> Result<()>
{
    let r = Rig::new()?;
    let mut host = r.open()?;
    host.configure(r.defaults.clone(), 0, Some(EXT)).await?;
    let a = host.adapter();
    let old = host.addr().unwrap();
    let w = Wire::pair(&host).await?;
    let db = Connection::open(r.profile.join(DB_NAME))?;
    // Abort after the preceding write in the real production transaction.
    db.execute_batch("CREATE TRIGGER fail_config BEFORE INSERT ON bridge_config BEGIN SELECT RAISE(ABORT,'fixture'); END;")?;
    let mut draft = r.defaults.clone();
    draft.quality = Quality::P720;
    assert!(host.configure(draft, 0, Some(EXT)).await.is_err());
    assert_eq!(host.addr(), Some(old));
    assert_eq!(a.settings()?, (r.defaults.clone(), old.port()));
    db.execute_batch("DROP TRIGGER fail_config; CREATE TRIGGER fail_job BEFORE INSERT ON engine_jobs BEGIN SELECT RAISE(ABORT,'fixture'); END;")?;
    let mut events = a.subscribe();
    assert!(a.submit(&vid(A), None).is_err());
    assert!(a.task(A)?.is_none());
    assert!(events.try_recv().is_err());
    assert_eq!(w.ok("downloads", json!({})).await?, json!([]));
    assert!(r.runs(A)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn sync_shutdown_releases_accept_socket_before_next_executor_turn() -> Result<()> {
    let r = Rig::new()?;
    let mut h = r.open()?;
    h.configure(r.defaults.clone(), 0, Some(EXT)).await?;
    let addr = h.addr().unwrap();
    h.shutdown()?;
    let _now = std::net::TcpListener::bind(addr)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_port_restart_rotates_session_not_attempt_and_preferences_commit_together()
-> Result<()> {
    use desktop_shell::Notice;
    use ducktracker::preferences::{Language, Preferences};
    let r = Rig::new()?;
    r.mode(A, "hold")?;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut h =
        Desktop::open_with_notices(&r.profile, &r.tool, r.defaults.clone(), move |n, p| {
            assert!(p.enabled());
            tx.send(n).unwrap()
        })?;
    let prefs = Preferences {
        language: Language::Ko,
        minimize_to_tray: false,
        show_notifications: false,
    };
    let port = h
        .configure_desktop(r.defaults.clone(), 0, Some(EXT), Some(prefs))
        .await?;
    let w = Wire::pair(&h).await?;
    let mut ws = w.ws().await?;
    let a = h.adapter();
    let first = a.submit(&vid(A), None)?;
    process_ready(&r.ctl(A, "ready")).await?;
    h.restart_listener().await?;
    assert_eq!(h.addr().unwrap().port(), port);
    // Old keep-alive connections may close during service restart. Verify the
    // old bearer is explicitly rejected by the NEW service on a fresh socket.
    let w = Wire {
        http: Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()?,
        ..w
    };
    assert_eq!(w.req("downloads", json!({})).send().await?.status(), 401);
    timeout(Duration::from_secs(3), async {
        while let Some(Ok(msg)) = ws.next().await {
            if msg.is_close() {
                break;
            }
        }
    })
    .await?;
    let next = Wire::pair(&h).await?;
    assert_eq!(
        next.ok("downloads", json!({})).await?[0]["attempt"],
        first.attempt
    );
    fs::write(r.ctl(A, "release"), "")?;
    wait(&a, A, extension_bridge::Status::Completed, |_| true).await?;
    assert!(rx.try_recv().is_err());
    assert_eq!(r.runs(A)?.len(), 1);
    let db = Connection::open(r.profile.join(DB_NAME))?;
    db.execute_batch("CREATE TRIGGER fail_config BEFORE INSERT ON bridge_config BEGIN SELECT RAISE(ABORT,'test'); END;")?;
    assert!(
        h.configure_desktop(
            r.defaults.clone(),
            port,
            Some(EXT),
            Some(Preferences::default())
        )
        .await
        .is_err()
    );
    assert_eq!(a.preferences()?, prefs);
    db.execute_batch("DROP TRIGGER fail_config")?;
    r.mode(B, "exit")?;
    a.submit(&vid(B), None)?;
    wait(&a, B, extension_bridge::Status::Failed, |_| true).await?;
    assert!(rx.try_recv().is_err());
    h.configure_desktop(
        r.defaults.clone(),
        port,
        Some(EXT),
        Some(Preferences::default()),
    )
    .await?;
    a.submit(&vid(C), None)?;
    wait(&a, C, extension_bridge::Status::Completed, |_| true).await?;
    assert!(matches!(rx.try_recv(), Ok(Notice::Completed)));
    a.submit(&vid(C), None)?;
    assert!(rx.try_recv().is_err());
    let new_id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    assert!(
        h.configure_desktop(r.defaults.clone(), port, Some("invalid"), Some(prefs))
            .await
            .is_err()
    );
    assert!(next.ok("downloads", json!({})).await?.is_array());
    h.configure_desktop(r.defaults.clone(), port, Some(new_id), Some(prefs))
        .await?;
    let rotated = Client::builder().no_proxy().build()?;
    let origin = format!("chrome-extension://{new_id}");
    let req = |path: &str, body: Value| {
        rotated
            .post(format!("http://127.0.0.1:{port}/{path}"))
            .header("origin", &origin)
            .header("x-ducktracker-client", &origin)
            .json(&body)
    };
    assert_eq!(
        req("downloads", json!({}))
            .bearer_auth(&next.token)
            .send()
            .await?
            .status(),
        401
    );
    let session = req("pair", json!({"code":h.approve()?}))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert!(session["token"].is_string());
    h.shutdown()?;
    assert!(h.restart_listener().await.is_err());
    let restart = r.open()?;
    assert_eq!(restart.adapter().preferences()?, prefs);
    Ok(())
}

/// Check the installed CLI's actual before_dl/after_move emission through the
/// application, without contacting YouTube or changing production URL admission.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires DUCKTRACKER_YTDLP_PYTHON with yt_dlp installed"]
async fn paired_start_installed_ytdlp_offline_through_sqlite_adapter() -> Result<()> {
    let mut r = Rig::new()?;
    fs::write(
        &r.tool,
        include_bytes!("../crates/download-engine/tests/offline_protocol.py"),
    )?;
    r.defaults.template = "합성 %(title)s [%(id)s].%(ext)s".into();
    let mut host = r.open()?;
    host.configure(r.defaults.clone(), 0, Some(EXT)).await?;
    let w = Wire::pair(&host).await?;
    w.ok("download", json!({"urlId":A,"url":vid(A)})).await?;
    wait(
        &host.adapter(),
        A,
        extension_bridge::Status::Completed,
        |p| p == 100,
    )
    .await?;
    let row = r.row(A)?;
    let path = r
        .defaults
        .destination
        .join("합성 한글 제목 [AAAAAAAAAAA].mp4");
    assert_eq!(row.title.as_deref(), Some("한글 제목"));
    assert_eq!(row.file_path.as_deref(), path.to_str());
    assert_eq!(fs::read(path)?, b"not media: offline protocol fixture");
    assert_eq!(
        w.ok("downloads", json!({})).await?[0]["status"],
        "completed"
    );
    println!(
        "Verified actual yt-dlp {} CLI records and private final bytes via the production adapter",
        fs::read_to_string(r.tool.with_extension("version"))?
    );
    Ok(())
}

#[test]
fn startup_and_first_page_do_not_decode_off_page_terminal_details() -> Result<()> {
    use ducktracker::history::PageQuery;
    let r = Rig::new()?;
    drop(r.open()?);
    let db = Connection::open(r.profile.join(DB_NAME))?;
    db.execute_batch("WITH RECURSIVE ids(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM ids WHERE n<10000)
        INSERT INTO downloads(id,url_id,url,status,start_time) SELECT n,printf('v%010d',n),printf('https://youtu.be/v%010d',n),'completed','2025-01-01' FROM ids;
        UPDATE downloads SET url=x'ff' WHERE id=1;
        INSERT INTO engine_jobs(row_id,receipt,generation,public_attempt,revision) VALUES(1,'unreadable',1,2,1);")?;
    let host = r.open()?;
    let mut h = HistoryStore::open(&r.profile)?;
    let page = h.page(PageQuery::default())?;
    assert_eq!(
        (page.total, page.rows.len(), page.rows[0].id),
        (10000, 10, 10000)
    );
    assert!(
        host.adapter()
            .submit("https://youtu.be/v0000000001", None)
            .is_err()
    );
    assert_eq!(
        host.adapter()
            .submit("https://youtu.be/v0000010000", None)?
            .status,
        extension_bridge::Status::Completed
    );
    assert!(r.runs("v0000000001")?.is_empty());
    assert!(r.runs("v0000010000")?.is_empty());
    Ok(())
}
