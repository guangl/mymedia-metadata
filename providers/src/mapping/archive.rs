// Bangumi Archive (CC BY-SA). Read only the three JSONL members, never extract paths.
use super::{Result, fixture};
use crate::fields::string;
use chrono::NaiveDate;
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufRead, BufReader, Read},
    path::Path,
    sync::LazyLock,
    time::Duration,
};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use zip::ZipArchive;

#[derive(Serialize, Deserialize)]
pub struct Archive {
    pub revision: String,
    pub shows: Vec<Show>,
}

#[derive(Serialize, Deserialize)]
pub struct Show {
    subject: u32,
    title: String,
    original: String,
    platform: String,
    premiere: Option<String>,
    expected: Option<u32>,
    episodes: Vec<Episode>,
    sequels: BTreeSet<u32>,
}
#[derive(Serialize, Deserialize)]
struct Episode {
    id: u32,
    number: u32,
    air: Option<String>,
}

fn number(v: &Value) -> Option<u32> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0 && *n <= i32::MAX as u32)
}
fn date(v: &Value) -> Option<String> {
    v.as_str()?.parse::<NaiveDate>().ok().map(|d| d.to_string())
}
const MAX_MEMBER_BYTES: u64 = 8_000_000_000;

pub(super) fn rows(
    zip: &mut ZipArchive<File>,
    name: &str,
    limit: u64,
    visit: &mut dyn FnMut(Value),
) -> Result<()> {
    let indices: Vec<_> = zip
        .file_names()
        .enumerate()
        .filter(|(_, n)| n.as_ref().is_ok_and(|s| s.rsplit('/').next() == Some(name)))
        .map(|(i, _)| i)
        .collect();
    let [index] = indices.as_slice() else {
        return Err("missing or duplicate archive member");
    };
    let file = zip.by_index(*index).map_err(|_| "archive member")?;
    if file.size() > limit {
        return Err("oversize archive member");
    }
    let mut r = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        if r.by_ref()
            .take(4_194_304)
            .read_until(b'\n', &mut line)
            .map_err(|_| "archive read")?
            == 0
        {
            break;
        }
        if line.len() >= 4_194_304 {
            return Err("archive line too large");
        }
        visit(serde_json::from_slice(&line).map_err(|_| "invalid JSONL")?);
    }
    Ok(())
}

fn subject(r: Value, shows: &mut BTreeMap<u32, Show>) {
    static COUNT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^\|\s*(?:话数|話數|集数|集數)\s*=\s*([0-9]+)\s*$").unwrap()
    });

    if r["type"] != 2 || r["nsfw"] == true || r["nsfw"] == 1 {
        return;
    }
    let Some(subject) = number(&r["id"]) else {
        return;
    };
    let platform = match r["platform"].as_i64() {
        Some(1) => "TV",
        Some(2) => "OVA",
        Some(5) => "WEB",
        Some(0) => "其他",
        _ => return,
    };
    let original = string(&r["name"]);
    let title = string(&r["name_cn"]);
    let expected = r["infobox"]
        .as_str()
        .and_then(|s| COUNT.captures(s))
        .and_then(|c| c[1].parse().ok())
        .filter(|n| *n > 0);
    shows.insert(
        subject,
        Show {
            subject,
            title: if title.is_empty() {
                original.clone()
            } else {
                title
            },
            original,
            platform: platform.into(),
            premiere: date(&r["date"]),
            expected,
            episodes: Vec::new(),
            sequels: BTreeSet::new(),
        },
    );
}

fn episode(r: Value, shows: &mut BTreeMap<u32, Show>) {
    if r["type"] != 0 {
        return;
    }
    let (Some(subject), Some(id), Some(n)) = (
        number(&r["subject_id"]),
        number(&r["id"]),
        r["sort"].as_f64(),
    ) else {
        return;
    };
    if n.fract() != 0. || !(1.0..=99999.0).contains(&n) {
        return;
    }
    if let Some(show) = shows.get_mut(&subject) {
        show.episodes.push(Episode {
            id,
            number: n as u32,
            air: date(&r["airdate"]),
        });
    }
}

fn relation(r: Value, shows: &mut BTreeMap<u32, Show>) {
    let (Some(a), Some(b)) = (number(&r["subject_id"]), number(&r["related_subject_id"])) else {
        return;
    };
    let (a, b) = match r["relation_type"].as_i64() {
        Some(3) => (a, b),
        Some(2) => (b, a),
        _ => return,
    };
    if a != b
        && shows.contains_key(&b)
        && let Some(show) = shows.get_mut(&a)
    {
        show.sequels.insert(b);
    }
}

pub(super) fn parse(file: File) -> Result<Vec<Show>> {
    let mut zip = ZipArchive::new(file).map_err(|_| "invalid archive")?;
    let mut shows = BTreeMap::new();
    rows(&mut zip, "subject.jsonlines", MAX_MEMBER_BYTES, &mut |r| {
        subject(r, &mut shows)
    })?;
    rows(&mut zip, "episode.jsonlines", MAX_MEMBER_BYTES, &mut |r| {
        episode(r, &mut shows)
    })?;
    rows(
        &mut zip,
        "subject-relations.jsonlines",
        MAX_MEMBER_BYTES,
        &mut |r| relation(r, &mut shows),
    )?;
    if !shows.values().any(|s| !s.episodes.is_empty()) {
        return Err("empty catalog");
    }
    for show in shows.values_mut() {
        show.episodes.sort_by_key(|ep| ep.number);
        if show.premiere.is_none() {
            show.premiere = show.episodes.first().and_then(|ep| ep.air.clone());
        }
    }
    Ok(shows.into_values().collect())
}

pub async fn archive(current: &str, temp_dir: &Path) -> Result<Option<Archive>> {
    fetch(current, temp_dir, fixture()).await
}

pub(super) async fn fetch(
    current: &str,
    temp_dir: &Path,
    fixture: Option<u16>,
) -> Result<Option<Archive>> {
    let client = Client::builder()
        .user_agent("MyMedia/1")
        .timeout(Duration::from_secs(1200))
        .build();
    fetch_with_client(client, current, temp_dir, fixture).await
}

pub(super) async fn fetch_with_client(
    client: reqwest::Result<Client>,
    current: &str,
    temp_dir: &Path,
    fixture: Option<u16>,
) -> Result<Option<Archive>> {
    let client = client.map_err(|_| "http")?;
    let manifest = manifest(&client, fixture).await?;
    let (revision, digest, size) = validate(&manifest)?;
    if current >= revision {
        return Ok(None);
    }
    let base = release_base(fixture);
    let file = download(
        &client,
        format!("{base}/{revision}"),
        temp_dir,
        size,
        digest,
    )
    .await?;
    let shows = tokio::task::spawn_blocking(move || parse(file))
        .await
        .unwrap_or(Err("parser"))?;
    Ok(Some(Archive {
        revision: revision.to_owned(),
        shows,
    }))
}

pub(super) fn release_base(fixture: Option<u16>) -> String {
    fixture
        .map(|p| format!("http://127.0.0.1:{p}/archive"))
        .unwrap_or_else(|| "https://github.com/bangumi/Archive/releases/download/archive".into())
}

pub(super) fn sources(fixture: Option<u16>) -> [String; 2] {
    // Public raw content does not consume the shared GitHub REST quota.
    // Both sources are pinned to the same repository and archive path.
    match fixture {
        Some(port) => [
            format!("http://127.0.0.1:{port}/archive/raw/latest.json"),
            format!("http://127.0.0.1:{port}/archive/latest.json"),
        ],
        None => [
            "https://raw.githubusercontent.com/bangumi/Archive/master/aux/latest.json".into(),
            "https://api.github.com/repos/bangumi/Archive/contents/aux/latest.json".into(),
        ],
    }
}

async fn manifest(client: &Client, fixture: Option<u16>) -> Result<Value> {
    if crate::peer_only() {
        return Err("请通过元数据服务访问来源");
    }

    for source in sources(fixture) {
        if let Ok(response) = client
            .get(source)
            .header("Accept", "application/vnd.github.raw+json")
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            && let Ok(value) = response.json::<Value>().await
        {
            return Ok(value);
        }
    }
    Err("manifest download")
}

pub(super) fn validate(manifest: &Value) -> Result<(&str, &str, u64)> {
    let revision = manifest["name"].as_str().ok_or("archive name")?;
    let digest = manifest["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .ok_or("digest")?;
    let size = manifest["size"]
        .as_u64()
        .filter(|n| (1..=2_000_000_000).contains(n))
        .ok_or("archive size")?;
    if !revision.starts_with("dump-")
        || !revision.ends_with(".zip")
        || !revision
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
        || digest.len() != 64
        || !digest.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("invalid archive name or hash");
    }
    Ok((revision, digest, size))
}

async fn download(
    client: &Client,
    url: String,
    temp_dir: &Path,
    size: u64,
    digest: &str,
) -> Result<File> {
    if crate::peer_only() {
        return Err("请通过元数据服务访问来源");
    }

    let mut res = client
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|_| "download")?;
    let file = tempfile::tempfile_in(temp_dir).map_err(|_| "temporary file")?;
    let mut file = tokio::fs::File::from_std(file);
    store(&mut res, &mut file, size, digest).await?;
    Ok(file.into_std().await)
}

pub(super) async fn store(
    res: &mut reqwest::Response,
    file: &mut (dyn AsyncWrite + Unpin + Send),
    size: u64,
    digest: &str,
) -> Result<()> {
    let mut hash = Sha256::new();
    let mut total = 0;
    while let Some(part) = res.chunk().await.map_err(|_| "interrupted")? {
        total += part.len() as u64;
        if total > size {
            return Err("oversized archive");
        }
        hash.update(&part);
        file.write_all(&part).await.map_err(|_| "write")?;
    }
    if total != size
        || hash
            .finalize()
            .iter()
            .enumerate()
            .any(|(i, b)| u8::from_str_radix(&digest[i * 2..i * 2 + 2], 16) != Ok(*b))
    {
        return Err("archive checksum");
    }
    file.flush().await.map_err(|_| "flush")
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/mapping/archive/tests.rs"]
mod tests;
