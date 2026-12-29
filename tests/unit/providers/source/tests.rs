use super::{NETWORK, Source, fetch_bytes, listed_link, matches_broadcast};
use crate::{
    api::Endpoint,
    mymedia::metadata::v1::{ResolveRequest, ResolveResponse},
    source::{Identification, Identify},
};
use axum::{
    Json, Router,
    body::{Bytes, HttpBody},
    http::StatusCode,
    routing::{get, post},
};
use buffa::Message;
use connectrpc::{ErrorCode, http_body::Frame};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
use std::{env, process::Command, thread};
use std::{
    future::poll_fn,
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn fixture(provider: &str, kind: &str, routes: Router) -> Source {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = Source {
        name: provider.into(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        key: String::new(),
        lang: "zh-CN".into(),
        kind: kind.into(),
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        batch: None,
    };
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    source
}

fn response(value: Value) -> axum::routing::MethodRouter {
    get(move || async move { Json(value) })
}

#[tokio::test]
async fn rejects_invalid_ids_and_incomplete_work_details() {
    let routes = Router::new()
        .route("/movie/1", response(json!({"id":2,"title":"另一部电影"})))
        .route("/movie/2", response(json!({"id":2})));
    let source = fixture("tmdb", "movie", routes).await;
    for id in ["Q1", "0", "1", "2"] {
        let error = source.detail(id, "", "", "").await.unwrap_err();
        assert_eq!(error.code, ErrorCode::FailedPrecondition, "{id}");
    }
}

#[tokio::test]
async fn movie_details_preserve_collection_ratings_credits_and_preferred_poster() {
    let movie = json!({
        "id":7, "title":"电影", "belongs_to_collection":{"id":9},
        "vote_average":8.2, "vote_count":42, "origin_country":["JP"],
        "release_dates":{"results":[
            {"iso_3166_1":"US","release_dates":[{"certification":""},{"certification":"PG"}]},
            {"iso_3166_1":"JP","release_dates":[]}
        ]},
        "images":{"posters":[
            {"file_path":"/en.jpg","iso_639_1":"en","width":900},
            {"file_path":"/zh.jpg","iso_639_1":"zh","width":600}
        ],"backdrops":[{"file_path":"/scene.jpg"}]},
        "credits":{"cast":[{"id":1,"name":"演员","character":"角色"}],
                   "crew":[{"id":2,"job":"Director","name":"导演"}]}
    });
    let source = fixture(
        "tmdb",
        "movie",
        Router::new().route("/movie/7", response(movie)),
    )
    .await;
    let fields = source.detail("7", "", "", "").await.unwrap();
    assert_eq!(fields["_movieId"], "7");
    assert_eq!(fields["_setMovie"], "7");
    assert_eq!(fields["_setId"], "9");
    assert_eq!(fields["classification"], "US PG");
    assert_eq!(fields["tmdbScore"], 8.2);
    assert_eq!(fields["tmdbVotes"], 42);
    assert_eq!(fields["country"], "JP");
    assert_eq!(
        fields["poster"],
        "https://image.tmdb.org/t/p/original/zh.jpg"
    );
    assert_eq!(
        fields["backdrop"],
        "https://image.tmdb.org/t/p/w500/scene.jpg"
    );
    assert_eq!(fields["actors"], "演员");
    assert_eq!(fields["characters"], "角色");
    assert_eq!(fields["directors"], "导演");
}

#[tokio::test]
async fn grouped_order_uses_its_own_season_and_zero_based_episode_numbers() {
    let show = json!({
        "id":1,"name":"剧集",
        "content_ratings":{"results":[{"iso_3166_1":"US","rating":"TV-G"}]},
        "seasons":[{"season_number":2,"name":"普通季","poster_path":"/season.jpg"}]
    });
    let groups = json!({"groups":[{"order":2,"name":"重排季","episodes":[
        {"order":1,"season_number":3,"episode_number":9,"name":"重逢"},
        {"order":0,"name":"起点"}
    ]}]});
    let routes = Router::new()
        .route("/tv/1", response(show))
        .route("/tv/episode_group/abc", response(groups.clone()))
        .route(
            "/tv/1/season/2/episode/2",
            response(json!({"episode_number":9})),
        );
    let source = fixture("tmdb", "tv", routes).await;
    let season = source.detail("1", "2", "", "").await.unwrap();
    assert_eq!(season["seasonTitle"], "普通季");
    assert_eq!(
        season["poster"],
        "https://image.tmdb.org/t/p/w500/season.jpg"
    );
    assert_eq!(season["classification"], "US TV-G");
    let grouped = source.detail("1", "2", "2", "abc").await.unwrap();
    assert_eq!(grouped["_groups"], groups["groups"]);
    assert_eq!(grouped["seasonTitle"], "重排季");
    assert!(grouped.get("seasonPoster").is_none());
    assert_eq!(grouped["episodeTitle"], "重逢");
    let mismatch = source.detail("1", "2", "2", "").await.unwrap_err();
    assert_eq!(mismatch.code, ErrorCode::FailedPrecondition);
    let missing = source.detail("1", "2", "3", "").await.unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert!(missing.to_string().contains("S02E03"));
}

#[tokio::test]
async fn bangumi_cast_is_optional_and_movie_identity_requires_animation() {
    let routes = Router::new()
        .route(
            "/subjects/1",
            response(json!({"id":1,"type":2,"name":"动画","rating":{"score":8,"total":5}})),
        )
        .route(
            "/subjects/1/characters",
            response(json!([
                {"id":5,"name":"角色","actors":[{"id":6,"name":"声优"}]}
            ])),
        )
        .route(
            "/subjects/2",
            response(json!({"id":2,"type":6,"name":"其他"})),
        );
    let source = fixture("bangumi", "movie", routes).await;
    let fields = source.detail("1", "", "", "").await.unwrap();
    assert_eq!(fields["_movieId"], "1");
    assert_eq!(fields["bangumiScore"], 8);
    assert_eq!(fields["bangumiVotes"], 5);
    assert_eq!(fields["characters"], "角色");
    assert_eq!(fields["voices"], "声优");
    let other = source.detail("2", "", "", "").await.unwrap();
    assert_eq!(other["title"], "其他");
    assert!(other.get("_movieId").is_none());
    assert!(other.get("_credits").is_none());
}

#[test]
fn broadcast_offset_needs_independent_number_and_matching_ids() {
    let mut ep = json!({"subject_id":7,"id":31,"type":0,"sort":3,"airdate":"2026-10-9\u{200b}"});
    let air = "2026-10-01".parse().unwrap();
    assert!(matches_broadcast(&ep, 7, 31, air, Some(3)));
    assert!(!matches_broadcast(&ep, 7, 31, air, None));
    assert!(!matches_broadcast(&ep, 7, 31, air, Some(4)));
    assert!(!matches_broadcast(&ep, 8, 31, air, Some(3)));
    assert!(!matches_broadcast(&ep, 7, 32, air, Some(3)));
    ep["type"] = json!(1);
    assert!(!matches_broadcast(&ep, 7, 31, air, Some(3)));
    ep["type"] = json!(0);
    ep["airdate"] = json!("2026-10-10");
    assert!(!matches_broadcast(&ep, 7, 31, air, Some(3)));
    ep["airdate"] = json!("2026-10-01\u{200b}");
    assert!(matches_broadcast(&ep, 7, 31, air, None));
}

#[test]
fn batch_requires_one_complete_episode_from_the_expected_subject() {
    let row = json!({"id":22,"subject_id":11,"type":0,"name":"第13話","name_cn":"","desc":""});
    let page = json!({"data":[row]});
    assert_eq!(listed_link(&page, 11, 22), Some(&row));
    assert!(listed_link(&page, 12, 22).is_none());
    assert!(listed_link(&page, 11, 23).is_none());
    assert!(listed_link(&json!({"data":[row,row]}), 11, 22).is_none());
    assert!(
        listed_link(
            &json!({"data":[{"id":22,"subject_id":11,"type":0}]}),
            11,
            22
        )
        .is_none()
    );
}

#[tokio::test]
async fn one_resolve_returns_selected_episode_and_rejects_unrelated_work() {
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    let route = post(move |body: Bytes| async move {
        let request = ResolveRequest::decode_from_slice(&body).unwrap();
        assert_eq!(request.provider, "tvmaze");
        let action: Value = serde_json::from_str(&request.action_json).unwrap();
        assert_eq!(action["Collect"]["episode"], "2");
        assert!(!request.action_json.contains("library-secret"));
        assert!(!request.cache_scope.contains("library-secret"));
        let provider = if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            "tvmaze"
        } else {
            "tmdb"
        };
        let response =
            json!({"Work":{"provider":provider,"id":"47","fields":{"episodeTitle":"Day two"}}});
        (
            [("content-type", "application/proto")],
            ResolveResponse {
                result_json: response.to_string(),
                ..Default::default()
            }
            .encode_to_vec(),
        )
    });
    let mut source = fixture(
        "tvmaze",
        "tv",
        Router::new().route("/mymedia.metadata.v1.MetadataService/Resolve", route),
    )
    .await;
    source.endpoint = Ok(Some(Endpoint::new(&source.base, "library-secret").unwrap()));
    let mut query = Identify {
        title: "Film".into(),
        year: "2021".into(),
        anime: false,
        season: "1".into(),
        episode: "2".into(),
        group: String::new(),
        allow_movie_alias: false,
        allow_series_alias: true,
    };
    let Identification::Work { fields, .. } = source.identify(query.clone()).await.unwrap() else {
        panic!("no work")
    };
    assert_eq!(fields["episodeTitle"], "Day two");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    query.year = "2022".into();
    assert!(source.identify(query).await.is_err());
    assert_eq!(requests.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn configured_clients_require_local_keys_and_isolate_cache_domains() {
    let client = |key: &str, endpoint| {
        Source::configured_client("tmdb", "en", "movie".into(), key.into(), endpoint)
    };
    assert_eq!(
        client("", None).err().unwrap().code,
        ErrorCode::InvalidArgument
    );
    assert!(Source::configured_client("unknown", "en", "tv".into(), String::new(), None).is_err());
    let local = client("key", None).unwrap();
    let remote = client(
        "",
        Some(Endpoint::new("http://127.0.0.1:1", "token").unwrap()),
    )
    .unwrap();
    assert_ne!(local.cache_scope(), remote.cache_scope());
    assert_ne!(
        local.cache_scope(),
        client("other", None).unwrap().cache_scope()
    );
    let mut public =
        Source::configured_client("tvmaze", "en", "tv".into(), String::new(), None).unwrap();
    assert!(public.find_episode(2).await.is_err());
    public.name = "unknown".into();
    assert!(public.provider().is_err());
    public.key = "unused".into();
    public.base = "http://127.0.0.1:1".into();
    assert!(
        public
            .get("/")
            .build()
            .unwrap()
            .headers()
            .get("authorization")
            .is_none()
    );
}

#[tokio::test]
async fn rejects_oversized_payloads_and_classifies_timeout_and_connection_loss() {
    let app = Router::new()
        .route("/large", get(|| async { vec![0; 8 * 1024 * 1024 + 1] }))
        .route(
            "/slow",
            get(|| async { std::future::pending::<()>().await }),
        )
        .route(
            "/find/4",
            response(json!({"tv_episode_results":[{"id":9}]})),
        );
    let source = fixture("tmdb", "tv", app).await;
    assert_eq!(
        source.find_episode(4).await.unwrap()["tv_episode_results"][0]["id"],
        9
    );
    let large = fetch_bytes(source.get("/large")).await.unwrap_err();
    assert_eq!(large.code, ErrorCode::FailedPrecondition);
    let late = fetch_bytes(source.get("/slow").timeout(Duration::from_millis(30)))
        .await
        .unwrap_err();
    assert_eq!(late.code, ErrorCode::DeadlineExceeded);
    assert!(Source::transient(&late));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed = format!("http://{}/secret", listener.local_addr().unwrap());
    drop(listener);
    let err = fetch_bytes(reqwest::Client::new().get(closed))
        .await
        .unwrap_err();
    assert!(Source::transient(&err));
    assert!(!err.to_string().contains("secret"));
}

#[tokio::test]
async fn public_search_keeps_undated_candidates_while_filtering_foreign_years_and_bad_ids() {
    let rows = json!([
        {"show":{"id":0,"name":"Invalid"}},
        {"show":{"id":1,"name":"Old","premiered":"2008-01-01"}},
        {"show":{"id":2,"name":"Undated","summary":"<p>Premiere</p>"}},
        {"show":{"id":3,"name":"Current","premiered":"2010-01-01"}}
    ]);
    let tv = fixture(
        "tvmaze",
        "tv",
        Router::new().route("/search/shows", response(rows)),
    )
    .await;
    let hits = tv.search("Title", "2010", true).await.unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].summary, "Premiere");
    assert_eq!(hits[1].external_id, "3");
    assert!(tv.search("Title", "2010", false).await.is_ok());
    assert_eq!(tv.candidates("Title", "2010", true).await.unwrap().len(), 2);
    let empty = fixture(
        "tvmaze",
        "tv",
        Router::new().route("/search/shows", response(json!([]))),
    )
    .await;
    assert!(empty.search("Latin", "", true).await.unwrap().is_empty());
    let mut bgm = fixture(
        "bangumi",
        "tv",
        Router::new().route(
            "/search/subjects",
            post(|| async { Json(json!({"data":[{"id":2,"name":"Nova","name_cn":"星星"}]})) }),
        ),
    )
    .await;
    bgm.lang = "en".into();
    assert_eq!(bgm.search("Nova", "", true).await.unwrap()[0].title, "Nova");
    let wiki = fixture(
        "wikidata",
        "tv",
        Router::new().route(
            "/w/api.php",
            response(json!({"search":[{"id":"Q1","label":"Work"}]})),
        ),
    )
    .await;
    assert_eq!(
        wiki.search("Work", "", false).await.unwrap()[0].external_id,
        "Q1"
    );
}

#[tokio::test]
async fn falls_back_to_episode_detail_on_batch_failures_or_invalid_broadcast_rows() {
    let day = "2026-01-01".parse().unwrap();
    let row = json!({"id":7,"subject_id":3,"type":0,"name":"Arrival","name_cn":"抵达","desc":"","airdate":"bad"});
    assert!(!matches_broadcast(&row, 3, 7, day, None));
    let mut wrong = row.clone();
    wrong["type"] = json!(1);
    assert!(listed_link(&json!({"data":[wrong]}), 3, 7).is_none());
    let mut wrong = row.clone();
    wrong["name_cn"] = Value::Null;
    assert!(listed_link(&json!({"data":[wrong]}), 3, 7).is_none());
    let mut detail = row.clone();
    detail["airdate"] = json!("2026-01-04");
    detail["sort"] = json!(101);
    assert!(!matches_broadcast(&detail, 3, 7, day, Some(0)));
    for listing in [
        response(json!({"data":[row]})),
        get(|| async { StatusCode::BAD_GATEWAY }),
    ] {
        let mut source = fixture(
            "bangumi",
            "tv",
            Router::new()
                .route("/episodes", listing)
                .route("/episodes/7", response(detail.clone())),
        )
        .await;
        source.batch = Some((source.base.clone(), Instant::now()));
        source.key = "fixture".into();
        assert!(source.linked_episode(3, 7, day, Some(1)).await.is_err());
        assert_eq!(
            source.linked_episode(3, 7, day, Some(101)).await.unwrap()["id"],
            7
        );
    }
}

#[tokio::test]
async fn a_cached_refusal_consumes_no_extra_request_after_the_deadline() {
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let route = get(move || async move {
        count.fetch_add(1, Ordering::SeqCst);
        StatusCode::UNAUTHORIZED
    });
    let mut source = fixture("bangumi", "tv", Router::new().route("/episodes/7", route)).await;
    source.batch = Some((source.base.clone(), Instant::now()));
    source.key = "expired".into();
    let refusal = source.shared(source.get("/episodes/7")).await.unwrap_err();
    let cached = source
        .episode_document("/7", Duration::ZERO)
        .await
        .unwrap_err();
    assert_eq!(refusal.to_string(), cached.to_string());
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

// Closing the process-wide permit pool must never affect parallel tests.
#[tokio::test]
async fn queued_episode_scans_respect_deadlines_and_network_shutdown() {
    const CHILD: &str = "MYMEDIA_TEST_SOURCE_SHUTDOWN";
    if env::var(CHILD).as_deref() != Ok("1") {
        let output = Command::new(env::current_exe().unwrap())
            .args(["--exact", thread::current().name().unwrap()])
            .env(CHILD, "1")
            .env("MYMEDIA_FIXTURE_PORT", "invalid-port")
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        return;
    }
    let mut source = Source::new("bangumi", "en", "tv".into(), String::new()).unwrap();
    source.base = "http://127.0.0.1:1".into();
    let _permits = NETWORK.acquire_many(3).await.unwrap();
    tokio::time::pause();
    let error = source.bangumi_episode("23", 1, 3).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::DeadlineExceeded);
    NETWORK.close();
    let error = source
        .episode_document("/3", Duration::from_secs(1))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::FailedPrecondition);
    source.base = "https://api.bgm.tv/v0".into();
    assert!(source.anibt("23").await.is_none());
}

#[tokio::test]
async fn transport_disconnects_before_headers_are_retryable_without_exposing_the_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/private-title", listener.local_addr().unwrap());
    let close = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut input = [0u8; 4096];
        assert!(socket.read(&mut input).await.unwrap() > 0);
        socket.shutdown().await.unwrap();
    };
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let ((), reply) = tokio::join!(close, fetch_bytes(client.get(address)));
    let err = reply.unwrap_err();
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert!(Source::transient(&err));
    assert!(!format!("{err:?}").contains("private-title"));
}

struct Interrupted;

impl HttpBody for Interrupted {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        Poll::Ready(Some(Err(io::ErrorKind::UnexpectedEof.into())))
    }
}

#[tokio::test]
async fn interrupted_stream_is_a_retryable_transport_error() {
    let mut body = reqwest::Body::wrap(Interrupted);
    let error = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
        .await
        .unwrap()
        .unwrap_err();
    assert!(error.is_body());
    assert!(Source::transient(&super::request_error(error)));
}

#[tokio::test]
async fn rejects_invalid_provider_and_malformed_candidate_or_episode_lists() {
    let source = fixture(
        "tvmaze",
        "tv",
        Router::new().route("/search/shows", response(json!({}))),
    )
    .await;
    assert_eq!(
        source
            .search("Series", "2010", true)
            .await
            .err()
            .unwrap()
            .code,
        ErrorCode::FailedPrecondition
    );
    assert_eq!(
        Source::wikipedia()
            .search("Series", "2010", true)
            .await
            .err()
            .unwrap()
            .code,
        ErrorCode::FailedPrecondition
    );
    assert!(listed_link(&json!({"data":{}}), 1, 1).is_none());
}

#[tokio::test]
async fn disconnect_after_headers_is_not_an_empty_provider_response() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/private-title", listener.local_addr().unwrap());
    let serve = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut input = [0u8; 4096];
        assert!(socket.read(&mut input).await.unwrap() > 0);
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 80\r\nConnection: close\r\n\r\n{}")
            .await
            .unwrap();
        socket.shutdown().await.unwrap();
    };
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let ((), result) = tokio::join!(serve, fetch_bytes(client.get(url)));
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert!(!format!("{error:?}").contains("private-title"));
}
