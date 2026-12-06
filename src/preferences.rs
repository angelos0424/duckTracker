//! Desktop-owned keys in the original app_settings JSON. Unknown keys stay in SQLite.
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    En,
    Ko,
}
impl std::fmt::Display for Language {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::En => "English",
            Self::Ko => "한국어",
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub language: Language,
    pub minimize_to_tray: bool,
    pub show_notifications: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: Language::En,
            minimize_to_tray: true,
            show_notifications: true,
        }
    }
}
