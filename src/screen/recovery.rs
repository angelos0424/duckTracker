use super::{App, Message, Settings};
use ducktracker::history::SettingsRepair;
use iced::{
    Element,
    widget::{button, column, row, scrollable, text, text_input},
};

impl App {
    pub(super) fn repair_draft(&self) -> anyhow::Result<Settings> {
        let mut s = self.draft.clone();
        s.concurrency = self.concurrency.parse()?;
        s.validate()?;
        Ok(s)
    }
    pub(super) fn repair_panel(&self, repair: &SettingsRepair) -> Element<'_, Message> {
        let t = |a, b| self.tr(a, b);
        if self.repair_saved {
            return text(t(
                "Repair saved to this profile. Quit and reopen duckTracker to start download services.",
                "이 프로필에 복구 설정을 저장했습니다. 다운로드 서비스를 시작하려면 앱을 종료하고 다시 여세요.",
            )).into();
        }
        if self.repair_prompt {
            return column![
                text(t("Save repaired settings?", "복구한 설정을 저장할까요?")).size(22),
                text(t(
                    "Only edited fields in this private copy will change. Downloads remain paused until you reopen the app.",
                    "개인 복사본에서 수정한 항목만 변경됩니다. 앱을 다시 열 때까지 다운로드는 중지됩니다.",
                )),
                row![
                    button(t("Back", "뒤로")).on_press(Message::DismissSave),
                    button(t("Save repair", "복구 설정 저장")).on_press(Message::ConfirmRepair),
                ].spacing(8)
            ].spacing(10).into();
        }
        let original = repair.original();
        let valid = self.repair_draft();
        let mut panel = column![
            text(t("Repair download settings", "다운로드 설정 복구")).size(22),
            text(t(
                "Downloads and the extension listener are off. Edit the private copy; your Electron database is unchanged.",
                "다운로드 및 확장 연결이 중지되었습니다. 개인 복사본만 수정하며 Electron 데이터베이스는 변경하지 않습니다.",
            )),
            text(format!("{}: {}", t("Reason", "이유"), repair.reason())),
            text(format!("{}: {}", t("Original folder", "원래 폴더"), original.destination.display())),
            text_input(t("Absolute folder path", "폴더 절대 경로"), self.draft.destination.to_str().unwrap_or(""))
                .on_input(Message::Destination),
            text(format!("{}: {}", t("Original filename template", "원래 파일명 양식"), original.template)),
            text_input(t("Filename template", "파일명 양식"), &self.draft.template).on_input(Message::Template),
            button(t("Use supported filename template", "지원하는 파일명 양식 사용")).on_press(Message::RepairTemplate),
            row![
                text(format!("{} ({})", t("Concurrent jobs; original", "동시 다운로드 수 · 원래 값"), original.concurrency)),
                text_input("1–10", &self.concurrency).width(70).on_input(Message::Concurrency),
            ].spacing(8)
        ].spacing(9);
        if let Err(err) = &valid {
            panel = panel.push(text(format!(
                "{}: {err}",
                t("Cannot save yet", "현재 저장할 수 없음")
            )));
        }
        scrollable(
            panel.push(
                button(t("Review repair…", "복구 설정 검토…"))
                    .on_press_maybe(valid.is_ok().then_some(Message::AskRepair)),
            ),
        )
        .into()
    }
}
