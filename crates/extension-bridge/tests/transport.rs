#[path = "../examples/support/mod.rs"]
mod support;
use extension_bridge::*;
use futures_util::{SinkExt, StreamExt};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};
const ID: &str = "abcdefghijklmnopabcdefghijklmnop";
const ORIGIN: &str = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
fn addr() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}
struct Rig {
    b: Bridge,
    f: Arc<support::Fixture>,
    http: Client,
}
impl Rig {
    async fn new() -> Self {
        let f = Arc::new(support::Fixture::default());
        Self {
            b: Bridge::bind(addr(), ID, f.clone()).await.unwrap(),
            f,
            http: Client::new(),
        }
    }
    fn req(&self, path: &str, token: &str, data: Option<Value>) -> reqwest::RequestBuilder {
        let u = format!("http://{}/{path}", self.b.addr());
        let r = if let Some(v) = data {
            self.http.post(u).header("origin", ORIGIN).json(&v)
        } else {
            self.http.get(u).header("origin", ORIGIN)
        };
        r.header("x-ducktracker-client", ORIGIN).bearer_auth(token)
    }
    async fn ok(&self, path: &str, t: &str, data: Option<Value>) -> Value {
        self.req(path, t, data)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
    async fn pair(&self) -> String {
        self.ok("pair", "", Some(json!({"code":self.b.approve_pairing()})))
            .await["token"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    async fn ticket(&self, t: &str) -> String {
        self.ok("ticket", t, Some(json!({}))).await["ticket"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    fn ws(&self, t: &str, origin: &str) -> tokio_tungstenite::tungstenite::http::Request<()> {
        let mut r = format!("ws://{}/events", self.b.addr())
            .into_client_request()
            .unwrap();
        r.headers_mut().insert("origin", origin.parse().unwrap());
        r.headers_mut().insert(
            "sec-websocket-protocol",
            format!("ducktracker.v1, ticket.{t}").parse().unwrap(),
        );
        r
    }
}
type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
async fn recv(ws: &mut Socket) -> Value {
    let m = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(m.to_text().unwrap()).unwrap()
}
async fn send(ws: &mut Socket, v: Value) {
    ws.send(Message::Text(v.to_string().into())).await.unwrap()
}
async fn closed(ws: &mut Socket) {
    assert!(!matches!(
        tokio::time::timeout(Duration::from_secs(2), ws.next())
            .await
            .unwrap(),
        Some(Ok(Message::Text(_)))
    ))
}
fn start() -> Value {
    json!({"urlId":"sample","url":"https://www.youtube.com/watch?v=sample"})
}
#[tokio::test]
async fn pair_sync_start_cancel_retry_verified_events() {
    let r = Rig::new().await;
    let t = r.pair().await;
    let k = r.ticket(&t).await;
    let (mut ws, _) = connect_async(r.ws(&k, ORIGIN)).await.unwrap();
    assert_eq!(recv(&mut ws).await["type"], "ready");
    assert!(connect_async(r.ws(&k, ORIGIN)).await.is_err());
    r.ok(
        "save_history",
        &t,
        Some(json!({"urlId":"desktop","marked":true})),
    )
    .await;
    for _ in 0..2 {
        send(
            &mut ws,
            json!({"type":"sync-history","data":{"data":["browser","browser"]}}),
        )
        .await;
        assert_eq!(recv(&mut ws).await["type"], "synced")
    }
    send(&mut ws, json!({"type":"history-page","after":null})).await;
    assert_eq!(
        recv(&mut ws).await,
        json!({"type":"sync-history","data":["browser","desktop"],"next":null})
    );
    r.ok(
        "save_history",
        &t,
        Some(json!({"urlId":"browser","marked":false})),
    )
    .await;
    assert_eq!(r.f.history_page(None, 10).unwrap().len(), 1);
    let a = r.ok("download", &t, Some(start())).await;
    assert_eq!(a["status"], "pending");
    assert_eq!(recv(&mut ws).await["payload"], a);
    assert_eq!(r.ok("download", &t, Some(start())).await, a);
    let at = json!({"urlId":"sample","attempt":1});
    let cancelled = r.ok("stop_download", &t, Some(at.clone())).await;
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(recv(&mut ws).await["payload"], cancelled);
    let retry = r.ok("retry", &t, Some(at.clone())).await;
    assert_eq!(retry["attempt"], 2);
    assert_eq!(recv(&mut ws).await["payload"], retry);
    assert_eq!(
        r.req("stop_download", &t, Some(at))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let at = Attempt {
        url_id: ContentId::parse("sample").unwrap(),
        attempt: 2,
    };
    for (status, percent) in [(Status::Downloading, 100), (Status::Failed, 0)] {
        r.f.transition(at.clone(), status, percent).unwrap();
        let v = recv(&mut ws).await;
        assert_ne!(v["payload"]["status"], "completed");
    }
    let v = r
        .ok("retry", &t, Some(json!({"urlId":"sample","attempt":2})))
        .await;
    assert_eq!(v["attempt"], 3);
    recv(&mut ws).await;
    r.f.transition(Attempt { attempt: 3, ..at }, Status::Completed, 100)
        .unwrap();
    assert_eq!(recv(&mut ws).await["payload"]["status"], "completed");
    assert_eq!(r.ok("downloads", &t, None).await[0]["status"], "completed");
    let dangling = r.ticket(&t).await;
    r.b.revoke();
    closed(&mut ws).await;
    assert!(connect_async(r.ws(&dangling, ORIGIN)).await.is_err());
    assert_eq!(
        r.req("downloads", &t, None).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}
#[tokio::test]
async fn deny_before_effects_and_bound_inputs() {
    let r = Rig::new().await;
    let t = r.pair().await;
    for (path, data) in [
        ("downloads", None),
        ("ticket", Some(json!({}))),
        ("save_history", Some(json!({"urlId":"x","marked":true}))),
        ("download", Some(start())),
        ("stop_download", Some(json!({"urlId":"sample","attempt":1}))),
        ("retry", Some(json!({"urlId":"sample","attempt":1}))),
    ] {
        let res = r.req(path, "wrong", data.clone()).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        assert!(res.bytes().await.unwrap().is_empty());
        for (header, value) in [
            ("origin", "null"),
            ("origin", "https://www.youtube.com"),
            (
                "origin",
                "chrome-extension://pppppppppppppppppppppppppppppppp",
            ),
            ("host", "example.net:9999"),
        ] {
            assert_eq!(
                r.req(path, &t, data.clone())
                    .header(header, value)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::FORBIDDEN
            )
        }
    }
    let no_origin = r
        .http
        .post(format!("http://{}/download", r.b.addr()))
        .header("x-ducktracker-client", ORIGIN)
        .bearer_auth(&t)
        .json(&start())
        .send()
        .await
        .unwrap();
    assert_eq!(no_origin.status(), StatusCode::FORBIDDEN);
    let missing_client = r
        .http
        .get(format!("http://{}/downloads", r.b.addr()))
        .bearer_auth(&t)
        .send()
        .await
        .unwrap();
    assert_eq!(missing_client.status(), StatusCode::FORBIDDEN);
    for body in [
        json!({"url":"file:///tmp/x","urlId":"sample"}),
        json!({"url":"https://www.youtube.com/watch?v=another","urlId":"sample"}),
        json!({"url":"https://youtu.be/sample","urlId":"sample","path":"ignored"}),
        json!({"url":"A".repeat(20000),"urlId":"a"}),
    ] {
        assert!(
            r.req("download", &t, Some(body))
                .send()
                .await
                .unwrap()
                .status()
                .is_client_error()
        )
    }
    let unpaired_ws = r.ws("incorrect", ORIGIN);
    assert!(connect_async(unpaired_ws).await.is_err());
    assert_eq!(
        r.req("pair", "", Some(json!({"code":"incorrect"})))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let query = r
        .req("downloads?token=not-allowed", &t, None)
        .send()
        .await
        .unwrap();
    assert_eq!(query.status(), StatusCode::FORBIDDEN);
    let k = r.ticket(&t).await;
    assert!(
        connect_async(r.ws(&k, "https://www.youtube.com"))
            .await
            .is_err()
    );
    let mut missing_origin = r.ws(&k, ORIGIN);
    missing_origin.headers_mut().remove("origin");
    assert!(connect_async(missing_origin).await.is_err());
    let (mut ws, _) = connect_async(r.ws(&k, ORIGIN)).await.unwrap();
    recv(&mut ws).await;
    send(
        &mut ws,
        json!({"type":"sync-history","data":{"data":vec!["x";129]}}),
    )
    .await;
    closed(&mut ws).await;
    assert!(r.f.current().unwrap().is_empty());
    assert!(r.f.history_page(None, 100).unwrap().is_empty());
    assert!(
        Bridge::bind(([0, 0, 0, 0], 0).into(), ID, r.f.clone())
            .await
            .is_err()
    );
    assert!(Bridge::bind(addr(), "", r.f.clone()).await.is_err());
}
#[tokio::test]
async fn rebind_rolls_back_on_conflict_and_preserves_jobs() {
    let mut r = Rig::new().await;
    let t = r.pair().await;
    r.ok("download", &t, Some(start())).await;
    let old = r.b.addr();
    let occupied = tokio::net::TcpListener::bind(addr()).await.unwrap();
    assert!(r.b.rebind(occupied.local_addr().unwrap()).await.is_err());
    assert_eq!(r.b.addr(), old);
    assert_eq!(r.ok("downloads", &t, None).await[0]["attempt"], 1);
    r.b.rebind(addr()).await.unwrap();
    assert_ne!(r.b.addr(), old);
    assert_eq!(
        r.req("downloads", &t, None).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let t = r.pair().await;
    assert_eq!(r.ok("downloads", &t, None).await[0]["status"], "pending");
}
