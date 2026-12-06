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
    adapter: Option<Arc<Adapter>>,
    changes: Option<broadcast::Receiver<Change>>,
    url: String,
    draft: Settings,
    concurrency: String,
    port: String,
    extension: String,
    effective: Option<u16>,
    configuring: bool,
    pairing: Option<(String, std::time::Instant)>,
    notice: String,
    selected: Option<PublicTask>,
}
impl App {
    pub fn boot(profile: PathBuf) -> (Self, iced::Task<Message>) {
        let mut app = Self::open(profile);
        match Desktop::open(
            &app.profile,
            &trusted_tool(),
            default_settings(&app.profile),
        ) {
            Ok(d) => {
                let a = d.adapter();
                match a
                    .settings()
                    .and_then(|(s, p)| Ok((s, p, a.trusted_extension()?)))
                {
                    Ok((s, p, id)) => {
                        app.concurrency = s.concurrency.to_string();
                        app.draft = s;
                        app.port = p.to_string();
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
                let startup = app.dispatch(Message::Restore);
                (app, startup)
            }
            Err(e) => {
                app.notice = format!("Read-only history • Download services unavailable: {e:#}");
                (app, iced::Task::none())
            }
        }
    }
    pub fn open(profile: PathBuf) -> Self {
        let mut app = Self {
            tab: Tab::Downloads,
            draft: default_settings(&profile),
            concurrency: "3".into(),
            port: "8080".into(),
            extension: String::new(),
            effective: None,
            host: None,
            adapter: None,
            changes: None,
            url: String::new(),
            configuring: false,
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
        };
        app.reload();
        app
    }
    fn reload(&mut self) {
        let result = (|| -> anyhow::Result<_> {
            if self.store.is_none() {
                self.store = Some(HistoryStore::open(&self.profile)?);
            }
            self.store.as_mut().unwrap().page(self.query)
        })();
        match result {
            Ok(page) => {
                self.query.index = page.index;
                self.page = Some(page);
                self.error = None;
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
        if self.host.is_some() || (self.tab == Tab::Downloads && self.page.is_some()) {
            time::every(Duration::from_millis(250)).map(|_| Message::Poll)
        } else {
            Subscription::none()
        }
    }
    pub fn dispatch(&mut self, message: Message) -> iced::Task<Message> {
        match message {
            Message::Paste => {
                return iced::clipboard::read().map(|v| Message::Input(v.unwrap_or_default()));
            }
            Message::Submit | Message::Open(..) | Message::Stop(_) | Message::Retry(_) => {
                let Some(a) = self.adapter.clone() else {
                    return iced::Task::none();
                };
                let url = self.url.trim().to_owned();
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
                                Message::Open(id, media) => {
                                    open::that(a.open_target(id, media)?)?;
                                    return Ok("Opened.".into());
                                }
                                _ => unreachable!(),
                            };
                            Ok(format!(
                                "{} • {:?} (attempt {})",
                                t.url_id.as_str(),
                                t.status,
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
            Message::Save | Message::Restore => {
                let Some(host) = self.host.clone() else {
                    return iced::Task::none();
                };
                if self.configuring {
                    return iced::Task::none();
                }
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
                        } else {
                            async {
                                draft.concurrency = n?;
                                let p = port?;
                                anyhow::ensure!(p >= 1024, "Use a port between 1024 and 65535");
                                h.configure(draft, p, (!ext.is_empty()).then_some(ext.as_str()))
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
            _ => self.update(message),
        }
        iced::Task::none()
    }
    pub fn update(&mut self, message: Message) {
        match message {
            Message::Input(v) => {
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
                return;
            }
            Message::Configured(res) => {
                self.configuring = false;
                match res {
                    Ok(p) => {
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
            Message::Restore
            | Message::Save
            | Message::Submit
            | Message::Paste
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
                            }) => {
                                if self.query.sort == Sort::Title {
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
                self.confirmation = None;
                return;
            }
            Message::Downloads => {
                self.tab = Tab::Downloads;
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
                if let (Some((id, key)), Some(store)) = (self.confirmation.take(), &self.store) {
                    match self
                        .adapter
                        .as_ref()
                        .map_or_else(|| store.delete_finished(id, &key), |a| a.delete(id, &key))
                    {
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
        self.detail = None;
        self.reload();
    }
    pub fn view(&self) -> Element<'_, Message> {
        let nav = row![
            text("duckTracker").size(23),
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
        if !self.notice.is_empty() {
            screen = screen.push(text(&self.notice).size(15));
        }
        if self.tab == Tab::Settings {
            return screen
                .push(text("Settings").size(26))
                .push(scrollable(column![
                    text("Download folder"),text_input("Absolute path",self.draft.destination.to_str().unwrap_or("")).on_input(Message::Destination),
                    text("Output filename"),text_input("Template",&self.draft.template).on_input(Message::Template),
                    row![text("Quality"),pick_list([Quality::Best,Quality::P1080,Quality::P720,Quality::P480],Some(self.draft.quality),Message::Quality),text("Concurrent jobs"),text_input("1–10",&self.concurrency).width(70).on_input(Message::Concurrency)].align_y(Alignment::Center).spacing(8),rule::horizontal(1),
                    text("Paired extension").size(21),text("Enter the ID from your installed extension. Leave blank to disable the listener."),
                    text_input("Trusted Chrome extension ID",&self.extension).on_input(Message::Extension),
                    row![text("Loopback port"),text_input("8080",&self.port).width(100).on_input(Message::Port),text(self.effective.map_or_else(||"Listener off".into(),|p|format!("Listening: http://127.0.0.1:{p}")))].spacing(8).align_y(Alignment::Center),
                    row![button("Save settings").on_press_maybe((self.host.is_some()&&!self.configuring).then_some(Message::Save)),button("Default values").on_press(Message::Defaults),button("Pair extension").on_press_maybe((self.effective.is_some()&&!self.configuring).then_some(Message::Approve)),button("Revoke").on_press_maybe((self.effective.is_some()&&!self.configuring).then_some(Message::Revoke))].spacing(8),
                    text(self.pairing.as_ref().map_or_else(String::new,|(code,_)|format!("One-time pairing code: {code} • valid for 2 minutes")))
                ].spacing(8)))
                .into();
        }
        let valid = Source::parse(self.url.trim()).ok();
        screen = screen.push(
            row![
                text_input("YouTube video or playlist URL", &self.url)
                    .on_input(Message::Input)
                    .on_submit(Message::Submit),
                button("Paste").on_press(Message::Paste),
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
                    text(r.status.to_string()),
                    text(if r.status == Status::Check {
                        "No download".into()
                    } else {
                        r.progress
                            .map_or_else(|| "—".into(), |p| format!("{p:.1}%"))
                    })
                    .size(14)
                ]
                .width(126),
                button("Details").on_press(Message::Details(r.id))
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
            if self.adapter.is_some() {
                let mut actions =
                    row![button("Open URL").on_press(Message::Open(r.id, false))].spacing(8);
                if r.status == Status::Completed && r.file_path.is_some() {
                    actions =
                        actions.push(button("Open media").on_press(Message::Open(r.id, true)));
                }
                if let Some(t) = self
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
                        actions =
                            actions.push(button("Retry download").on_press(Message::Retry(at)));
                    }
                }
                details = details.push(actions);
            }
            if !r.status.active() && (self.adapter.is_some() || cfg!(test)) {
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
