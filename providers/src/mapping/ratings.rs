use super::{Result, download};
use flate2::read::GzDecoder;
use reqwest::{Client, redirect::Policy};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, Read},
    time::Duration,
};

pub(super) fn parse(input: &mut dyn BufRead, ids: &HashSet<String>) -> Result<Vec<Value>> {
    let mut lines = input.lines();
    if lines.next().and_then(std::result::Result::ok).as_deref()
        != Some("tconst\taverageRating\tnumVotes")
    {
        return Err("IMDb 格式错误");
    }
    let mut out = Vec::new();
    for line in lines {
        let line = line.map_err(|_| "IMDb 文件损坏")?;
        let mut fields = line.split('\t');
        let Some(id) = fields.next().filter(|id| ids.contains(*id)) else {
            continue;
        };
        let rating = fields
            .next()
            .filter(|v| v.parse::<f32>().is_ok_and(|n| (0.0..=10.0).contains(&n)))
            .ok_or("IMDb 评分异常")?;
        let count = fields
            .next()
            .filter(|v| v.parse::<u64>().is_ok())
            .ok_or("IMDb 票数异常")?;
        out.push(json!({"id":id,"score":rating,"votes":count}));
    }
    Ok(out)
}

pub async fn ratings(ids: HashSet<String>) -> Result<Vec<Value>> {
    let url = "https://datasets.imdbws.com/title.ratings.tsv.gz";
    #[cfg(test)]
    let fixture = super::fixture().map(|port| format!("http://127.0.0.1:{port}/ratings"));
    #[cfg(test)]
    let url = fixture.as_deref().unwrap_or(url);
    fetch(ids, url).await
}

pub(super) async fn fetch(ids: HashSet<String>, url: &str) -> Result<Vec<Value>> {
    let client = Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(180))
        .build();
    fetch_with_client(client, ids, url).await
}

pub(super) async fn fetch_with_client(
    client: reqwest::Result<Client>,
    ids: HashSet<String>,
    url: &str,
) -> Result<Vec<Value>> {
    let client = client.map_err(|_| "client")?;
    let bytes = download(&client, url.into(), 32 << 20)
        .await
        .map_err(|_| "IMDb 下载失败")?;
    tokio::task::spawn_blocking(move || decompress(&bytes, &ids, 128 << 20))
        .await
        .unwrap_or(Err("IMDb 解析失败"))
}

pub(super) fn decompress(bytes: &[u8], ids: &HashSet<String>, limit: u64) -> Result<Vec<Value>> {
    let mut reader = BufReader::new(GzDecoder::new(bytes).take(limit));
    let parsed = parse(&mut reader, ids)?;
    if reader.get_ref().limit() == 0 {
        return Err("IMDb 文件过大");
    }
    Ok(parsed)
}
