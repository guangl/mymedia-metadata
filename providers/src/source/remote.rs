//! Only the fields used for verification cross the process boundary.
use super::{Result, Source, auxiliary::Auxiliary, fail, people::Profiles};
use crate::{
    Catalog,
    mymedia::metadata::v1::{LookupRequest, ResolveRequest},
    providers::media::MediaProvider,
};
use connectrpc::{ConnectError, ErrorCode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::time::Instant;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Action {
    SeasonCast(String, String),
    Staff(String),
    LinkedFields(String, String, String, String, bool),
    Maze(String, String, Option<(String, String)>),
    Tvdb(String, String, Option<(String, String)>),
    Douban(String, String, bool),
    Collect(super::Identify),
    Profiles(Profiles),
    Auxiliary(Auxiliary),
    Search {
        title: String,
        year: String,
        series: bool,
    },
    Identify {
        title: String,
        year: String,
        anime: bool,
    },
    Movie {
        title: String,
        year: String,
    },
    Series {
        title: String,
        year: String,
    },
    Find {
        tvdb: u32,
    },
    Linked {
        subject: u32,
        episode: u32,
        air: String,
        verified_number: Option<u32>,
    },
    Anime {
        id: String,
    },
    Title {
        maze: String,
        fields: Value,
    },
    Supplement {
        id: String,
        season: String,
        episode: String,
        fields: Value,
    },
    Plot {
        fields: Value,
    },
    Episode {
        season: String,
        episode: String,
        fields: Value,
    },
    Chinese {
        maze: String,
        locale: String,
        season: String,
        episode: String,
        fields: Value,
    },
}

pub(super) fn select(fields: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter_map(|k| {
                let value = fields.get(*k)?;
                (!value.is_object() && !value.is_array()).then(|| (k.to_string(), value.clone()))
            })
            .collect(),
    )
}

pub(super) fn episode_fields(fields: &Value) -> Value {
    select(
        fields,
        &[
            "title",
            "date",
            "wikidata",
            "imdb",
            "episodeTitle",
            "episodeAirDate",
            "_tvmazeEpisode",
            "episodeSummary",
            "summary",
        ],
    )
}

pub(super) fn merge(fields: &mut Value, patch: &Value, keys: &[&str]) {
    for key in keys {
        if let Some(v) = patch.get(*key) {
            fields[*key] = v.clone();
        }
    }
}

fn invalid_record(_: serde_json::Error) -> ConnectError {
    fail()
}

impl Source {
    // Library UUIDs stay in the host. Scope shared work and episode reads to
    // an opaque, endpoint-specific partition that survives host restarts.
    pub(super) fn partition(&self) -> String {
        match (&self.endpoint, &self.batch) {
            (Ok(Some(endpoint)), Some((library, _))) => {
                crate::reuse::digest(&[&endpoint.scope(), library.as_bytes()])
                    .to_hex()
                    .to_string()
            }
            _ => String::new(),
        }
    }
    pub(super) fn force(&self) -> bool {
        self.refresh == Some(true)
    }

    pub(super) async fn remote<T: DeserializeOwned>(&self, action: Action) -> Option<Result<T>> {
        let endpoint = match &self.endpoint {
            Ok(None) => return None,
            Err(e) => return Some(Err(e.clone())),
            Ok(Some(endpoint)) => endpoint,
        };
        let req = ResolveRequest {
            provider: self.name.clone(),
            kind: self.kind.clone(),
            language: self.lang.clone(),
            batch: self.batch.is_some(),
            refresh: self.force(),
            cache_scope: self.partition(),
            action_json: serde_json::to_string(&action).expect("source operation"),
            ..Default::default()
        };
        Some(
            self.shared(endpoint.resolve(&req))
                .await
                .and_then(|v| T::deserialize(v.as_ref()).map_err(invalid_record)),
        )
    }

    async fn execute(&self, action: Action) -> Result<Value> {
        match action {
            Action::SeasonCast(id, season) => Ok(json!(self.season_cast(&id, &season).await)),
            Action::Staff(id) => Ok(json!(self.subject_staff(&id).await)),
            Action::LinkedFields(w, p, id, i, m) => {
                Ok(json!(self.linked_fields(&w, &p, &id, &i, m).await))
            }
            Action::Maze(i, id, c) => Ok(json!(
                self.by_imdb(&i, &id, c.as_ref().map(|(s, e)| (s.as_str(), e.as_str())))
                    .await
            )),
            Action::Tvdb(id, i, c) => Ok(json!(
                super::supplement::tvdb(
                    &id,
                    &i,
                    &self.lang,
                    c.as_ref().map(|(s, e)| (s.as_str(), e.as_str()))
                )
                .await
            )),
            Action::Douban(id, i, m) => Ok(json!(super::supplement::douban(&id, &i, m).await)),
            Action::Collect(query) => Ok(json!(self.identify(query).await?)),
            Action::Profiles(op) => self.profiles(op).await,
            Action::Auxiliary(op) => self.auxiliary(op).await,
            Action::Search {
                title,
                year,
                series,
            } => Ok(json!(self.search(&title, &year, series).await?)),
            Action::Identify { title, year, anime } => {
                let mut hits = Vec::new();
                let id = self.resolve("", &title, &year, anime, &mut hits).await?;
                Ok(json!((id, hits)))
            }
            Action::Movie { title, year } => Ok(json!(self.wikidata_movie(&title, &year).await?)),
            Action::Series { title, year } => {
                Ok(json!(self.localized_series(&title, &year).await?))
            }
            Action::Find { tvdb } => self.find_episode(tvdb).await,
            Action::Linked {
                subject,
                episode,
                air,
                verified_number,
            } => {
                self.linked_episode(
                    subject,
                    episode,
                    air.parse().map_err(|_| fail())?,
                    verified_number,
                )
                .await
            }
            Action::Anime { id } => Ok(json!(self.anibt(&id).await)),
            Action::Title { maze, fields } => Ok(json!(self.series_title(&maze, &fields).await)),
            Action::Supplement {
                id,
                season,
                episode,
                mut fields,
            } => {
                self.supplement(&id, &season, &episode, &mut fields).await?;
                Ok(fields)
            }
            Action::Plot { mut fields } => Ok(json!(
                self.supplement_movie_summary(&mut fields)
                    .await
                    .map(|_| fields)
            )),
            Action::Episode {
                season,
                episode,
                mut fields,
            } => Ok(json!(
                self.supplement_episode_summary(&mut fields, &season, &episode)
                    .await
                    .map(|_| fields)
            )),
            Action::Chinese {
                maze,
                locale,
                season,
                episode,
                mut fields,
            } => {
                let wiki = Self::series_wikidata(&locale);
                Ok(json!(
                    self.supplement_chinese_episode(&wiki, &maze, &mut fields, &season, &episode)
                        .await
                        .map(|_| fields)
                ))
            }
        }
    }
}

impl Catalog {
    pub async fn lookup(&self, request: LookupRequest) -> Result<Value> {
        #[cfg(any(test, feature = "models"))]
        if let Some(data) = &request.evidence_json {
            return self.lookup_fields(data, &request).await;
        }
        let source = self.client_for(
            &request.provider,
            &request.language,
            if request.movie { "movie" } else { "tv" },
            request.batch,
            request.refresh,
            request.cache_scope,
        )?;
        source
            .detail(
                &request.id,
                &request.season.map(|s| s.to_string()).unwrap_or_default(),
                &request.episode.map(|n| n.to_string()).unwrap_or_default(),
                &request.group,
            )
            .await
            .map_err(service_error)
    }

    pub async fn resolve(&self, request: ResolveRequest) -> Result<Value> {
        #[cfg(any(test, feature = "models"))]
        if let Some(data) = &request.candidates_json {
            return self.resolve_candidates(data, &request).await;
        }
        let invalid = || ConnectError::invalid_argument("无效的来源查询");
        let source = self.client_for(
            &request.provider,
            &request.language,
            &request.kind,
            request.batch,
            request.refresh,
            request.cache_scope,
        )?;
        let action: Action = serde_json::from_str(&request.action_json).map_err(|_| invalid())?;
        match &action {
            Action::Title { fields, .. }
            | Action::Plot { fields }
            | Action::Episode { fields, .. }
            | Action::Chinese { fields, .. }
            | Action::Supplement { fields, .. }
                if !fields.is_object() =>
            {
                return Err(invalid());
            }
            _ => {}
        }
        source.execute(action).await.map_err(service_error)
    }
    fn client_for(
        &self,
        provider: &str,
        lang: &str,
        kind: &str,
        batch: bool,
        refresh: bool,
        cache_scope: String,
    ) -> Result<Source> {
        let invalid = || ConnectError::invalid_argument("无效的来源查询");
        if lang.is_empty()
            || lang.len() > 35
            || !lang
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || !matches!(kind, "person" | "character" | "movie" | "tv")
        {
            return Err(invalid());
        }
        let mut source = match (provider, lang) {
            ("wikipedia", "en") => Source::wikipedia(),
            ("wikipedia", "zh") => Source::chinese_wikipedia(),
            (name, _) => {
                let provider: MediaProvider =
                    serde_json::from_value(json!(name)).map_err(|_| invalid())?;
                Source::configured(
                    name,
                    lang,
                    kind.into(),
                    provider.base(),
                    self.key(provider).ok_or_else(fail)?.into(),
                )
            }
        };
        if batch {
            if cache_scope.len() > 64 || !cache_scope.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(invalid());
            }
            source.batch = Some((cache_scope, Instant::now()));
            source.refresh = Some(refresh);
        }
        Ok(source)
    }
}

// Preserve refusal and throttling across RPC. Only transient failures may
// trigger a fallback to a different provider.
fn service_error(error: ConnectError) -> ConnectError {
    if error.code != ErrorCode::Unavailable || Source::transient(&error) {
        return error;
    }
    let status = error
        .source_arc()
        .and_then(|e| e.downcast_ref::<reqwest::Error>()?.status())
        .map(|s| s.as_u16());
    match status {
        Some(401) => ConnectError::unauthenticated("来源拒绝授权"),
        Some(403) => ConnectError::permission_denied("来源拒绝访问"),
        Some(429) | None => ConnectError::resource_exhausted("来源要求稍后重试"),
        _ => ConnectError::failed_precondition("来源拒绝请求"),
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/source/remote/tests.rs"]
mod tests;
