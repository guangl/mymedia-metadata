use super::{
    EntityCache, MediaKind, MediaProvider, Tmdb, bangumi::Bangumi, collect, parse_json, search,
    search_within, year,
};
use axum::{Router, http::StatusCode};
use reqwest::{Client, Proxy};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::net::TcpListener;

#[tokio::test]
async fn reports_provider_failures_without_unrelated_fallback_matches() {
    // Reject all upstream connections locally, including HTTPS CONNECT.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = Proxy::all(format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let client = Client::builder().proxy(proxy).build().unwrap();
    let app = Router::new().fallback(|| async { StatusCode::BAD_GATEWAY });
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let cache = EntityCache::default();
    let bgm = Bangumi::default();
    let tmdb = Tmdb::new("fixture").unwrap();
    for (query, selected, note) in [
        ("tmdb:invalid", None, "TMDB ID 无效"),
        ("tmdb:1", None, "配置 TMDB"),
        ("bangumi:0", None, "Bangumi ID 无效"),
        ("bangumi:12", None, "Bangumi："),
        ("Film", Some(MediaProvider::Tmdb), "配置 TMDB"),
        ("Film", Some(MediaProvider::Tvmaze), "只支持剧集"),
    ] {
        let result = search(
            &client,
            &cache,
            (None, &bgm),
            MediaKind::Movie,
            query,
            "zh-CN",
            selected,
        )
        .await;
        assert!(result.candidates.is_empty());
        assert_eq!(result.notes.len(), 1);
        assert!(result.notes[0].contains(note), "{:?}", result.notes);
    }
    let providers = (Some(&tmdb), &bgm);
    let av = search(
        &client,
        &cache,
        providers,
        MediaKind::Av,
        "test",
        "en",
        None,
    )
    .await;
    assert!(av.candidates.is_empty());
    let direct = search(
        &client,
        &cache,
        providers,
        MediaKind::Series,
        "tmdb:20",
        "en",
        None,
    )
    .await;
    assert!(direct.notes[0].contains("TMDB"));
    let all = search(
        &client,
        &cache,
        providers,
        MediaKind::Series,
        "Series",
        "zh-CN",
        None,
    )
    .await;
    assert!(all.candidates.is_empty());
    for name in ["Wikidata", "TVmaze", "TMDB", "Bangumi"] {
        assert!(
            all.notes.iter().any(|note| note.starts_with(name)),
            "{:?}",
            all.notes
        );
    }
    let sources = collect(
        &client,
        &cache,
        providers,
        MediaKind::Series,
        MediaProvider::Bangumi,
        "12",
        "zh-CN",
    )
    .await
    .unwrap();
    assert_eq!(sources.len(), 1);
    assert!(sources[0].fields.is_empty());
    task.abort();
}

#[test]
fn bounded_cache_replaces_old_entries_and_handles_poisoning() {
    let cache = EntityCache::default();
    for i in 0..25 {
        cache.insert(&i.to_string(), Arc::new(json!(i)));
    }
    assert!(cache.get("0").is_none());
    cache.insert("1", Arc::new(json!(100)));
    assert_eq!(cache.get("1").unwrap().as_u64(), Some(100));
    cache.0.lock().unwrap().front_mut().unwrap().fetched_at -= Duration::from_secs(181);
    assert!(cache.get("2").is_none());
    cache.insert("3", Arc::new(json!(3)));
    assert!(
        std::panic::catch_unwind(|| {
            let _guard = cache.0.lock().unwrap();
            panic!("simulate interrupted update")
        })
        .is_err()
    );
    cache.insert("4", Arc::new(json!(4)));
    assert!(cache.get("4").is_none());
}

#[tokio::test]
async fn invalid_ids_and_unsupported_types_never_issue_requests() {
    let c = Client::new();
    let cache = EntityCache::default();
    let bgm = Bangumi::default();
    assert_eq!(MediaKind::Av.code(), "av");
    for (provider, kind, id) in [
        (MediaProvider::Wikidata, MediaKind::Movie, "Q0"),
        (MediaProvider::Tvmaze, MediaKind::Series, "0"),
        (MediaProvider::Tmdb, MediaKind::Av, "1"),
        (MediaProvider::Bangumi, MediaKind::Av, "1"),
        (MediaProvider::Tmdb, MediaKind::Movie, "bad"),
        (MediaProvider::Bangumi, MediaKind::Movie, "bad"),
    ] {
        assert!(
            collect(&c, &cache, (None, &bgm), kind, provider, id, "en")
                .await
                .is_err()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn rejects_malformed_json_and_limits_search_time() {
    assert!(parse_json("{").is_err());
    assert!(search_within::<()>(std::future::pending()).await.is_err());
}

#[test]
fn year_requires_four_leading_digits() {
    assert_eq!(year("1"), None);
    assert_eq!(year("2024-01-01"), Some(2024));
}
