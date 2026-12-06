use super::*;
use axum::extract::ws::{Message, WebSocket};
use tokio::{
    sync::watch,
    time::{Duration, timeout},
};
const PAGE: usize = 128;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    data: Vec<ContentId>,
}
#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum Client {
    #[serde(rename = "sync-history")]
    Sync { data: Batch },
    #[serde(rename = "history-page")]
    Page { after: Option<ContentId> },
}
async fn send(s: &mut WebSocket, v: Value) -> bool {
    let text = v.to_string();
    if text.len() > 32768 {
        return false;
    }
    matches!(
        timeout(Duration::from_secs(3), s.send(Message::Text(text.into()))).await,
        Ok(Ok(()))
    )
}
fn reply(c: &Context, epoch: &watch::Receiver<u64>, text: &str) -> Option<Value> {
    let cmd = serde_json::from_str::<Client>(text).ok()?;
    let _guard = c.auth();
    if epoch.has_changed().unwrap_or(true) {
        return None;
    }
    match cmd {
        Client::Sync { data } if data.data.len() <= PAGE => {
            c.backend.add_checks(&data.data).ok()?;
            Some(json!({"type":"synced"}))
        }
        Client::Page { after } => {
            let ids = c.backend.history_page(after.as_ref(), PAGE).ok()?;
            if ids.len() > PAGE
                || ids.windows(2).any(|p| p[0] >= p[1])
                || after.as_ref().zip(ids.first()).is_some_and(|(a, b)| a >= b)
            {
                return None;
            }
            let next = (ids.len() == PAGE).then(|| ids.last().unwrap());
            Some(json!({"type":"sync-history","data":ids,"next":next}))
        }
        _ => None,
    }
}
pub(super) async fn run(mut s: WebSocket, c: Arc<Context>, mut epoch: watch::Receiver<u64>) {
    let mut changes = c.backend.subscribe();
    let mut removals = c.backend.subscribe_removed();
    if epoch.has_changed().unwrap_or(true) || !send(&mut s, json!({"type":"ready"})).await {
        return;
    }
    loop {
        let value = tokio::select! {biased;
            _=epoch.changed()=>break,
            msg=s.recv()=>match msg {
                Some(Ok(Message::Text(text))) => {
                    let ctx=c.clone();let expected=epoch.clone();
                    match tokio::task::spawn_blocking(move||reply(&ctx,&expected,&text)).await {
                        Ok(Some(v))=>v,_=>break,
                    }
                },
                Some(Ok(Message::Ping(_)|Message::Pong(_)))=>continue, _=>break},
            event=changes.recv()=>match event {Ok(t)=>json!({"type":"download-status","payload":t}),Err(_)=>break},
            event=removals.recv()=>match event {Ok(at)=>json!({"type":"download-removed","payload":at}),Err(_)=>break},
        };
        if epoch.has_changed().unwrap_or(true) || !send(&mut s, value).await {
            break;
        }
    }
    let _ = timeout(Duration::from_secs(1), s.send(Message::Close(None))).await;
}
