//! The window consumes shell events; neither window visibility nor the tray owns the engine.
use super::{App, Message};
use desktop_shell::{
    Activation, Event, Sink,
    tray::{Tray, can_hide},
};
use iced::{
    Task,
    window::{self, Id, Mode},
};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};
use tokio::runtime::Handle;

#[derive(Clone, Debug)]
pub(crate) enum ShellMsg {
    Window(Id),
    Backend(bool),
    Tick,
    Apply,
    Close,
    Event(Event),
    Visible(u64, Mode, Option<bool>),
    Focused(u64),
    Minimized(u64, Option<bool>),
    Stay,
    Quit,
    Shutdown(Result<(), String>),
}
pub(crate) struct Native {
    rx: mpsc::Receiver<Event>,
    sink: Sink,
    pub(super) runtime: Handle,
    window: Option<Id>,
    hide_supported: bool,
    backend_known: bool,
    tray: Option<Tray>,
    hidden: bool,
    #[cfg(target_os = "linux")]
    installing: Option<mpsc::Receiver<Option<Tray>>>,
    epoch: u64,
    focus: Option<(Instant, Option<Activation>)>,
    pub(super) quit_prompt: bool,
    pub(super) shutting_down: bool,
}
impl Native {
    pub fn new(rx: mpsc::Receiver<Event>, sink: Sink, runtime: Handle) -> Self {
        Self {
            rx,
            sink,
            runtime,
            window: None,
            hide_supported: false,
            backend_known: false,
            tray: None,
            hidden: false,
            #[cfg(target_os = "linux")]
            installing: None,
            epoch: 0,
            focus: None,
            quit_prompt: false,
            shutting_down: false,
        }
    }
    fn install(&mut self) {
        if self.tray.as_ref().is_some_and(Tray::available)
            || self.window.is_none()
            || !self.hide_supported
        {
            return;
        }
        #[cfg(target_os = "linux")]
        {
            if self.installing.is_none() {
                let (tx, rx) = mpsc::sync_channel(1);
                self.installing = Some(rx);
                let sink = self.sink.clone();
                self.runtime.spawn(async move {
                    let _ = tx.send(Tray::install_async(sink).await.ok());
                });
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.tray = Tray::install(&self.runtime, self.sink.clone()).ok();
        }
    }
    fn show(&mut self, ack: Option<Activation>) -> Task<Message> {
        let Some(id) = self.window else {
            return Task::none();
        };
        self.hidden = false;
        self.epoch += 1;
        self.focus = Some((Instant::now() + Duration::from_secs(2), ack));
        window::set_mode(id, Mode::Windowed).chain(window::minimize(id, false))
    }
    fn hide(&mut self) -> Task<Message> {
        if self.quit_prompt || !self.hide_supported || !can_hide(self.tray.as_ref()) {
            return Task::none();
        }
        self.epoch += 1;
        self.focus = None;
        self.hidden = true;
        window::set_mode(self.window.unwrap(), Mode::Hidden)
    }
}
fn msg(s: ShellMsg) -> Message {
    Message::Shell(s)
}
impl App {
    pub(super) fn server_label(&self) -> String {
        match self.effective {
            Some(port) => format!("Server: 127.0.0.1:{port}"),
            None => "Server off".into(),
        }
    }
    pub(super) fn shell(&mut self, event: ShellMsg) -> Task<Message> {
        let label = self.server_label();
        let Some(n) = &mut self.native else {
            return Task::none();
        };
        if n.shutting_down && !matches!(event, ShellMsg::Shutdown(_)) {
            return Task::none();
        }
        match event {
            ShellMsg::Window(id) => {
                n.window = Some(id);
                return window::run(id, |w| {
                    // winit cannot hide or activate a pure Wayland surface. Never advertise a hide path there.
                    !matches!(
                        w.window_handle().map(|h| h.as_raw()),
                        Ok(window::raw_window_handle::RawWindowHandle::Wayland(_))
                    )
                })
                .map(|s| msg(ShellMsg::Backend(s)));
            }
            ShellMsg::Backend(can_hide) => {
                n.hide_supported = can_hide;
                n.backend_known = true;
                return self.shell(ShellMsg::Apply);
            }
            ShellMsg::Apply => {
                if self.saved.minimize_to_tray {
                    n.install();
                    if let Some(tray) = &mut n.tray {
                        tray.set_status(label);
                    }
                } else {
                    let show = if n.hidden { n.show(None) } else { Task::none() };
                    n.tray = None;
                    #[cfg(target_os = "linux")]
                    {
                        n.installing = None;
                    }
                    return show;
                }
            }
            ShellMsg::Tick => {
                #[cfg(target_os = "linux")]
                if let Some(rx) = &n.installing {
                    match rx.try_recv() {
                        Ok(tray) => {
                            n.installing = None;
                            n.tray = tray;
                            if let Some(t) = &mut n.tray {
                                t.set_status(label)
                            }
                        }
                        Err(mpsc::TryRecvError::Disconnected) => n.installing = None,
                        Err(_) => (),
                    }
                }
                if let Some(t) = &n.tray {
                    t.poll();
                }
                if n.hidden && !can_hide(n.tray.as_ref()) {
                    return n.show(None);
                }
                if let Some(id) = n.window
                    && n.backend_known
                {
                    // Do not consume startup activations before a window exists.
                    if let Ok(e) = n.rx.try_recv() {
                        return self.shell(ShellMsg::Event(e));
                    }
                    let epoch = n.epoch;
                    if let Some((deadline, _)) = &n.focus {
                        if Instant::now() > *deadline {
                            n.focus = None;
                        } else {
                            return window::mode(id).then(move |mode| {
                                window::is_minimized(id)
                                    .map(move |m| msg(ShellMsg::Visible(epoch, mode, m)))
                            });
                        }
                    } else if !n.hidden
                        && !n.quit_prompt
                        && self.saved.minimize_to_tray
                        && can_hide(n.tray.as_ref())
                    {
                        return window::is_minimized(id)
                            .map(move |m| msg(ShellMsg::Minimized(epoch, m)));
                    }
                }
            }
            ShellMsg::Minimized(e, Some(true)) if e == n.epoch && self.saved.minimize_to_tray => {
                return n.hide();
            }
            ShellMsg::Visible(e, mode, m)
                if e == n.epoch && mode != Mode::Hidden && m != Some(true) && n.focus.is_some() =>
            {
                let id = n.window.unwrap();
                return window::gain_focus(id)
                    .chain(window::run(id, move |_| msg(ShellMsg::Focused(e))));
            }
            ShellMsg::Focused(e) if e == n.epoch => {
                if let Some((_, Some(a))) = n.focus.take() {
                    a.handled();
                }
            }
            ShellMsg::Event(Event::Activate(a)) if n.hide_supported => return n.show(Some(a)),
            ShellMsg::Event(Event::Activate(_)) => { /* Wayland/winit has no focus implementation: do not acknowledge a no-op. */
            }
            ShellMsg::Event(Event::Show) => return n.show(None),
            ShellMsg::Event(Event::TrayLost) => {
                if !can_hide(n.tray.as_ref()) {
                    n.tray = None;
                    if n.hidden {
                        return n.show(None);
                    }
                }
            }
            ShellMsg::Close
                if self.saved.minimize_to_tray && !n.quit_prompt && can_hide(n.tray.as_ref()) =>
            {
                return n.hide();
            }
            ShellMsg::Event(Event::Hide) if self.saved.minimize_to_tray => return n.hide(),
            ShellMsg::Event(Event::Restart) => return self.dispatch(Message::Restart),
            ShellMsg::Event(Event::Quit) | ShellMsg::Close => {
                n.quit_prompt = true;
                return n.show(None);
            }
            ShellMsg::Stay => {
                n.quit_prompt = false;
            }
            ShellMsg::Quit if n.quit_prompt => {
                n.shutting_down = true;
                n.quit_prompt = false;
                self.adapter = None;
                let Some(h) = self.host.take() else {
                    return iced::exit();
                };
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || h.blocking_lock().shutdown())
                            .await
                            .map_err(|e| e.to_string())?
                            .map_err(|e| e.to_string())
                    },
                    |r| msg(ShellMsg::Shutdown(r)),
                );
            }
            ShellMsg::Shutdown(r) => {
                if let Err(e) = r {
                    eprintln!("Graceful shutdown failed: {e}");
                }
                return iced::exit();
            }
            _ => (),
        }
        Task::none()
    }
}
