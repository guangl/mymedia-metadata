//! Catalogue translations and language selection shared by all hosts.
pub use records::Localization;
use serde_json::Value;
use std::collections::BTreeMap;

pub mod quality;
mod records;
#[cfg(test)]
#[path = "../../../tests/unit/providers/localization/tests.rs"]
mod tests;

pub const DEFAULT: &str = "zh-CN";
const MAX_LANGUAGES: usize = 8;

pub type Texts = BTreeMap<String, String>;
pub type Translations = BTreeMap<String, Texts>;

pub fn normalize_languages(input: Vec<String>) -> Result<Vec<String>, String> {
    if input.len() > MAX_LANGUAGES {
        return Err(format!("最多选择 {MAX_LANGUAGES} 种元数据语言。"));
    }
    let mut languages = Vec::new();
    for tag in input {
        let tag = normalize_locale(&tag).ok_or("无效的语言代码，例如 zh-CN、ja 或 en-US。")?;
        if !languages.contains(&tag) {
            languages.push(tag);
        }
    }
    if languages.is_empty() {
        languages.push(DEFAULT.into());
    }
    Ok(languages)
}

pub fn normalize_locale(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase().replace('_', "-");
    let mut parts = value.split('-');
    let base = parts.next().expect("split always yields a first component");
    if matches!(base, "und" | "zxx" | "mul") {
        return None;
    }
    let base = if base == "chi" { "zh" } else { base };
    let language = match base.len() {
        2 => isolang::Language::from_639_1(base)?,
        3 => isolang::Language::from_639_3(base)?,
        _ => return None,
    };
    let base = language.to_639_1().unwrap_or_else(|| language.to_639_3());
    let mut script = None;
    let mut region = None;
    for part in parts {
        if part.len() == 4
            && script.is_none()
            && region.is_none()
            && part.bytes().all(|c| c.is_ascii_lowercase())
        {
            script = Some(part);
        } else if region.is_none()
            && ((part.len() == 2 && part.bytes().all(|c| c.is_ascii_lowercase()))
                || (part.len() == 3 && part.bytes().all(|c| c.is_ascii_digit())))
        {
            region = Some(part);
        } else {
            return None;
        }
    }
    if base == "zh" {
        return Some(
            match (script, region) {
                (Some("hant"), Some("hk")) | (None, Some("hk")) => "zh-HK",
                (Some("hant"), _) | (None, Some("tw" | "mo")) => "zh-TW",
                _ => "zh-CN",
            }
            .into(),
        );
    }
    let mut tag = base.to_owned();
    if let Some(script) = script {
        tag.push('-');
        tag.push_str(&script[..1].to_ascii_uppercase());
        tag.push_str(&script[1..]);
    }
    if let Some(region) = region {
        tag.push('-');
        tag.push_str(&region.to_ascii_uppercase());
    }
    Some(tag)
}

pub fn language_base(locale: &str) -> &str {
    locale.split('-').next().unwrap_or(locale)
}

pub fn already_localized(text: &str, target: &str) -> bool {
    let base = language_base(target);
    // A language detector cannot infer regional spelling or distinguish Chinese scripts.
    // For Chinese, trust explicit provider translations or let the backend normalize it.
    if base == "zh" {
        return false;
    }
    whatlang::detect(text).is_some_and(|info| {
        info.is_reliable()
            && isolang::Language::from_639_3(info.lang().code()).is_some_and(|language| {
                base == language.to_639_1().unwrap_or_else(|| language.to_639_3())
            })
    })
}

pub fn text(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Resolve official, cached and already-localized values before requesting translations.
pub fn prepare_fields<'a>(
    target: &str,
    texts: &'a Texts,
    official: &Translations,
    cached: &Translations,
) -> (Texts, Vec<(&'a String, &'a String)>) {
    let native = official.get(target);
    let previous = cached.get(target);
    let mut localized = native.cloned().unwrap_or_default();
    let mut missing = Vec::new();
    for (key, text) in texts {
        if localized.contains_key(key) {
            continue;
        }
        if let Some(existing) = previous.and_then(|fields| fields.get(key)) {
            localized.insert(key.clone(), existing.clone());
        } else if already_localized(text, target) {
            localized.insert(key.clone(), text.clone());
        } else {
            missing.push((key, text));
        }
    }

    (localized, missing)
}

pub fn is_episode_field(key: &str) -> bool {
    matches!(key, "episodeTitle" | "episodeSummary")
}
