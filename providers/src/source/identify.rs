//! Resolve an unbound public title and verify the selected work in one operation.
use super::{Action, Candidate, Result, Source, WIKIDATA};
use crate::fields::valid_id;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identify {
    pub title: String,
    pub year: String,
    pub anime: bool,
    pub season: String,
    pub episode: String,
    pub group: String,
    pub allow_movie_alias: bool,
    pub allow_series_alias: bool,
}

#[derive(Serialize, Deserialize)]
pub enum Identification {
    Work {
        provider: String,
        id: String,
        fields: Value,
    },
    Unresolved(Vec<Candidate>),
}

impl Source {
    pub async fn identify(&self, query: Identify) -> Result<Identification> {
        if let Some(result) = self.remote(Action::Collect(query.clone())).await {
            let identification = result?;
            match &identification {
                Identification::Work {
                    provider,
                    id,
                    fields,
                } => {
                    let alias =
                        self.name == "tmdb" && query.allow_movie_alias && provider == "wikidata";
                    if !(provider == &self.name || alias)
                        || !valid_id(provider, id)
                        || !fields.is_object()
                    {
                        return Err(super::fail());
                    }
                }
                Identification::Unresolved(hits) => {
                    if hits.iter().any(|c| !valid_id(&self.name, &c.external_id)) {
                        return Err(super::fail());
                    }
                }
            }
            return Ok(identification);
        }
        let mut hits = Vec::new();
        let resolved = self
            .resolve("", &query.title, &query.year, query.anime, &mut hits)
            .await;
        let movie = self.name == "tmdb" && query.allow_movie_alias;
        match resolved {
            Ok(Some(id)) => self.identified(id, &query).await,
            Ok(None) if !hits.is_empty() => Ok(Identification::Unresolved(hits)),
            Ok(None) if movie => self.movie_alias(&query).await,
            Ok(None) if self.name == "tvmaze" && query.allow_series_alias => {
                self.series_alias(&query).await
            }
            Ok(None) => Ok(Identification::Unresolved(hits)),
            Err(error) if movie && Self::transient(&error) => {
                match tokio::time::timeout(Duration::from_secs(10), self.movie_alias(&query)).await
                {
                    Ok(Ok(work @ Identification::Work { .. })) => Ok(work),
                    _ => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }

    async fn identified(&self, id: String, query: &Identify) -> Result<Identification> {
        let fields = self
            .detail(&id, &query.season, &query.episode, &query.group)
            .await?;
        Ok(Identification::Work {
            provider: self.name.clone(),
            id,
            fields,
        })
    }

    async fn movie_alias(&self, query: &Identify) -> Result<Identification> {
        let mut wiki = Self::configured(
            "wikidata",
            &self.lang,
            "movie".into(),
            WIKIDATA,
            String::new(),
        );
        wiki.batch = self.batch.clone();
        wiki.responses = self.responses.clone();
        wiki.executor = self.executor.clone();
        wiki.refresh = self.refresh;
        Ok(
            match wiki.wikidata_movie(&query.title, &query.year).await? {
                Some((id, fields)) => Identification::Work {
                    provider: wiki.name,
                    id,
                    fields,
                },
                None => Identification::Unresolved(Vec::new()),
            },
        )
    }

    async fn series_alias(&self, query: &Identify) -> Result<Identification> {
        let Some(work) = self.localized_series(&query.title, &query.year).await? else {
            return Ok(Identification::Unresolved(Vec::new()));
        };
        let id = work.candidate.external_id.clone();
        let mut fields = self
            .detail(&id, &query.season, &query.episode, &query.group)
            .await?;
        work.apply(&mut fields, &self.lang)?;
        Ok(Identification::Work {
            provider: self.name.clone(),
            id,
            fields,
        })
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/source/identify/tests.rs"]
mod tests;
