#[cfg(test)]
mod tests;

use ducktracker::history::{HistoryStore, PAGE_SIZES, Page, PageQuery, Record, Sort, Status};
use iced::{
    Alignment, Element, Fill, Length, Subscription, time,
    widget::{button, column, container, pick_list, row, rule, scrollable, space, text},
};
use std::{path::PathBuf, time::Duration};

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
}
impl App {
    pub fn open(profile: PathBuf) -> Self {
        let mut app = Self {
            tab: Tab::Downloads,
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
        if self.tab == Tab::Downloads && self.page.is_some() {
            time::every(Duration::from_secs(1)).map(|_| Message::Poll)
        } else {
            Subscription::none()
        }
    }
    pub fn update(&mut self, message: Message) {
        match message {
            Message::Poll => {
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
            Message::Downloads => self.tab = Tab::Downloads,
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
                    match store.delete_finished(id, &key) {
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
        if self.tab == Tab::Settings {
            return screen
                .push(text("Settings").size(26))
                .push(text("There are no configurable settings yet."))
                .into();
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
            if !r.status.active() {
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
