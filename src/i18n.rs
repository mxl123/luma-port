//! The saved preference and the system UI language are independent. Only
//! the desktop selects a translation. Device commands and wire values stay stable.
mod labels;
pub mod msg;
pub use labels::Labels;
pub use msg::Message;

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[serde(rename = "en")]
    English,
    #[serde(rename = "zh-CN", alias = "zh", alias = "zh-Hans")]
    Chinese,
    // Older settings and preferences written by a newer version must still load.
    #[default]
    #[serde(rename = "system", other)]
    System,
}

impl Language {
    fn is_chinese(self) -> bool {
        static SYSTEM: OnceLock<bool> = OnceLock::new();
        match self {
            Self::English => false,
            Self::Chinese => true,
            Self::System => *SYSTEM.get_or_init(system_is_chinese),
        }
    }
}

#[cfg(windows)]
fn system_is_chinese() -> bool {
    // SAFETY: no arguments or memory access. The low 10 bits of a LANGID
    // are the primary language, shared by all regional variants of Chinese.
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    id & 0x03ff == 0x04
}

#[cfg(target_os = "macos")]
fn system_is_chinese() -> bool {
    objc2_foundation::NSLocale::preferredLanguages()
        .firstObject()
        .is_some_and(|tag| chinese_tag(&tag.to_string()))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn system_is_chinese() -> bool {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
        .is_some_and(|tag| chinese_tag(&tag))
}

#[cfg(any(not(windows), test))]
fn chinese_tag(tag: &str) -> bool {
    tag.split(['-', '_', '.'])
        .next()
        .is_some_and(|language| language.eq_ignore_ascii_case("zh"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regional_variants_use_chinese_and_unrelated_locales_use_english() {
        for tag in ["zh", "zh_CN.UTF-8", "zh-Hans-CN", "ZH-Hant-TW", "zh-HK"] {
            assert!(chinese_tag(tag), "{tag}");
        }
        for tag in ["", "en-US", "de_DE", "zhx", "C"] {
            assert!(!chinese_tag(tag), "{tag}");
        }
    }
}
