//! Provider-side catalogue access. The host may execute a validated request or supply an earlier response.
use crate::api::{Endpoint, configured_provider};
use crate::fields::first;
use crate::fields::{string, valid_id};
use crate::providers::media::tvmaze::plain_summary;
use crate::providers::tmdb_auth;
use crate::source::detail::tmdb_image;
use crate::{
    document::{Document, Operation},
    providers::media::MediaProvider,
};
use connectrpc::ConnectError;
pub use identify::{Identification, Identify};
use remote::Action;
use reqwest::{Client, RequestBuilder, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
pub use shared::Responses;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

mod auxiliary;
mod characters;
mod collection;
mod collector;
pub(crate) mod detail;
mod guide;
mod identify;
mod people;
mod relations;
mod remote;
mod shared;
pub(crate) mod supplement;
mod wikidata;
mod wikipedia;

const WIKIDATA: &str = "https://www.wikidata.org";

static HTTP: LazyLock<Client> = LazyLock::new(|| {
    Client::builder()
        .user_agent("MyMedia/0.1 (home media library)")
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
});
pub static NETWORK: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);

pub type Result<T> = std::result::Result<T, ConnectError>;
pub type Response<'a> = Pin<Box<dyn Future<Output = Result<Value>> + Send + 'a>>;

/// A validated network operation. The host can supply a prior answer or run it once.
/// The provider has no storage API and cannot issue a read or write.
pub struct Fetch<'a> {
    pub key: blake3::Hash,
    pub refresh: bool,
    valid: &'a (dyn Fn(&Value) -> bool + Sync),
    request: Response<'a>,
}

impl<'a> Fetch<'a> {
    pub fn accepts(&self, value: &Value) -> bool {
        !crate::reuse::api_error(value) && (self.valid)(value)
    }

    pub fn run(self) -> Response<'a> {
        self.request
    }
}

pub trait Executor: Send + Sync {
    /// A persistent worker schedules retries after it releases its lease.
    /// An independent reader can instead retry a transient read in this call.
    fn read_retries(&self) -> Option<u8> {
        None
    }
    fn execute<'a>(&'a self, job: Fetch<'a>) -> Response<'a>;
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Candidate {
    pub external_id: String,
    pub title: String,
    pub original: String,
    pub year: String,
    pub summary: String,
    pub poster: String,
    pub media_type: String,
}

#[derive(Clone)]
pub struct Source {
    responses: Responses,
    pub name: String,
    executor: Option<Arc<dyn Executor>>,
    pub refresh: Option<bool>,
    endpoint: Result<Option<Endpoint>>,
    pub batch: Option<(String, Instant)>,
    base: String,
    key: String,
    pub lang: String,
    pub kind: String,
}

fn fail() -> ConnectError {
    ConnectError::failed_precondition("来源资料不完整或与请求不符")
}

async fn fetch(request: RequestBuilder) -> Result<Value> {
    let rpc = request
        .try_clone()
        .and_then(|r| r.build().ok())
        .and_then(|r| {
            r.headers()
                .contains_key("connect-protocol-version")
                .then(|| {
                    r.url()
                        .path()
                        .rsplit('/')
                        .next()
                        .unwrap_or_default()
                        .to_owned()
                })
        });
    let bytes = fetch_bytes(request).await?;
    if let Some(method) = rpc {
        return crate::api::decode_record(&method, &bytes).ok_or_else(fail);
    }
    serde_json::from_slice(&bytes).map_err(|_| ConnectError::data_loss("来源返回的 JSON 无法解析"))
}

fn request_error(error: reqwest::Error) -> ConnectError {
    let result = if error.is_timeout() {
        ConnectError::deadline_exceeded("元数据来源响应超时")
    } else if let Some(status) = error.status() {
        let code = status.as_u16();
        let reason = match code {
            400 => return fail(),
            504 => {
                return ConnectError::deadline_exceeded("元数据来源响应超时")
                    .with_source(error.without_url());
            }
            401 | 403 => "访问被拒绝，请检查凭据或权限",
            404 => return ConnectError::not_found("未找到资料，请核对来源编号（HTTP 404）"),
            429 => "请求过于频繁，请稍后重试",
            500..=599 => "来源服务异常",
            _ => "来源拒绝请求",
        };
        ConnectError::unavailable(format!("{reason}（HTTP {code}）"))
    } else {
        ConnectError::unavailable("无法连接来源或读取响应")
    };
    // Preserve a typed cause for retry decisions without changing the RPC
    // status contract or retaining a URL containing credentials or search text.
    result.with_source(error.without_url())
}

async fn fetch_bytes(request: RequestBuilder) -> Result<Vec<u8>> {
    // HTML and portrait requests also enter here without passing through fetch().
    #[cfg(feature = "peer-only")]
    if !request
        .try_clone()
        .and_then(|req| req.build().ok())
        .is_some_and(|req| {
            req.method() == reqwest::Method::POST
                && req.headers().contains_key("connect-protocol-version")
                && req
                    .url()
                    .path()
                    .contains("/mymedia.metadata.v1.MetadataService/")
        })
    {
        return Err(fail());
    }
    let _permit = NETWORK.acquire().await.map_err(|_| fail())?;
    #[cfg(test)]
    let request = crate::tests::routed(request);
    let response = request.send().await.map_err(request_error)?;
    if (response.status().is_server_error() || response.status() == StatusCode::UNAUTHORIZED)
        && response
            .headers()
            .contains_key(reqwest::header::RETRY_AFTER)
    {
        return Err(ConnectError::unavailable(format!(
            "来源要求稍后重试（HTTP {}）",
            response.status().as_u16()
        )));
    }
    let mut res = response.error_for_status().map_err(request_error)?;
    let mut buf = vec![];
    while let Some(part) = res.chunk().await.map_err(request_error)? {
        if buf.len() + part.len() > 8 * 1024 * 1024 {
            return Err(fail());
        }
        buf.extend_from_slice(&part);
    }
    Ok(buf)
}

impl Source {
    pub fn transient(error: &ConnectError) -> bool {
        error.source_arc().is_some_and(|cause| {
            cause.downcast_ref::<reqwest::Error>().is_some_and(|e| {
                e.is_timeout()
                    || e.is_connect()
                    || e.is_body()
                    || e.is_request()
                    || e.status().is_some_and(|status| status.is_server_error())
            })
        })
    }

    pub async fn find_episode(&self, tvdb: u32) -> Result<Value> {
        if let Some(answer) = self.remote(Action::Find { tvdb }).await {
            return answer;
        }
        if self.name != "tmdb" {
            return Err(fail());
        }
        self.shared(
            self.get(&format!("/find/{tvdb}"))
                .query(&[("external_source", "tvdb_id")]),
        )
        .await
        .map(|v| (*v).clone())
    }

    // Bangumi accepts public episode reads without an account. A stale optional
    // token can make the very same request fail. Give public reads their own
    // cache key and never retry a permission denial or a rate limit this way.
    async fn episode_document(&self, suffix: &str, timeout: Duration) -> Result<Arc<Value>> {
        let path = format!("/episodes{suffix}");
        let started = Instant::now();
        let result = self.shared(self.get(&path).timeout(timeout)).await;
        if self.name == "bangumi"
            && !self.key.is_empty()
            && let Err(error) = &result
            && error.source_arc().is_some_and(|cause| {
                cause
                    .downcast_ref::<reqwest::Error>()
                    .and_then(reqwest::Error::status)
                    == Some(StatusCode::UNAUTHORIZED)
            })
            && let Some(remaining) = timeout.checked_sub(started.elapsed())
        {
            let public = Self {
                key: String::new(),
                ..self.clone()
            };
            return public.shared(public.get(&path).timeout(remaining)).await;
        }
        result
    }

    pub async fn linked_episode(
        &self,
        subject: u32,
        episode: u32,
        air: chrono::NaiveDate,
        verified_number: Option<u32>,
    ) -> Result<Value> {
        if let Some(answer) = self
            .remote(Action::Linked {
                subject,
                episode,
                air: air.to_string(),
                verified_number,
            })
            .await
        {
            return answer;
        }
        if self.name != "bangumi" {
            return Err(fail());
        }
        // Bound the wait even when a previous caller's shared request failed.
        if self.batch.is_some()
            && verified_number.is_none_or(|n| n <= 100)
            && let Ok(Ok(page)) = tokio::time::timeout(
                Duration::from_secs(13),
                self.episode_document(
                    &format!("?subject_id={subject}&type=0&limit=100&offset=0"),
                    Duration::from_secs(12),
                ),
            )
            .await
            && let Some(ep) = listed_link(&page, subject, episode)
            && matches_broadcast(ep, subject, episode, air, verified_number)
        {
            return Ok(ep.clone());
        }
        let ep = self
            .episode_document(&format!("/{episode}"), Duration::from_secs(15))
            .await?;
        if !matches_broadcast(&ep, subject, episode, air, verified_number) {
            return Err(ConnectError::failed_precondition(
                "条目、分集或播出日期与映射不符",
            ));
        }
        Ok((*ep).clone())
    }

    /// Select credentials only for direct lookups. Remote requests use the
    /// configured service's own credentials.
    pub fn managed(name: &str, lang: &str, kind: String, remote: Option<Endpoint>) -> Result<Self> {
        let key = if remote.is_some() {
            String::new()
        } else {
            configured_provider(name)
                .and_then(|p| p.managed_key())
                .unwrap_or_default()
        };
        Self::configured_client(name, lang, kind, key, remote)
    }

    pub fn configured_client(
        name: &str,
        lang: &str,
        kind: String,
        key: String,
        endpoint: Option<Endpoint>,
    ) -> Result<Self> {
        if endpoint.is_none() && name == "tmdb" && key.is_empty() {
            return Err(ConnectError::invalid_argument(
                "请配置 MYMEDIA_TMDB_API_KEY",
            ));
        }
        let mut source = Self::new(name, lang, kind, key)?;
        source.endpoint = Ok(endpoint);
        Ok(source)
    }
    fn new(name: &str, lang: &str, kind: String, key: String) -> Result<Self> {
        let provider: MediaProvider = serde_json::from_value(Value::String(name.into()))
            .map_err(|_| ConnectError::invalid_argument("请选择在线来源"))?;
        Ok(Self::configured(name, lang, kind, provider.base(), key))
    }

    pub fn with_responses(mut self, responses: Responses) -> Self {
        self.responses = responses;
        self
    }

    pub fn with_executor(
        mut self,
        executor: Arc<dyn Executor>,
        endpoint: Result<Option<Endpoint>>,
    ) -> Self {
        self.executor = Some(executor);
        self.refresh = Some(false);
        self.endpoint = endpoint;
        self
    }

    pub fn cache_scope(&self) -> blake3::Hash {
        crate::reuse::digest(&[
            self.name.as_bytes(),
            self.lang.as_bytes(),
            self.kind.as_bytes(),
            self.base.as_bytes(),
            self.key.as_bytes(),
            self.endpoint
                .as_ref()
                .ok()
                .and_then(|v| v.as_ref())
                .map(Endpoint::scope)
                .as_deref()
                .unwrap_or_default(),
        ])
    }
    fn configured(name: &str, lang: &str, kind: String, base: &str, key: String) -> Self {
        let source = Self {
            name: name.into(),
            executor: None,
            responses: Responses::default(),
            refresh: None,
            endpoint: Ok(None),
            batch: None,
            base: base.into(),
            key,
            lang: lang.into(),
            kind,
        };
        // Only debug builds accept a loopback fixture, without production credentials.
        #[cfg(debug_assertions)]
        if let Ok(port) = std::env::var("MYMEDIA_FIXTURE_PORT")
            && let Ok(p) = port.parse::<u16>()
        {
            return Self {
                base: format!("http://127.0.0.1:{p}/{name}"),
                key: String::new(),
                ..source
            };
        }
        source
    }

    fn get(&self, path: &str) -> RequestBuilder {
        let mut req = HTTP.get(format!("{}{path}", self.base));
        if self.name == "tmdb" {
            return tmdb_auth(req.query(&[("language", &self.lang)]), &self.key);
        }
        if !self.key.is_empty() && self.name == "bangumi" {
            req = req.bearer_auth(&self.key)
        }
        req
    }

    fn provider(&self) -> Result<MediaProvider> {
        Ok(match self.name.as_str() {
            "tmdb" => MediaProvider::Tmdb,
            "bangumi" => MediaProvider::Bangumi,
            "tvmaze" => MediaProvider::Tvmaze,
            "wikidata" => MediaProvider::Wikidata,
            _ => return Err(fail()),
        })
    }
    fn document(&self, operation: Operation) -> Result<RequestBuilder> {
        let query = Document {
            provider: self.provider()?,
            operation,
            movie: self.kind == "movie",
            language: self.lang.clone(),
        };
        query.request(&HTTP, &self.base, &self.key).ok_or_else(fail)
    }

    fn candidate(&self, v: &Value) -> Candidate {
        let mut c = Candidate {
            external_id: string(&v["id"]),
            media_type: self.kind.clone(),
            title: first(v, &["title", "name", "label"]),
            original: first(v, &["original_title", "original_name"]),
            summary: first(v, &["overview", "summary", "description"]),
            year: first(v, &["release_date", "first_air_date", "date", "premiered"])
                .chars()
                .take(4)
                .collect(),
            poster: tmdb_image(&v["poster_path"]),
        };
        if self.name == "bangumi" {
            c.original = string(&v["name"]);
            c.title = if self.lang.starts_with("zh") {
                first(v, &["name_cn", "name"])
            } else {
                first(v, &["name", "name_cn"])
            };
            c.poster = first(&v["images"], &["common", "large"]);
        }
        if self.name == "tvmaze" {
            c.poster = string(&v["image"]["medium"]);
            c.summary = plain_summary(&c.summary);
        }
        c
    }

    pub async fn search(&self, title: &str, year: &str, series: bool) -> Result<Vec<Candidate>> {
        if let Some(answer) = self
            .remote(Action::Search {
                title: title.into(),
                year: year.into(),
                series,
            })
            .await
        {
            return answer;
        }
        let mut rows = self.candidates(title, year, false).await?;
        if series
            && self.name == "tvmaze"
            && rows.is_empty()
            && let Some(work) = self.localized_series(title, year).await?
        {
            rows.push(work.candidate);
        }
        Ok(rows)
    }
    async fn candidates(&self, title: &str, year: &str, anime: bool) -> Result<Vec<Candidate>> {
        let req = self.document(Operation::Candidates {
            title: title.into(),
            year: year.into(),
            anime,
        })?;
        let key = match self.name.as_str() {
            "tmdb" => "results",
            "bangumi" => "data",
            "tvmaze" => "",
            _ => "search",
        };
        let v = self.shared(req).await?;
        let list = if key.is_empty() { v.as_ref() } else { &v[key] };
        Ok(list
            .as_array()
            .ok_or_else(fail)?
            .iter()
            // A live-action namesake can have a single episode numbered 1.
            .filter(|i| !anime || self.name != "bangumi" || i["type"] == 2)
            .take(20)
            .map(|i| self.candidate(if self.name == "tvmaze" { &i["show"] } else { i }))
            .filter(|c| {
                valid_id(&self.name, &c.external_id)
                    && (year.is_empty() || c.year.is_empty() || c.year == year)
            })
            .collect())
    }
}

// Streaming and broadcast releases may be a week apart. A date offset on its
// own never establishes identity. Only independently confirmed regular episodes
// with the same ordinal and both matching Bangumi IDs get the wider window.
pub(super) fn listed_link(page: &Value, subject: u32, episode: u32) -> Option<&Value> {
    let mut rows = page["data"]
        .as_array()?
        .iter()
        .filter(|row| row["id"] == episode);
    let row = rows.next()?;
    (rows.next().is_none()
        && row["subject_id"] == subject
        && row["type"] == 0
        && row["name"].is_string()
        && row["name_cn"].is_string()
        && row["desc"].is_string())
    .then_some(row)
}

pub(super) fn matches_broadcast(
    ep: &Value,
    subject: u32,
    episode: u32,
    air: chrono::NaiveDate,
    verified_number: Option<u32>,
) -> bool {
    if ep["subject_id"] != subject || ep["id"] != episode {
        return false;
    }
    let raw = string(&ep["airdate"]);
    let Ok(day) = chrono::NaiveDate::parse_from_str(
        raw.trim_matches(['\u{200b}', '\u{feff}']).trim(),
        "%Y-%m-%d",
    ) else {
        return false;
    };
    let days = (day - air).num_days().abs();
    days <= 1
        || (days <= 8
            && ep["type"] == 0
            && verified_number.is_some_and(|n| n > 0 && ep["sort"].as_f64() == Some(f64::from(n))))
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/source/tests.rs"]
mod tests;
