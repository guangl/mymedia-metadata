use super::{Query, Results};
use reqwest::Client;
use serde_json::Value;
use std::{sync::LazyLock, time::Duration};

static HTTP: LazyLock<Client> = LazyLock::new(|| {
    Client::builder()
        .user_agent("MyMedia/0.1 (home media library)")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(2200))
        .build()
        .unwrap()
});

pub(super) async fn get(url: &str, query: &[(&str, &str)]) -> Option<Value> {
    if crate::peer_only() {
        return None;
    }

    #[cfg(debug_assertions)]
    let fixture = std::env::var("MYMEDIA_FIXTURE_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .and_then(|p| {
            url.strip_prefix("https://")
                .map(|path| format!("http://127.0.0.1:{p}/{path}"))
        });
    #[cfg(debug_assertions)]
    let url = fixture.as_deref().unwrap_or(url);
    let mut response = HTTP
        .get(url)
        .query(query)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let mut body = Vec::new();
    while let Some(bytes) = response.chunk().await.ok()? {
        if body.len() + bytes.len() > 65536 {
            return None;
        }
        body.extend(bytes);
    }
    serde_json::from_slice(&body).ok()
}

pub(super) async fn fetch(q: &Query) -> Results {
    let (intro, tidb) = tokio::join!(
        introdb(q, "https://api.introdb.app/segments"),
        theintrodb(q, "https://api.theintrodb.org/v4/media")
    );
    Results::merge(intro, tidb, q.duration)
}

async fn introdb(q: &Query, url: &str) -> Option<Value> {
    if q.imdb.is_empty() {
        return None;
    }
    let response = get(
        url,
        &[
            ("imdb_id", &q.imdb[..]),
            ("season", &q.season.to_string()),
            ("episode", &q.episode.to_string()),
        ],
    )
    .await?;
    (response["imdb_id"] == q.imdb
        && response["season"] == q.season
        && response["episode"] == q.episode
        && response["is_movie"] != true)
        .then_some(response)
}

async fn theintrodb(q: &Query, url: &str) -> Option<Value> {
    let (name, id) = if !q.tmdb.is_empty() {
        ("tmdb_id", &q.tmdb)
    } else if !q.imdb.is_empty() {
        ("imdb_id", &q.imdb)
    } else {
        ("tvdb_id", &q.tvdb)
    };
    let response = get(
        url,
        &[
            (name, id.as_str()),
            ("season", &q.season.to_string()),
            ("episode", &q.episode.to_string()),
            ("duration_ms", &(q.duration * 1000.).round().to_string()),
        ],
    )
    .await?;
    (response["type"] == "tv"
        && response["season"] == q.season
        && response["episode"] == q.episode
        && (q.tvdb.is_empty() || response["tvdb_id"].as_u64() == q.tvdb.parse().ok()))
    .then_some(response)
}
