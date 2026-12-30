//! Public film and TV lookups. No library paths, database, or translation settings.
use crate::collect::{LookupResponse, make_lookup};
use crate::providers::media::{
    self, MediaKind, MediaProvider, SearchResult, Tmdb, bangumi::Bangumi,
};
use reqwest::Client;
use std::time::Duration;

// The service contract and provider unit tests can run in one test executable.
// Only the test build links the HTTP entry point into the provider harness.
#[cfg(all(test, feature = "service-tests"))]
extern crate self as metadata_providers;

connectrpc::include_generated!();

#[cfg(any(test, feature = "models"))]
mod ai;
pub mod api;
pub mod artwork;
pub mod assets;
pub mod av;
pub mod collect;
pub mod diagnostics;
pub mod document;
pub mod fields;
pub mod folder;
pub mod harvest;
pub mod localization;
pub mod mapping;
pub mod matching;
pub mod providers;
pub mod refresh;
pub mod resolution;
pub mod reuse;
pub mod segments;
pub mod selection;
#[cfg(all(test, feature = "service-tests"))]
#[path = "../../src/main.rs"]
mod service;
pub mod source;
pub mod subscriptions;
#[cfg(test)]
#[path = "../../tests/unit/providers/tests.rs"]
mod tests;
pub mod transfer;

fn peer_only() -> bool {
    #[cfg(test)]
    if tests::PEER_ONLY.try_with(|_| ()).is_ok() {
        return true;
    }
    cfg!(feature = "peer-only")
}

/// Long-lived RPC configuration. Entity caches belong only to a single Catalog.
pub struct CatalogFactory {
    client: Client,
    tmdb: String,
    bangumi: String,
}

impl CatalogFactory {
    pub fn for_request(&self) -> Catalog {
        Catalog::with_client(self.client.clone(), &self.tmdb, &self.bangumi)
    }
}

pub struct Catalog {
    client: Client,
    entities: media::EntityCache,
    tmdb: Option<Tmdb>,
    bangumi: Bangumi,
}

impl Catalog {
    pub fn from_environment() -> reqwest::Result<Self> {
        Self::new(
            &MediaProvider::Tmdb.managed_key().unwrap_or_default(),
            &MediaProvider::Bangumi.managed_key().unwrap_or_default(),
        )
    }

    pub fn with_credentials(client: Client, key: impl Fn(MediaProvider) -> String) -> Self {
        Self::with_client(
            client,
            &key(MediaProvider::Tmdb),
            &key(MediaProvider::Bangumi),
        )
    }

    pub fn new(tmdb: &str, bangumi: &str) -> reqwest::Result<Self> {
        Client::builder()
            .user_agent("MyMedia/0.1 (home media library)")
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .build()
            .map(|client| Self::with_client(client, tmdb, bangumi))
    }

    /// Use the host's redirect-disabled, time-bounded connection pool.
    pub fn with_client(client: Client, tmdb: &str, bangumi: &str) -> Self {
        Self {
            client,
            entities: Default::default(),
            tmdb: Tmdb::new(tmdb),
            bangumi: Bangumi::authenticated(bangumi).unwrap_or_default(),
        }
    }

    pub fn into_factory(self) -> CatalogFactory {
        CatalogFactory {
            tmdb: self.key(MediaProvider::Tmdb).unwrap_or_default().to_owned(),
            bangumi: self
                .key(MediaProvider::Bangumi)
                .unwrap_or_default()
                .to_owned(),
            client: self.client,
        }
    }

    /// Retain the connection pool and credentials, never previous search hits.
    pub fn for_request(&self) -> Self {
        Self::with_credentials(self.client.clone(), |provider| {
            self.key(provider).unwrap_or_default().to_owned()
        })
    }

    pub fn document(&self, q: &document::Document) -> Option<reqwest::RequestBuilder> {
        let key = self.key(q.provider)?;
        let base = self.provider_base(q.provider);
        q.request(&self.client, &base, if base == q.base() { key } else { "" })
    }

    fn key(&self, provider: MediaProvider) -> Option<&str> {
        Some(match provider {
            MediaProvider::Tmdb => self.tmdb.as_ref()?.credential.as_str(),
            MediaProvider::Bangumi => self
                .bangumi
                .authorization
                .as_ref()
                .and_then(|h| h.to_str().ok()?.strip_prefix("Bearer "))
                .unwrap_or(""),
            _ => "",
        })
    }

    fn provider_base(&self, provider: MediaProvider) -> String {
        #[cfg(debug_assertions)]
        if let Some(port) = std::env::var("MYMEDIA_FIXTURE_PORT")
            .ok()
            .and_then(|p| p.parse::<u16>().ok())
        {
            return format!("http://127.0.0.1:{port}/{}", provider.code());
        }
        provider.base().into()
    }

    pub async fn validate(&self, provider: MediaProvider) -> Result<(), String> {
        match provider {
            MediaProvider::Tmdb => {
                self.tmdb
                    .as_ref()
                    .ok_or("请配置 MYMEDIA_TMDB_API_KEY")?
                    .validate(&self.client)
                    .await
            }
            MediaProvider::Bangumi => self.bangumi.validate(&self.client).await,
            _ => Err("来源无需验证".into()),
        }
    }
    async fn gather_candidates(
        &self,
        kind: MediaKind,
        query: &str,
        provider: Option<MediaProvider>,
        language: &str,
    ) -> Result<SearchResult, String> {
        let query = query
            .trim()
            .trim_start_matches('《')
            .trim_end_matches('》')
            .trim();
        if query.is_empty()
            || query.chars().count() > 160
            || !query.chars().any(char::is_alphanumeric)
        {
            return Err("请输入电影或剧集名称（最多 160 个字符）。".into());
        }
        Ok(media::search(
            &self.client,
            &self.entities,
            (self.tmdb.as_ref(), &self.bangumi),
            kind,
            query,
            language,
            provider,
        )
        .await)
    }

    async fn gather_media(
        &self,
        kind: MediaKind,
        provider: MediaProvider,
        id: &str,
        language: &str,
    ) -> Result<LookupResponse, String> {
        let key = work_key(kind, provider, id)?;
        let sources = media::collect(
            &self.client,
            &self.entities,
            (self.tmdb.as_ref(), &self.bangumi),
            kind,
            provider,
            id,
            language,
        )
        .await?;
        let query = sources
            .iter()
            .find_map(|source| source.fields.get("title")?.as_str())
            .unwrap_or(id)
            .to_owned();
        make_lookup(kind, &query, Some(&key), sources)
    }
}

fn work_key(kind: MediaKind, provider: MediaProvider, id: &str) -> Result<String, String> {
    let digits = if provider == MediaProvider::Wikidata {
        id.strip_prefix('Q').unwrap_or("")
    } else {
        id
    };
    if !digits.bytes().all(|b| b.is_ascii_digit()) || !digits.parse::<u64>().is_ok_and(|n| n > 0) {
        return Err("外部 ID 无效".into());
    }
    Ok(match provider {
        MediaProvider::Wikidata => format!("Wikidata-{id}"),
        MediaProvider::Tvmaze => format!("TVmaze-{id}"),
        MediaProvider::Tmdb => format!("TMDB-{}-{id}", kind.code()),
        MediaProvider::Bangumi => format!(
            "Bangumi-{}",
            media::bangumi::id(id).ok_or("Bangumi ID 无效。")?
        ),
    })
}
