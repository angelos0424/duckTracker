use super::{App, Language, Message, Quality, tools};
use iced::{
    Alignment, Element, Fill,
    widget::{button, checkbox, column, pick_list, row, rule, scrollable, text, text_input},
};
impl App {
    pub(super) fn tr(&self, en: &'static str, ko: &'static str) -> &'static str {
        if self.prefs.language == Language::Ko {
            ko
        } else {
            en
        }
    }
    fn installed_label(&self, v: &tools::Installed) -> String {
        use tools::Installed::*;
        match v {
            Version(s) => s.clone(),
            Missing => self.tr("Not found", "설치되지 않음").into(),
            InvalidPath => self.tr("Invalid path", "잘못된 경로").into(),
            TimedOut => self.tr("Timed out", "시간 초과").into(),
            ProbeFailed => self.tr("Probe failed", "버전 확인 실패").into(),
        }
    }
    pub(super) fn settings_panel(&self) -> Element<'_, Message> {
        let t = |a, b| self.tr(a, b);
        let enabled = self.host.is_some() && !self.configuring && !self.picking;
        if let Some(reset) = self.save_prompt {
            return column![text(if reset {t("Restore default settings?","기본값으로 복원할까요?")}else{t("Apply these settings?","설정을 저장할까요?")}).size(22),text(if reset {t("This resets preferences and disables the extension listener. History and files are kept.","환경 설정을 초기화하고 확장 연결을 끕니다. 기록과 파일은 유지됩니다.")}else{t("Changes apply to new jobs. A changed endpoint must be paired again.","새 작업부터 적용됩니다. 연결 주소가 바뀌면 다시 페어링하세요.")}),row![button(t("Cancel","취소")).on_press(Message::DismissSave),button(if reset{t("Restore defaults","기본값 복원")}else{t("Apply","적용")}).on_press_maybe(enabled.then_some(if reset{Message::Defaults}else{Message::Save}))].spacing(8)].spacing(12).into();
        }
        let version = self
            .versions
            .as_ref()
            .map(|(a, b, _)| {
                format!(
                    "yt-dlp: {}    ffmpeg: {}",
                    self.installed_label(a),
                    self.installed_label(b)
                )
            })
            .unwrap_or_else(|| t("Checking tools…", "도구 확인 중…").into());
        let mut form = column![
            row![
                text(t("Language", "언어")),
                pick_list(
                    [Language::En, Language::Ko],
                    Some(self.prefs.language),
                    Message::Language
                ),
                checkbox(self.prefs.minimize_to_tray)
                    .label(t("Minimize to tray", "트레이로 최소화"))
                    .on_toggle(Message::Tray),
                checkbox(self.prefs.show_notifications)
                    .label(t("Download notifications", "다운로드 알림"))
                    .on_toggle(Message::Notifications)
            ]
            .align_y(Alignment::Center)
            .spacing(12),
            text(t("Download folder", "저장 폴더")),
            row![
                text_input(
                    t("Absolute path", "절대 경로"),
                    self.draft.destination.to_str().unwrap_or("")
                )
                .on_input(Message::Destination),
                button(t("Browse…", "폴더 선택…"))
                    .on_press_maybe(enabled.then_some(Message::ChooseFolder))
            ]
            .spacing(8),
            text(t("Output filename", "파일명 양식")),
            text_input(t("Template", "파일명 양식"), &self.draft.template)
                .on_input(Message::Template),
            row![
                text(t("Quality", "화질")),
                pick_list(
                    [Quality::Best, Quality::P1080, Quality::P720, Quality::P480],
                    Some(self.draft.quality),
                    Message::Quality
                ),
                text(t("Concurrent jobs", "동시 다운로드 수")),
                text_input("1–10", &self.concurrency)
                    .width(70)
                    .on_input(Message::Concurrency)
            ]
            .align_y(Alignment::Center)
            .spacing(8),
            rule::horizontal(1),
            text(t("Paired extension", "확장 프로그램 연결")).size(20),
            text(t(
                "Enter your installed extension ID. Leave blank to turn the listener off.",
                "설치한 확장 프로그램 ID를 입력하세요. 비워 두면 연결을 끕니다."
            )),
            text_input(
                t(
                    "Trusted Chrome extension ID",
                    "신뢰할 Chrome 확장 프로그램 ID"
                ),
                &self.extension
            )
            .on_input(Message::Extension),
            row![
                text(t("Loopback port", "로컬 서버 포트")),
                text_input("8080", &self.port)
                    .width(100)
                    .on_input(Message::Port),
                button(t("Pair extension", "페어링")).on_press_maybe(
                    (enabled && self.effective.is_some()).then_some(Message::Approve)
                ),
                button(t("Revoke", "연결 해제")).on_press_maybe(
                    (enabled && self.effective.is_some()).then_some(Message::Revoke)
                )
            ]
            .align_y(Alignment::Center)
            .spacing(8)
        ]
        .spacing(8);
        if let Some((code, _)) = &self.pairing {
            form = form.push(
                row![
                    button(t("Copy code", "코드 복사")).on_press(Message::CopyPairing),
                    text(format!(
                        "{}: {code}",
                        t("One-time code (2 min)", "일회용 코드 (2분)")
                    ))
                    .size(13)
                ]
                .spacing(8),
            )
        }
        form = form
            .push(rule::horizontal(1))
            .push(text(t("Installed tools", "설치된 도구")).size(20))
            .push(text(version))
            .push(
                row![
                    button(t("Refresh versions", "버전 새로고침"))
                        .on_press_maybe((!self.probing).then_some(Message::Versions(false))),
                    button(t("Check yt-dlp update", "yt-dlp 업데이트 확인"))
                        .on_press_maybe((!self.probing).then_some(Message::Versions(true)))
                ]
                .spacing(8),
            );
        if let Some((_, _, Some(u))) = &self.versions {
            use tools::Update::*;
            let (s, v) = match u {
                Available(s) => (t("Update available", "업데이트 있음"), s.as_str()),
                Current(s) => (t("Up to date", "최신 버전"), s.as_str()),
                Ahead(s) => (
                    t(
                        "Installed version newer than stable",
                        "설치 버전이 안정 버전보다 높음",
                    ),
                    s.as_str(),
                ),
                NotInstalled(s) => (
                    t("Not installed; stable version", "미설치 · 안정 버전"),
                    s.as_str(),
                ),
                UnknownInstalled(s) => (
                    t(
                        "Installed version unknown; stable version",
                        "설치 버전 확인 불가 · 안정 버전",
                    ),
                    s.as_str(),
                ),
                Unavailable => (t("Update status unavailable", "업데이트 확인 불가"), ""),
            };
            form = form.push(text(format!("{s} {v}")))
        }
        column![
            scrollable(form.padding(iced::Padding::ZERO.right(12))).height(Fill),
            rule::horizontal(1),
            row![
                button(t("Save settings", "설정 저장"))
                    .on_press_maybe(enabled.then_some(Message::AskSave(false))),
                button(t("Restore defaults…", "기본값 복원…"))
                    .on_press_maybe(enabled.then_some(Message::AskSave(true)))
            ]
            .spacing(8)
        ]
        .spacing(8)
        .into()
    }
}
