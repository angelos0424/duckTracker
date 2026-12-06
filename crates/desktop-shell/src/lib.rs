//! Native desktop services for a UI that owns one profile. No downloads, DB or browser bridge.
pub mod instance;
mod notification;
pub mod opening;
pub mod tools;
pub mod tray;
pub use notification::{Delivery, Notice, NotificationPolicy};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;
#[derive(Clone, Debug)]
pub struct Activation(Arc<Mutex<Option<oneshot::Sender<()>>>>);
impl Activation {
    /// Call only after showing/unminimizing and requesting focus on the UI thread.
    pub fn handled(&self) {
        if let Some(tx) = self.0.lock().unwrap().take() {
            let _ = tx.send(());
        }
    }
}
#[derive(Clone, Debug)]
pub enum Event {
    Activate(Activation),
    Show,
    Hide,
    Restart,
    Quit,
    TrayLost,
}
