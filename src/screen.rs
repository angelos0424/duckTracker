mod native;
mod recovery;
mod settings;
use desktop_shell::{opening, tools};
use ducktracker::preferences::{Language, Preferences};
pub(crate) use native::Native;
use native::ShellMsg;
#[cfg(test)]
mod tests;

use ducktracker::desktop::{Adapter, Change, Desktop, default_settings, trusted_tool};
use ducktracker::history::{HistoryStore, PAGE_SIZES, Page, PageQuery, Record, Sort, Status};
use ducktracker_download_engine::{Quality, Settings, Source};
use extension_bridge::{Attempt, Backend, Task as PublicTask};
use iced::{
    Alignment, Element, Fill, Length, Subscription, time,
    widget::{
        button, column, container, pick_list, row, rule, scrollable, space, text, text_input,
    },
};
use std::sync::Arc;
use std::{path::PathBuf, time::Duration};
use tokio::sync::{Mutex, broadcast};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Downloads,
    Settings,
}
#[derive(Clone, Debug)]
pub(crate) enum Message {
    Downloads,
    Settings,
    Shell(ShellMsg),
    Add,
    CancelInput,
    Clipboard(u64, Option<String>),
    ChooseFolder,
    Folder(Result<Option<PathBuf>, String>),
    Versions(bool),
    VersionsReady(tools::Installed, tools::Installed, Option<tools::Update>),
    Language(Language),
    Tray(bool),
    Notifications(bool),
    AskSave(bool),
    DismissSave,
    Restart,
    Refresh,
    Poll,
    Filter(Option<Status>),
    Size(u32),
    Sort(Sort),
    Previous,
    Next,
    Details(i64),
    RequestDelete(i64),
    CancelDelete,
    ConfirmDelete,
    AskResolve(i64, String, Status),
    KeepImport,
    ConfirmResolve,
    RepairTemplate,
    AskRepair,
    ConfirmRepair,
    Input(String),
    Paste,
    Submit,
    Stop(Attempt),
    Retry(Attempt),
    Open(i64, bool),
    Done(Result<String, String>),
    Destination(String),
    Template(String),
    Quality(Quality),
    Concurrency(String),
    Port(String),
    Extension(String),
    Defaults,
    Save,
    Restore,
    Configured(Result<Option<u16>, String>),
    CopyPairing,
    Approve,
    Revoke,
}

pub(crate) struct App {
    tab: Tab,
    profile: PathBuf,
    store: Option<HistoryStore>,
    query: PageQuery,
    page: Option<Page>,
    detail: Option<i64>,
    confirmation: Option<(i64, String)>,
    error: Option<String>,
    host: Option<Arc<Mutex<Desktop>>>,
    repair: Option<Box<ducktracker::history::SettingsRepair>>,
    repair_saved: bool,
    repair_prompt: bool,
    resolve_prompt: Option<(i64, String, Status)>,
    archived: Option<Record>,
    adapter: Option<Arc<Adapter>>,
    changes: Option<broadcast::Receiver<Change>>,
    url: String,
    input_open: bool,
    input_generation: u64,
    native: Option<Native>,
    prefs: Preferences,
    saved: Preferences,
    save_prompt: Option<bool>,
    picking: bool,
    probing: bool,
    versions: Option<(tools::Installed, tools::Installed, Option<tools::Update>)>,
    draft: Settings,
    concurrency: String,
    port: String,
    extension: String,
    effective: Option<u16>,
    configuring: bool,
    listener_configured: bool,
    pairing: Option<(String, std::time::Instant)>,
    notice: String,
    selected: Option<PublicTask>,
}
impl App {
    #[cfg(test)]
    pub fn boot(profile: PathBuf) -> (Self, iced::Task<Message>) {
        Self::boot_inner(profile, None)
    }
    pub fn start(profile: PathBuf, native: Native) -> (Self, iced::Task<Message>) {
        Self::boot_inner(profile, Some(native))
    }
    fn boot_inner(profile: PathBuf, native: Option<Native>) -> (Self, iced::Task<Message>) {
        let mut app = Self::new(profile);
        let runtime = native.as_ref().map(|n| n.runtime.clone());
        app.native = native;
        match Desktop::prepare(
            &app.profile,
            &trusted_tool(),
            default_settings(&app.profile),
            move |notice, policy| {
                if let Some(rt) = &runtime {
                    rt.spawn(async move {
                        if policy.send(notice).await.is_err() {
                            eprintln!("Desktop notification unavailable");
                        }
                    });
                }
            },
        ) {
            Ok(ducktracker::desktop::Startup::Repair(repair)) => {
                app.draft = repair.original().clone();
                app.concurrency = app.draft.concurrency.to_string();
                app.repair = Some(repair);
                app.tab = Tab::Settings;
                app.reload();
                if let Some(store) = &app.store
                    && let Ok(p) = store.desktop_preferences()
                {
                    app.prefs = p;
                    app.saved = p;
                }
                (app, iced::Task::none())
            }
            Ok(ducktracker::desktop::Startup::Ready(d)) => {
                let a = d.adapter();
                match a
                    .settings()
                    .and_then(|(s, p)| Ok((s, p, a.trusted_extension()?, a.preferences()?)))
                {
                    Ok((s, p, id, prefs)) => {
                        app.saved = prefs;
                        app.prefs = prefs;
                        app.concurrency = s.concurrency.to_string();
                        app.draft = s;
                        app.port = p.to_string();
                        app.listener_configured = id.is_some();
                        app.extension = id.unwrap_or_default();
                    }
                    Err(e) => {
                        app.notice = format!("Download services unavailable: {e:#}");
                        return (app, iced::Task::none());
                    }
                }
                app.changes = Some(a.subscribe_changes());
                app.adapter = Some(a);
                app.host = Some(Arc::new(Mutex::new(d)));
                app.reload();
                let startup = if app.extension.is_empty() {
                    iced::Task::none()
                } else {
                    app.dispatch(Message::Restore)
                };
                (app, startup)
            }
            Err(e) => {
                app.reload();
                app.notice = format!("Read-only history • Download services unavailable: {e:#}");
                (app, iced::Task::none())
            }
        }
    }
    #[cfg(test)]
    pub fn open(profile: PathBuf) -> Self {
        let mut app = Self::new(profile);
        app.reload();
        app
    }
    fn new(profile: PathBuf) -> Self {
        Self {
            tab: Tab::Downloads,
            draft: default_settings(&profile),
            concurrency: "3".into(),
            port: "8080".into(),
            extension: String::new(),
            effective: None,
            host: None,
            repair: None,
            repair_saved: false,
            repair_prompt: false,
            resolve_prompt: None,
            archived: None,
            adapter: None,
            changes: None,
            url: String::new(),
            input_open: false,
            input_generation: 0,
            native: None,
            prefs: Preferences::default(),
            saved: Preferences::default(),
            save_prompt: None,
            picking: false,
            probing: false,
            versions: None,
            configuring: false,
            listener_configured: false,
            pairing: None,
            notice: String::new(),
            selected: None,
            profile,
            store: None,
            query: PageQuery::default(),
            page: None,
            detail: None,
            confirmation: None,
            error: None,
        }
    }
    fn reload(&mut self) {
        let result = (|| -> anyhow::Result<_> {
            if self.store.is_none() {
                self.store = Some(HistoryStore::open(&self.profile)?);
            }
            self.store.as_mut().unwrap().desktop_page(self.query)
        })();
        match result {
            Ok(page) => {
                self.query.index = page.index;
                self.page = Some(page);
                self.error = None;
                self.archived = self
                    .detail
                    .and_then(|id| self.store.as_ref()?.original_import(id).ok().flatten());
                self.selected = self
                    .detail
                    .and_then(|id| self.page.as_ref()?.rows.iter().find(|r| r.id == id))
                    .and_then(|r| self.adapter.as_ref()?.task(&r.url_id).ok().flatten());
            }
            Err(err) => {
                self.page = None;
                self.confirmation = None;
                self.detail = None;
                self.error = Some(format!("{err:#}"));
            }
        }
    }
    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            time::every(Duration::from_millis(200)).map(|_| Message::Poll),
            iced::window::open_events().map(|id| Message::Shell(ShellMsg::Window(id))),
            iced::window::close_requests().map(|_| Message::Shell(ShellMsg::Close)),
        ])
    }
    pub fn dispatch(&mut self, message: Message) -> iced::Task<Message> {
        if self.native.as_ref().is_some_and(|n| n.shutting_down)
            && !matches!(message, Message::Shell(ShellMsg::Shutdown(_)))
        {
            return iced::Task::none();
        }
        match message {
            Message::Shell(event) => return self.shell(event),
            Message::Poll => {
                self.update(Message::Poll);
                return self.shell(ShellMsg::Tick);
            }
            Message::Add | Message::Paste => {
                if !self.input_open && matches!(message, Message::Paste) {
                    return iced::Task::none();
                }
                self.input_open = true;
                self.input_generation += 1;
                let generation = self.input_generation;
                return iced::clipboard::read().map(move |v| Message::Clipboard(generation, v));
            }
            Message::Clipboard(g, v) => {
                if self.input_open
                    && self.input_generation == g
                    && let Some(raw) = v
                    && Source::parse(raw.trim()).is_ok()
                {
                    self.url = raw.trim().to_owned();
                }
            }
            Message::CancelInput => {
                self.input_open = false;
                self.url.clear();
                self.input_generation += 1;
            }
            Message::ChooseFolder if !self.picking => {
                self.picking = true;
                return iced::Task::perform(
                    async { opening::pick_folder().await.map_err(|e| e.to_string()) },
                    Message::Folder,
                );
            }
            Message::Folder(result) => {
                self.picking = false;
                match result {
                    Ok(Some(p)) => self.draft.destination = p,
                    Ok(None) => (),
                    Err(e) => self.notice = e,
                }
            }
            Message::Versions(update) if !self.probing => {
                self.probing = true;
                return iced::Task::perform(
                    async move {
                        let tool = trusted_tool();
                        let ff = ducktracker::desktop::installed_path("ffmpeg");
                        let (a, b) = tokio::join!(
                            tools::installed(tools::Tool::YtDlp, &tool),
                            tools::installed(tools::Tool::Ffmpeg, &ff)
                        );
                        let check = if update {
                            Some(tools::check_yt_dlp(&a).await)
                        } else {
                            None
                        };
                        (a, b, check)
                    },
                    |(a, b, c)| Message::VersionsReady(a, b, c),
                );
            }
            Message::VersionsReady(a, b, c) => {
                self.probing = false;
                self.versions = Some((a, b, c));
            }
            Message::Open(id, media) => {
                let Some(a) = self.adapter.clone() else {
                    return iced::Task::none();
                };
                return iced::Task::perform(
                    async move {
                        async {
                            let (target, root) =
                                tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
                                    Ok((a.open_target(id, media)?, a.settings()?.0.destination))
                                })
                                .await??;
                            if media {
                                opening::open_media(&root, std::path::Path::new(&target)).await?;
                            } else {
                                opening::open_source(&target).await?;
                            }
                            Ok::<_, anyhow::Error>("Opened.".into())
                        }
                        .await
                        .map_err(|e| e.to_string())
                    },
                    Message::Done,
                );
            }
            Message::AskSave(reset) => {
                self.save_prompt = Some(reset);
            }
            Message::DismissSave => {
                self.save_prompt = None;
                self.repair_prompt = false;
            }
            Message::Defaults => {
                if self.save_prompt != Some(true) {
                    return iced::Task::none();
                }
                self.update(Message::Defaults);
                self.save_prompt = Some(false);
                return self.dispatch(Message::Save);
            }
            Message::CopyPairing => {
                if let Some((code, t)) = &self.pairing
                    && t.elapsed() < Duration::from_secs(120)
                {
                    return iced::clipboard::write(code.clone());
                }
                return iced::Task::none();
            }
            Message::Submit | Message::Stop(_) | Message::Retry(_) => {
                if matches!(message, Message::Submit) {
                    if !self.input_open || Source::parse(self.url.trim()).is_err() {
                        return iced::Task::none();
                    }
                    self.input_open = false;
                    self.input_generation += 1;
                }
                let Some(a) = self.adapter.clone() else {
                    return iced::Task::none();
                };
                let url = self.url.trim().to_owned();
                if matches!(message, Message::Submit) {
                    self.url.clear();
                }
                return iced::Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
                            let t = match message {
                                Message::Submit => a.submit(&url, None)?,
                                Message::Stop(at) => a
                                    .stop(at)
                                    .map_err(|e| anyhow::anyhow!("Stop rejected: {e:?}"))?,
                                Message::Retry(at) => a
                                    .retry(at)
                                    .map_err(|e| anyhow::anyhow!("Retry rejected: {e:?}"))?,
                                _ => unreachable!(),
                            };
                            Ok(format!(
                                "Request receipt: {} • {:?} at revision {} (attempt {})",
                                t.url_id.as_str(),
                                t.status,
                                t.revision,
                                t.attempt
                            ))
                        })
                        .await
                        .map_err(|e| e.to_string())?
                        .map_err(|e| format!("{e:#}"))
                    },
                    Message::Done,
                );
            }
            Message::Save | Message::Restore | Message::Restart => {
                if matches!(message, Message::Save) && self.save_prompt.take() != Some(false) {
                    return iced::Task::none();
                }
                let Some(host) = self.host.clone() else {
                    return iced::Task::none();
                };
                if self.configuring {
                    return iced::Task::none();
                }
                let prefs = self.prefs;
                let mut draft = self.draft.clone();
                let port = self.port.parse::<u16>();
                let n = self.concurrency.parse::<usize>();
                let ext = self.extension.trim().to_owned();
                self.configuring = true;
                return iced::Task::perform(
                    async move {
                        let mut h = host.lock().await;
                        let result = if matches!(message, Message::Restore) {
                            h.restore_listener().await
                        } else if matches!(message, Message::Restart) {
                            h.restart_listener().await
                        } else {
                            async {
                                draft.concurrency = n?;
                                let p = port?;
                                anyhow::ensure!(p >= 1024, "Use a port between 1024 and 65535");
                                h.configure_desktop(
                                    draft,
                                    p,
                                    (!ext.is_empty()).then_some(ext.as_str()),
                                    Some(prefs),
                                )
                                .await?;
                                Ok(())
                            }
                            .await
                        };
                        result
                            .map(|_| h.addr().map(|a| a.port()))
                            .map_err(|e| format!("{e:#}"))
                    },
                    Message::Configured,
                );
            }
            Message::Configured(result) => {
                let applied = result.is_ok();
                self.update(Message::Configured(result));
                if applied {
                    return self.shell(ShellMsg::Apply);
                }
            }
            Message::Settings => {
                self.update(Message::Settings);
                if self.repair.is_none() && self.versions.is_none() {
                    return self.dispatch(Message::Versions(false));
                }
            }
            _ => self.update(message),
        }
        iced::Task::none()
    }
    pub fn update(&mut self, message: Message) {
        match message {
            Message::AskResolve(id, key, status) => {
                if self.adapter.is_some()
                    && self.detail == Some(id)
                    && self.page.as_ref().is_some_and(|p| {
                        p.rows.iter().any(|r| {
                            r.id == id && r.url_id == key && r.status == status && r.interrupted
                        })
                    })
                {
                    self.resolve_prompt = Some((id, key, status));
                }
                return;
            }
            Message::KeepImport => {
                self.resolve_prompt = None;
                return;
            }
            Message::ConfirmResolve => {
                if let (Some((id, key, status)), Some(a)) =
                    (self.resolve_prompt.take(), &self.adapter)
                {
                    self.notice = match a.resolve_import(id, &key, status) {
                        Ok(()) => self
                            .tr(
                                "Marked cancelled. No download started.",
                                "취소로 표시했습니다. 다운로드는 시작하지 않았습니다.",
                            )
                            .into(),
                        Err(e) => format!("{}: {e}", self.tr("Not resolved", "처리되지 않음")),
                    };
                    self.reload();
                }
                return;
            }
            Message::AskRepair => {
                self.repair_prompt =
                    self.repair.is_some() && !self.repair_saved && self.repair_draft().is_ok();
                return;
            }
            Message::RepairTemplate => {
                if self.repair.is_some() && !self.repair_saved {
                    self.draft.template = default_settings(&self.profile).template;
                }
                return;
            }
            Message::ConfirmRepair => {
                if std::mem::take(&mut self.repair_prompt) && !self.repair_saved {
                    let result = self.repair_draft().and_then(|s| {
                        self.repair
                            .as_mut()
                            .ok_or_else(|| anyhow::anyhow!("No repair session"))?
                            .save(&s)
                    });
                    match result {
                        Ok(()) => {
                            self.repair_saved = true;
                            self.notice.clear();
                        }
                        Err(e) => {
                            self.notice = format!("{}: {e}", self.tr("Not saved", "저장 실패"))
                        }
                    }
                }
                return;
            }
            Message::Input(v) => {
                self.input_generation += 1;
                self.url = v;
                return;
            }
            Message::Destination(v) => {
                self.draft.destination = v.into();
                return;
            }
            Message::Template(v) => {
                self.draft.template = v;
                return;
            }
            Message::Quality(v) => {
                self.draft.quality = v;
                return;
            }
            Message::Concurrency(v) => {
                self.concurrency = v;
                return;
            }
            Message::Port(v) => {
                self.port = v;
                return;
            }
            Message::Extension(v) => {
                self.extension = v;
                return;
            }
            Message::Defaults => {
                self.draft = default_settings(&self.profile);
                self.concurrency = self.draft.concurrency.to_string();
                self.port = "8080".into();
                self.extension.clear();
                self.prefs = Preferences::default();
                return;
            }
            Message::Configured(res) => {
                self.configuring = false;
                match res {
                    Ok(p) => {
                        if let Some(Ok(pref)) = self.adapter.as_ref().map(|a| a.preferences()) {
                            self.saved = pref;
                        }
                        self.listener_configured = p.is_some();
                        self.effective = p;
                        self.pairing = None;
                        self.notice = "Settings active.".into()
                    }
                    Err(e) => self.notice = format!("Settings not applied: {e}"),
                }
                return;
            }
            Message::Approve | Message::Revoke => {
                if let Some(Ok(h)) = self.host.as_ref().map(|h| h.try_lock()) {
                    if matches!(message, Message::Approve) {
                        match h.approve() {
                            Ok(code) => self.pairing = Some((code, std::time::Instant::now())),
                            Err(e) => self.notice = e.to_string(),
                        }
                    } else {
                        h.revoke();
                        self.pairing = None;
                        self.notice = "Pairing revoked.".into()
                    }
                }
                return;
            }
            Message::Done(res) => {
                self.notice = res.unwrap_or_else(|e| e);
                self.reload();
                return;
            }
            Message::Language(v) => {
                self.prefs.language = v;
                return;
            }
            Message::Tray(v) => {
                self.prefs.minimize_to_tray = v;
                return;
            }
            Message::Notifications(v) => {
                self.prefs.show_notifications = v;
                return;
            }
            Message::Shell(_)
            | Message::Add
            | Message::CancelInput
            | Message::Clipboard(..)
            | Message::Versions(_)
            | Message::VersionsReady(..)
            | Message::ChooseFolder
            | Message::Folder(_)
            | Message::AskSave(_)
            | Message::DismissSave
            | Message::Restart
            | Message::Restore
            | Message::Save
            | Message::Submit
            | Message::Paste
            | Message::CopyPairing
            | Message::Open(..)
            | Message::Stop(_)
            | Message::Retry(_) => return,
            Message::Poll => {
                if self
                    .pairing
                    .as_ref()
                    .is_some_and(|(_, t)| t.elapsed() >= Duration::from_secs(120))
                {
                    self.pairing = None;
                }
                if let Some(rx) = &mut self.changes {
                    let mut dirty = false;
                    loop {
                        match rx.try_recv() {
                            Ok(Change::Rows) | Err(broadcast::error::TryRecvError::Lagged(_)) => {
                                dirty = true
                            }
                            Ok(Change::Fault(e)) => self.notice = format!("Scheduler stopped: {e}"),
                            Ok(Change::Progress {
                                row,
                                percent,
                                title,
                                title_changed,
                            }) => {
                                if title_changed && self.query.sort == Sort::Title {
                                    dirty = true;
                                }
                                if let Some(r) = self
                                    .page
                                    .as_mut()
                                    .and_then(|p| p.rows.iter_mut().find(|r| r.id as u64 == row))
                                {
                                    r.progress = Some(f64::from(percent));
                                    r.title = Some(title);
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    if dirty && self.tab == Tab::Downloads {
                        self.reload()
                    }
                    return;
                }
                if let (Tab::Downloads, Some(page), Some(store)) =
                    (self.tab, &self.page, &self.store)
                {
                    if matches!(store.revision(), Ok(v) if v==page.revision) {
                        return;
                    }
                    self.reload();
                }
                return;
            }
            Message::Settings => {
                self.tab = Tab::Settings;
                self.input_open = false;
                self.url.clear();
                self.input_generation += 1;
                self.confirmation = None;
                self.resolve_prompt = None;
                return;
            }
            Message::Downloads => {
                self.tab = Tab::Downloads;
                self.repair_prompt = false;
                self.save_prompt = None;
                self.pairing = None;
            }
            Message::Refresh => {}
            Message::Filter(filter) => {
                self.query.status = filter;
                self.query.index = 0;
            }
            Message::Size(size) => {
                self.query.size = size;
                self.query.index = 0;
            }
            Message::Sort(sort) => {
                self.query.sort = sort;
                self.query.index = 0;
            }
            Message::Previous => self.query.index = self.query.index.saturating_sub(1),
            Message::Next => self.query.index = self.query.index.saturating_add(1),
            Message::Details(id) => {
                self.resolve_prompt = None;
                self.archived = self
                    .store
                    .as_ref()
                    .and_then(|s| s.original_import(id).ok().flatten());
                self.detail = if self.detail == Some(id) {
                    None
                } else {
                    Some(id)
                };
                self.selected = self
                    .page
                    .as_ref()
                    .and_then(|p| p.rows.iter().find(|r| r.id == id))
                    .and_then(|r| self.adapter.as_ref()?.task(&r.url_id).ok().flatten());
                return;
            }
            Message::RequestDelete(id) => {
                if let Some(record) = self
                    .page
                    .as_ref()
                    .and_then(|p| p.rows.iter().find(|r| r.id == id && !r.status.active()))
                {
                    self.confirmation = Some((id, record.url_id.clone()));
                }
                return;
            }
            Message::CancelDelete => {
                self.confirmation = None;
                return;
            }
            Message::ConfirmDelete => {
                if let (Some((id, key)), Some(adapter)) = (self.confirmation.take(), &self.adapter)
                {
                    match adapter.delete(id, &key) {
                        Ok(true) => {}
                        Ok(false) => {
                            self.reload();
                            self.error = Some("Record changed; no record was deleted.".into());
                            return;
                        }
                        Err(e) => {
                            self.error = Some(format!("Could not delete record: {e}"));
                            return;
                        }
                    }
                } else {
                    return;
                }
            }
        }
        self.confirmation = None;
        self.resolve_prompt = None;
        self.detail = None;
        self.reload();
    }
    pub fn view(&self) -> Element<'_, Message> {
        let nav = row![
            text("duckTracker").size(23),
            text(self.server_label()).size(14),
            button("Restart server").on_press_maybe(
                (self.host.is_some() && !self.configuring && self.listener_configured)
                    .then_some(Message::Restart)
            ),
            space::horizontal(),
            button("Downloads")
                .on_press_maybe((self.tab != Tab::Downloads).then_some(Message::Downloads)),
            button("Settings")
                .on_press_maybe((self.tab != Tab::Settings).then_some(Message::Settings))
        ]
        .align_y(Alignment::Center)
        .spacing(8);
        let mut screen = column![nav, rule::horizontal(1)]
            .padding(18)
            .spacing(10)
            .height(Fill);
        if let Some(n) = &self.native {
            if n.shutting_down {
                return screen.push(text("Stopping workers…")).into();
            }
            if n.quit_prompt {
                return screen
                    .push(text(self.tr("Quit duckTracker?", "duckTracker를 종료할까요?")).size(24))
                    .push(text(self.tr(
                        "Active downloads will stop and be recovered on next launch.",
                        "진행 중인 작업을 중단하고 다음 실행 때 복구합니다.",
                    )))
                    .push(
                        row![
                            button(self.tr("Keep running", "계속 실행"))
                                .on_press(Message::Shell(ShellMsg::Stay)),
                            button(self.tr("Quit", "종료"))
                                .on_press(Message::Shell(ShellMsg::Quit))
                        ]
                        .spacing(8),
                    )
                    .into();
            }
        }
        if !self.notice.is_empty() {
            screen = screen.push(text(&self.notice).size(15));
        }
        if self.tab == Tab::Settings {
            return screen
                .push(text(self.tr("Settings", "설정")).size(26))
                .push(if let Some(repair) = &self.repair {
                    self.repair_panel(repair)
                } else {
                    self.settings_panel()
                })
                .into();
        }
        if self.repair.is_some() {
            let label = if self.repair_saved {
                self.tr(
                    "Repair saved. Quit and reopen to resume services.",
                    "복구 설정을 저장했습니다. 앱을 다시 열면 서비스가 시작됩니다.",
                )
            } else {
                self.tr(
                    "Downloads paused. Open Settings to repair this profile.",
                    "다운로드가 중지되었습니다. 설정에서 이 프로필을 복구하세요.",
                )
            };
            screen = screen.push(text(label));
        }
        let valid = Source::parse(self.url.trim()).ok();
        if self.input_open {
            screen = screen.push(
                row![
                    text_input("YouTube video or playlist URL", &self.url)
                        .on_input(Message::Input)
                        .on_submit(Message::Submit),
                    button("Paste").on_press(Message::Paste),
                    button("Cancel").on_press(Message::CancelInput),
                    button(if matches!(valid, Some(Source::Playlist(_))) {
                        "Queue playlist"
                    } else {
                        "Queue video"
                    })
                    .on_press_maybe(
                        (valid.is_some() && self.adapter.is_some()).then_some(Message::Submit)
                    )
                ]
                .spacing(8),
            );
        } else {
            screen = screen.push(
                button("Add download…")
                    .on_press_maybe(self.adapter.is_some().then_some(Message::Add)),
            );
        }
        screen = screen.push(
            row![
                text("Download history").size(26),
                space::horizontal(),
                button("Refresh").on_press(Message::Refresh)
            ]
            .align_y(Alignment::Center),
        );
        if let Some(err) = &self.error {
            screen = screen.push(text(format!("History: {err}")));
            if self.page.is_none() {
                screen = screen.push(text("Check the profile path and permissions, then refresh. Use a separate profile for an incompatible database; do not overwrite it."));
            }
        }
        let Some(page) = &self.page else {
            return screen.into();
        };
        let chip = |label: String, filter| {
            button(text(label).size(14))
                .style(if self.query.status == filter {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press(Message::Filter(filter))
        };
        let mut filters = row![chip(format!("All  {}", page.total), None)].spacing(5);
        for status in Status::ALL {
            filters = filters.push(chip(
                format!("{}  {}", status, page.counts.get(&status).unwrap_or(&0)),
                Some(status),
            ));
        }
        if page.counts.contains_key(&Status::Interrupted)
            || self.query.status == Some(Status::Interrupted)
        {
            filters = filters.push(chip(
                format!(
                    "{}  {}",
                    self.tr("Interrupted", "중단됨"),
                    page.counts.get(&Status::Interrupted).unwrap_or(&0)
                ),
                Some(Status::Interrupted),
            ));
        }
        screen = screen.push(filters.wrap());
        let controls = row![
            text("Sort"),
            pick_list(
                [Sort::Newest, Sort::Oldest, Sort::Title, Sort::Size],
                Some(self.query.sort),
                Message::Sort
            ),
            space::horizontal(),
            text("Rows"),
            pick_list(PAGE_SIZES, Some(self.query.size), Message::Size)
        ]
        .align_y(Alignment::Center)
        .spacing(8);
        screen = screen.push(controls).push(rule::horizontal(1));
        let list = if page.rows.is_empty() {
            column![
                text(if page.total == 0 {
                    "No history yet."
                } else {
                    "No records match this status."
                })
                .size(18)
            ]
        } else {
            page.rows.iter().fold(column![].spacing(7), |items, r| {
                items.push(self.record(r)).push(rule::horizontal(1))
            })
        };
        screen = screen
            .push(scrollable(list.padding(iced::Padding::ZERO.right(14)).width(Fill)).height(Fill));
        if let Some((id, key, _)) = &self.resolve_prompt {
            screen=screen.push(column![text(format!("#{id} ({key}) · {}",self.tr("Mark this import cancelled? It will not stop or start any process. The original details are kept.","가져온 기록을 취소로 표시할까요? 프로세스를 중지하거나 시작하지 않으며 원래 세부 정보는 보존됩니다."))),row![button(self.tr("Keep interrupted","그대로 두기")).on_press(Message::KeepImport),button(self.tr("Mark cancelled","취소로 표시")).on_press(Message::ConfirmResolve)].spacing(8)].spacing(6));
        }
        if let Some((id, key)) = &self.confirmation {
            screen = screen.push(
                container(
                    column![
                        text(format!(
                            "Delete record #{id} ({key})? The media file will be kept."
                        )),
                        row![
                            button("Keep record").on_press(Message::CancelDelete),
                            button("Delete record")
                                .style(button::danger)
                                .on_press(Message::ConfirmDelete)
                        ]
                        .spacing(8)
                    ]
                    .spacing(5),
                )
                .padding(8)
                .style(container::rounded_box),
            );
        }
        screen
            .push(
                row![
                    text(format!("Page {} of {}", page.index + 1, page.pages)),
                    space::horizontal(),
                    button("Previous")
                        .on_press_maybe((page.index > 0).then_some(Message::Previous)),
                    button("Next")
                        .on_press_maybe((page.index + 1 < page.pages).then_some(Message::Next))
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .into()
    }
    fn record<'a>(&self, r: &'a Record) -> Element<'a, Message> {
        let summary = column![
            text(
                r.title
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Untitled")
            )
            .size(18),
            text(&r.url).size(14),
            text(format!(
                "#{}   ·   Started {}   ·   Duration {}   ·   Size {}",
                r.id,
                r.start_time,
                r.duration_seconds
                    .map_or_else(|| "—".into(), |v| format!("{v}s")),
                r.file_size.map_or_else(|| "—".into(), |v| format!("{v} B"))
            ))
            .size(14)
        ]
        .width(Length::FillPortion(3))
        .spacing(2);
        let mut details = column![
            row![
                summary,
                column![
                    text(if r.interrupted {
                        self.tr("Interrupted", "중단됨").into()
                    } else {
                        r.status.to_string()
                    }),
                    text(if r.status == Status::Check {
                        "No download".into()
                    } else {
                        r.progress
                            .map_or_else(|| "—".into(), |p| format!("{p:.1}%"))
                    })
                    .size(14)
                ]
                .width(126),
                button(self.tr("Details", "세부 정보")).on_press(Message::Details(r.id))
            ]
            .spacing(10)
            .align_y(Alignment::Center)
        ];
        if self.detail == Some(r.id) {
            details = details.push(
                text(format!(
                    "Content ID: {}\nFile: {}\nEnded: {}",
                    r.url_id,
                    r.file_path.as_deref().unwrap_or("—"),
                    r.end_time.as_deref().unwrap_or("—")
                ))
                .size(15),
            );
            if let Some(reason) = &r.error_message {
                details = details.push(text(format!("Error: {reason}")));
            }
            if r.interrupted {
                details = details.push(text(format!(
                    "{}: {}. {}",
                    self.tr("Imported status", "가져온 상태"),
                    r.status.key(),
                    self.tr(
                        "No worker is owned by this app. Resolve the record before retrying.",
                        "이 앱이 소유한 작업이 없습니다. 다시 시도하려면 먼저 기록을 정리하세요."
                    )
                )));
            }
            if let Some(old) = self.archived.as_ref().filter(|old| old.id == r.id) {
                details = details.push(text(format!(
                    "{}: {} · {} · {}% · {}",
                    self.tr("Original import", "가져온 원래 기록"),
                    old.status.key(),
                    old.title.as_deref().unwrap_or("—"),
                    old.progress.map_or_else(|| "—".into(), |n| n.to_string()),
                    old.start_time
                )));
            }
            if self.adapter.is_some() {
                let mut actions =
                    row![button("Open URL").on_press(Message::Open(r.id, false))].spacing(8);
                if r.status == Status::Completed && r.file_path.is_some() {
                    actions =
                        actions.push(button("Open media").on_press(Message::Open(r.id, true)));
                }
                if r.interrupted {
                    actions = actions.push(
                        button(self.tr("Resolve import…", "가져온 기록 정리…"))
                            .on_press(Message::AskResolve(r.id, r.url_id.clone(), r.status)),
                    );
                } else if let Some(t) = self
                    .selected
                    .as_ref()
                    .filter(|t| t.url_id.as_str() == r.url_id)
                {
                    let at = Attempt {
                        url_id: t.url_id.clone(),
                        attempt: t.attempt,
                    };
                    if r.status.active() {
                        actions =
                            actions.push(button("Cancel download").on_press(Message::Stop(at)));
                    } else if matches!(r.status, Status::Failed | Status::Cancelled) {
                        actions = actions.push(
                            button(self.tr("Retry download", "다운로드 다시 시도"))
                                .on_press(Message::Retry(at)),
                        );
                    }
                }
                details = details.push(actions);
            }
            if !r.status.active() && self.adapter.is_some() {
                details = details
                    .push(button("Delete from history…").on_press(Message::RequestDelete(r.id)));
            }
        }
        container(details.spacing(5))
            .padding([4, 2])
            .width(Fill)
            .into()
    }
}
