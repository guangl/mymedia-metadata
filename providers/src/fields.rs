//! Provider field normalization, identity checks and episode matching.
use crate::refresh::translation;
use chrono::NaiveDate;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};
use unicode_normalization::UnicodeNormalization;

#[cfg(test)]
#[path = "../../tests/unit/providers/fields/tests.rs"]
mod tests;

pub fn string(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().into(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

// Bangumi descriptions and TMDB fallback text can be untagged. Only promote
// Han text without kana or Hangul when the library requests Chinese.
fn without_readings(value: &str) -> std::borrow::Cow<'_, str> {
    static READINGS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[（(][^()（）]{0,80}[ぁ-ヺ][^()（）]{0,80}[）)]").unwrap());
    READINGS.replace_all(value, "")
}

pub fn foreign_script(value: &str) -> bool {
    let value = without_readings(value);

    // A translated Chinese sentence may preserve a katakana proper name.
    let mut han = 0;
    let mut katakana = 0;
    for c in value.chars() {
        match c {
            'ぁ'..='ゖ' | '가'..='힣' => return true,
            'ァ'..='ヺ' | 'ｦ'..='ﾟ' => katakana += 1,
            '㐀'..='鿿' => han += 1,
            _ => (),
        }
    }
    katakana > 0 && katakana * 2 > han
}
pub fn chinese_text(value: &str) -> bool {
    let value = without_readings(value);
    let mut han = false;
    for c in value.chars() {
        match c {
            'ぁ'..='ゖ' | 'ァ'..='ヺ' | 'ｦ'..='ﾟ' | '가'..='힣' => return false,
            '㐀'..='鿿' => han = true,
            _ => {}
        }
    }
    han
}

// The translation marker is internal to a collection pass, never a catalog field.
pub fn chinese_field(fields: &Value, key: &str) -> bool {
    let text = string(&fields[key]);
    (fields["_zh"][key] == true && tagged_chinese(&text)) || chinese_text(&text)
}

pub fn tagged_chinese(text: &str) -> bool {
    text.chars().any(|c| matches!(c, '㐀'..='鿿')) && !foreign_script(text)
}

pub fn first(v: &Value, keys: &[&str]) -> String {
    keys.iter()
        .map(|k| string(&v[*k]))
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}

pub fn valid_id(name: &str, id: &str) -> bool {
    let Some(digits) = (if name == "wikidata" {
        id.strip_prefix('Q')
    } else {
        Some(id)
    }) else {
        return false;
    };
    digits.bytes().all(|b| b.is_ascii_digit()) && digits.parse::<u64>().is_ok_and(|n| n > 0)
}

pub fn valid_person(id: &str) -> bool {
    !id.starts_with('0') && valid_id("tmdb", id)
}

pub fn valid_artwork(size: &str, name: &str) -> bool {
    matches!(size, "w342" | "w500" | "w780" | "w1280" | "original")
        && name.len() <= 128
        && name.rsplit_once('.').is_some_and(|(stem, ext)| {
            matches!(ext, "jpg" | "png" | "webp")
                && !stem.is_empty()
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
}

pub fn usable(title: &str) -> bool {
    let compact: String = title.chars().filter(|c| !c.is_whitespace()).collect();
    let lower = compact.to_ascii_lowercase();
    let number = lower
        .strip_prefix("episode")
        .or_else(|| lower.strip_prefix("ep"))
        .or_else(|| {
            lower
                .strip_prefix('第')
                .and_then(|s| s.strip_suffix(['集', '话', '話', '回']))
        })
        .unwrap_or(&lower);
    let numbered = compact.starts_with('第')
        && number.len() < compact.len()
        && number
            .chars()
            .all(|c| "零〇一二三四五六七八九十百千万两".contains(c));
    !numbered
        && !compact.is_empty()
        && !number
            .chars()
            .all(|c| c.is_ascii_digit() || ('０'..='９').contains(&c))
}

// Choose each field independently. A translated title need not have a synopsis.
fn localized(data: &Value, key: &str, lang: &str, original: &str, episode: bool) -> (String, bool) {
    let (language, region) = lang.split_once('-').unwrap_or((lang, ""));
    let accept = |s: &String| !s.is_empty() && (!episode || key != "name" || usable(s));
    let translation = |code: &str, country: Option<&str>| {
        data["translations"]["translations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| {
                !code.is_empty()
                    && row["iso_639_1"] == code
                    && country.is_none_or(|r| row["iso_3166_1"] == r)
            })
            .map(|row| string(&row["data"][key]))
            .find(|s| accept(s) && (code != "zh" || !foreign_script(s)))
    };
    if let Some(text) = translation(language, Some(region)).or_else(|| translation(language, None))
    {
        // A locale row can repeat the original English title or description.
        let translated = language == "zh" && tagged_chinese(&text);
        return (text, translated);
    }
    // Some locale responses contain English even when Japanese is available.
    // Check the untagged Chinese value before trying the original language.
    if language == "zh" && episode {
        let direct = string(&data[key]);
        if accept(&direct) && chinese_text(&direct) {
            return (direct, true);
        }
        if let Some(text) = translation("ja", None) {
            return (text, false);
        }
    }
    let text = Some(string(&data[key]))
        .filter(accept)
        .or_else(|| translation(original, None))
        .or_else(|| translation("en", None))
        .unwrap_or_default();
    (text, false)
}

pub fn tmdb_work(v: &Value, fields: &mut Value, language: &str, movie: bool) {
    let original = string(&v["original_language"]);
    for (key, field) in [
        (if movie { "title" } else { "name" }, "title"),
        ("overview", "summary"),
    ] {
        let (text, translated) = localized(v, key, language, &original, false);
        if translated {
            fields["_zh"][field] = json!(true);
        }
        if !text.is_empty() {
            fields[field] = json!(text);
        }
    }
    let mut aliases = Vec::new();
    let titles = &v["alternative_titles"][if movie { "titles" } else { "results" }];
    for row in titles.as_array().into_iter().flatten() {
        let title = string(&row["title"]);
        if !title.is_empty()
            && title.len() <= 256
            && fields["title"] != title
            && fields["original"] != title
            && !aliases.contains(&title)
        {
            aliases.push(title);
            if aliases.len() == 16 {
                break;
            }
        }
    }
    fields["aliases"] = json!(aliases.join("、"));
}

pub fn tmdb_episode(ep: &Value, fields: &mut Value, language: &str) {
    let original = string(&fields["language"]);
    for (key, field) in [("name", "episodeTitle"), ("overview", "episodeSummary")] {
        let (text, translated) = localized(ep, key, language, &original, true);
        fields[field] = json!(text);
        fields["_zh"][field] = json!(translated);
    }
}

pub fn number(ep: &Value, special: bool) -> Option<u64> {
    let n = ep["ep"]
        .as_f64()
        .filter(|n| !special && *n > 0.)
        .or_else(|| ep["sort"].as_f64())?;
    (n.fract() == 0. && (1.0..=65535.0).contains(&n)).then_some(n as u64)
}

pub fn verified(fields: &Value, ep: &Value, season: u32) -> bool {
    let air = string(&fields["episodeAirDate"]);
    let other = string(&ep["airdate"]);
    if !air.is_empty() && !other.is_empty() {
        return air == other && NaiveDate::parse_from_str(&air, "%Y-%m-%d").is_ok();
    }
    let title = string(&fields["episodeTitle"]);
    season == 1
        && usable(&title)
        && ["name", "name_cn"]
            .iter()
            .any(|key| string(&ep[key]) == title)
}

pub fn normalized_title(title: &str) -> String {
    // The scanner already uses NFKC for filenames. Apply the same transform to
    // provider labels while retaining punctuation, numbers and year checks.
    title
        .nfkc()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

// A season response can replace an episode lookup only when it identifies a
// single regular episode. Leave translation fallback to the detail endpoint.
pub fn listed_episode(
    data: &Value,
    tmdb: bool,
    id: &str,
    season: u32,
    episode: u32,
) -> Option<Value> {
    let (rows, s, e, date) = if tmdb {
        if data["season_number"] != season {
            return None;
        }
        (
            &data["episodes"],
            "season_number",
            "episode_number",
            "air_date",
        )
    } else {
        (data, "season", "number", "airdate")
    };
    let mut matches = rows
        .as_array()?
        .iter()
        .filter(|row| row[s] == season && row[e] == episode);
    let row = matches.next()?;
    if matches.next().is_some() || string(&row["name"]).is_empty() {
        return None;
    }
    NaiveDate::parse_from_str(row[date].as_str()?, "%Y-%m-%d").ok()?;
    if tmdb
        && (string(&row["show_id"]) != id
            || !row["name"]
                .as_str()
                .is_some_and(|name| usable(name) && chinese_text(name))
            || !chinese_text(row["overview"].as_str()?)
            || !row["still_path"].as_str()?.starts_with('/'))
    {
        return None;
    }
    Some(row.clone())
}

pub fn complete_subject<'a>(subject: &'a Value, id: &str) -> Option<Vec<&'a Value>> {
    let count = subject["eps_count"].as_u64()?;
    if string(&subject["id"]) != id || subject["type"] != 2 || count == 0 {
        return None;
    }
    let rows: Vec<_> = subject["eps"]
        .as_array()?
        .iter()
        .filter(|ep| ep["type"] == 0)
        .collect();
    let mut seen = HashSet::new();
    (rows.len() as u64 == count
        && rows.iter().enumerate().all(|(i, ep)| {
            let episode = string(&ep["id"]);
            number(ep, false) == Some(i as u64 + 1)
                && ep.get("subject_id").is_none_or(|v| string(v) == id)
                && valid_id("bangumi", &episode)
                && seen.insert(episode)
        }))
    .then_some(rows)
}

pub fn anibt_series(data: &Value, id: &str) -> Option<Value> {
    if data["ok"] != true {
        return None;
    }
    let mut matches = data["data"]["byWeekday"]
        .as_array()?
        .iter()
        .filter_map(|day| day["animes"].as_array())
        .flatten()
        .filter(|row| string(&row["bgmId"]) == id && row["kind"] == "TV");
    let row = matches.next()?;
    let title = first(&row["title"], &["chinese", "primary", "japanese"]);
    if matches.next().is_some() || title.is_empty() {
        return None;
    }
    let poster = row["cover"]
        .as_str()
        .filter(|s| s.starts_with("https://r2.anibt.net/anime_covers/"))
        .unwrap_or_default();
    Some(
        json!({"title":title,"original":row["title"]["japanese"],"poster":poster,"date":row["premiereDate"],"bangumiId":id,"mediaType":"tv","_anibt":row["animeId"]}),
    )
}

pub fn public_provider(s: &str) -> bool {
    matches!(s, "local" | "tmdb" | "bangumi" | "tvmaze" | "wikidata")
}
pub enum Profile {
    Person,
    Character,
}
impl Profile {
    pub fn source(&self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Person => ("tmdb", "zh-CN", "person"),
            Self::Character => ("bangumi", "zh-CN", "character"),
        }
    }
}
pub fn series_search(category: &str, provider: &str) -> bool {
    category == "series" && provider != "av"
}

pub fn readiness(v: &mut Value) {
    let series = v["kind"] == "series";
    let mut labels = serde_json::Map::new();
    let mut stale = false;
    for (key, column) in [
        ("title", "meta_title"),
        ("summary", "meta_summary"),
        ("country", "meta_country"),
        ("language", "meta_language"),
        ("genres", "meta_genres"),
        ("status", "meta_status"),
        ("seasonTitle", "meta_season_title"),
        ("episodeTitle", "meta_episode_title"),
        ("episodeSummary", "meta_episode_summary"),
    ] {
        if !series && matches!(key, "seasonTitle" | "episodeTitle" | "episodeSummary") {
            continue;
        }
        if let Some(text) = v[column].as_str().filter(|s| !s.trim().is_empty()) {
            labels.insert(
                key.into(),
                Value::String(text.trim().chars().take(512).collect()),
            );
            stale |= v["other_fields"].as_array().is_some_and(|keys| {
                keys.iter()
                    .enumerate()
                    .any(|(i, k)| k == key && v["other_texts"][i] == text)
            });
        }
    }
    let scrape = if let Some(hold) = v["refresh_hold"].as_str() {
        hold
    } else if v["refresh_failures"].as_i64().unwrap_or_default() > 0 {
        "failed"
    } else if v["claimed"] == true {
        "running"
    } else if v["note"] == translation::PENDING {
        "translation"
    } else if matches!(
        v["note"].as_str(),
        Some("已采集，分集资料待自动复查" | "已采集，分集资料待补全")
    ) {
        "episode"
    } else if v["force_refresh"] == true || v["due"] == true || v["fresh"] != true {
        "queued"
    } else if v["note"] != "已采集"
        || string(&v["external_id"]).is_empty()
        || matches!(v["provider"].as_str(), Some("" | "local"))
    {
        "unconfirmed"
    } else if !labels.contains_key("title") || !labels.contains_key("summary") {
        "missing"
    } else if series
        && (!labels.contains_key("episodeTitle") || !labels.contains_key("episodeSummary"))
    {
        "episode"
    } else if stale {
        "translation"
    } else {
        "done"
    };
    v["scrape"] = json!(scrape);
    v["labels"] = Value::Object(labels);
}

#[derive(Deserialize)]
pub struct OwnedCredit {
    media_type: Option<String>,
    kind: String,
    external_id: String,
    id: String,
    season: String,
    episode: String,
    unavailable: bool,
    favorite: bool,
}
impl OwnedCredit {
    fn identity(&self) -> (&str, &str) {
        let kind = match self.media_type.as_deref() {
            Some(kind @ ("movie" | "tv")) => kind,
            _ if self.kind == "movie" || (self.kind == "documentary" && self.season.is_empty()) => {
                "movie"
            }
            _ => "tv",
        };
        (kind, &self.external_id)
    }
    fn order(&self) -> (bool, bool, usize, &str, usize, &str, &str) {
        (
            self.unavailable,
            !self.favorite,
            self.season.len(),
            &self.season,
            self.episode.len(),
            &self.episode,
            &self.id,
        )
    }
}

/// Film and TV IDs occupy independent namespaces. A favorite may apply to
/// another copy even when the best playable version is not itself a favorite.
pub fn link_credits(works: &mut [Value], rows: &[OwnedCredit]) {
    let mut owned = HashMap::new();
    for row in rows {
        let (best, favorite) = owned.entry(row.identity()).or_insert((row, false));
        if row.order() < best.order() {
            *best = row;
        }
        *favorite |= row.favorite;
    }
    for work in works {
        let key = (
            work["kind"].as_str().unwrap_or_default(),
            work["id"].as_str().unwrap_or_default(),
        );
        if let Some((item, favorite)) = owned.get(&key).map(|(item, f)| (json!(item.id), *f)) {
            work["itemId"] = item;
            work["favorite"] = json!(favorite);
        }
    }
}
