use crate::{Event, Sink};
use anyhow::Result;
pub use platform::Tray;
const MENU: [(&str, Event); 4] = [
    ("Show", Event::Show),
    ("Hide", Event::Hide),
    ("Restart", Event::Restart),
    ("Quit", Event::Quit),
];

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use ksni::TrayMethods;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Duration;
    use tokio::{runtime::Handle, task::JoinHandle, time::timeout};
    struct Item {
        sink: Sink,
        online: Arc<AtomicBool>,
    }
    impl ksni::Tray for Item {
        fn id(&self) -> String {
            "ducktracker".into()
        }
        fn title(&self) -> String {
            "duckTracker".into()
        }
        fn icon_name(&self) -> String {
            "folder-download".into()
        }
        fn activate(&mut self, _: i32, _: i32) {
            (self.sink)(Event::Show);
        }
        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            MENU.into_iter()
                .map(|(label, event)| {
                    ksni::menu::StandardItem {
                        label: label.into(),
                        activate: Box::new(move |t: &mut Self| (t.sink)(event.clone())),
                        ..Default::default()
                    }
                    .into()
                })
                .collect()
        }
        fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
            self.online.store(false, Ordering::Release);
            (self.sink)(Event::TrayLost);
            false
        }
    }
    pub struct Tray {
        handle: ksni::Handle<Item>,
        online: Arc<AtomicBool>,
        monitor: JoinHandle<()>,
    }
    impl Tray {
        /// Call from the GUI event thread outside Tokio, with a running multithread runtime.
        pub fn install(rt: &Handle, sink: Sink) -> Result<Self> {
            let online = Arc::new(AtomicBool::new(true));
            let item = Item {
                sink: sink.clone(),
                online: online.clone(),
            };
            let (handle, bus) = rt.block_on(async {
                timeout(Duration::from_secs(3), async {
                    let bus = zbus::Connection::session().await?;
                    let handle = item.spawn().await?;
                    Ok::<_, anyhow::Error>((handle, bus))
                })
                .await?
            })?;
            let state = online.clone();
            let monitor = rt.spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let host = timeout(Duration::from_secs(2), async {
                        zbus::proxy::Builder::<zbus::Proxy>::new(&bus)
                            .destination("org.kde.StatusNotifierWatcher")?
                            .path("/StatusNotifierWatcher")?
                            .interface("org.kde.StatusNotifierWatcher")?
                            .cache_properties(zbus::proxy::CacheProperties::No)
                            .build()
                            .await?
                            .get_property::<bool>("IsStatusNotifierHostRegistered")
                            .await
                    })
                    .await;
                    if !matches!(host, Ok(Ok(true))) {
                        if state.swap(false, Ordering::AcqRel) {
                            sink(Event::TrayLost);
                        }
                        break;
                    }
                    if !state.load(Ordering::Acquire) {
                        break;
                    }
                }
            });
            Ok(Self {
                handle,
                online,
                monitor,
            })
        }
        pub fn available(&self) -> bool {
            self.online.load(Ordering::Acquire) && !self.handle.is_closed()
        }
        pub fn poll(&self) {} // Linux dispatches directly from the bus.
    }
    impl Drop for Tray {
        fn drop(&mut self) {
            self.online.store(false, Ordering::Release);
            self.monitor.abort();
            drop(self.handle.shutdown());
        }
    }
}
#[cfg(any(windows, target_os = "macos"))]
mod platform {
    use super::*;
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
        menu::{Menu, MenuEvent, MenuId, MenuItem},
    };
    pub struct Tray {
        icon: TrayIcon,
        items: Vec<(MenuId, Event)>,
        sink: Sink,
    }
    impl Tray {
        /// Install on the GUI thread when its Win32/Cocoa event loop is ready.
        pub fn install(_: &tokio::runtime::Handle, sink: Sink) -> Result<Self> {
            let menu = Menu::new();
            let mut items = vec![];
            for (label, event) in MENU {
                let item = MenuItem::new(label, true, None);
                menu.append(&item)?;
                items.push((item.id().clone(), event));
            }
            // Small download arrow on a transparent field, no theme dependency.
            let mut rgba = vec![0; 16 * 16 * 4];
            for y in 2..14 {
                for x in 2..14 {
                    if (6..10).contains(&x) && y < 9
                        || (7..12).contains(&y) && x >= y - 4 && x < 20 - y
                        || y == 13
                    {
                        rgba[(y * 16 + x) * 4..(y * 16 + x) * 4 + 4]
                            .copy_from_slice(&[33, 150, 220, 255]);
                    }
                }
            }
            let icon = TrayIconBuilder::new()
                .with_icon(Icon::from_rgba(rgba, 16, 16)?)
                .with_tooltip("duckTracker")
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .build()?;
            Ok(Self { icon, items, sink })
        }
        pub fn available(&self) -> bool {
            true
        }
        /// Call periodically from the UI event loop (one tray per process).
        pub fn poll(&self) {
            while let Ok(e) = MenuEvent::receiver().try_recv() {
                if let Some((_, event)) = self.items.iter().find(|(id, _)| id == &e.id) {
                    (self.sink)(event.clone());
                }
            }
            while let Ok(e) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click {
                    id,
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = e
                    && id == self.icon.id()
                {
                    (self.sink)(Event::Show);
                }
            }
        }
    }
}
/// Use this at the *point of hiding*, including close-to-tray. With no tray, keep the window visible.
pub fn can_hide(tray: Option<&Tray>) -> bool {
    tray.is_some_and(Tray::available)
}
