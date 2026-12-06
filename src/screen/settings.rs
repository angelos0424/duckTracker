use super::{App, Message, Quality};
use iced::{
    Alignment, Element,
    widget::{button, column, pick_list, row, rule, scrollable, text, text_input},
};

impl App {
    pub(super) fn settings_panel(&self) -> Element<'_, Message> {
        let enabled = self.host.is_some() && !self.configuring;
        let listening = self.effective.is_some() && !self.configuring;
        let address = self.effective.map_or_else(
            || "Listener off".into(),
            |p| format!("Listening: http://127.0.0.1:{p}"),
        );
        let quality = row![
            text("Quality"),
            pick_list(
                [Quality::Best, Quality::P1080, Quality::P720, Quality::P480],
                Some(self.draft.quality),
                Message::Quality
            ),
            text("Concurrent jobs"),
            text_input("1–10", &self.concurrency)
                .width(70)
                .on_input(Message::Concurrency),
        ]
        .align_y(Alignment::Center)
        .spacing(8);
        let endpoint = row![
            text("Loopback port"),
            text_input("8080", &self.port)
                .width(100)
                .on_input(Message::Port),
            text(address),
        ]
        .align_y(Alignment::Center)
        .spacing(8);
        let buttons = row![
            button("Save settings").on_press_maybe(enabled.then_some(Message::Save)),
            button("Default values").on_press(Message::Defaults),
            button("Pair extension").on_press_maybe(listening.then_some(Message::Approve)),
            button("Revoke").on_press_maybe(listening.then_some(Message::Revoke)),
        ]
        .spacing(8);
        let mut form = column![
            text("Download folder"),
            text_input(
                "Absolute path",
                self.draft.destination.to_str().unwrap_or("")
            )
            .on_input(Message::Destination),
            text("Output filename"),
            text_input("Template", &self.draft.template).on_input(Message::Template),
            quality,
            rule::horizontal(1),
            text("Paired extension").size(21),
            text(
                "Enter the ID from your installed extension. Leave blank to disable the listener."
            ),
            text_input("Trusted Chrome extension ID", &self.extension).on_input(Message::Extension),
            endpoint,
            buttons,
        ]
        .spacing(8);
        if let Some((code, _)) = &self.pairing {
            form = form.push(
                row![
                    button("Copy code").on_press(Message::CopyPairing),
                    text(format!("One-time code (2 minutes): {code}")).size(13)
                ]
                .align_y(Alignment::Center)
                .spacing(8),
            );
        }
        scrollable(form).into()
    }
}
