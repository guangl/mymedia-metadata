use super::{Action, Result, Source, auxiliary::Auxiliary, fail, fetch};
use crate::{
    fields::{first, string, valid_id},
    source::detail::tmdb_image,
};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Serialize, Deserialize)]
pub struct Collection {
    pub title: String,
    pub poster: String,
    pub backdrop: String,
    pub summary: String,
    pub parts: Vec<Value>,
}

impl Source {
    pub fn collection_key(&self, fields: &Value) -> Option<String> {
        let id = string(&fields["_setId"]);
        (self.name == "tmdb" && self.kind == "movie" && valid_id("tmdb", &id)).then_some(id)
    }

    pub async fn collection_data(&self, id: &str, fields: &Value) -> Result<Collection> {
        let movie = string(&fields["_setMovie"]);
        let op = Auxiliary::Collection {
            id: id.into(),
            movie: movie.clone(),
        };
        if let Some(result) = self.remote(Action::Auxiliary(op)).await {
            return result;
        }
        self.fetch_collection(id, &movie).await
    }

    pub(super) async fn fetch_collection(&self, id: &str, movie: &str) -> Result<Collection> {
        if self.name != "tmdb"
            || self.kind != "movie"
            || !valid_id("tmdb", id)
            || !valid_id("tmdb", movie)
        {
            return Err(fail());
        }
        let data = fetch(self.get(&format!("/collection/{id}"))).await?;
        let title = string(&data["name"]);
        if title.is_empty() || string(&data["id"]) != id {
            return Err(fail());
        }
        let mut seen = HashSet::new();
        let mut parts = Vec::new();
        for part in data["parts"].as_array().ok_or_else(fail)? {
            let movie = string(&part["id"]);
            if !valid_id("tmdb", &movie) || !seen.insert(movie.clone()) {
                continue;
            }
            let date = NaiveDate::parse_from_str(&string(&part["release_date"]), "%Y-%m-%d")
                .ok()
                .map(|v| v.to_string())
                .unwrap_or_default();
            parts.push(json!({"key":format!("tmdb:{movie}"),"originalTitle":string(&part["original_title"]),"title":first(part,&["title","original_title"]),"date":date,"poster":tmdb_image(&part["poster_path"])}));
        }
        if !seen.contains(movie) {
            return Err(fail());
        }
        Ok(Collection {
            title,
            poster: tmdb_image(&data["poster_path"]),
            backdrop: tmdb_image(&data["backdrop_path"]),
            summary: string(&data["overview"]),
            parts,
        })
    }
}
