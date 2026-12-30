// Adapted for MyMedia from guangl/collect-metadata 4552833 (Apache-2.0).
//! Choose images for an export. The peer revalidates private image origins.
use crate::{api::Endpoint, artwork};
use portraits::portraits;
use reqwest::Url;
use serde_json::Value;
use std::collections::HashSet;

mod portraits;

pub struct Asset {
    pub url: Url,
    pub kind: &'static str,
    pub person: Option<String>,
}

fn entries(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub(crate) fn private_url(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && [
            "dmm.co.jp",
            "dmm.com",
            "jdbstatic.com",
            "javdatabase.com",
            "r18.dev",
        ]
        .iter()
        .any(|base| {
            host == *base
                || host
                    .strip_suffix(base)
                    .is_some_and(|part| part.ends_with('.'))
        })
}

fn asset_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (artwork::allowed(&url) || private_url(&url)).then_some(url)
}

impl Asset {
    pub async fn download(&self, endpoint: Option<&Endpoint>) -> Option<(Vec<u8>, &'static str)> {
        if let Some(peer) = endpoint {
            self.download_from(peer).await.ok().flatten()
        } else if private_url(&self.url) {
            artwork::download(self.url.as_str(), private_url)
                .await
                .ok()
                .flatten()
        } else {
            artwork::fetch_image(None, self.url.as_str(), false).await
        }
    }

    /// A missing source image is recoverable. An RPC failure must not replace an existing export.
    pub async fn download_from(&self, peer: &Endpoint) -> Result<Option<artwork::Image>, String> {
        let address = self.url.as_str();
        if private_url(&self.url) {
            let data: Option<Vec<u8>> = peer
                .transfer(crate::transfer::Query::Asset(address.into()))
                .await?;
            artwork::checked_reply(data)
        } else {
            artwork::peer_image(peer, address, false).await
        }
    }
}

pub fn selected_assets(record: &Value, options: &Value) -> Vec<Asset> {
    let mut assets = Vec::new();
    let fields = &record["fields"];
    let sources = &record["sources"];
    let source_image = |keys: &[&str]| {
        keys.iter().find_map(|key| {
            std::iter::once(&fields[*key])
                .chain(entries(sources).map(|source| &source["fields"][*key]))
                .filter_map(Value::as_str)
                .find_map(asset_url)
        })
    };
    for (enabled, kind, keys) in [
        (
            options["poster"] == true,
            "poster",
            &["poster_url", "cover_url"][..],
        ),
        (
            options["backdrop"] == true,
            "backdrop",
            &["backdrop_url"][..],
        ),
    ] {
        if enabled && let Some(url) = source_image(keys) {
            assets.push(Asset {
                url,
                kind,
                person: None,
            });
        }
    }
    if options["stills"] == true {
        let urls = entries(&fields["episodes"])
            .filter_map(|episode| episode["still_url"].as_str())
            .chain(entries(sources).flat_map(|source| {
                entries(&source["fields"]["episodes"])
                    .filter_map(|episode| episode["still_url"].as_str())
                    .chain(still_urls(&source["data"]))
            }));
        let mut seen = HashSet::new();
        for url in urls
            .filter_map(asset_url)
            .filter(|url| seen.insert(url.clone()))
            .take(20)
        {
            assets.push(Asset {
                url,
                kind: "still",
                person: None,
            });
        }
    }
    if let Some(roles) = options["portraits"]
        .as_array()
        .filter(|list| !list.is_empty())
    {
        let mut by_role = HashSet::new();
        let mut portraits = entries(sources)
            .flat_map(portraits)
            .filter(|(role, url, name)| {
                roles.iter().any(|r| r == *role)
                    && by_role.insert((*role, url.clone(), name.to_lowercase()))
            });
        assets.extend(portraits.by_ref().take(100).map(|(role, url, name)| Asset {
            url,
            kind: role,
            person: Some(name),
        }));
    }
    assets
}

fn still_urls(data: &Value) -> impl Iterator<Item = &str> {
    entries(&data["gallery"])
        .filter_map(|image| {
            image["full_url"]
                .as_str()
                .or_else(|| image["thumbnail_url"].as_str())
        })
        .chain(
            entries(&data["_embedded"]["episodeswithspecials"])
                .filter_map(|ep| ep["image"]["original"].as_str()),
        )
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/assets/tests.rs"]
mod tests;
