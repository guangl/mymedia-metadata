//! Public work, credits and episode details share the same source and cache.
use super::{Result, Source, fail};
use crate::document::Operation;
use crate::fields::{first, string, valid_id};
use crate::providers::media::{MediaProvider, tvmaze::plain_summary};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

mod episode;
#[cfg(test)]
#[path = "../../../../tests/unit/providers/source/detail/tests.rs"]
mod tests;
pub(super) mod tmdb;
pub(super) mod wikidata;

pub struct Query {
    pub provider: MediaProvider,
    pub id: String,
    pub language: String,
    pub movie: bool,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub group: String,
    pub batch: bool,
    pub refresh: bool,
    pub cache_scope: String,
}

impl Source {
    fn query(&self, id: &str, season: &str, episode: &str, group: &str) -> Result<Query> {
        let provider = self.provider()?;
        if !valid_id(provider.code(), id) {
            return Err(fail());
        }
        Ok(Query {
            provider,
            id: id.into(),
            language: self.lang.clone(),
            movie: self.kind == "movie",
            season: season.parse().ok(),
            episode: episode.parse().ok(),
            group: group.into(),
            batch: self.batch.is_some(),
            refresh: self.force(),
            cache_scope: self.partition(),
        })
    }

    pub async fn detail(
        &self,
        id: &str,
        season: &str,
        episode: &str,
        group: &str,
    ) -> Result<Value> {
        let query = self.query(id, season, episode, group)?;
        if let Some(remote) = self.endpoint.as_ref().map_err(Clone::clone)? {
            return self
                .shared_checked(remote.lookup(&query), &|v| !string(&v["title"]).is_empty())
                .await
                .map(|v| (*v).clone())
                .map_err(|e| query.episode_error(e));
        }
        query.lookup(self).await
    }

    pub(super) async fn work_response(&self, id: &str) -> Result<Arc<Value>> {
        self.query(id, "", "", "")?.work(self).await
    }
}

pub fn names(v: &Value) -> String {
    rows(v)
        .filter_map(|i| i["name"].as_str().or_else(|| i.as_str()))
        .take(32)
        .collect::<Vec<_>>()
        .join("、")
}

fn rows(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

pub fn tmdb_image(value: &Value) -> String {
    value
        .as_str()
        .filter(|s| s.starts_with('/'))
        .map(|s| format!("https://image.tmdb.org/t/p/w500{s}"))
        .unwrap_or_default()
}

impl Query {
    fn episode_error(&self, error: connectrpc::ConnectError) -> connectrpc::ConnectError {
        match (error.code, self.season, self.episode) {
            (connectrpc::ErrorCode::NotFound, Some(s), Some(e)) => {
                connectrpc::ConnectError::not_found(format!(
                    "未找到 S{s:02}E{e:02}（HTTP 404），请核对分季和集号"
                ))
            }
            _ => error,
        }
    }

    async fn lookup(&self, source: &Source) -> Result<Value> {
        let data = self.work(source).await?;
        let mut fields = self.common(&data);
        match self.provider {
            MediaProvider::Tmdb => self.tmdb(&data, &mut fields),
            MediaProvider::Bangumi => self.bangumi(source, &data, &mut fields).await,
            MediaProvider::Tvmaze => tvmaze(&data, &mut fields),
            MediaProvider::Wikidata => {
                return wikidata::fields(&data["entities"][&self.id], &self.id, &self.language)
                    .ok_or_else(fail);
            }
        }
        if string(&fields["title"]).is_empty() {
            return Err(fail());
        }
        if !self.movie
            && let (Some(s), Some(e)) = (self.season, self.episode)
        {
            self.add_episode(source, &data, &mut fields, s, e).await?;
        }
        Ok(fields)
    }

    async fn work(&self, source: &Source) -> Result<Arc<Value>> {
        let error = match self.fetch_work(source, false).await {
            Err(error) if Source::transient(&error) => error,
            result => return result,
        };
        if self.provider == MediaProvider::Bangumi {
            return Err(error);
        }
        tokio::time::timeout(Duration::from_secs(5), self.fetch_work(source, true))
            .await
            .unwrap_or(Err(error))
    }

    async fn fetch_work(&self, source: &Source, basic: bool) -> Result<Arc<Value>> {
        let request = if basic && self.provider == MediaProvider::Wikidata {
            source.wikidata_entities(&self.id)
        } else {
            source.document(Operation::Work {
                id: self.id.clone(),
                basic,
            })?
        };
        source
            .shared_checked(request, &|data| {
                if basic {
                    self.same_work(data)
                } else {
                    self.consistent(data)
                }
            })
            .await
    }

    pub fn consistent(&self, data: &Value) -> bool {
        let item = if self.provider == MediaProvider::Wikidata {
            &data["entities"][&self.id]
        } else {
            data
        };
        item.is_object()
            && item.get("missing").is_none()
            && item.get("id").is_none_or(|id| string(id) == self.id)
    }

    fn same_work(&self, data: &Value) -> bool {
        if self.provider == MediaProvider::Wikidata {
            return wikidata::identified(data, &self.id);
        }
        let key = if self.provider == MediaProvider::Tmdb && self.movie {
            "title"
        } else {
            "name"
        };
        string(&data["id"]) == self.id && data[key].as_str().is_some_and(|s| !s.trim().is_empty())
    }

    fn common(&self, v: &Value) -> Value {
        let mut fields = json!({
            "title":first(v,&["title","name","label"]),
            "original":first(v,&["original_title","original_name"]),
            "date":first(v,&["release_date","first_air_date","date","premiered"]),
            "summary":first(v,&["overview","summary","description"]),
            "genres":names(&v["genres"]), "status":v["status"],
            "ended":first(v,&["last_air_date","ended"]),
            "mediaType":if self.movie {"movie"} else {"tv"}
        });
        if self.movie
            && string(&v["id"]) == self.id
            && (self.provider != MediaProvider::Bangumi || v["type"] == 2)
        {
            fields["_movieId"] = json!(self.id);
        }
        fields
    }

    async fn bangumi(&self, source: &Source, v: &Value, fields: &mut Value) {
        fields["title"] = json!(self.title(v));
        fields["original"] = json!(string(&v["name"]));
        fields["poster"] = json!(first(&v["images"], &["large", "common", "medium"]));
        fields["rating"] = v["rating"]["score"].clone();
        fields["votes"] = v["rating"]["total"].clone();
        fields["bangumiScore"] = fields["rating"].clone();
        fields["bangumiVotes"] = fields["votes"].clone();
        fields["tags"] = json!(names(&v["tags"]));
        let request = source.get(&format!("/subjects/{}/characters", self.id));
        if let Ok(data) = source.shared_checked(request, &Value::is_array).await {
            let characters = cast(&data);
            fields["characters"] = json!(names(&characters));
            let voices = rows(&characters)
                .flat_map(|c| rows(&c["actors"]))
                .map(|a| string(&a["name"]))
                .take(48)
                .collect::<Vec<_>>();
            fields["voices"] = json!(voices.join("、"));
            fields["_credits"] = characters;
        }
    }

    fn title(&self, v: &Value) -> String {
        if self.language.starts_with("zh") {
            first(v, &["name_cn", "name"])
        } else {
            first(v, &["name", "name_cn"])
        }
    }
}

fn tvmaze(v: &Value, fields: &mut Value) {
    fields["poster"] = json!(first(&v["image"], &["original", "medium"]));
    fields["summary"] = json!(plain_summary(&string(&fields["summary"])));
    fields["rating"] = v["rating"]["average"].clone();
    fields["country"] = v["network"]["country"]["name"].clone();
    fields["language"] = v["language"].clone();
    fields["_tvdb"] = v["externals"]["thetvdb"].clone();
    fields["imdb"] = v["externals"]["imdb"].clone();
    let actors = rows(&v["_embedded"]["cast"])
        .filter_map(|i| i["person"]["name"].as_str())
        .take(32)
        .collect::<Vec<_>>();
    fields["actors"] = json!(actors.join("、"));
}
pub fn identity(row: &Value) -> Option<(String, String)> {
    let id = string(&row["id"]);
    let name = first(row, &["name_cn", "name"]);
    (crate::fields::valid_person(&id) && !name.is_empty()).then_some((id, name))
}

pub fn cast(rows: &Value) -> Value {
    let mut cast = Vec::new();
    for row in rows.as_array().into_iter().flatten().take(32) {
        let Some((id, name)) = identity(row) else {
            continue;
        };
        let actors: Vec<_> = row["actors"]
            .as_array()
            .into_iter()
            .flatten()
            .take(12)
            .filter_map(identity)
            .map(|(id, name)| json!({"id":id,"name":name}))
            .collect();
        cast.push(json!({"id":id,"name":name,"role":string(&row["relation"]),"actors":actors}));
    }
    Value::Array(cast)
}
