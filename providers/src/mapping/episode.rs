//! Parse source-specific episode identities and merge reviewed Bangumi metadata.
use crate::{
    fields::{chinese_field, chinese_text, string},
    providers::japanese,
};
use chrono::NaiveDate;
use serde_json::{Value, json};

#[cfg(test)]
#[path = "../../../tests/unit/providers/mapping/episode/tests.rs"]
mod tests;

pub struct Coordinates {
    pub season: i32,
    pub episode: i32,
    pub air: NaiveDate,
}

pub fn reviewed_target(data: &Value, tmdb: u32) -> Option<&Value> {
    let target = &data["targets"][0];
    if data["targets"].as_array().is_none_or(|a| a.len() != 1)
        || target["type"] != "tv"
        || target["id"] != tmdb
        || (!data["verified"].is_null() && data["verified"] != *target)
    {
        return None;
    }
    Some(target)
}

pub fn sidecar(xml: &str) -> Option<u32> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let root = doc.root_element();
    if !root.has_tag_name("episodedetails") {
        return None;
    }
    let mut ids = root
        .children()
        .filter(|n| n.has_tag_name("uniqueid") && n.attribute("type") == Some("tvdb"));
    let id = ids.next()?.text()?.trim().parse().ok()?;
    (id > 0 && ids.next().is_none()).then_some(id)
}

/// A missing match is recoverable. Ambiguous or malformed matches must stop remapping.
pub fn discover(found: &Value, show: i32) -> Result<Option<Coordinates>, &'static str> {
    let conflict = || "分集映射冲突，请核对 TVDB 与 TMDB 编号";
    let ep = match found["tv_episode_results"].as_array().map(Vec::as_slice) {
        Some([ep]) => ep,
        Some([]) => return Ok(None),
        _ => return Err(conflict()),
    };
    if ep["show_id"] != show {
        return Err(conflict());
    }
    let s = string(&ep["season_number"])
        .parse::<i32>()
        .map_err(|_| conflict())?;
    let e = string(&ep["episode_number"])
        .parse::<i32>()
        .map_err(|_| conflict())?;
    if s < 0 || e <= 0 {
        return Err(conflict());
    }

    Ok(Some(Coordinates {
        season: s,
        episode: e,
        air: string(&ep["air_date"]).parse().map_err(|_| conflict())?,
    }))
}

pub fn matches_reviewed_date(episode: &Value, reviewed: Option<NaiveDate>) -> bool {
    reviewed.is_none_or(|day| string(&episode["airdate"]) == day.to_string())
}

pub fn apply_to_subject(primary: &mut Value, fields: &mut Value) {
    for key in [
        "episodeTitle",
        "episodeSummary",
        "episodeAirDate",
        "still",
        "bangumiId",
    ] {
        primary[key] = fields[key].take();
    }
}

pub fn enrich(fields: &mut Value, ep: &Value, subject: u32, language: &str) {
    if language.starts_with("zh") {
        for (field, cn, original) in [
            ("episodeTitle", "name_cn", "name"),
            ("episodeSummary", "desc", "desc"),
        ] {
            if chinese_field(fields, field) {
                continue;
            }
            let chinese = string(&ep[cn]);
            let fallback = string(&ep[original]);
            let current = string(&fields[field]);
            if chinese_text(&chinese) {
                fields[field] = json!(chinese);
                fields["_zh"][field] = json!(true);
            } else if !fallback.is_empty()
                && (current.is_empty() || (!japanese(&current) && japanese(&fallback)))
            {
                // Preserve the source's original name, including an official
                // ordinal such as 第13話 when no descriptive title exists.
                fields[field] = json!(fallback);
                fields["_zh"][field] = json!(false);
            }
        }
    }
    fields["bangumiId"] = json!(subject.to_string());
}
