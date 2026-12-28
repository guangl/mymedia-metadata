// Adapted for MyMedia from guangl/collect-metadata 4552833 (Apache-2.0).
use super::{asset_url, entries};
use crate::providers::media::bangumi;
use reqwest::Url;
use serde_json::Value;

type Portrait = (&'static str, Url, String);

pub(super) fn portraits(source: &Value) -> Vec<Portrait> {
    let data = &source["data"];
    let mut result = Vec::new();
    match source["provider"].as_str() {
        Some("TMDB") => tmdb(data, &mut result),
        Some("TVmaze") => tvmaze(data, &mut result),
        Some("Bangumi") => bangumi(data, &mut result),
        _ => {}
    }
    result
}

fn voice_character(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        let text = text.to_ascii_lowercase();
        text.contains("(voice)")
            || text.contains("(voice:")
            || text.contains("配音")
            || text.contains("声优")
    })
}

fn crew_role(value: &str) -> &'static str {
    let job = value.to_ascii_lowercase();
    if matches!(
        job.as_str(),
        "director"
            | "series director"
            | "co-director"
            | "animation director"
            | "chief animation director"
            | "导演"
            | "监督"
    ) {
        "director"
    } else if matches!(
        job.as_str(),
        "writer"
            | "screenplay"
            | "teleplay"
            | "screenwriter"
            | "series composition"
            | "story"
            | "脚本"
            | "编剧"
            | "系列构成"
    ) {
        "writer"
    } else {
        "crew"
    }
}

fn tmdb_image(value: &Value) -> Option<Url> {
    let name = value.as_str()?.strip_prefix('/')?;
    if matches!(name, "" | "." | "..")
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
    {
        return None;
    }
    asset_url(&format!("https://image.tmdb.org/t/p/w185/{name}"))
}

fn tmdb(data: &Value, result: &mut Vec<Portrait>) {
    let animated = entries(&data["genres"]).any(|genre| genre["id"] == 16);
    let credits = if data["aggregate_credits"].is_object() {
        &data["aggregate_credits"]
    } else {
        &data["credits"]
    };
    for credit in entries(&credits["cast"]) {
        if let (Some(url), Some(name)) =
            (tmdb_image(&credit["profile_path"]), credit["name"].as_str())
        {
            let voice = animated
                || voice_character(&credit["character"])
                || entries(&credit["roles"]).any(|role| voice_character(&role["character"]));
            result.push((if voice { "voice" } else { "actor" }, url, name.to_owned()));
        }
    }
    for credit in entries(&credits["crew"]) {
        if let (Some(url), Some(name)) =
            (tmdb_image(&credit["profile_path"]), credit["name"].as_str())
        {
            let jobs = std::iter::once(&credit["job"])
                .chain(entries(&credit["jobs"]).map(|job| &job["job"]));
            for role in jobs.filter_map(Value::as_str).map(crew_role) {
                result.push((role, url.clone(), name.to_owned()));
            }
        }
    }
}

fn tvmaze(data: &Value, result: &mut Vec<Portrait>) {
    let embedded = &data["_embedded"];
    let image = |person: &Value| {
        person["image"]["original"]
            .as_str()
            .or_else(|| person["image"]["medium"].as_str())
            .and_then(asset_url)
    };
    for credit in entries(&embedded["cast"]) {
        let person = &credit["person"];
        if let (Some(url), Some(name)) = (image(person), person["name"].as_str()) {
            let role = if credit["voice"] == true {
                "voice"
            } else {
                "actor"
            };
            result.push((role, url, name.to_owned()));
        }
    }
    for credit in entries(&embedded["crew"]) {
        let person = &credit["person"];
        if let (Some(url), Some(name), Some(job)) = (
            image(person),
            person["name"].as_str(),
            credit["type"].as_str(),
        ) {
            result.push((crew_role(job), url, name.to_owned()));
        }
    }
}

fn bangumi(data: &Value, result: &mut Vec<Portrait>) {
    let image = |person: &Value| {
        [&person["images"]["large"], &person["images"]["medium"]]
            .into_iter()
            .filter_map(Value::as_str)
            .filter_map(asset_url)
            .find(|url| url.host_str() == Some("lain.bgm.tv"))
    };
    let actor_role = if data["subject"]["type"] == 2 {
        "voice"
    } else {
        "actor"
    };
    for actor in entries(&data["characters"]).flat_map(|character| entries(&character["actors"])) {
        if let (Some(url), Some(name)) = (image(actor), actor["name"].as_str()) {
            result.push((actor_role, url, name.to_owned()));
        }
    }
    for person in entries(&data["persons"]).filter(|person| person["type"] == 1) {
        if let (Some(url), Some(name), Some(job)) = (
            image(person),
            person["name"].as_str(),
            person["relation"].as_str(),
        ) {
            let role = if actor_role == "actor" && bangumi::is_cast(job) {
                "actor"
            } else {
                crew_role(job)
            };
            result.push((role, url, name.to_owned()));
        }
    }
}
