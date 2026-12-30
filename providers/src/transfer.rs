//! The peer receives identifiers or a revision, never a local path or a storage handle.
//! Only the validated selection crosses the network, not the source archive.
use crate::mymedia::metadata::v1::TransferResponse;
use crate::{
    Catalog,
    api::Endpoint,
    av::{
        self,
        credits::{CreditNames, Evidence},
    },
    mapping,
};
use buffa::Message;
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::HashSet, io::Read, time::Duration};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Query {
    Snapshot(String),
    Archive(String),
    Ratings(HashSet<String>),
    Private(String),
    Manual(String),
    Asset(String),
    Jacket(String),
    Portrait(String, i64),
    Directory,
    Evidence,
}

type Result<T> = std::result::Result<T, &'static str>;
const FAILED: &str = "元数据传输失败";
const MAX: usize = 256 * 1024 * 1024;

async fn pack<T: Serialize + Send + 'static>(data: T) -> Result<Vec<u8>> {
    tokio::task::spawn_blocking(move || {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        serde_json::to_writer(&mut encoder, &data)
            .or(Err(FAILED))
            .and_then(|()| encoder.finish().or(Err(FAILED)))
    })
    .await
    .unwrap_or(Err(FAILED))
}

impl Catalog {
    pub async fn transfer(&self, query: Query) -> Result<Vec<u8>> {
        match query {
            Query::Snapshot(rev) => pack(mapping::snapshot(&rev).await?).await,
            Query::Archive(rev) => pack(mapping::archive(&rev, &std::env::temp_dir()).await?).await,
            Query::Ratings(ids) => pack(mapping::ratings(ids).await?).await,
            Query::Asset(url) => {
                pack(
                    crate::artwork::download(&url, crate::assets::private_url)
                        .await?
                        .map(|(data, _)| data),
                )
                .await
            }
            Query::Manual(id) => {
                pack(
                    crate::harvest::private(&self.client, &id)
                        .await
                        .or(Err(FAILED))?,
                )
                .await
            }
            Query::Private(id) => pack(av::private_record(&self.client, &id).await?).await,
            Query::Jacket(url) => {
                pack(av::private_poster(&self.client, &url).await.ok_or(FAILED)?).await
            }
            Query::Portrait(code, id) => {
                pack(
                    av::actress_portrait(&self.client, &code, id)
                        .await
                        .ok_or(FAILED)?,
                )
                .await
            }
            Query::Directory => {
                pack(CreditNames::directory(&self.client).await.ok_or(FAILED)?).await
            }
            Query::Evidence => pack(Evidence::discover(&self.client).await).await,
        }
    }
}

impl Endpoint {
    pub async fn transfer<T: DeserializeOwned + Send + 'static>(&self, query: Query) -> Result<T> {
        let seconds = match &query {
            Query::Snapshot(_) | Query::Archive(_) | Query::Ratings(_) | Query::Evidence => 1200,
            _ => 60,
        };
        let r = self
            .transfer_request(
                serde_json::to_string(&query)
                    .expect("queries contain only strings, IDs and sets of strings"),
            )
            .timeout(Duration::from_secs(seconds))
            .send()
            .await
            .or(Err(FAILED))?;
        receive(r, MAX).await
    }
}

async fn receive<T: DeserializeOwned + Send + 'static>(
    mut r: reqwest::Response,
    limit: usize,
) -> Result<T> {
    if r.status() != reqwest::StatusCode::OK {
        return Err(FAILED);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = r.chunk().await.or(Err(FAILED))? {
        if bytes.len() + chunk.len() > limit {
            return Err(FAILED);
        }
        bytes.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || {
        let bytes = TransferResponse::decode_from_slice(&bytes)
            .or(Err(FAILED))?
            .data;
        let mut plain = Vec::new();
        GzDecoder::new(&bytes[..])
            .take(limit as u64 + 1)
            .read_to_end(&mut plain)
            .or(Err(FAILED))?;
        if plain.len() > limit {
            return Err(FAILED);
        }
        serde_json::from_slice(&plain).or(Err(FAILED))
    })
    .await
    .unwrap_or(Err(FAILED))
}

#[cfg(test)]
#[path = "../../tests/unit/providers/transfer/tests.rs"]
mod tests;
