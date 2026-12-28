use crate::fields::{chinese_text, valid_id};
use crate::providers::media::{
    MediaKind,
    wikidata::{claim_values, matches_kind, publication_date},
};
use ferrous_opencc::{OpenCC, config::BuiltinConfig};
use serde_json::{Value, json};
use std::{borrow::Cow, sync::LazyLock};

fn traditional(locale: &str) -> bool {
    let tag = locale.to_ascii_lowercase().replace('_', "-");
    let mut parts = tag.split('-');
    let base = parts.next().unwrap_or_default();
    if !matches!(base, "zh" | "yue" | "cht" | "chi" | "zho" | "cmn" | "chs") {
        return false;
    }
    match parts.next() {
        Some("hant" | "hk" | "tw" | "mo") => true,
        Some("hans") => false,
        _ => matches!(base, "yue" | "cht"),
    }
}
pub(crate) fn convert(text: &str, locale: &str) -> String {
    static CN: LazyLock<OpenCC> =
        LazyLock::new(|| OpenCC::from_config(BuiltinConfig::T2s).expect("embedded T2S"));
    static TW: LazyLock<OpenCC> =
        LazyLock::new(|| OpenCC::from_config(BuiltinConfig::S2tw).expect("embedded S2TW"));
    static HK: LazyLock<OpenCC> =
        LazyLock::new(|| OpenCC::from_config(BuiltinConfig::S2hk).expect("embedded S2HK"));
    let converter = if !traditional(locale) {
        &CN
    } else if locale
        .rsplit(['-', '_'])
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case("hk"))
    {
        &HK
    } else {
        &TW
    };
    converter.convert(text)
}
pub fn languages(locale: &str) -> Vec<String> {
    let tag = locale.replace('_', "-").to_ascii_lowercase();
    let base = tag.split('-').next().unwrap_or_default();
    let mut order = Vec::new();
    if tag != base {
        order.push(tag.clone());
    }
    if base == "zh" && !matches!(tag.as_str(), "zh-hant" | "zh-hans") {
        order.push(
            if traditional(locale) {
                "zh-hant"
            } else {
                "zh-hans"
            }
            .into(),
        );
    }
    for code in [base, "en", "mul", "zh", "ja"] {
        if !order.iter().any(|entry| entry == code) {
            order.push(code.to_owned());
        }
    }
    order
}

// Generic zh does not identify the script. Convert only the selected display
// text, never the original-title claim or the labels used for identification.
fn display<'a>((tag, text): (&str, &'a str), locale: &str) -> Cow<'a, str> {
    if tag == "zh" && locale.to_ascii_lowercase().starts_with("zh") && chinese_text(text) {
        Cow::Owned(convert(text, locale))
    } else {
        Cow::Borrowed(text)
    }
}

fn needs_plot(description: Option<&str>, year: &str) -> bool {
    let Some(text) = description else {
        return true;
    };
    let text = text.to_lowercase();
    text.chars().count() <= 100
        && text.contains(year)
        && !text.contains(['.', '!', '?', '。', '！', '？'])
        && ["film", "movie", "电影", "電影", "短片", "映画"]
            .iter()
            .any(|k| text.contains(k))
}

// Multiple active identifiers for one provider are ambiguous. Never pick by order.
fn linked_id<'a>(entity: &'a Value, property: &str, provider: &str) -> Option<&'a str> {
    let mut values = claim_values(entity, property);
    let id = values.next()?.as_str()?;
    (valid_id(provider, id) && !id.starts_with('0') && values.all(|v| v == id)).then_some(id)
}

pub fn fields(item: &Value, id: &str, locale: &str) -> Option<Value> {
    if !item.is_object() || item.get("missing").is_some() || item.get("id").is_some_and(|v| v != id)
    {
        return None;
    }
    let order = languages(locale);
    let label = |key: &str| {
        order.iter().find_map(|lang| {
            item[key][lang]["value"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|text| (lang.as_str(), text))
        })
    };
    let original = claim_values(item, "P1476")
        .find_map(|v| v["text"].as_str().filter(|s| !s.trim().is_empty()));
    let title = label("labels").or_else(|| original.map(|text| ("", text)))?;
    let description = label("descriptions");
    let date = publication_date(item);
    let mut fields = json!({
        "title": display(title, locale), "original": original,
        "summary": description.map(|value| display(value,locale)),
        "date": date, "wikidata": id,
        "imdb": claim_values(item, "P345").find_map(Value::as_str)
    });
    // A converted generic label is not an official regional translation.
    if traditional(locale) && title.0.starts_with("zh-") {
        fields["_titleLocale"] = json!(locale);
    }
    if item["id"] == id && matches_kind(item, MediaKind::Movie) {
        fields["_movieLinks"] = json!({
            "tmdb": linked_id(item, "P4947", "tmdb"),
            "bangumi": linked_id(item, "P5732", "bangumi")
        });
        fields["_brief"] = json!(
            date.and_then(|d| d.get(..4))
                .is_some_and(|year| needs_plot(description.map(|(_, text)| text), year))
        );
    }
    let article = &item["sitelinks"]["enwiki"];
    if item["id"] == id
        && article["site"] == "enwiki"
        && matches_kind(item, MediaKind::Movie)
        && let Some(year) = date.and_then(|d| d.get(..4))
        && needs_plot(description.map(|(_, text)| text), year)
    {
        fields["_enwiki"] = article["title"].clone();
    }
    Some(fields)
}

pub fn identified(data: &Value, id: &str) -> bool {
    let item = &data["entities"][id];
    item["id"] == id && item["claims"].is_object() && item.get("missing").is_none()
}
