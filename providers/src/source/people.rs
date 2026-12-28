//! TMDB people and Bangumi characters share a single RPC operation.
//! Only the service fetches provider images. Storage belongs to the caller.
use super::{Action, HTTP, Result, Source, fail, fetch, fetch_bytes};
use crate::{
    fields::{first, string, valid_person},
    source::detail::tmdb_image,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Profiles {
    People(String),
    Person(String),
    Characters(String),
    Character(String),
    Cast(String),
}

// Keep the profile usable when a photo would push ResolveResponse past the
// 8 MiB read limit. Reserve space for the field name and Protobuf framing.
pub(super) fn with_portrait(mut profile: Value, photo: Option<String>) -> Value {
    if let Some(encoded) = photo
        && encoded.len() + profile.to_string().len() + 64 <= 8 * 1024 * 1024
    {
        profile["portraitBase64"] = Value::String(encoded);
    }
    profile
}

fn valid_query(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 300 && !name.contains(char::is_control)
}

impl Source {
    pub async fn people(&self, name: &str) -> Result<Value> {
        self.request_profile(Profiles::People(name.to_owned()))
            .await
    }

    pub async fn person(&self, id: &str) -> Result<Value> {
        self.request_profile(Profiles::Person(id.to_owned())).await
    }

    pub async fn characters(&self, name: &str) -> Result<Value> {
        self.request_profile(Profiles::Characters(name.to_owned()))
            .await
    }

    pub async fn character(&self, id: &str) -> Result<Value> {
        self.request_profile(Profiles::Character(id.to_owned()))
            .await
    }

    pub async fn cast(&self, id: &str) -> Result<Value> {
        self.request_profile(Profiles::Cast(id.to_owned())).await
    }

    async fn request_profile(&self, op: Profiles) -> Result<Value> {
        if let Some(result) = self.remote(Action::Profiles(op.clone())).await {
            return result;
        }
        self.profiles(op).await
    }

    pub(super) async fn profiles(&self, op: Profiles) -> Result<Value> {
        match (self.name.as_str(), op) {
            ("tmdb", Profiles::People(name)) if valid_query(&name) => {
                self.search_people(name.trim()).await
            }
            ("tmdb", Profiles::Person(id)) if valid_person(&id) => self.fetch_person(&id).await,
            ("bangumi", Profiles::Characters(name)) if valid_query(&name) => {
                self.search_characters(name.trim()).await
            }
            ("bangumi", Profiles::Character(id)) if valid_person(&id) => {
                self.fetch_character(&id).await
            }
            ("bangumi", Profiles::Cast(id)) if valid_person(&id) => self.fetch_cast(&id).await,
            _ => Err(fail()),
        }
    }

    async fn search_people(&self, name: &str) -> Result<Value> {
        let data = fetch(self.get("/search/person").query(&[("query", name)])).await?;
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for row in data["results"].as_array().ok_or_else(fail)?.iter().take(20) {
            let id = string(&row["id"]);
            let name = first(row, &["name", "original_name"]);
            if !valid_person(&id) || name.is_empty() || !seen.insert(id.clone()) {
                continue;
            }
            let known = row["known_for"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|w| first(w, &["title", "name", "original_title", "original_name"]))
                .filter(|t| !t.is_empty())
                .take(4)
                .collect::<Vec<_>>()
                .join("、");
            rows.push(json!({
                "id": id, "name": name, "original": string(&row["original_name"]),
                "knownFor": known, "photo": ""
            }));
        }
        Ok(Value::Array(rows))
    }

    async fn portrait(&self, path: &Value) -> Option<String> {
        Self::fetch_portrait(self.portrait_url(path)?).await
    }

    fn portrait_url(&self, path: &Value) -> Option<String> {
        let file = path.as_str()?.strip_prefix('/')?;
        if file.len() > 128
            || !file.ends_with(".jpg")
            || !file
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return None;
        }
        let mut url = tmdb_image(path);
        if cfg!(debug_assertions) && self.base.starts_with("http://127.0.0.1:") {
            url = format!("{}/photo/{file}", self.base);
        }
        Some(url)
    }

    pub(super) async fn fetch_portrait(url: String) -> Option<String> {
        let bytes = fetch_bytes(HTTP.get(url)).await.ok()?;
        Some(STANDARD.encode(bytes))
    }

    async fn fetch_person(&self, id: &str) -> Result<Value> {
        let row =
            fetch(self.get(&format!("/person/{id}?append_to_response=combined_credits"))).await?;
        let name = first(&row, &["name", "original_name"]);
        if string(&row["id"]) != id || name.is_empty() {
            return Err(fail());
        }
        let works = credits(&row)?;
        let aliases = row["also_known_as"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        let photo = self.portrait(&row["profile_path"]).await;
        let profile = json!({
            "id": id, "name": name, "original": string(&row["original_name"]),
            "aliases": aliases, "birthday": string(&row["birthday"]),
            "birthplace": string(&row["place_of_birth"]), "biography": string(&row["biography"]),
            "url": format!("https://www.themoviedb.org/person/{id}"), "works": works
        });
        Ok(with_portrait(profile, photo))
    }
}

fn credits(row: &Value) -> Result<Vec<Value>> {
    let mut works = Vec::new();
    let mut seen = HashSet::new();
    for group in ["cast", "crew"] {
        for work in row["combined_credits"][group].as_array().ok_or_else(fail)? {
            let key = string(&work["id"]);
            let kind = string(&work["media_type"]);
            let title = first(work, &["title", "name", "original_title", "original_name"]);
            if !valid_person(&key) || !matches!(kind.as_str(), "movie" | "tv") || title.is_empty() {
                continue;
            }
            let role = match string(&work["job"]).as_str() {
                "" if group == "cast" => "演员".to_owned(),
                "Director" => "导演".to_owned(),
                "Writer" => "编剧".to_owned(),
                "Producer" => "制片人".to_owned(),
                other => other.to_owned(),
            };
            let character = string(&work["character"]);
            if !seen.insert((kind.clone(), key.clone(), role.clone(), character.clone())) {
                continue;
            }
            let year = first(work, &["release_date", "first_air_date"])
                .chars()
                .take(4)
                .collect::<String>();
            works.push(json!({
                "id": key, "kind": kind, "title": title, "year": year,
                "rating": string(&work["vote_average"]), "role": role,
                "character": character, "itemId": "", "favorite": false
            }));
        }
    }
    Ok(works)
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/source/people/tests.rs"]
pub(super) mod tests;
