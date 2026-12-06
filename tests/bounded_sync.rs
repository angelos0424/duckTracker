//! Paired HTTP/WS and real SQLite projection. Only yt-dlp and its media are synthetic.
#![cfg(unix)]
use anyhow::{Context, Result};
use ducktracker::{
    desktop::Desktop,
    history::{DB_NAME, HistoryStore},
};
use ducktracker_download_engine::{Job, Settings, Source, Status};
use futures_util::{SinkExt, StreamExt};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

const EXT: &str = "abcdefghijklmnopabcdefghijklmnop";
const ORIGIN: &str = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
const A: &str = "AAAAAAAAAAA";
const B: &str = "BBBBBBBBBBB";
const C: &str = "CCCCCCCCCCC";
struct Wire {
    client: reqwest::Client,
    base: String,
    token: String,
}
impl Wire {
    async fn pair(h: &mut Desktop) -> Result<Self> {
        h.configure(h.adapter().settings()?.0, 0, Some(EXT)).await?;
        let mut w = Self {
            client: reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(4))
                .build()?,
            base: format!("http://{}", h.addr().unwrap()),
            token: String::new(),
        };
        w.token = w.ok("pair", json!({"code":h.approve()?})).await?["token"]
            .as_str()
            .context("no session")?
            .into();
        Ok(w)
    }
    fn post(&self, route: &str, data: Value) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}/{route}", self.base))
            .header("origin", ORIGIN)
            .header("x-ducktracker-client", ORIGIN)
            .bearer_auth(&self.token)
            .json(&data)
    }
    async fn ok(&self, route: &str, data: Value) -> Result<Value> {
        Ok(self
            .post(route, data)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }
    async fn state(&self, id: &str) -> Result<Value> {
        self.ok("task", json!({"urlId":id})).await
    }
    async fn socket(
        &self,
    ) -> Result<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    > {
        let ticket = self.ok("ticket", json!({})).await?;
        let mut req =
            format!("{}/events", self.base.replace("http:", "ws:")).into_client_request()?;
        req.headers_mut().insert("origin", ORIGIN.parse()?);
        req.headers_mut().insert(
            "sec-websocket-protocol",
            format!(
                "ducktracker.v1, ticket.{}",
                ticket["ticket"].as_str().context("no ticket")?
            )
            .parse()?,
        );
        let (mut ws, _) = connect_async(req).await?;
        assert_eq!(frame(&mut ws).await?["type"], "ready");
        Ok(ws)
    }
}
async fn frame(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Result<Value> {
    Ok(serde_json::from_str(
        timeout(Duration::from_secs(4), ws.next())
            .await?
            .context("closed")??
            .to_text()?,
    )?)
}
fn open(dir: &Path) -> Result<Desktop> {
    let tool = dir.join("yt-dlp");
    fs::write(
        &tool,
        include_bytes!("../crates/download-engine/tests/fake_yt_dlp.py"),
    )?;
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700))?;
    let mut s = Settings::new(dir.join("out"));
    s.concurrency = 1;
    Desktop::open(&dir.join("profile"), &tool, s)
}
async fn wait(w: &Wire, id: &str, status: &str) -> Result<Value> {
    timeout(Duration::from_secs(8), async {
        loop {
            let task = w.state(id).await?["task"].clone();
            if task["status"] == status {
                return Ok(task);
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?
}
fn start(id: &str) -> Value {
    json!({"urlId":id,"url":format!("https://youtu.be/{id}")})
}
#[tokio::test]
async fn ten_thousand_engine_terminals_and_a_large_queue_do_not_expand_the_snapshot() -> Result<()>
{
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    drop(open(dir)?);
    // Use the engine's own serializer, real generation/row/source and a matching public clock.
    let mut db = Connection::open(dir.join("profile").join(DB_NAME))?;
    let tx = db.transaction()?;
    for row in 1..=10_000u32 {
        let id = format!("v{row:010}");
        let mut job = Job::queued(row.into(), Source::Video(id.clone()));
        job.status = Status::Cancelled;
        job.ended_ms = Some(1);
        tx.execute("INSERT INTO downloads(id,url_id,url,status,start_time,end_time)VALUES(?,?,?,'cancelled',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)",params![row,id,job.source.canonical_url()])?;
        tx.execute(
            "INSERT INTO engine_jobs VALUES(?,?,1,?,2)",
            params![row, serde_json::to_string(&job)?, row + 1],
        )?;
    }
    tx.execute("UPDATE engine_clock SET value=10001", [])?;
    tx.commit()?;
    drop(db);
    let mut host = open(dir)?;
    let w = Wire::pair(&mut host).await?;
    let body = w
        .post("downloads", json!({}))
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    let rows: Vec<Value> = serde_json::from_slice(&body)?;
    assert_eq!(rows.len(), extension_bridge::PER_STATUS);
    assert!(body.len() < 2048);
    assert!(!rows.iter().any(|r| r["urlId"] == "v0000000001"));
    assert_eq!(w.state("v0000000001").await?["task"]["status"], "cancelled");
    println!(
        "10000 engine terminal receipts, zero active: {} DTOs / {} HTTP body bytes",
        rows.len(),
        body.len()
    );
    fs::write(dir.join(format!("{A}.mode")), "hold")?;
    w.ok("download", start(A)).await?;
    wait(&w, A, "downloading").await?;
    for n in 1..=64 {
        let id = format!("q{n:010}");
        host.adapter()
            .submit(&format!("https://youtu.be/{id}"), None)?;
    }
    let rows = w.ok("downloads", json!({})).await?;
    let rows = rows.as_array().context("snapshot")?;
    assert_eq!(
        rows.iter().filter(|r| r["status"] == "queued").count(),
        extension_bridge::PER_STATUS
    );
    assert!(!rows.iter().any(|r| r["urlId"] == "q0000000001"));
    assert_eq!(w.state("q0000000001").await?["task"]["status"], "queued");
    assert!(
        rows.iter()
            .any(|r| r["urlId"] == A && r["status"] == "downloading")
    );
    Ok(())
}
#[tokio::test]
async fn missed_terminals_and_deleted_retry_across_reconnect_and_readmission() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let mut host = open(dir)?;
    let w = Wire::pair(&mut host).await?;
    fs::write(dir.join(format!("{A}.mode")), "exit")?;
    fs::write(dir.join(format!("{B}.mode")), "hold")?;
    w.ok("download", start(A)).await?;
    let failed = wait(&w, A, "failed").await?;
    let held = w.ok("download", start(B)).await?;
    w.ok(
        "stop_download",
        json!({"urlId":B,"attempt":held["attempt"]}),
    )
    .await?;
    w.ok("download", start(C)).await?;
    wait(&w, C, "completed").await?;
    host.shutdown()?;
    drop(host);
    let mut host = open(dir)?;
    let w = Wire::pair(&mut host).await?;
    let mut ws = w.socket().await?;
    for (id, status) in [(A, "failed"), (B, "cancelled"), (C, "completed")] {
        assert_eq!(w.state(id).await?["task"]["status"], status);
    }
    ws.send(Message::Text(
        json!({"type":"history-page","after":null})
            .to_string()
            .into(),
    ))
    .await?;
    assert_eq!(frame(&mut ws).await?["data"], json!([C]));
    let delete = HistoryStore::open(&dir.join("profile"))?
        .by_url_id(A)?
        .context("row")?
        .delete_target()
        .context("terminal record")?;
    assert!(host.adapter().delete(&delete)?);
    let removed = frame(&mut ws).await?;
    assert_eq!(removed["type"], "download-removed");
    assert_eq!(removed["payload"]["urlId"], A);
    drop(ws);
    let _reconnected = w.socket().await?;
    let missing = w.state(A).await?;
    assert_eq!(missing["task"], Value::Null);
    assert_eq!(
        missing["throughAttempt"],
        removed["payload"]["throughAttempt"]
    );
    let at = json!({"urlId":A,"attempt":failed["attempt"]});
    for op in ["retry", "stop_download"] {
        assert_eq!(w.post(op, at.clone()).send().await?.status(), 404);
    }
    w.ok("save_history", json!({"urlId":A,"marked":true}))
        .await?;
    assert_eq!(w.state(A).await?["task"], Value::Null);
    let fresh = w.ok("download", start(A)).await?;
    assert!(fresh["attempt"].as_u64() > missing["throughAttempt"].as_u64());
    wait(&w, A, "failed").await?; // The replacement really is retryable; the old token still isn't.
    for op in ["retry", "stop_download"] {
        assert_eq!(w.post(op, at.clone()).send().await?.status(), 409);
    }
    assert_eq!(
        fs::read_to_string(dir.join(format!("{A}.runs")))?
            .lines()
            .count(),
        2
    );
    Ok(())
}

#[tokio::test]
async fn resolved_import_is_published_above_the_absent_clock_and_survives_reconnect() -> Result<()>
{
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let profile = dir.join("profile");
    let history = HistoryStore::open(&profile)?;
    history.admit(
        A,
        &format!("https://youtu.be/{A}"),
        ducktracker::history::Admission::Queued,
    )?;
    let row = history.by_url_id(A)?.context("imported row")?;
    let mut host = open(dir)?;
    let w = Wire::pair(&mut host).await?;
    let mut ws = w.socket().await?;
    let absent = w.state(A).await?;
    assert_eq!(absent["task"], Value::Null);
    let a = host.adapter();
    a.resolve_import(row.id, A, row.status)?;
    let event = frame(&mut ws).await?;
    assert_eq!(event["type"], "download-status");
    let cancelled = &event["payload"];
    assert_eq!(cancelled["urlId"], A);
    assert_eq!(cancelled["status"], "cancelled");
    assert!(cancelled["attempt"].as_u64().unwrap() > absent["throughAttempt"].as_u64().unwrap());
    assert_eq!(&w.state(A).await?["task"], cancelled);

    drop(ws);
    let _reconnected = w.socket().await?;
    assert_eq!(&w.state(A).await?["task"], cancelled);
    assert_eq!(w.ok("downloads", json!({})).await?, json!([]));
    assert_eq!(w.ok("download", start(A)).await?, *cancelled);
    assert_eq!(
        w.post(
            "retry",
            json!({"urlId":A,"attempt":absent["throughAttempt"]})
        )
        .send()
        .await?
        .status(),
        409
    );
    assert!(!dir.join(format!("{A}.runs")).exists());
    fs::write(dir.join(format!("{A}.mode")), "ok")?;
    let next = w
        .ok("retry", json!({"urlId":A,"attempt":cancelled["attempt"]}))
        .await?;
    assert!(next["attempt"].as_u64().unwrap() > cancelled["attempt"].as_u64().unwrap());
    assert_eq!(wait(&w, A, "completed").await?["attempt"], next["attempt"]);
    assert_eq!(
        fs::read_to_string(dir.join(format!("{A}.runs")))?
            .lines()
            .count(),
        1
    );
    Ok(())
}
