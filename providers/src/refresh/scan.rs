//! Match a new file to prior catalogue evidence. The host supplies a stable,
//! ordered candidate set and never has to select a metadata source.
use crate::av::filename::private_code;
use regex::Regex;
use serde_json::{Value, json};
use std::{path::Path, sync::LazyLock};

static TMDB: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\[tmdbid=([0-9]+)\]").unwrap());

pub fn source<'a>(kind: &str, configured: &'a str, path: &str) -> &'a str {
    if kind == "movie"
        && configured == "auto"
        && !path.to_ascii_lowercase().contains("[tmdbid=")
        && private_code(Path::new(path)).is_some()
    {
        "av"
    } else {
        configured
    }
}

pub fn candidates(file: &Value) -> (bool, Option<&str>) {
    let path = file["path"].as_str().unwrap_or_default();
    let lower = path.to_ascii_lowercase();
    let reusable = matches!(
        file["source"].as_str(),
        Some("auto" | "tmdb" | "tvmaze" | "bangumi")
    ) && file["problem"] == ""
        && !lower.contains("[tmdbid=")
        && !lower.contains("[bangumiid=");
    let tag = if file["episode"] != "" {
        TMDB.captures(path)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
    } else {
        None
    };
    (reusable, tag)
}

pub fn remember(file: &Value, rows: &[Value]) -> Value {
    let (reusable, tag) = candidates(file);
    if let Some(tag) = tag {
        let mut names = rows
            .iter()
            .filter(|r| {
                r["episode"] != ""
                    && r["year"] == file["year"]
                    && r["path"]
                        .as_str()
                        .and_then(|p| TMDB.captures(p))
                        .is_some_and(|c| &c[1] == tag)
            })
            .map(|r| &r["series"]);
        if let Some(name) = names.next()
            && names.all(|other| other == name)
        {
            return json!({"series":name});
        }
    }
    if !reusable {
        return Value::Null;
    }
    let year = file["year"].as_str().unwrap_or_default();
    let mut chosen: Option<&Value> = None;
    let mut group: Option<&str> = None;
    for row in rows {
        let provider = &row["provider"];
        if !matches!(provider.as_str(), Some("tmdb" | "tvmaze" | "bangumi"))
            || row["external_id"] == ""
            || (file["source"] != "auto" && file["source"] != *provider)
            || row["held"] == true
            || row["problem"] != ""
            || (row["episode"] != "") != (file["episode"] != "")
            || (!year.is_empty()
                && row["year"] != year
                && !(row["year"] == ""
                    && row["meta_date"]
                        .as_str()
                        .is_some_and(|date| date.starts_with(year))))
            || (*provider == "bangumi" && row["season"] != file["season"])
        {
            continue;
        }
        if let Some(first) = chosen {
            if first["provider"] != *provider || first["external_id"] != row["external_id"] {
                return Value::Null;
            }
        } else {
            chosen = Some(row);
        }
        if row["season"] == file["season"]
            && let Some(g) = row["meta_group_id"].as_str()
        {
            if group.is_some_and(|old| old != g) {
                return Value::Null;
            }
            group = Some(g);
        }
    }
    let Some(hit) = chosen else {
        return Value::Null;
    };
    let mut attrs = json!({"_remember":{"series":hit["series"],"year":hit["year"],"provider":hit["provider"],"id":hit["external_id"]},"_releaseName":file["title"]});
    if let Some(g) = group.filter(|g| !g.is_empty()) {
        attrs["groupId"] = json!(g);
        attrs["_remember"]["group"] = json!(g);
    }
    if hit["provider"] == "tmdb" {
        attrs["_tmdbHint"] = hit["external_id"].clone();
    }
    let year = if hit["year"] == "" {
        &file["year"]
    } else {
        &hit["year"]
    };
    json!({"series":hit["series"],"year":year,"attributes":attrs})
}

/// Validate the submitted episode against the locked item and its unique mapping.
pub fn maintenance(row: &Value, identify: bool, air: &str) -> Option<String> {
    if !matches!(row["kind"].as_str(), Some("anime" | "series"))
        || row["meta_automatic"] != true
        || row["locks"] != 0
        || row["meta_group_id"].as_str().is_some_and(|s| !s.is_empty())
    {
        return None;
    }
    if !identify {
        return Some(String::new());
    }
    let id = row["external_id"]
        .as_str()
        .filter(|s| row["provider"] == "tmdb" && !s.is_empty())
        .or_else(|| {
            TMDB.captures(row["path"].as_str()?)?
                .get(1)
                .map(|m| m.as_str())
        })
        .or_else(|| row["meta_tmdb_hint"].as_str())?;
    if row["target_kind"] != "tv" || row["mapped"] != id {
        return None;
    }
    Some(
        if air.is_empty() {
            row["air"].as_str().unwrap_or_default()
        } else {
            air
        }
        .to_owned(),
    )
}
pub const GUIDE_PROVIDER: &str = "tmdb";

pub fn identification(claimed: &mut Value) {
    if !claimed["identified"].is_null() {
        let targets = if claimed["bangumi_episode"] == 0 {
            serde_json::json!([claimed["verified"]])
        } else {
            claimed["targets"].take()
        };
        claimed["identification"] = serde_json::json!({
            "bangumi":claimed["bangumi"],"bangumi_episode":claimed["bangumi_episode"],
            "air":claimed["air"],"verified":claimed["verified"],"targets":targets
        });
    }
}
pub fn canonical_series(job: &super::Job, id: &str) -> Option<String> {
    (job.provider == "av"
        && !id.is_empty()
        && !job.locked.iter().any(|k| k == "series")
        && job.series.trim_start_matches('@') == id)
        .then(|| id.to_owned())
}

pub fn local_only(kind: &str) -> bool {
    matches!(kind, "music" | "novel" | "comic")
}
pub fn library_source<'a>(
    kind: &str,
    requested: &'a str,
    creating: bool,
) -> Result<&'a str, &'static str> {
    let local = local_only(kind);
    let source = if creating && requested.is_empty() {
        if local { "local" } else { "auto" }
    } else {
        requested
    };
    if local && source != "local" {
        return Err(if creating {
            "音乐、小说和漫画仅支持本地识别"
        } else {
            "此媒体库仅支持本地识别"
        });
    }
    if source != "auto" && !crate::fields::public_provider(source) {
        return Err("来源无效");
    }
    Ok(source)
}

pub struct Reconciliation {
    pub series: Value,
    pub year: Value,
    pub season: Value,
    pub episode: Value,
    pub refresh: bool,
    pub keep_claim: bool,
    pub preserve: bool,
}

/// Resolve the new scan against the locked file and any prior work evidence.
/// A probe backfill is invisible to metadata jobs. An upgrade changes revision
/// but preserves the previous schedule and artwork.
pub fn reconcile(file: &Value, old: &Value, prior: &Value) -> Reconciliation {
    let known = !old["prior_id"].is_null();
    let active = known && old["active"] == true;
    let backfill = active
        && old["prior_fp"] == file["fp"]
        && old["prior_problem"] == file["problem"]
        && (old["probed"] == false || old["prior_problem"] == "");
    let upgrade = active && old["prior_problem"] == "" && old["prior_fp"] == file["upgrade_from"];
    let reclassified = old["prior_fp"]
        .as_str()
        .is_some_and(|fp| fp.ends_with(":kind"));
    let field = |name: &str, fallback: &Value| {
        let locked = old["prior_locked"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == name));
        if known && (!reclassified || locked) {
            old[format!("prior_{name}")].clone()
        } else {
            fallback.clone()
        }
    };
    Reconciliation {
        series: field(
            "series",
            prior
                .get("series")
                .filter(|v| v.is_string())
                .unwrap_or(&file["title"]),
        ),
        year: field(
            "year",
            prior
                .get("year")
                .filter(|v| v.is_string())
                .unwrap_or(&file["year"]),
        ),
        season: field("season", &file["season"]),
        episode: field("episode", &file["episode"]),
        refresh: file["problem"] == "" && !local_only(file["kind"].as_str().unwrap_or_default()),
        keep_claim: backfill,
        preserve: backfill || upgrade,
    }
}
