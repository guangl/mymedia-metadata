use super::{Query as Episode, Results, sources::get};
use crate::{api::Endpoint, mapping::tests::truncated_response};
use axum::{
    Router,
    body::Bytes,
    extract::Query,
    http::StatusCode,
    routing::{get as route, post},
};
use buffa::Message;
use serde_json::json;
use std::{collections::HashMap, time::Duration};
use tokio::net::TcpListener;

#[tokio::test]
async fn community_response_limit_includes_json_whitespace() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let app = Router::new().route(
        "/",
        route(|Query(args): Query<HashMap<String, String>>| async move {
            match args["episode"].as_str() {
                "1" => Ok("{}".to_owned() + &" ".repeat(65534)),
                "2" => Ok("{}".to_owned() + &" ".repeat(65535)),
                "3" => Ok("invalid".to_owned()),
                _ => Err(StatusCode::NOT_FOUND),
            }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    assert_eq!(get(&url, &[("episode", "1")]).await, Some(json!({})));
    for episode in ["2", "3", "4"] {
        assert!(get(&url, &[("episode", episode)]).await.is_none());
    }
    task.abort();
}

#[test]
fn communities_intersect_matching_bounds_and_respect_local_evidence() {
    let a = json!({"intro":{"start_ms":16000,"end_ms":106042},"outro":{"start_ms":1330042,"end_ms":1420038}});
    let b = json!({"intro":[{"start_ms":16002,"end_ms":105646}],"credits":[{"start_ms":1330029,"end_ms":null}]});
    let duration = 1420.032;
    let merged = Results::merge(Some(a), Some(b.clone()), duration);
    assert_eq!(merged.ttl(), Duration::from_secs(21600));
    let (op, automatic) = merged.candidate("op", duration, None, false).unwrap();
    assert!(automatic);
    assert_eq!(
        (op.start, op.end, op.source.as_str()),
        (16.002, 105.646, "community")
    );
    assert!(
        merged
            .candidate("op", duration, Some((5., 105.)), false)
            .is_none()
    );
    assert!(!merged.candidate("op", duration, None, true).unwrap().1);
    let (ed, automatic) = merged.candidate("ed", duration, None, false).unwrap();
    assert!(!automatic);
    assert_eq!(ed.end, duration);
    assert!(
        merged
            .candidate("ed", duration, Some((1330., 1420.)), false)
            .unwrap()
            .1
    );
    let conflict = json!({"intro":{"start_ms":0,"end_ms":36000}});
    assert!(
        Results::merge(Some(conflict), Some(b.clone()), duration)
            .segments
            .is_empty()
    );
    let single = Results::merge(None, Some(b), duration);
    assert_eq!(single.segments[0].source, "theintrodb");
    assert_eq!(single.ttl(), Duration::from_secs(900));
    assert_eq!(Results::default().ttl(), Duration::from_secs(120));
}

#[test]
fn malformed_or_ambiguous_segments_are_discarded() {
    let intro =
        json!({"intro":{"start_ms":1000,"end_ms":200000},"outro":{"start_ms":0,"end_ms":300}});
    let tidb = json!({"intro":[{"start_ms":1000,"end_ms":9000},{}]});
    assert!(
        Results::merge(Some(intro), Some(tidb), 90.)
            .segments
            .is_empty()
    );
    let short = json!({"intro":{"start_ms":2000,"end_ms":3000}});
    let other = json!({"intro":[{"start_ms":4000,"end_ms":5000}]});
    assert!(
        Results::merge(Some(short), Some(other), 90.)
            .segments
            .is_empty()
    );
}

#[tokio::test]
async fn remote_uses_one_binary_request_and_never_falls_back_to_origins() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let app = Router::new().route(
        "/mymedia.metadata.v1.MetadataService/Segments",
        post(|body: Bytes| async move {
            let q = Episode::decode_from_slice(&body).unwrap();
            assert_eq!(q.imdb, "tt1234567");
            Results::merge(
                Some(json!({"intro":{"start_ms":1000,"end_ms":9000}})),
                None,
                q.duration,
            )
            .encode_to_vec()
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let endpoint = Endpoint::new(&url, "test").unwrap();
    let mut q = Episode {
        season: 1,
        episode: 1,
        duration: 90.,
        imdb: "tt1234567".into(),
        ..Default::default()
    };
    let result = q.lookup(Some(&endpoint)).await.unwrap();
    assert_eq!(result.segments[0].start, 1.);
    task.abort();
    let other = Endpoint::new(&format!("{url}bad/"), "test").unwrap();
    assert!(q.lookup(Some(&other)).await.is_none());
    q.episode = 0;
    assert!(q.lookup(None).await.is_none());
    q.episode = 1;
    q.tmdb = "file:///bad".into();
    assert!(q.lookup(None).await.is_none());
    q.tmdb.clear();
    q.tvdb = "bad".into();
    assert!(q.lookup(None).await.is_none());
}

#[test]
fn invalid_episode_and_remote_result_bounds_are_rejected() {
    let mut request = Episode {
        season: 1,
        episode: 2,
        duration: 600.,
        tmdb: "42".into(),
        ..Default::default()
    };
    assert!(request.valid());
    request.season = 0;
    assert!(!request.valid());
    request.season = 1;
    for duration in [0., f64::NAN] {
        request.duration = duration;
        assert!(!request.valid());
    }
    assert!(!super::valid_imdb("tt123"));
    assert!(!super::valid_imdb("tt123456x"));
    let entire = json!({"intro":{"start_ms":0,"end_ms":90000}});
    assert!(Results::merge(Some(entire), None, 90.).segments.is_empty());
    let mut result = Results::merge(
        Some(json!({"intro":{"start_ms":1000,"end_ms":9000}})),
        None,
        600.,
    );
    for (start, end, source) in [
        (-1., 5., "introdb"),
        (1., 601., "introdb"),
        (1., 302., "introdb"),
        (1., 20., "unknown"),
    ] {
        let segment = &mut result.segments[0];
        segment.start = start;
        segment.end = end;
        segment.source = source.into();
        assert!(result.candidate("op", 600., None, false).is_none());
    }
}

#[tokio::test]
async fn invalid_origin_is_unavailable() {
    assert!(get("invalid", &[]).await.is_none());
}

#[tokio::test]
async fn rejects_interrupted_responses_and_absent_candidates() {
    assert!(
        Results::default()
            .candidate("op", 600., None, false)
            .is_none()
    );
    let url = truncated_response().await;
    assert!(get(&url, &[]).await.is_none());
}
#[test]
fn identity_merges_only_consistent_series_ids_inside_the_library() {
    let mut item = super::Identity {
        root: "/lib".into(),
        path: "/lib/Show [TMDBid=42]/Season {tvdb-99}/a.mkv".into(),
        ..Default::default()
    }
    .normalized();
    assert_eq!(item.tmdb, "42");
    assert_eq!(item.tvdb, "99");
    assert!(item.needs_sidecar());
    for invalid in [
        "<broken",
        "<movie><imdbid>tt1234567</imdbid></movie>",
        "<tvshow><tmdbid>22</tmdbid><imdbid>tt1234567</imdbid></tvshow>",
    ] {
        item.nfo(invalid);
        assert!(item.imdb.is_empty());
    }
    item.nfo("<tvshow><title>A</title><uniqueid type='imdb'>tt1234567</uniqueid><tvdbid>99</tvdbid><tmdbid>42</tmdbid></tvshow>");
    assert!(!item.needs_sidecar());
    let mut empty = super::Identity {
        path: "/outer/[tmdb-44]/a.mkv".into(),
        root: "/other".into(),
        ..Default::default()
    }
    .normalized();
    assert!(empty.tmdb.is_empty());
    empty.nfo("<tvshow><imdbid>tt1234567</imdbid><tvdbid>3</tvdbid><tmdbid>7</tmdbid></tvshow>");
    assert_eq!(empty.imdb, "tt1234567");
    assert_eq!(empty.tmdb, "7");
    assert_eq!(empty.tvdb, "3");
    empty.path = "/file.mkv".into();
    empty.root = "/".into();
    empty.folder_tags();
    empty.nfo("<tvshow><imdbid>tt9999999</imdbid></tvshow>");
    empty.add("imdb", "tt9999999");
    assert_eq!(empty.imdb, "tt1234567");
}

#[tokio::test]
async fn peer_only_denies_direct_access() {
    crate::tests::PEER_ONLY
        .scope((), async {
            assert!(
                super::sources::get("http://127.0.0.1:1", &[])
                    .await
                    .is_none()
            );
        })
        .await;
}
