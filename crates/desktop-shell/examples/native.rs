//! Small graphical consumer and explicit one-shot service commands. Never opens a DB.
use anyhow::{Context, Result, bail};
use desktop_shell::{
    Delivery, Event, Notice, NotificationPolicy, Sink,
    instance::{Instance, acquire},
    opening,
    tools::{self, Tool},
    tray::{Tray, can_hide},
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::runtime::Handle;
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, NamedKey},
    window::{Window, WindowId},
};

struct App {
    rt: Handle,
    sink: Sink,
    window: Option<Window>,
    tray: Option<Tray>,
    restart: bool,
    // X11 focus requests made while the window is still being mapped are discarded.
    // Keep the acknowledgement until a later event-loop turn sees a visible window.
    pending_focus: Option<(Instant, Option<desktop_shell::Activation>)>,
}
impl App {
    fn show(&mut self, ack: Option<desktop_shell::Activation>) {
        if let Some(w) = &self.window {
            w.set_visible(true);
            w.set_minimized(false);
            self.pending_focus = Some((Instant::now() + Duration::from_secs(2), ack));
        }
    }
    fn hide(&mut self) {
        self.pending_focus = None;
        if can_hide(self.tray.as_ref()) {
            if let Some(w) = &self.window {
                w.set_visible(false);
            }
        } else {
            self.show(None);
        }
    }
}
impl ApplicationHandler<Event> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_none() {
            self.window = Some(
                el.create_window(
                    Window::default_attributes()
                        .with_title("duckTracker native services — H hide, Q quit"),
                )
                .expect("create desktop window"),
            );
            self.tray = match Tray::install(&self.rt, self.sink.clone()) {
                Ok(t) => Some(t),
                Err(_) => {
                    eprintln!("Tray unavailable; keeping the window visible");
                    None
                }
            };
            println!("primary ready");
        }
    }
    fn user_event(&mut self, el: &ActiveEventLoop, event: Event) {
        match event {
            Event::Activate(a) => {
                if self.window.is_some() {
                    self.show(Some(a));
                }
            }
            Event::Show => self.show(None),
            Event::Hide => self.hide(),
            Event::TrayLost => {
                self.tray = None;
                self.show(None);
            }
            Event::Quit => el.exit(),
            Event::Restart => {
                self.restart = true;
                el.exit();
            }
        }
    }
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested if can_hide(self.tray.as_ref()) => self.hide(),
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                match event.logical_key.as_ref() {
                    Key::Character("h") => self.hide(),
                    Key::Character("q") | Key::Named(NamedKey::Escape) => el.exit(),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if let Some(t) = &self.tray {
            t.poll();
        }
        if let Some((deadline, _)) = self.pending_focus.as_ref() {
            if let Some(w) = self
                .window
                .as_ref()
                .filter(|w| w.is_visible() != Some(false) && w.is_minimized() != Some(true))
            {
                w.focus_window();
                if let Some((_, Some(ack))) = self.pending_focus.take() {
                    ack.handled();
                }
            } else if Instant::now() >= *deadline {
                self.pending_focus = None;
            }
        }
        if self.pending_focus.is_some() {
            el.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(15),
            ));
        } else if cfg!(target_os = "linux") {
            el.set_control_flow(ControlFlow::Wait);
        } else {
            el.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(80),
            ));
        }
    }
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let cmd = args.first().and_then(|a| a.to_str()).unwrap_or("help");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    match (cmd, args.len()) {
        ("desktop", 2) => {
            // A secondary must work even if it cannot start a second GUI event loop.
            let (tx, rx) = std::sync::mpsc::channel::<Event>();
            let sink: Sink = Arc::new(move |e| {
                let _ = tx.send(e);
            });
            let owner = match rt.block_on(acquire(Path::new(&args[1]), sink.clone()))? {
                Instance::Activated => {
                    println!("primary handled activation");
                    return Ok(());
                }
                Instance::Primary(owner) => owner,
            };
            let mut builder = EventLoop::<Event>::with_user_event();
            // Wayland compositors control visibility/focus. This demo uses X11 (or XWayland)
            // rather than acknowledging a no-op winit focus/set_visible implementation.
            #[cfg(target_os = "linux")]
            {
                use winit::platform::x11::EventLoopBuilderExtX11;
                builder.with_x11();
            }
            let event_loop = builder.build()?;
            let proxy = event_loop.create_proxy();
            std::thread::spawn(move || {
                for e in rx {
                    if proxy.send_event(e).is_err() {
                        break;
                    }
                }
            });
            let mut app = App {
                rt: rt.handle().clone(),
                sink,
                window: None,
                tray: None,
                restart: false,
                pending_focus: None,
            };
            event_loop.run_app(&mut app)?;
            let restart = app.restart;
            drop(app);
            drop(owner);
            drop(rt);
            if restart {
                std::process::Command::new(std::env::current_exe()?)
                    .args(args)
                    .spawn()?;
            }
        }
        ("notify", 3) => {
            let enabled = match args[1].to_str() {
                Some("on") => true,
                Some("off") => false,
                _ => bail!("expected on or off"),
            };
            let notice = match args[2].to_str() {
                Some("completed") => Notice::Completed,
                Some("failed") => Notice::Failed,
                _ => bail!("expected completed or failed"),
            };
            let result = rt.block_on(NotificationPolicy::new(enabled).send(notice))?;
            println!(
                "{}",
                if result == Delivery::Suppressed {
                    "suppressed"
                } else {
                    "submitted"
                }
            );
        }
        ("open-source", 2) => rt.block_on(opening::open_source(
            args[1].to_str().context("invalid URL")?,
        ))?,
        ("open-media", 3) => rt.block_on(opening::open_media(
            Path::new(&args[1]),
            Path::new(&args[2]),
        ))?,
        ("pick-folder", 1) => match rt.block_on(opening::pick_folder())? {
            Some(p) => println!("{}", p.display()),
            None => println!("cancelled"),
        },
        ("tools", 3) => {
            let (yt, ff) = rt.block_on(async {
                tokio::join!(
                    tools::installed(Tool::YtDlp, Path::new(&args[1])),
                    tools::installed(Tool::Ffmpeg, Path::new(&args[2]))
                )
            });
            println!("yt-dlp: {yt:?}\nffmpeg: {ff:?}");
        }
        ("check-update", 2) => {
            let p = PathBuf::from(&args[1]);
            let result = rt.block_on(async {
                let yt = tools::installed(Tool::YtDlp, &p).await;
                tools::check_yt_dlp(&yt).await
            });
            println!("{result:?}");
        }
        _ => bail!(
            "desktop PROFILE | notify on|off completed|failed | open-source URL | open-media ROOT FILE | pick-folder | tools ABS_YTDLP ABS_FFMPEG | check-update ABS_YTDLP"
        ),
    }
    Ok(())
}
