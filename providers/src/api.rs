//! Shared typed queries for embedded lookups and the read-only Connect service.
use crate::Catalog;
use crate::collect::LookupResponse;
use crate::mymedia::metadata::v1::{
    DetailsRequest, DetailsResponse, DocumentRequest, DocumentResponse, LookupRequest,
    LookupResponse as WorkResponse, ResolveRequest, ResolveResponse, SearchRequest, SearchResponse,
    TransferRequest, ValidateRequest, ValidateResponse,
};
use crate::providers::media::{MediaKind, MediaProvider, SearchResult, Tmdb, bangumi::Bangumi};
use buffa::{DecodeError, Message};
use reqwest::{Client, Url, redirect::Policy};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const UNAVAILABLE: &str = "无法连接元数据服务或服务响应无效";
const MAX: usize = 16 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub kind: MediaKind,
    pub query: String,
    pub provider: Option<MediaProvider>,
    pub language: String,
}

impl From<Search> for SearchRequest {
    fn from(q: Search) -> Self {
        Self {
            kind: q.kind.code().into(),
            query: q.query,
            language: q.language,
            provider: q.provider.map(|v| v.code().into()),
            ..Default::default()
        }
    }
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
    pub message: String,
}

pub(crate) fn check(kind: MediaKind, language: &str) -> Result<(), String> {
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

// Credential names belong to the provider library, shared by both execution modes.
const CREDENTIALS: &[(MediaProvider, &str)] = &[
    (MediaProvider::Tmdb, "MYMEDIA_TMDB_API_KEY"),
    (MediaProvider::Bangumi, "MYMEDIA_BANGUMI_TOKEN"),
];

pub fn credential_sources() -> impl Iterator<Item = MediaProvider> {
    CREDENTIALS.iter().map(|&(source, _)| source)
}

pub fn configured_provider(name: &str) -> Option<MediaProvider> {
    credential_sources().find(|source| source.code() == name)
}

impl MediaProvider {
    pub fn managed_key(self) -> Option<String> {
        let (_, name) = CREDENTIALS.iter().find(|(source, _)| *source == self)?;
        std::env::var(name)
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    }

    pub fn service_root(self) -> String {
        Url::parse(self.base())
            .expect("provider root")
            .origin()
            .ascii_serialization()
    }

    /// Validate an explicitly supplied credential in this process. Never
    /// forward a user's credential to the remote metadata endpoint.
    pub async fn verify(self, client: &Client, secret: &str) -> Result<(), String> {
        match self {
            Self::Tmdb => {
                Tmdb::new(secret)
                    .ok_or("请检查 TMDB API Key 或读取令牌")?
                    .validate(client)
                    .await
            }
            Self::Bangumi => {
                let provider = if secret.is_empty() {
                    Bangumi::default()
                } else {
                    Bangumi::authenticated(secret).ok_or("请检查 Bangumi 访问令牌")?
                };
                provider.validate(client).await
            }
            _ => Err("来源无需验证".into()),
        }
    }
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

fn missing_reply() -> String {
    UNAVAILABLE.into()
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
            .push("mymedia.metadata.v1.MetadataService")
            .push("");
        Client::builder()
            .no_proxy()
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

    pub(crate) fn transfer_request(&self, query_json: String) -> reqwest::RequestBuilder {
        self.rpc(
            "Transfer",
            &TransferRequest {
                query_json,
                ..Default::default()
            },
        )
    }

    fn rpc(&self, method: &str, input: &impl Message) -> reqwest::RequestBuilder {
        self.client
            .post(self.url.join(method).expect("static metadata method"))
            .header("connect-protocol-version", "1")
            .header("content-type", "application/proto")
            .bearer_auth(&self.token)
            .body(input.encode_to_vec())
    }

    pub fn scope(&self) -> Vec<u8> {
        crate::reuse::digest(&[self.url.as_str().as_bytes(), self.token.as_bytes()])
            .as_bytes()
            .to_vec()
    }

    pub(crate) fn resolve(&self, q: &ResolveRequest) -> reqwest::RequestBuilder {
        self.rpc("Resolve", q)
    }

    pub(crate) fn lookup(&self, q: &crate::source::detail::Query) -> reqwest::RequestBuilder {
        self.rpc(
            "Lookup",
            &LookupRequest {
                provider: q.provider.code().into(),
                id: q.id.clone(),
                language: q.language.clone(),
                movie: q.movie,
                season: q.season,
                episode: q.episode,
                group: q.group.clone(),
                batch: q.batch,
                refresh: q.refresh,
                cache_scope: q.cache_scope.clone(),
                ..Default::default()
            },
        )
    }

    pub fn document(&self, q: &crate::document::Document) -> reqwest::RequestBuilder {
        self.rpc(
            "Document",
            &DocumentRequest {
                provider: q.provider.code().into(),
                movie: q.movie,
                language: q.language.clone(),
                operation_json: serde_json::to_string(&q.operation).expect("document operation"),
                ..Default::default()
            },
        )
        .timeout(Duration::from_secs(8))
    }

    pub(crate) async fn post<R: Message>(
        &self,
        method: &str,
        request: &impl Message,
    ) -> Result<R, String> {
        self.post_optional(method, request)
            .await?
            .ok_or_else(missing_reply)
    }

    pub(crate) async fn post_optional<R: Message>(
        &self,
        method: &str,
        request: &impl Message,
    ) -> Result<Option<R>, String> {
        let response = self
            .rpc(method, request)
            .send()
            .await
            .map_err(unavailable)?;
        read_body(response)
            .await?
            .map(|bytes| R::decode_from_slice(&bytes).map_err(invalid_message))
            .transpose()
    }
}

pub fn decode_record(method: &str, bytes: &[u8]) -> Option<serde_json::Value> {
    let data = match method {
        "Resolve" => ResolveResponse::decode_from_slice(bytes).ok()?.result_json,
        "Lookup" => WorkResponse::decode_from_slice(bytes).ok()?.fields_json,
        "Document" => DocumentResponse::decode_from_slice(bytes).ok()?.result_json,
        _ => return None,
    };
    serde_json::from_str(&data).ok()
}
fn invalid_message(_: DecodeError) -> String {
    UNAVAILABLE.into()
}

fn invalid_response(_: serde_json::Error) -> String {
    UNAVAILABLE.into()
}

async fn read_body(mut response: reqwest::Response) -> Result<Option<Vec<u8>>, String> {
    let status = response.status().as_u16();
    match status {
        200 | 400 | 404 | 422 => (),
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
    if status == 404 {
        // Only a Connect not_found is an asset miss. An absent RPC route is an outage.
        let error: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| UNAVAILABLE)?;
        return if error["code"] == "not_found" {
            Ok(None)
        } else {
            Err(UNAVAILABLE.into())
        };
    }
    if status != 200 {
        let problem: Problem = serde_json::from_slice(&bytes).map_err(|_| UNAVAILABLE)?;
        return Err(problem.message);
    }
    Ok(Some(bytes))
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
                let response: SearchResponse =
                    endpoint.post("Search", &SearchRequest::from(q)).await?;
                serde_json::from_str(&response.result_json).map_err(invalid_response)
            }
        }
    }

    pub async fn details(&self, q: Details) -> Result<LookupResponse, String> {
        match self {
            Self::Local(c) => c.details(q).await,
            Self::Remote(endpoint) => {
                check(q.kind, &q.language)?;
                let key = crate::work_key(q.kind, q.provider, &q.id)?;
                let response: DetailsResponse = endpoint
                    .post(
                        "Details",
                        &DetailsRequest {
                            kind: q.kind.code().into(),
                            id: q.id,
                            language: q.language,
                            provider: q.provider.code().into(),
                            ..Default::default()
                        },
                    )
                    .await?;
                let result: LookupResponse =
                    serde_json::from_str(&response.result_json).map_err(invalid_response)?;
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
            Self::Remote(endpoint) => endpoint
                .post::<ValidateResponse>(
                    "Validate",
                    &ValidateRequest {
                        provider: q.provider.code().into(),
                        ..Default::default()
                    },
                )
                .await
                .map(|_| ()),
        }
    }
}
