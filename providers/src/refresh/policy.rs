use super::{Job, mapping, translation};
use crate::artwork::tmdb_parts;
use crate::localization::quality::plausible_translation;
use crate::{
    fields::{chinese_field, chinese_text, foreign_script, string},
    matching::{FIELDS, localized_field},
    providers::japanese,
};
use chrono::NaiveDate;
use serde_json::{Value, json};

pub fn episode_interval(fields: &Value, custom: i32, fallback: i32) -> i32 {
    if ["episodeTitle", "episodeSummary", "still"]
        .iter()
        .any(|key| string(&fields[key]).is_empty())
    {
        fallback
    } else if custom > 0 {
        custom
    } else if fields["_episodeFallback"] == "ja" {
        fallback.min(7)
    } else {
        365
    }
}

pub(super) fn refresh_days(fields: &Value, custom: i32, today: NaiveDate) -> i32 {
    if custom > 0 {
        return custom;
    }
    if string(&fields["title"]).is_empty() || string(&fields["summary"]).is_empty() {
        return 1;
    }
    let status = fields
        .get("_machineSource")
        .and_then(|v| v.get("status"))
        .unwrap_or(&fields["status"]);
    let date = match string(status).to_lowercase().as_str() {
        "ended" | "canceled" | "完结" | "已完结" | "finished" => string(&fields["ended"]),
        "released" => string(&fields["date"]),
        _ => return 1,
    };
    match NaiveDate::parse_from_str(&date, "%Y-%m-%d") {
        Ok(d) if (today - d).num_days() >= 30 => 30,
        Ok(d) if d <= today => 7,
        _ => 1,
    }
}

pub fn ordinal(text: &str) -> bool {
    text.strip_prefix('第')
        .and_then(|s| s.strip_suffix(['話', '话', '集', '回']))
        .is_some_and(|n| n.trim().parse::<u32>().is_ok())
}

pub(super) fn core_text(key: &str) -> bool {
    matches!(
        key,
        "title" | "summary" | "seasonTitle" | "episodeTitle" | "episodeSummary"
    )
}

pub(super) fn merge(old: &mut Value, new: &Value, locks: &[String], force: bool, language: &str) {
    if let Some(rows) = new["_credits"].as_array().filter(|rows| !rows.is_empty()) {
        old["_credits"] = json!(rows);
    }
    if new.get("_setId").is_some() {
        old["_setId"] = new["_setId"].clone();
        old["_setMovie"] = new["_setMovie"].clone();
    }
    // Provider-only credits follow the same merge and translation rules as editable fields.
    for key in FIELDS.iter().chain(&["actresses"]) {
        let v = string(&new[key]);
        if v.is_empty() || locks.iter().any(|s| s == key) {
            continue;
        }
        let previous = string(&old[key]);
        let machine = old["_machine"][key] == old[key] && !previous.is_empty();
        // Keep reviewed text on screen until the updated foreign source has a
        // usable translation. The translation pass still receives the new raw value.
        if machine
            && old["_machineTarget"][key] == language
            && (old["_machineSource"][key] == v
                || (core_text(key)
                    && plausible_translation(language, &previous)
                    && !plausible_translation(language, &v)))
        {
            continue;
        }
        let localized = localized_field(language, key);
        let replace_number = key == &"episodeTitle"
            && !crate::fields::usable(&previous)
            && crate::fields::usable(&v);
        if key == &"episodeTitle" && !crate::fields::usable(&v) && crate::fields::usable(&previous)
        {
            continue;
        }
        if localized && !replace_number && chinese_text(&previous) && !chinese_field(new, key) {
            continue;
        }
        let official = (!localized || chinese_field(new, key)) && machine;
        if force
            || official
            || (*key == "summary" && new["_summarySource"].is_object())
            || (*key == "summary"
                && old["_automatic"] == true
                && old["wikidata"].is_string()
                && old["wikidata"] == new["wikidata"]
                && new["_briefSource"] == previous)
            || (*key == "still"
                && previous.starts_with("/images/posters/")
                && tmdb_parts(&v).is_some())
            || replace_number
            || previous.is_empty()
            || (localized && key.starts_with("episode") && !japanese(&previous) && japanese(&v))
            || (localized && !chinese_text(&previous) && chinese_field(new, key))
            || matches!(
                *key,
                "rating"
                    | "votes"
                    | "tmdbScore"
                    | "tmdbVotes"
                    | "bangumiScore"
                    | "bangumiVotes"
                    | "episodeAirDate"
                    | "status"
                    | "ended"
            )
        {
            for marker in ["_machine", "_machineSource", "_machineTarget"] {
                if let Some(markers) = old.get_mut(marker).and_then(Value::as_object_mut) {
                    markers.remove(*key);
                }
            }
            old[key] = json!(v)
        }
    }
}
const TITLES: [(&str, &str); 2] = [
    ("title", "_verifiedTitle"),
    ("original", "_verifiedOriginal"),
];

// A merge can retain an unlocked edit. Only the current provider response can
// establish a public name. Original titles never enter the translation pipeline.
pub(super) fn verified_titles(job: &Job, source: &Value) -> [bool; 2] {
    if !job.public_translation
        || !matches!(
            job.provider.as_str(),
            "tmdb" | "tvmaze" | "wikidata" | "bangumi" | "imdb"
        )
        || source["_mappingConflict"] == true
    {
        return [false; 2];
    }
    let fields = &job.fields;
    TITLES.map(|(key, _)| {
        let (Some(raw), Some(current)) = (source[key].as_str(), fields[key].as_str()) else {
            return false;
        };
        !job.locked.iter().any(|lock| lock == key)
            && !raw.trim().is_empty()
            && (current == raw
                || (key == "title"
                    && fields["_machine"][key] == current
                    && fields["_machineSource"][key] == raw
                    && fields["_machineTarget"][key] == job.language
                    && plausible_translation(&job.language, current)
                    && !ordinal(current)))
    })
}

pub fn save_title_evidence(fields: &mut Value, evidence: [bool; 2]) {
    for ((_, marker), verified) in TITLES.into_iter().zip(evidence) {
        if verified {
            fields[marker] = Value::Bool(true);
        } else if let Some(map) = fields.as_object_mut() {
            map.remove(marker);
        }
    }
}

pub fn merge_response(j: &mut Job, provider: String, id: &str, new: &Value, numbered: bool) {
    if j.automatic
        && new["_mappedEpisode"] == true
        && (j.provider == "bangumi" || j.fields["episodeAirDate"] != new["episodeAirDate"])
    {
        mapping::clear_previous_episode(&mut j.fields, &j.locked);
    }
    if new["_inferredChapter"] == true {
        j.fields["_inferredChapter"] = json!(true);
    } else if new.get("_identification").is_some() {
        j.fields.as_object_mut().unwrap().remove("_inferredChapter");
    }
    if new["_aiMatch"] == true {
        j.fields["_aiMatch"] = json!({"provider":provider,"id":id});
    }
    j.provider = provider;
    if j.automatic {
        j.fields["_automatic"] = json!(true);
    }
    if numbered
        && (j.language.starts_with("zh") || j.language.starts_with("ja"))
        && !j.locked.iter().any(|key| key == "summary")
        && string(&j.fields["summary"]).contains("JAV Database")
    {
        j.fields["summary"] = Value::Null;
    }
    if let Some(aliases) = new["aliases"].as_str().filter(|a| !a.is_empty()) {
        j.fields["_sourceAliases"] = json!(aliases);
    }
    merge(&mut j.fields, new, &j.locked, j.force_refresh, &j.language);
}
pub fn finish(
    j: &mut Job,
    new: &Value,
    numbered: bool,
    translation_pending: bool,
    today: NaiveDate,
) -> (&'static str, i32) {
    let evidence = verified_titles(j, new);
    save_title_evidence(&mut j.fields, evidence);
    translation::summary_sources(&mut j.fields, new, &j.locked);
    if j.kind == "anime" && j.language.starts_with("zh") && !j.episode.is_empty() && !numbered {
        let text = ["episodeTitle", "episodeSummary"].map(|k| string(&j.fields[k]));
        let has_ja = text.iter().any(|v| japanese(v));
        let original = text.iter().any(|v| japanese(v) && foreign_script(v));
        j.fields["_episodeFallback"] = if has_ja
            && !text
                .iter()
                .any(|v| v.chars().any(|c| matches!(c, '가'..='힣')))
        {
            json!(if original { "ja" } else { "zh" })
        } else {
            Value::Null
        };
    }
    if j.provider == "av"
        && !j.locked.iter().any(|f| f == "poster")
        && string(&new["poster"]).starts_with("/images/posters/")
    {
        j.fields["poster"] = new["poster"].clone();
    }
    (
        if new["_mappingConflict"] == true {
            "已采集，分集资料待自动复查"
        } else if new["_pendingBangumi"] == true {
            "已采集，分集资料待补全"
        } else if translation_pending {
            translation::PENDING
        } else {
            "已采集"
        },
        if new["_pendingBangumi"] == true
            || j.days == 0
                && !j.episode.is_empty()
                && ["episodeTitle", "episodeSummary", "still"].iter().any(|k| {
                    !j.locked.iter().any(|s| s == k)
                        && (string(&j.fields[k]).is_empty()
                            || (localized_field(&j.language, k)
                                && j.fields["_episodeFallback"] != "ja"
                                && foreign_script(&string(&j.fields[k]))))
                })
        {
            1
        } else {
            let days = refresh_days(&j.fields, j.days, today);
            if j.days == 0
                && (j.fields["_episodeFallback"] == "ja"
                    || ordinal(&string(&j.fields["episodeTitle"]))
                    || new["_mappingConflict"] == true)
            {
                days.min(7)
            } else {
                days
            }
        },
    )
}
pub fn complete(new: &Value) -> bool {
    new["_mappingConflict"] != true && new["_pendingBangumi"] != true
}
