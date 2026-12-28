// Public mapping snapshot from https://github.com/open-ani/bangumi-tmdb (CC BY 4.0).
use super::{Result, download, fixture};
use reqwest::{Client, Url, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use sha2::{Digest, Sha256};
use std::time::Duration;

pub struct Snapshot {
    pub revision: String,
    pub generated_at: String,
    pub subjects: Records,
    pub episodes: Records,
}

pub struct Records {
    pub count: i32,
    pub json: String,
}

#[derive(Deserialize)]
struct Document<'a> {
    #[serde(rename = "schemaVersion")]
    schema_version: u32,
    #[serde(borrow)]
    subjects: Option<Vec<Row<'a>>>,
    #[serde(borrow)]
    episodes: Option<Vec<Row<'a>>>,
}

#[derive(Deserialize, Serialize)]
struct Row<'a> {
    #[serde(rename(deserialize = "bangumiId"))]
    bangumi: i32,
    #[serde(rename(deserialize = "bangumiEpisodeId"))]
    bangumi_episode: Option<i32>,
    // Preserve provider extensions without materializing the entire snapshot as JSON values.
    #[serde(borrow)]
    targets: &'a RawValue,
}

fn valid_target(target: &Value, episode: bool) -> bool {
    let integer = |key: &str| target[key].as_i64().and_then(|n| i32::try_from(n).ok());
    integer("id").is_some_and(|id| id > 0)
        && match target["type"].as_str() {
            Some("movie") => true,
            Some("tv") => {
                !episode
                    || (integer("season").is_some_and(|n| n >= 0)
                        && integer("episode").is_some_and(|n| n > 0))
            }
            _ => false,
        }
}

pub(super) fn records(text: &str, expected: &Value, episode: bool) -> Result<Records> {
    let doc: Document<'_> = serde_json::from_str(text).map_err(|_| "invalid snapshot JSON")?;
    let rows =
        if episode { doc.episodes } else { doc.subjects }.ok_or("missing snapshot records")?;
    let count = record_count(doc.schema_version, rows.len(), expected)?;
    for row in &rows {
        if row.bangumi <= 0 || (episode && row.bangumi_episode.unwrap_or_default() <= 0) {
            return Err("invalid Bangumi ID");
        }
        let targets: Vec<Value> =
            serde_json::from_str(row.targets.get()).map_err(|_| "invalid targets")?;
        if targets.is_empty() || !targets.iter().all(|t| valid_target(t, episode)) {
            return Err("invalid mapping target");
        }
    }
    serde_json::to_string(&rows)
        .map(|json| Records { count, json })
        .or(Err("encode records"))
}

pub(super) fn record_count(schema: u32, len: usize, expected: &Value) -> Result<i32> {
    let count = i32::try_from(len).map_err(|_| "too many records")?;
    if schema != 1 || expected != count || count == 0 {
        return Err("invalid snapshot count or schema");
    }
    Ok(count)
}

const BASE: &str = "https://github.com/open-ani/bangumi-tmdb/releases";
pub(super) fn revision(manifest: &Value) -> Result<&str> {
    let id = manifest["sourceCommit"].as_str().unwrap_or_default();
    if manifest["schemaVersion"] != 1
        || manifest["sourceDirty"] != false
        || id.len() != 40
        || !id.bytes().all(|b| b.is_ascii_hexdigit())
        || ["subjects", "episodes"]
            .iter()
            .any(|key| manifest["counts"][key].as_u64().unwrap_or_default() == 0)
    {
        return Err("invalid snapshot manifest");
    }
    Ok(id)
}

pub(super) fn verify(bytes: Vec<u8>, expected: &Value) -> Result<String> {
    let digest = Sha256::digest(&bytes);
    if expected.as_str().is_none_or(|s| {
        s.len() != 64
            || !s.bytes().all(|b| b.is_ascii_hexdigit())
            || !digest
                .iter()
                .enumerate()
                .all(|(i, b)| u8::from_str_radix(&s[2 * i..2 * i + 2], 16) == Ok(*b))
    }) {
        return Err("snapshot checksum mismatch");
    }
    String::from_utf8(bytes).map_err(|_| "invalid encoding")
}

pub async fn snapshot(current: &str) -> Result<Option<Snapshot>> {
    let fixture = fixture().map(|port| format!("http://127.0.0.1:{port}"));
    fetch(current, fixture.as_deref().unwrap_or(BASE)).await
}

pub(super) fn permitted(url: &Url, previous: usize) -> bool {
    let host = url.host_str().unwrap_or_default();
    previous < 5
        && url.scheme() == "https"
        && (host == "github.com" || host.ends_with(".githubusercontent.com"))
}

pub(super) fn redirect_policy() -> Policy {
    Policy::custom(|attempt| {
        if permitted(attempt.url(), attempt.previous().len()) {
            attempt.follow()
        } else {
            attempt.error("invalid release redirect")
        }
    })
}

pub(super) async fn fetch(current: &str, base: &str) -> Result<Option<Snapshot>> {
    let client = Client::builder()
        .user_agent("MyMedia/0.1")
        .timeout(Duration::from_secs(300))
        .redirect(redirect_policy())
        .build();
    fetch_with_client(client, current, base).await
}

pub(super) async fn fetch_with_client(
    client: reqwest::Result<Client>,
    current: &str,
    base: &str,
) -> Result<Option<Snapshot>> {
    let client = client.map_err(|_| "http client")?;
    let manifest: Value = serde_json::from_slice(
        &download(
            &client,
            format!("{base}/latest/download/manifest.json"),
            65536,
        )
        .await?,
    )
    .map_err(|_| "invalid manifest JSON")?;
    let id = revision(&manifest)?;
    if current == id {
        return Ok(None);
    }
    let generated_at = manifest["generatedAt"]
        .as_str()
        .ok_or("missing release date")?;
    let file = |name: &str, limit, episode| {
        let url = format!("{base}/download/data-{id}/{name}.json");
        let hash = manifest["files"][format!("{name}.json")]["sha256"].clone();
        let count = manifest["counts"][name].clone();
        let client = &client;
        async move {
            let bytes = download(client, url, limit).await?;
            tokio::task::spawn_blocking(move || records(&verify(bytes, &hash)?, &count, episode))
                .await
                .unwrap_or(Err("snapshot parser"))
        }
    };
    Ok(Some(Snapshot {
        revision: id.to_owned(),
        generated_at: generated_at.to_owned(),
        subjects: file("subjects", 16 << 20, false).await?,
        episodes: file("episodes", 96 << 20, true).await?,
    }))
}
