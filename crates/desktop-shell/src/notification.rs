use anyhow::Result;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
#[derive(Clone, Copy, Debug)]
pub enum Notice {
    Completed,
    Failed,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Delivery {
    Suppressed,
    Submitted,
}
/// Construct from the profile setting; clone into terminal-transition handlers.
#[derive(Clone)]
pub struct NotificationPolicy(Arc<AtomicBool>);
impl NotificationPolicy {
    pub fn new(enabled: bool) -> Self {
        Self(Arc::new(AtomicBool::new(enabled)))
    }
    pub fn set_enabled(&self, enabled: bool) {
        self.0.store(enabled, Ordering::Release)
    }
    pub fn enabled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    pub async fn send(&self, notice: Notice) -> Result<Delivery> {
        if !self.enabled() {
            return Ok(Delivery::Suppressed);
        }
        let message = match notice {
            Notice::Completed => "Download completed.",
            Notice::Failed => "Download failed. See Downloads for details.",
        };
        #[cfg(target_os = "linux")]
        {
            use std::{collections::HashMap, time::Duration};
            return tokio::time::timeout(Duration::from_secs(3), async {
                let bus = zbus::Connection::session().await?;
                let proxy = zbus::Proxy::new(
                    &bus,
                    "org.freedesktop.Notifications",
                    "/org/freedesktop/Notifications",
                    "org.freedesktop.Notifications",
                )
                .await?;
                if !self.enabled() {
                    return Ok(Delivery::Suppressed);
                }
                let _: u32 = proxy
                    .call(
                        "Notify",
                        &(
                            "duckTracker",
                            0u32,
                            "folder-download",
                            "duckTracker",
                            message,
                            Vec::<String>::new(),
                            HashMap::<&str, zbus::zvariant::Value>::new(),
                            -1i32,
                        ),
                    )
                    .await?;
                Ok(Delivery::Submitted)
            })
            .await?;
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            let policy = self.clone();
            tokio::task::spawn_blocking(move || {
                if !policy.enabled() {
                    return Ok(Delivery::Suppressed);
                }
                notify_rust::Notification::new()
                    .summary("duckTracker")
                    .body(message)
                    .show()
                    .map_err(|_| anyhow::anyhow!("desktop notification unavailable"))?;
                Ok(Delivery::Submitted)
            })
            .await?
        }
    }
}
