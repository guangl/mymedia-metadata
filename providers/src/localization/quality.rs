use crate::fields::tagged_chinese;
use std::{
    collections::BTreeMap,
    sync::{LazyLock, Mutex},
};
use whatlang::{Detector, Lang};

// Script alone cannot distinguish the Latin languages offered for subtitles.
// Only cache a content digest and the detector's answer, never catalogue text.
fn prose_language(text: &str) -> Option<Lang> {
    static LATIN: LazyLock<Detector> = LazyLock::new(|| {
        Detector::with_allowlist(vec![
            Lang::Eng,
            Lang::Deu,
            Lang::Spa,
            Lang::Fra,
            Lang::Ita,
            Lang::Por,
        ])
    });
    static KNOWN: Mutex<BTreeMap<[u8; 32], Option<Lang>>> = Mutex::new(BTreeMap::new());
    let key = *blake3::hash(text.as_bytes()).as_bytes();
    let mut known = KNOWN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if known.len() >= 2048 {
        known.clear();
    }
    *known.entry(key).or_insert_with(|| {
        LATIN
            .detect(text)
            .filter(|info| info.is_reliable())
            .map(|info| info.lang())
    })
}

// A source may have supplied prose without a matching translation service.
// A Latin work name, language code or acronym by itself is not a mismatch.
pub fn localized(locale: &str, key: &str, text: &str) -> bool {
    if matches!(key, "title" | "episodeTitle" | "seasonTitle")
        && text
            .chars()
            .all(|c| !c.is_alphabetic() || c.is_ascii_alphabetic() || matches!(c, 'À'..='ɏ'))
    {
        return true;
    }
    if key == "language" && text.len() <= 3 && text.bytes().all(|b| b.is_ascii_alphabetic()) {
        return true;
    }
    if !matches!(key, "summary" | "episodeSummary")
        && text.len() <= 8
        && text.is_ascii()
        && !text.bytes().any(|b| b.is_ascii_lowercase())
    {
        return true;
    }
    if !plausible_translation(locale, text) {
        return false;
    }
    if matches!(key, "summary" | "episodeSummary")
        && matches!(locale, "en" | "de" | "es" | "fr" | "it" | "pt")
        && text
            .chars()
            .filter(|ch| ch.is_alphabetic())
            .take(64)
            .count()
            == 64
    {
        return prose_language(text).is_none_or(|lang| {
            isolang::Language::from_639_3(lang.code()).and_then(|l| l.to_639_1()) == Some(locale)
        });
    }
    true
}

pub fn plausible_translation(language: &str, text: &str) -> bool {
    if text.trim().is_empty() || text.contains(['<', '>', '\0']) || text.contains("://") {
        return false;
    }
    match language.split('-').next() {
        Some("zh") => tagged_chinese(text),
        Some("ja") => text
            .chars()
            .any(|c| matches!(c,'㐀'..='鿿'|'ぁ'..='ヺ'|'ｦ'..='ﾟ')),
        Some("ko") => text.chars().any(|c| matches!(c, '가'..='힣'|'ᄀ'..='ᇿ')),
        Some("ru") => text.chars().any(|c| matches!(c, 'А'..='я' | 'Ё' | 'ё')),
        Some("th") => text.chars().any(|c| matches!(c, 'ก'..='ฮ')),
        Some("hi") => text.chars().any(|c| matches!(c, 'अ'..='ह')),
        Some("en" | "fr" | "de" | "es" | "it" | "pt") => {
            text.chars()
                .any(|c| c.is_ascii_alphabetic() || matches!(c, 'À'..='ɏ'))
                && !text
                    .chars()
                    .any(|c| matches!(c,'㐀'..='鿿'|'ぁ'..='ヿ'|'가'..='힣'))
        }
        _ => true,
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/localization/quality/tests.rs"]
mod tests;
