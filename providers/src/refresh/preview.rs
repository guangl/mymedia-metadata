//! Project verified fields for discovery without exposing provider data or changing identity.
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use serde_json::{Value, json};

fn release_day(now: DateTime<Utc>) -> NaiveDate {
    (now + TimeDelta::hours(9)).date_naive()
}

fn release_date(text: &str) -> Option<NaiveDate> {
    if let Ok(timestamp) = chrono::DateTime::parse_from_rfc3339(text.trim()) {
        return Some(timestamp.date_naive());
    }
    ["%Y-%m-%d", "%Y/%m/%d", "%B %e, %Y", "%b %e, %Y"]
        .iter()
        .find_map(|fmt| NaiveDate::parse_from_str(text.trim(), fmt).ok())
}

pub fn view(fields: &Value, now: DateTime<Utc>, is_poster: fn(&str) -> bool) -> Value {
    let mut result = json!({});
    for k in [
        "title",
        "original",
        "date",
        "summary",
        "actors",
        "directors",
        "genres",
        "studio",
    ] {
        if let Some(s) = fields[k].as_str().filter(|s| !s.is_empty()) {
            result[k] = json!(
                s.chars()
                    .take(if k == "summary" { 1800 } else { 320 })
                    .collect::<String>()
            );
        }
    }
    if let Some(n) = fields["performerCount"].as_u64().filter(|n| *n > 0) {
        result["performerCount"] = json!(n);
    }
    let compilation = ["genres", "tags", "title", "original"].iter().any(|key| {
        let text = fields[key].as_str().unwrap_or_default().to_lowercase();
        [
            "総集編",
            "総集篇",
            "合集",
            "精選集",
            "精选集",
            "compilation",
            "best of",
        ]
        .iter()
        .any(|tag| text.contains(tag))
    });
    if compilation || result["performerCount"].is_number() {
        result["solo"] = json!(!compilation && result["performerCount"] == 1);
    }
    if let Some(day) = fields["date"].as_str().and_then(release_date) {
        result["date"] = json!(day.to_string());
        result["upcoming"] = json!(day > release_day(now));
    }
    if fields["poster"].as_str().is_some_and(is_poster) {
        result["poster"] = fields["poster"].clone();
    }
    result
}

pub fn apply_details(
    row: &mut Value,
    fields: &Value,
    now: DateTime<Utc>,
    is_poster: fn(&str) -> bool,
) {
    if let Some(year) = row["year"].as_u64().filter(|n| *n > 0)
        && let Some(date) = fields["date"].as_str().and_then(|v| v.get(..4))
        && date != year.to_string()
    {
        return;
    }
    let details = view(fields, now, is_poster);
    if row["kind"] != "series"
        && let Some(poster) = details["poster"].as_str()
    {
        // Older Apple clients understand TMDB thumbnails but not server paths.
        row["image"] = json!(fields["_preview"].as_str().unwrap_or(poster));
    }
    if row["kind"] == "series"
        && let Some(title) = details["title"].as_str()
        && title.chars().count() <= 300
        && fields["_titleLocale"].is_string()
    {
        if row["originalTitle"].as_str().is_none_or(str::is_empty) {
            row["originalTitle"] = row["title"].clone();
        }
        row["title"] = json!(title);
    }
    row["details"] = details;
}

pub fn details(
    show: &Value,
    fields: &Value,
    now: DateTime<Utc>,
    is_poster: fn(&str) -> bool,
) -> Value {
    let mut result = view(fields, now, is_poster);
    // A performer catalogue may list the DVD after the digital release.
    if show["kind"] == "av"
        && let Some(day) = show["releaseDate"].as_str().and_then(release_date)
        && result["date"]
            .as_str()
            .and_then(release_date)
            .is_none_or(|date| day > date || result["upcoming"] != true)
    {
        result["date"] = json!(day.to_string());
        result["upcoming"] = json!(day > release_day(now));
    }

    result
}

pub fn numbered(kind: &str) -> bool {
    kind == "av"
}

pub fn for_library<'a, T: 'a>(
    kind: &str,
    provider: &str,
    id: &str,
    libraries: impl Iterator<Item = (&'a T, &'a str, &'a str)>,
) -> Option<(&'a T, bool)> {
    let expected = if numbered(kind) {
        if crate::av::filename::private_flat_number(id).as_deref() != Some(id) {
            return None;
        }
        "movie"
    } else {
        if !crate::fields::valid_id(provider, id) {
            return None;
        }
        kind
    };
    libraries
        .filter(|(_, k, p)| *k == expected && (*p == "auto" || *p == provider))
        .map(|(lib, _, p)| (lib, p == "auto"))
        .next()
}

pub fn upcoming_credit(kind: &str, id: &str, key: &str, details: &Value) -> Option<Value> {
    (numbered(kind) && details["upcoming"] == true)
        .then(|| json!({"key":key,"ref":format!("av:{id}"),"date":details["date"]}))
}
