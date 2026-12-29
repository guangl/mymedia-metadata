use super::{Host, Job, policy::ordinal};
use crate::{
    fields::{chinese_text, string},
    localization::quality::plausible_translation,
    providers::japanese,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const PENDING: &str = "已采集，部分资料待翻译";

pub fn translation_inputs(
    fields: &Value,
    source: &Value,
    locks: &[String],
    language: &str,
) -> BTreeMap<String, String> {
    // Original titles, technical identifiers, ratings and dates are evidence, not prose.
    [
        "title",
        "aliases",
        "summary",
        "country",
        "language",
        "genres",
        "tags",
        "companies",
        "movieSeries",
        "distributors",
        "actors",
        "actresses",
        "directors",
        "writer",
        "studio",
        "tagline",
        "voices",
        "characters",
        "seasonTitle",
        "episodeTitle",
        "episodeSummary",
        "status",
    ]
    .into_iter()
    .filter_map(|key| {
        let current = string(&fields[key]);
        if current.is_empty() || locks.iter().any(|k| k == key) {
            return None;
        }
        let raw = string(&source[key]);
        if key == "title"
            && source["_titleLocale"] == language
            && current == raw
            && acceptable_field(language, key, &current)
        {
            return None;
        }
        let text = if fields["_machine"][key] == current {
            let saved = string(&fields["_machineSource"][key]);
            // Reuse an accepted translation only for the same original and target.
            // Never send a previous translation as the original after a locale change.
            if fields["_machineTarget"][key] == language
                && acceptable_field(language, key, &current)
                && (raw.is_empty() || saved == raw)
            {
                return None;
            }
            if raw.is_empty() { saved } else { raw }
        } else if current == raw || fields["_machineSource"][key] == current {
            // A failed attempt keeps its input even when the next lookup omits
            // this field. An edit that changes the value breaks that association.
            current
        } else {
            // The active field was edited outside this collection pass.
            return None;
        };
        let chinese = matches!(language, "zh" | "zh-CN" | "zh-Hans");
        (!text.is_empty()
            && !(chinese && (ordinal(&text) || (!japanese(&text) && chinese_text(&text))))
            && !(key == "language"
                && text.len() <= 3
                && text.bytes().all(|c| c.is_ascii_alphabetic()))
            && text.chars().any(char::is_alphabetic))
        .then(|| (key.to_owned(), text))
    })
    .collect()
}

// An episode title or series description cannot establish this episode's plot.
pub fn missing_fields(fields: &Value, locks: &[String], episode: bool) -> Vec<&'static str> {
    ["title", "summary", "genres", "tags", "episodeTitle"]
        .into_iter()
        .filter(|key| {
            (episode || !key.starts_with("episode"))
                && !locks.iter().any(|k| k == key)
                && string(&fields[key]).is_empty()
        })
        .collect()
}

pub fn summary_sources(fields: &mut Value, source: &Value, locks: &[String]) {
    let Some(fields) = fields.as_object_mut() else {
        return;
    };
    for (key, tag) in [
        ("summary", "_summarySource"),
        ("episodeSummary", "_episodeSummarySource"),
    ] {
        if locks.iter().any(|lock| lock == key)
            || (!source[tag].is_object() && !fields.get(tag).is_some_and(Value::is_object))
        {
            continue;
        }
        let current = fields.get(key).map(string).unwrap_or_default();
        let translated =
            !current.is_empty() && fields.get("_machine").is_some_and(|m| m[key] == current);
        let original = if translated {
            fields
                .get("_machineSource")
                .map(|m| string(&m[key]))
                .unwrap_or_default()
        } else {
            current
        };
        // Only update attribution when this refresh's text actually won the merge.
        if original.is_empty() || original != source[key] {
            continue;
        }
        if let Some(mut origin) = source[tag].as_object().cloned() {
            origin.insert("translated".into(), json!(translated));
            fields.insert(tag.into(), Value::Object(origin));
        } else {
            fields.remove(tag);
        }
    }
}

pub async fn complete(host: &impl Host, job: &mut Job, source: &Value) {
    if !job.public_translation || job.provider == "av" || !host.ai_enabled(&job.library_id) {
        return;
    }
    let missing = missing_fields(&job.fields, &job.locked, !job.episode.is_empty());
    if missing.is_empty() {
        return;
    }
    let mut evidence = serde_json::Map::new();
    for key in [
        "title",
        "original",
        "summary",
        "genres",
        "tags",
        "episodeTitle",
        "episodeSummary",
        "seasonTitle",
        "date",
        "country",
        "language",
    ] {
        let text = string(&source[key]);
        if !text.is_empty() && !job.locked.iter().any(|k| k == key) {
            evidence.insert(
                key.into(),
                json!(text.chars().take(2400).collect::<String>()),
            );
        }
    }
    // Series-level tags and genres must not vary with the episode being scanned.
    if !missing.iter().any(|key| key.starts_with("episode")) {
        evidence.remove("episodeTitle");
        evidence.remove("episodeSummary");
        evidence.remove("seasonTitle");
    }
    if evidence.is_empty() {
        return;
    }
    if let Some(reply) = host
        .complete_fields(job, Value::Object(evidence), &missing)
        .await
    {
        for key in missing {
            let Some(text) = reply[key].as_str().map(str::trim) else {
                continue;
            };
            let limit = if key == "summary" { 2400 } else { 160 };
            if !plausible_translation(&job.language, text)
                || text.chars().count() > limit
                || ordinal(text)
            {
                continue;
            }
            job.fields[key] = json!(text);
            job.fields["_machine"][key] = json!(text);
            job.fields["_machineTarget"][key] = json!(job.language);
        }
    }
}

pub fn apply_translations(
    fields: &mut Value,
    language: &str,
    originals: &BTreeMap<String, String>,
    translated: &BTreeMap<String, String>,
) -> bool {
    let mut pending = false;
    for (key, original) in originals {
        let Some(value) = translated
            .get(key)
            .filter(|v| acceptable_field(language, key, v))
        else {
            // A translator may explicitly preserve a Latin stage name.
            // A missing reply, even for a name, is not confirmation.
            if language.starts_with("zh")
                && matches!(
                    key.as_str(),
                    "actors" | "actresses" | "directors" | "voices" | "characters" | "movieSeries"
                )
                && original.is_ascii()
                && plausible_translation("en", original)
                && translated.get(key) == Some(original)
            {
                continue;
            }
            pending = true;
            if fields[key] == *original && fields["_machine"][key] != fields[key] {
                fields["_machineSource"][key] = json!(original);
            }
            continue;
        };
        if value != original || fields[key] != *value {
            fields["_machineSource"][key] = json!(original);
            fields["_machineTarget"][key] = json!(language);
            fields["_machine"][key] = json!(value);
            fields[key] = json!(value);
        }
    }
    pending
}

pub fn shareable(key: &str) -> bool {
    !crate::localization::is_episode_field(key) && key != "seasonTitle"
}

pub fn allow_standby(public: bool, provider: &str) -> bool {
    public && provider != "av"
}

pub fn acceptable(language: &str, value: &str) -> bool {
    plausible_translation(language, value)
        && !ordinal(value)
        && !(language.starts_with("zh") && japanese(value))
}

// International brand names can be the localized form of a kana spelling.
pub fn acceptable_field(language: &str, key: &str, value: &str) -> bool {
    acceptable(language, value)
        || (language.starts_with("zh")
            && matches!(key, "companies" | "distributors")
            && value.is_ascii()
            && plausible_translation("en", value))
}

pub fn reusable(language: &str, key: &str, value: &str) -> bool {
    shareable(key) && acceptable_field(language, key, value)
}

impl Job {
    pub fn share_translations(&self, id: &str, texts: &BTreeMap<String, String>) -> bool {
        !id.is_empty() && self.provider != "av" && texts.keys().any(|k| shareable(k))
    }
}
