//! Opt-in loopback transport. No listener, DB or job runner is created on import.
mod auth;
mod protocol;
mod socket;
use auth::Auth;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State, WebSocketUpgrade},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
pub use protocol::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, oneshot},
};

type Http<T> = std::result::Result<T, StatusCode>;
struct Context {
    backend: Arc<dyn Backend>,
    auth: Mutex<Auth>,
    authority: String,
    origin: String,
    sockets: Arc<Semaphore>,
    operations: Arc<Semaphore>,
}
impl Context {
    fn auth(&self) -> MutexGuard<'_, Auth> {
        self.auth.lock().unwrap()
    }
    fn authorized(&self, h: &HeaderMap) -> Http<MutexGuard<'_, Auth>> {
        let a = self.auth();
        if one(h, "authorization")
            .and_then(|s| s.strip_prefix("Bearer "))
            .is_some_and(|s| a.allows(s))
        {
            Ok(a)
        } else {
            Err(StatusCode::UNAUTHORIZED)
        }
    }
}
fn one<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut v = h.get_all(name).iter();
    let out = v.next()?.to_str().ok()?;
    v.next().is_none().then_some(out)
}
impl From<Failure> for StatusCode {
    fn from(f: Failure) -> Self {
        match f {
            Failure::NotFound => Self::NOT_FOUND,
            Failure::Conflict => Self::CONFLICT,
            Failure::Unavailable => Self::SERVICE_UNAVAILABLE,
        }
    }
}
type Ctx = State<Arc<Context>>;
// Axum normally owns the accepting FD until its shutdown future is polled. Keep
// it in a revocable slot so a synchronous Desktop::shutdown releases the port
// even on a current-thread runtime with no intervening executor turn.
#[derive(Clone)]
struct AcceptSlot(Arc<Mutex<Option<TcpListener>>>);
impl axum::serve::Listener for AcceptSlot {
    type Io = tokio::net::TcpStream;
    type Addr = SocketAddr;
    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let result = std::future::poll_fn(|cx| match self.0.lock().unwrap().as_ref() {
                Some(listener) => listener.poll_accept(cx),
                None => std::task::Poll::Pending,
            })
            .await;
            match result {
                Ok(c) => return c,
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            }
        }
    }
    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0
            .lock()
            .unwrap()
            .as_ref()
            .ok_or(io::ErrorKind::NotConnected)?
            .local_addr()
    }
}
/// Dropping this handle disables the endpoint and invalidates live credentials.
pub struct Bridge {
    addr: SocketAddr,
    ctx: Arc<Context>,
    stop: Option<oneshot::Sender<()>>,
    socket: std::net::TcpListener,
    accepting: AcceptSlot,
    start: Option<oneshot::Sender<()>>,
}
impl Bridge {
    pub async fn bind(
        addr: SocketAddr,
        extension_id: &str,
        backend: Arc<dyn Backend>,
    ) -> io::Result<Self> {
        if addr.ip() != Ipv4Addr::LOCALHOST {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected 127.0.0.1 and a trusted Chrome extension ID",
            ));
        }
        let listener = TcpListener::bind(addr).await?;
        let mut bridge = Self::prepare(listener.into_std()?, extension_id, backend)?;
        bridge.activate();
        Ok(bridge)
    }
    fn prepare(
        socket: std::net::TcpListener,
        extension_id: &str,
        backend: Arc<dyn Backend>,
    ) -> io::Result<Self> {
        if extension_id.len() != 32 || !extension_id.bytes().all(|b| (b'a'..=b'p').contains(&b)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid trusted extension ID",
            ));
        }
        let listener = TcpListener::from_std(socket.try_clone()?)?;
        let addr = listener.local_addr()?;
        let ctx = Arc::new(Context {
            backend,
            auth: Mutex::default(),
            authority: if addr.port() == 80 {
                addr.ip().to_string()
            } else {
                addr.to_string()
            },
            origin: format!("chrome-extension://{extension_id}"),
            sockets: Arc::new(Semaphore::new(4)),
            operations: Arc::new(Semaphore::new(8)),
        });
        let router = Router::new()
            .route("/pair", post(pair))
            .route("/download", post(download))
            .route("/task", post(lookup))
            .route("/downloads", get(current).post(current_post))
            .route("/stop_download", post(stop))
            .route("/retry", post(retry))
            .route("/save_history", post(mark))
            .route("/ticket", post(ticket))
            .route("/events", get(events))
            .route("/unpair", post(unpair))
            .layer(DefaultBodyLimit::max(16 * 1024))
            .layer(middleware::from_fn_with_state(ctx.clone(), guard))
            .with_state(ctx.clone());
        let accepting = AcceptSlot(Arc::new(Mutex::new(Some(listener))));
        let listener = accepting.clone();
        let (tx, rx) = oneshot::channel();
        let (start, ready) = oneshot::channel();
        tokio::spawn(async move {
            if ready.await.is_err() {
                return;
            }
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
        });
        Ok(Self {
            addr,
            ctx,
            stop: Some(tx),
            socket,
            accepting,
            start: Some(start),
        })
    }
    /// Start a fresh authenticated service on the reserved socket without a bind gap.
    /// Dropping the previous service retires credentials and its WebSockets, not jobs.
    pub fn restart(&mut self) -> io::Result<()> {
        *self =
            self.prepare_replacement(self.ctx.origin.trim_start_matches("chrome-extension://"))?;
        self.activate();
        Ok(())
    }
    /// The replacement has no code, ticket or credential. Keep it private until
    /// the settings transaction commits. Do not accept on the shared FD while
    /// preparing: doing so could route old requests to an uncommitted origin.
    pub fn prepare_replacement(&self, id: &str) -> io::Result<Self> {
        Self::prepare(self.socket.try_clone()?, id, self.ctx.backend.clone())
    }
    pub fn activate(&mut self) {
        if let Some(start) = self.start.take() {
            let _ = start.send(());
        }
    }
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
    /// Call only after an explicit local operator action; display the code privately.
    pub fn approve_pairing(&self) -> String {
        self.ctx.auth().approve()
    }
    pub fn revoke(&self) {
        self.ctx.auth().revoke()
    }
    /// Bind first. Failure leaves port, credentials, subscriptions and backend unchanged.
    /// On success the same backend lives on; pair again at the displayed new endpoint.
    pub async fn rebind(&mut self, addr: SocketAddr) -> io::Result<()> {
        if self.addr == addr {
            return Ok(());
        }
        let next = Self::bind(
            addr,
            self.ctx.origin.trim_start_matches("chrome-extension://"),
            self.ctx.backend.clone(),
        )
        .await?;
        *self = next;
        Ok(())
    }
}
impl Drop for Bridge {
    fn drop(&mut self) {
        let mut a = self.ctx.auth();
        self.accepting.0.lock().unwrap().take();
        a.retired = true;
        a.revoke();
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}
async fn guard(State(c): Ctx, r: Request, next: Next) -> Response {
    let h = r.headers();
    let ws = r.uri().path() == "/events";
    // Chrome's privileged GET fetch can omit Origin. The MV3 worker uses POST
    // /downloads for the same read so all routes can require the exact Origin.
    let origin_ok = one(h, "origin") == Some(c.origin.as_str());
    if r.uri().query().is_some()
        || one(h, "host") != Some(&c.authority)
        || !origin_ok
        || (!ws && one(h, "x-ducktracker-client") != Some(&c.origin))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut res = next.run(r).await;
    res.headers_mut()
        .insert("cache-control", "no-store".parse().unwrap());
    res
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    code: String,
}
async fn pair(State(c): Ctx, Json(p): Json<Pair>) -> Http<Json<Value>> {
    let token = c.auth().pair(&p.code).ok_or(StatusCode::UNAUTHORIZED)?;
    Ok(Json(json!({"token":token})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
async fn unpair(State(c): Ctx, h: HeaderMap, Json(_): Json<Empty>) -> Http<Json<Value>> {
    c.authorized(&h)?.revoke();
    Ok(Json(json!({"ok":true})))
}
async fn ticket(State(c): Ctx, h: HeaderMap, Json(_): Json<Empty>) -> Http<Json<Value>> {
    let t = c.authorized(&h)?.issue_ticket();
    Ok(Json(json!({"ticket":t})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Start {
    url: String,
    url_id: ContentId,
}
// The production adapter does synchronous SQLite commits and child-group teardown.
// Bound work off the async runtime. Authorize at execution (not before queuing),
// holding the credential guard through the effect exactly as on the synchronous path.
async fn operation<T: Send + 'static>(
    c: Arc<Context>,
    h: HeaderMap,
    run: impl FnOnce(&dyn Backend) -> Http<T> + Send + 'static,
) -> Http<Json<T>> {
    let permit = c
        .operations
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let _guard = c.authorized(&h)?;
        run(c.backend.as_ref()).map(Json)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}
async fn download(State(c): Ctx, h: HeaderMap, Json(d): Json<Start>) -> Http<Json<Task>> {
    operation(c, h, move |backend| {
        let d = Download::parse(&d.url, d.url_id).ok_or(StatusCode::BAD_REQUEST)?;
        Ok(backend.start(d)?)
    })
    .await
}
async fn current(State(c): Ctx, h: HeaderMap) -> Http<Json<Vec<Task>>> {
    operation(c, h, |backend| {
        let tasks = backend.current()?;
        if tasks.len() > OVERVIEW_LIMIT {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        Ok(tasks)
    })
    .await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Lookup {
    url_id: ContentId,
}
async fn lookup(State(c): Ctx, h: HeaderMap, Json(req): Json<Lookup>) -> Http<Json<TaskState>> {
    operation(c, h, move |backend| Ok(backend.lookup(&req.url_id)?)).await
}
async fn current_post(c: Ctx, h: HeaderMap, Json(_): Json<Empty>) -> Http<Json<Vec<Task>>> {
    current(c, h).await
}
async fn stop(State(c): Ctx, h: HeaderMap, Json(at): Json<Attempt>) -> Http<Json<Task>> {
    operation(c, h, move |backend| Ok(backend.stop(at)?)).await
}
async fn retry(State(c): Ctx, h: HeaderMap, Json(at): Json<Attempt>) -> Http<Json<Task>> {
    operation(c, h, move |backend| Ok(backend.retry(at)?)).await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Mark {
    url_id: ContentId,
    marked: bool,
}
async fn mark(State(c): Ctx, h: HeaderMap, Json(m): Json<Mark>) -> Http<Json<Value>> {
    operation(c, h, move |backend| {
        backend.mark(m.url_id, m.marked)?;
        Ok(json!({"ok":true}))
    })
    .await
}
async fn events(State(c): Ctx, h: HeaderMap, ws: WebSocketUpgrade) -> Http<Response> {
    let p = one(&h, "sec-websocket-protocol").ok_or(StatusCode::UNAUTHORIZED)?;
    let mut parts = p.split(',').map(str::trim);
    if parts.next() != Some("ducktracker.v1") {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let ticket = parts
        .next()
        .and_then(|s| s.strip_prefix("ticket."))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if parts.next().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let permit = c
        .sockets
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let epoch = c.auth().redeem(ticket).ok_or(StatusCode::UNAUTHORIZED)?;
    Ok(ws
        .protocols(["ducktracker.v1"])
        .max_frame_size(32768)
        .max_message_size(32768)
        .on_upgrade(move |s| async move {
            let _permit = permit;
            socket::run(s, c, epoch).await
        }))
}
