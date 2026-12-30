//! Search and manual lookup policy shared by all library adapters.
use super::{Outcome, Query, private};
use crate::{
    api::{Backend, Search},
    av::Identifier,
    collect::LookupResponse,
    fields::valid_id,
    folder,
    localization::{DEFAULT, normalize_languages},
    providers::media::{MediaKind, MediaProvider},
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Deserialize)]
pub struct Rating {
    pub value: f64,
    pub count: u64,
}

pub trait Host: Sync {
    fn private_peer(&self) -> Result<Option<crate::api::Endpoint>, String>;
    fn backend(&self) -> Result<Backend, String>;
    fn localize(
        &self,
        lookup: LookupResponse,
        targets: Vec<String>,
    ) -> impl Future<Output = LookupResponse> + Send;
    fn rating(&self, id: &str) -> impl Future<Output = Option<Rating>> + Send;
}

#[derive(Deserialize, Serialize)]
pub struct Request {
    kind: MediaKind,
    query: String,
    #[serde(default)]
    year: Option<u16>,
    #[serde(default)]
    provider: Option<MediaProvider>,
    #[serde(default)]
    external: String,
    #[serde(default)]
    languages: Vec<String>,
    #[serde(default)]
    source_files: Vec<String>,
    #[serde(default)]
    ai: Option<bool>,
}

impl Request {
    pub fn submit(&mut self, configured: bool) -> Result<(), String> {
        self.ai = Some(self.kind != MediaKind::Av && self.ai.unwrap_or(configured));
        self.check(configured)
    }

    pub fn search_options(&mut self, suggest: bool) -> Result<bool, String> {
        if suggest {
            if self.kind == MediaKind::Av
                || self.provider.is_none()
                || self.query.contains(['/', '\\'])
            {
                return Err("请选择影视来源并输入片名".into());
            }
            self.ai = Some(true);
        }
        Ok(self.ai == Some(true))
    }

    pub fn check(&mut self, configured: bool) -> Result<(), String> {
        self.languages = normalize_languages(std::mem::take(&mut self.languages))?;
        self.query = self.query.trim().to_owned();
        if self.query.is_empty()
            || self.query.chars().count() > 160
            || self.query.contains('\0')
            || self.year.is_some_and(|y| !(1000..=9999).contains(&y))
        {
            return Err("请核对作品名称、年份和所选条目".into());
        }
        if self.source_files.len() > 30000
            || self
                .source_files
                .iter()
                .any(|path| path.contains('\0') || path.len() > 4096)
        {
            return Err("文件列表无效".into());
        }
        if self.ai == Some(true) && !configured {
            return Err(String::from("请先在元数据服务配置 AI 地址和模型"));
        }
        if self.kind != MediaKind::Av && self.external.is_empty() {
            let (title, year) = folder::split_search_year(&self.query);
            self.year = self.year.or(year);
            self.query = title.to_owned();
            if let Some((name, id)) = self.query.split_once([':', '：'])
                && let Ok(provider) =
                    serde_json::from_value::<MediaProvider>(json!(name.trim().to_lowercase()))
            {
                self.external = id.trim().to_owned();
                self.provider = Some(provider);
            }
        }
        if self.kind == MediaKind::Av {
            self.query = Identifier::parse(&self.query)?.formatted;
            if self.provider.is_some() || !self.external.is_empty() {
                return Err(String::from("番号按来源优先级采集"));
            }
        } else if !self.external.is_empty()
            && !self
                .provider
                .is_some_and(|p| valid_id(p.code(), &self.external))
        {
            return Err(String::from("来源和外部 ID 不匹配"));
        }
        Ok(())
    }
}

impl Request {
    fn lookup(&self) -> Query<'_> {
        Query {
            kind: self.kind,
            provider: self.provider,
            query: &self.query,
            year: self.year,
            language: self.languages.first().map_or(DEFAULT, String::as_str),
            ai: self.ai == Some(true),
        }
    }

    pub async fn search(&self, backend: &Backend, suggest: bool) -> Result<Value, String> {
        if suggest {
            if !self.external.is_empty() {
                return Err("请直接应用来源 ID".into());
            }
            let (hits, choice) = self.lookup().choose(backend, true).await?;
            return Ok(
                json!({"match":choice.and_then(|i| hits.candidates.get(i)), "notes":hits.notes}),
            );
        }
        let mut hits = backend
            .search(Search {
                kind: self.kind,
                query: self.query.clone(),
                provider: self.provider,
                language: self.lookup().language.to_owned(),
            })
            .await?;
        hits.candidates
            .retain(|hit| self.year.is_none_or(|year| hit.year == Some(year)));
        Ok(json!(hits))
    }

    pub async fn run(self, client: &Client, host: &impl Host) -> Result<Value, String> {
        let mut identity = Value::Null;
        let result = if self.kind == MediaKind::Av {
            match host.private_peer()? {
                Some(peer) => {
                    peer.transfer(crate::transfer::Query::Manual(
                        Identifier::parse(&self.query)?.formatted,
                    ))
                    .await?
                }
                None => private(client, &self.query).await?,
            }
        } else {
            let backend = host.backend()?;
            match self.lookup().collect(&backend, &self.external).await? {
                Outcome::Review(hits) => {
                    return Ok(
                        json!({"status":"review","candidates":hits.candidates,"note":format!("请确认匹配。{}",hits.notes.join(" "))}),
                    );
                }
                Outcome::Ready {
                    provider,
                    id,
                    lookup,
                } => {
                    identity = json!({"provider":provider,"id":id});
                    lookup
                }
            }
        };
        let result = host.localize(result, self.languages).await;
        let note = result.source_notes()?;
        let mut record = result.record;
        if let Some(id) = record["fields"]["imdb_id"].as_str()
            && let Some(r) = host.rating(id).await
            && (1.0..=10.0).contains(&r.value)
            && r.count > 0
        {
            record["fields"]["imdb_rating"] = json!({"value":r.value,"scale":10,"count":r.count});
            record["field_sources"]["imdb_rating"] = json!("IMDb");
        }
        record["identity"] = identity;
        record["source_files"] = json!(self.source_files);
        if record.to_string().len() > 24 * 1024 * 1024 {
            return Err("单条资料超过 24 MiB".into());
        }
        Ok(json!({"status":"done","record":record,"note":note}))
    }
}
