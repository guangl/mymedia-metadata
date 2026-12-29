//! Verify identity before combining fields from public providers.
use crate::fields::{chinese_field, normalized_title, string};
use chrono::NaiveDate;
use serde_json::{Value, json};

pub const FIELDS: &[&str] = &[
    "title",
    "original",
    "aliases",
    "studio",
    "writer",
    "tagline",
    "episodeCount",
    "seasonCount",
    "runtime",
    "summary",
    "date",
    "rating",
    "votes",
    "country",
    "language",
    "genres",
    "tags",
    "companies",
    "movieSeries",
    "classification",
    "distributors",
    "gallery",
    "tmdbScore",
    "tmdbVotes",
    "bangumiScore",
    "bangumiVotes",
    "imdbScore",
    "imdbVotes",
    "actors",
    "directors",
    "voices",
    "characters",
    "seasonTitle",
    "seasonPoster",
    "landscape",
    "episodeAirDate",
    "episodeTitle",
    "episodeSummary",
    "poster",
    "backdrop",
    "logo",
    "still",
    "status",
    "ended",
    "season",
    "episode",
    "series",
    "mediaType",
    "groupId",
    "bangumiId",
    "imdb",
    "wikidata",
];
pub fn localized_field(language: &str, key: &str) -> bool {
    (language == "zh" || language.starts_with("zh-"))
        && matches!(key, "title" | "summary" | "episodeTitle" | "episodeSummary")
}

// Late-night anime may be indexed by broadcast day or calendar day. Only
// accept that offset for text when both premieres have the same offset.
fn shifted_episode(fields: &Value, other: &Value) -> bool {
    let delta = |key: &str| {
        let date = |v: &Value| NaiveDate::parse_from_str(&string(&v[key]), "%Y-%m-%d").ok();
        Some((date(fields)? - date(other)?).num_days())
    };
    !string(&fields["original"]).is_empty()
        && fields["original"] == other["original"]
        && matches!(delta("date"), Some(-1 | 1))
        && delta("date") == delta("episodeAirDate")
}

pub fn combine(
    fields: &mut Value,
    other: &Value,
    provider: &str,
    language: &str,
    allow_shift: bool,
) -> bool {
    for key in ["imdb", "date"] {
        let a = string(&fields[key]);
        let b = string(&other[key]);
        let conflict = if key == "date" {
            a.get(..4) != b.get(..4)
        } else {
            a != b
        };
        if !a.is_empty() && !b.is_empty() && conflict {
            return false;
        }
    }
    let air = string(&fields["episodeAirDate"]);
    let other_air = string(&other["episodeAirDate"]);
    let same_episode = if !air.is_empty() && !other_air.is_empty() {
        // Bangumi sometimes omits leading zeros in month and day.
        NaiveDate::parse_from_str(&air, "%Y-%m-%d")
            .is_ok_and(|date| NaiveDate::parse_from_str(&other_air, "%Y-%m-%d") == Ok(date))
    } else {
        let title = string(&fields["episodeTitle"]);
        !title.is_empty() && title == string(&other["episodeTitle"])
    };
    let shifted = !same_episode && allow_shift && shifted_episode(fields, other);
    for &key in FIELDS {
        let candidate = string(&other[key]);
        let promote = localized_field(language, key)
            && chinese_field(other, key)
            && !chinese_field(fields, key);
        if !same_episode
            && !(shifted && promote)
            && matches!(
                key,
                "episodeTitle" | "episodeAirDate" | "episodeSummary" | "still"
            )
        {
            continue;
        }
        let preferred = match provider {
            "bangumi" => matches!(
                key,
                "voices" | "characters" | "tags" | "bangumiScore" | "bangumiVotes"
            ),
            "tvmaze" => key == "episodeAirDate",
            "tmdb" => matches!(
                key,
                "poster" | "backdrop" | "logo" | "still" | "gallery" | "tmdbScore" | "tmdbVotes"
            ),
            _ => false,
        };
        if !candidate.is_empty() && (preferred || promote || string(&fields[key]).is_empty()) {
            fields[key] = other[key].clone();
            if other["_zh"][key] == true {
                fields["_zh"][key] = json!(true);
            }
        }
    }
    true
}
fn same_name(a: &Value, b: &Value) -> bool {
    let normalized = |v: &Value| normalized_title(&string(v));
    ["title", "original"].iter().any(|k| {
        let title = normalized(&a[k]);
        !title.is_empty()
            && ["title", "original"]
                .iter()
                .any(|other| normalized(&b[other]) == title)
    })
}

pub fn merge_link(fields: &mut Value, other: &Value, provider: &str, id: &str, lang: &str) -> bool {
    let wiki = string(&fields["wikidata"]);
    let back = string(&other["wikidata"]);
    if other["_movieId"] != id
        || wiki.is_empty()
        || (!back.is_empty() && back != wiki)
        || (!same_name(fields, other)
            && back != wiki
            && (string(&fields["imdb"]).is_empty() || fields["imdb"] != other["imdb"]))
    {
        return false;
    }
    let previous = fields.clone();
    if !combine(fields, other, provider, lang, false) {
        return false;
    }
    // A one-line Wikidata description classifies the work but is not its plot.
    let plot = string(&other["summary"]);
    if previous["_brief"] == true
        && plot.chars().count() > string(&previous["summary"]).chars().count()
        && (!lang.starts_with("zh")
            || !chinese_field(&previous, "summary")
            || chinese_field(other, "summary"))
    {
        fields["summary"] = other["summary"].clone();
    }
    if fields["summary"] != previous["summary"] {
        fields["_linkedPlot"] = json!(true);
        if previous["_brief"] == true {
            fields["_briefSource"] = previous["summary"].clone();
        }
        fields["_brief"] = json!(false);
    }
    if provider == "tmdb" && other["_credits"].is_array() {
        fields["_credits"] = other["_credits"].clone();
    }
    if provider == "bangumi" {
        fields["bangumiId"] = json!(id);
    }
    true
}

pub fn missing(fields: &Value) -> bool {
    fields["_brief"] == true
        || ["summary", "poster"]
            .iter()
            .any(|k| string(&fields[k]).is_empty())
}

pub async fn enrich<F, Fut>(language: &str, provider: &str, id: &str, fields: &mut Value, load: F)
where
    F: Fn(&'static str, String) -> Fut,
    Fut: Future<Output = Option<Value>>,
{
    if !matches!(provider, "wikidata" | "tmdb") || fields["_movieResolved"] == true {
        return;
    }
    if provider == "tmdb" {
        if !missing(fields) || fields["_movieId"] != id {
            return;
        }
        let wiki = string(&fields["wikidata"]);
        let Some(linked) = load("wikidata", wiki).await else {
            return;
        };
        if linked["_movieLinks"]["tmdb"] != id
            || !combine(fields, &linked, "wikidata", language, false)
        {
            return;
        }
        fields["_movieLinks"] = linked["_movieLinks"].clone();
        if fields["summary"] == linked["summary"] {
            fields["_brief"] = linked["_brief"].clone();
        }
    } else if fields["wikidata"] == id {
        let key = string(&fields["_movieLinks"]["tmdb"]);
        if let Some(other) = load("tmdb", key.clone()).await {
            merge_link(fields, &other, "tmdb", &key, language);
        }
    } else {
        return;
    }
    if missing(fields) {
        let key = string(&fields["_movieLinks"]["bangumi"]);
        if let Some(other) = load("bangumi", key.clone()).await {
            merge_link(fields, &other, "bangumi", &key, language);
        }
    }
    if !missing(fields) {
        fields["_movieResolved"] = json!(true);
    }
}

#[cfg(test)]
#[path = "../../tests/unit/providers/matching/tests.rs"]
mod tests;

pub fn validate_edit(key: &str, value: &str) -> Result<(), &'static str> {
    match key {
        "tmdbScore" | "imdbScore" | "bangumiScore"
            if !value.is_empty()
                && !value.parse::<f64>().is_ok_and(|v| (0.0..=10.).contains(&v)) =>
        {
            return Err("评分应为 0 到 10");
        }
        "tmdbVotes" | "imdbVotes" | "bangumiVotes"
            if !value.is_empty() && value.parse::<u64>().is_err() =>
        {
            return Err("评分人数应为非负整数");
        }
        "bangumiId"
            if !value.is_empty()
                && (value.starts_with('0') || !crate::fields::valid_id("bangumi", value)) =>
        {
            return Err("Bangumi ID 应为正整数");
        }
        "season" | "episode" if !value.is_empty() && value.parse::<u16>().is_err() => {
            return Err("季集编号应为非负整数");
        }
        "series" | "title" if value.is_empty() => return Err("名称不能为空"),
        "mediaType" if !matches!(value, "movie" | "tv") => return Err("来源类型无效"),
        "groupId"
            if !value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-') =>
        {
            return Err("分集组 ID 无效");
        }
        _ => {}
    }
    Ok(())
}
pub fn edit_row(
    row: &Value,
    action: &str,
    provider: &str,
    external_id: &str,
    unlock: &[String],
    patch: &Value,
) -> (Value, Value) {
    let mut locks = row["locked"].as_array().cloned().unwrap_or_default();
    let mut fields = row["fields"].clone();
    let current = fields.as_object_mut().expect("catalog fields");
    let patch = patch.as_object().expect("validated edit fields");
    for (key, marker) in [
        ("title", "_verifiedTitle"),
        ("original", "_verifiedOriginal"),
        ("summary", "_summarySource"),
        ("episodeSummary", "_episodeSummarySource"),
    ] {
        let summary = key.ends_with("Summary") || key == "summary";
        let unlocked =
            !summary && locks.iter().any(|v| v == key) && unlock.iter().any(|v| v == key);
        if unlocked || patch.get(key).is_some_and(|v| Some(v) != current.get(key)) {
            current.remove(marker);
            if summary {
                for machine in ["_machine", "_machineSource", "_machineTarget"] {
                    if let Some(Value::Object(translations)) = current.get_mut(machine) {
                        translations.remove(key);
                        if translations.is_empty() {
                            current.remove(machine);
                        }
                    }
                }
            }
        }
    }
    if action == "match" && (row["provider"] != provider || row["external_id"] != external_id) {
        current.retain(|k, _| locks.iter().any(|v| v == k));
    }
    current.extend(patch.clone());
    locks.extend(patch.keys().cloned().map(Value::String));
    locks.retain(|k| !unlock.iter().any(|v| k == v));
    locks.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    locks.dedup();
    (json!([row["id"], locks]), fields)
}
