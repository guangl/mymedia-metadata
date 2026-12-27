//! The same typed queries are used in-process and by the read-only HTTP service.
use crate::Catalog;
use crate::collect::LookupResponse;
use crate::providers::media::{MediaKind, MediaProvider, SearchResult};
use reqwest::{Client, Url, redirect::Policy};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::time::Duration;

const UNAVAILABLE: &str = "无法连接元数据服务或服务响应无效";
const MAX: usize = 16 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub kind: MediaKind,
    pub query: String,
    pub provider: Option<MediaProvider>,
    pub language: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Details {
    pub kind: MediaKind,
    pub provider: MediaProvider,
    pub id: String,
    pub language: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Validate {
    pub provider: MediaProvider,
}

#[derive(Serialize, Deserialize)]
pub struct Problem {
    pub error: String,
}

fn check(kind: MediaKind, language: &str) -> Result<(), String> {
    if kind == MediaKind::Av
        || language.is_empty()
        || language.len() > 35
        || !language
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("不支持的媒体类型或语言".into());
    }
    Ok(())
}

pub enum Backend {
    Local(Box<Catalog>),
    Remote(Endpoint),
}

#[derive(Clone)]
pub struct Endpoint {
    url: Url,
    token: String,
    client: Client,
}

fn unavailable(_: reqwest::Error) -> String {
    UNAVAILABLE.into()
}

impl Endpoint {
    pub fn new(address: &str, token: &str) -> Result<Self, String> {
        let mut url = Url::parse(address).map_err(|_| "元数据服务地址无效")?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || token.is_empty()
            || !token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err("请检查元数据服务地址和访问令牌".into());
        }
        // Parsed HTTP(S) URLs are hierarchical and always have a host.
        url.path_segments_mut()
            .expect("HTTP URL")
            .pop_if_empty()
            .push("v1")
            .push("");
        Client::builder()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(65))
            .build()
            .map_err(unavailable)
            .map(|client| Self {
                url,
                token: token.into(),
                client,
            })
    }

    pub fn document(&self, query: &crate::document::Document) -> reqwest::RequestBuilder {
        let action = match query.operation {
            crate::document::Operation::Candidates { .. } => "search/document",
            crate::document::Operation::Work { .. } => "work/document",
        };
        self.client
            .post(self.url.join(action).expect("validated metadata URL"))
            .timeout(Duration::from_secs(8))
            .bearer_auth(&self.token)
            .json(query)
    }

    async fn post<T: DeserializeOwned>(
        &self,
        action: &str,
        query: &impl Serialize,
    ) -> Result<T, String> {
        let response = self
            .client
            .post(self.url.join(action).expect("static metadata action"))
            .bearer_auth(&self.token)
            .json(query)
            .send()
            .await
            .map_err(unavailable)?;
        let bytes = read_body(response).await?;
        serde_json::from_slice(&bytes).map_err(invalid_response)
    }
}

fn invalid_response(_: serde_json::Error) -> String {
    UNAVAILABLE.into()
}

async fn read_body(mut response: reqwest::Response) -> Result<Vec<u8>, String> {
    let status = response.status().as_u16();
    match status {
        200 | 422 => (),
        401 | 403 => return Err("元数据服务拒绝访问，请检查令牌".into()),
        429 => return Err("元数据服务繁忙，请稍后重试".into()),
        _ => return Err(UNAVAILABLE.into()),
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| UNAVAILABLE)? {
        if bytes.len() + chunk.len() > MAX {
            return Err(UNAVAILABLE.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    if status == 422 {
        let problem: Problem = serde_json::from_slice(&bytes).map_err(|_| UNAVAILABLE)?;
        return Err(problem.error);
    }
    Ok(bytes)
}

impl Catalog {
    pub async fn search(&self, q: Search) -> Result<SearchResult, String> {
        check(q.kind, &q.language)?;
        self.gather_candidates(q.kind, &q.query, q.provider, &q.language)
            .await
    }

    pub async fn details(&self, q: Details) -> Result<LookupResponse, String> {
        check(q.kind, &q.language)?;
        self.gather_media(q.kind, q.provider, &q.id, &q.language)
            .await
    }
}

impl Backend {
    pub async fn search(&self, q: Search) -> Result<SearchResult, String> {
        match self {
            Self::Local(c) => c.search(q).await,
            Self::Remote(endpoint) => {
                check(q.kind, &q.language)?;
                endpoint.post("search", &q).await
            }
        }
    }

    pub async fn details(&self, q: Details) -> Result<LookupResponse, String> {
        match self {
            Self::Local(c) => c.details(q).await,
            Self::Remote(endpoint) => {
                check(q.kind, &q.language)?;
                let key = crate::work_key(q.kind, q.provider, &q.id)?;
                let result: LookupResponse = endpoint.post("details", &q).await?;
                let v = &result.record;
                if v["schema_version"] != 2
                    || v["media_type"] != q.kind.code()
                    || v["work_id"] != key
                    || !v["fields"].is_object()
                    || !v["field_sources"].is_object()
                    || !v["sources"].is_array()
                {
                    return Err(UNAVAILABLE.into());
                }
                Ok(result)
            }
        }
    }

    pub async fn validate(&self, q: Validate) -> Result<(), String> {
        match self {
            Self::Local(c) => c.validate(q.provider).await,
            Self::Remote(endpoint) => endpoint.post("validate", &q).await,
        }
    }
}
