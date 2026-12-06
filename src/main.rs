use iced::Element;
use iced::widget::{button, column, row, text};

fn main() -> iced::Result {
    iced::application(App::default, App::update, App::view)
        .title("duckTracker")
        .run()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Downloads,
    Settings,
}

#[derive(Clone, Debug)]
enum Message {
    SelectTab(Tab),
}

#[derive(Default)]
struct App {
    tab: Tab,
}

impl App {
    fn update(&mut self, message: Message) {
        let Message::SelectTab(tab) = message;
        self.tab = tab;
    }

    fn view(&self) -> Element<'_, Message> {
        let navigation = row![
            button("Downloads").on_press_maybe(
                (self.tab != Tab::Downloads).then_some(Message::SelectTab(Tab::Downloads)),
            ),
            button("Settings").on_press_maybe(
                (self.tab != Tab::Settings).then_some(Message::SelectTab(Tab::Settings)),
            ),
        ]
        .spacing(8);

        let (heading, placeholder) = match self.tab {
            Tab::Downloads => ("Downloads", "Download management is not implemented yet."),
            Tab::Settings => ("Settings", "There are no configurable settings yet."),
        };

        column![navigation, text(heading).size(24), text(placeholder)]
            .padding(16)
            .spacing(12)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::{App, Message, Tab};

    #[test]
    fn switches_tabs_in_both_directions() {
        let mut app = App::default();
        assert_eq!(app.tab, Tab::Downloads);

        app.update(Message::SelectTab(Tab::Settings));
        assert_eq!(app.tab, Tab::Settings);

        app.update(Message::SelectTab(Tab::Downloads));
        assert_eq!(app.tab, Tab::Downloads);
    }
}
