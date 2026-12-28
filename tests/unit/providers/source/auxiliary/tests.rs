use super::Auxiliary;
use crate::{
    api::Endpoint,
    mymedia::metadata::v1::{ResolveRequest, ResolveResponse},
    source::{Executor, Fetch, Response, Source},
};
use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, header::CONTENT_TYPE},
    routing::{get, post},
};
use buffa::Message;
use connectrpc::ErrorCode;
use serde_json::{Value, json};
use std::future::pending;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
use tokio::{net::TcpListener, time};

async fn fixture(provider: &str, kind: &str, records: &[(&str, Value)]) -> Source {
    let mut routes = Router::new();
    for (path, value) in records {
        let value = value.clone();
        routes = routes.route(path, get(move || async move { Json(value) }));
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut source = Source::new(provider, "zh-CN", kind.into(), String::new()).unwrap();
    source.base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    source
}

#[tokio::test]
async fn collection_requires_the_requested_movie_and_deduplicates_members() {
    let data = json!({"id":9,"name":"Film collection","parts":[
        {"id":7,"title":"Film 1","release_date":"2020-03-04"},{"id":7},{"id":0},
        {"id":8,"original_title":"Film 2","release_date":"2021-02-29"}
    ]});
    let source = fixture(
        "tmdb",
        "movie",
        &[
            ("/collection/9", data),
            ("/collection/10", json!({"id":9,"name":"Wrong"})),
            ("/collection/11", json!({"id":11})),
            (
                "/collection/12",
                json!({"id":12,"name":"Film collection","parts":{}}),
            ),
        ],
    )
    .await;
    let fields = json!({"_setId":"9","_setMovie":"7"});
    assert_eq!(source.collection_key(&fields).as_deref(), Some("9"));
    assert_eq!(source.collection_key(&json!({})), None);
    let result = source.collection_data("9", &fields).await.unwrap();
    assert_eq!(result.title, "Film collection");
    assert_eq!(result.parts.len(), 2);
    assert_eq!(result.parts[0]["date"], "2020-03-04");
    assert_eq!(result.parts[1]["date"], "");
    assert_eq!(result.parts[1]["title"], "Film 2");
    let request = |id: &str, movie: &str| Auxiliary::Collection {
        id: id.into(),
        movie: movie.into(),
    };
    let remote = source.auxiliary(request("9", "7")).await.unwrap();
    assert_eq!(remote["parts"], json!(result.parts));
    for (id, movie) in [
        ("../9", "7"),
        ("9", "0"),
        ("9", "1"),
        ("10", "7"),
        ("11", "7"),
        ("12", "7"),
        ("13", "7"),
    ] {
        assert!(source.auxiliary(request(id, movie)).await.is_err());
    }
    assert!(source.guide_mapping("1", "").is_none());
}

#[tokio::test]
async fn normalizes_bangumi_relations_and_preserves_special_episode_numbers() {
    let rows = json!([
        {"id":2,"type":2,"name":"Next","relation":"續集"},
        {"id":3,"type":2,"name":"劇場版"},
        {"id":4,"type":2,"name":"Before","relation":"前傳"},
        {"id":5,"type":2,"name":"Special","relation":"OVA"},
        {"id":6,"type":2,"name":"Side","relation":"番外篇"},
        {"id":7,"type":2,"name":"Film","relation":"电影版"},
        {"id":8,"type":2,"name":"剧场版"},
        {"id":9,"type":2,"name":"Other"},
        {"id":10,"type":2,"relation":"OVA"},
        {"id":11,"type":1},{"id":1,"type":2},{"id":0}
    ]);
    let source = fixture(
        "bangumi",
        "tv",
        &[
            ("/subjects/1/subjects", rows),
            (
                "/episodes",
                json!({"data":[{"type":0,"ep":1},{"type":1,"sort":2}]}),
            ),
        ],
    )
    .await;
    assert_eq!(source.guide_mapping("2", ""), Some("2"));
    let data = source.relation_entries("1").await.unwrap();
    assert_eq!(data.as_array().unwrap().len(), 7);
    assert_eq!(data[0]["relation"], "续作");
    assert_eq!(data[1]["relation"], "剧场版");
    assert_eq!(
        data,
        source
            .auxiliary(Auxiliary::Relations { id: "1".into() })
            .await
            .unwrap()
    );
    assert!(source.relation_entries("not-id").await.is_err());
    let schedule = source.schedule("1", "2", "", &Value::Null).await.unwrap();
    assert_eq!(schedule[0]["season"], 2);
    assert_eq!(schedule[1]["season"], 0);
    assert_eq!(schedule[1]["episode"], 2);
    assert!(source.schedule("1", "bad", "", &Value::Null).await.is_err());
}

#[tokio::test]
async fn fetches_only_season_numbers_and_handles_group_order_locally() {
    let source = fixture(
        "tmdb",
        "tv",
        &[(
            "/tv/5/season/2",
            json!({"episodes":[
                {"episode_number":1,"name":"Episode","air_date":"2024-02-29"},
                {"episode_number":2,"air_date":"2023-02-29"},{"episode_number":3,"air_date":"2024-2-29"},{},{"episode_number":0}
            ]}),
        )],
    )
    .await;
    let detail = json!({"_seasons":[{"season_number":2},{}],
        "_groups":[{},{"order":1,"episodes":[{"order":1},{},{"order":65535}]},
            {"order":65536,"episodes":[{"order":1}]}]});
    assert_eq!(source.guide_mapping("1", "group"), Some("group"));
    assert_eq!(source.guide_mapping("", "group"), None);
    let grouped = source.schedule("5", "1", "group", &detail).await.unwrap();
    assert_eq!(grouped.len(), 1);
    assert_eq!(grouped[0]["episode"], 2);
    let rows = source.schedule("5", "2", "", &detail).await.unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows[2]["air"].is_null());
    assert_eq!(rows[0]["air"], "2024-02-29");
    assert!(rows[1]["air"].is_null());
    let query = |seasons| Auxiliary::Schedule {
        id: "5".into(),
        season: 0,
        seasons,
    };
    assert_eq!(source.auxiliary(query(vec![2])).await.unwrap(), json!(rows));
    assert!(source.auxiliary(query(vec![1; 101])).await.is_err());
    assert!(
        serde_json::from_value::<Auxiliary>(json!({"Schedule":{
            "id":"5","season":0,"seasons":[],"detail":detail
        }}))
        .is_err()
    );
    let maze = fixture(
        "tvmaze",
        "tv",
        &[(
            "/shows/4/episodes",
            json!([
                {"season":1,"number":1,"airdate":"0000-01-01"},{}
            ]),
        )],
    )
    .await;
    let rows = maze.schedule("4", "1", "", &Value::Null).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0]["air"].is_null());
    assert!(maze.relation_entries("1").await.is_err());
}

#[tokio::test]
async fn sends_only_identity_and_season_numbers_in_one_resolve_per_query() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let route = post(move |headers: HeaderMap, body: Bytes| async move {
        assert_eq!(headers[CONTENT_TYPE], "application/proto");
        assert_eq!(headers["authorization"], "Bearer test-token");
        let req = ResolveRequest::decode_from_slice(&body).unwrap();
        let action: Value = serde_json::from_str(&req.action_json).unwrap();
        let response = match count.fetch_add(1, Ordering::SeqCst) {
            0 => {
                assert_eq!(
                    action,
                    json!({"Auxiliary":{"Schedule":{"id":"4","season":0,"seasons":[1,3]}}})
                );
                json!([{"season":1,"episode":1}])
            }
            1 => {
                assert_eq!(
                    action,
                    json!({"Auxiliary":{"Collection":{"id":"9","movie":"4"}}})
                );
                json!({"title":"Films","summary":"","poster":"","backdrop":"","parts":[]})
            }
            2 => {
                assert_eq!(action, json!({"Auxiliary":{"Relations":{"id":"12"}}}));
                json!([{"id":"13","relation":"续作"}])
            }
            _ => panic!("unexpected Resolve"),
        };
        (
            [(CONTENT_TYPE, "application/proto")],
            ResolveResponse {
                result_json: response.to_string(),
                ..Default::default()
            }
            .encode_to_vec(),
        )
    });
    let router = Router::new().route("/mymedia.metadata.v1.MetadataService/Resolve", route);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut source = Source::new("tmdb", "zh-CN", "tv".into(), String::new()).unwrap();
    source.endpoint = Ok(Some(Endpoint::new(&address, "test-token").unwrap()));
    let detail = json!({"_setMovie":"4","private":"local only","_seasons":[
        {"season_number":1,"private":"local only"},{"season_number":3}],
        "_groups":[{"order":2,"episodes":[{"order":0}]}]});
    assert_eq!(
        source.schedule("4", "2", "group", &detail).await.unwrap()[0]["season"],
        2
    );
    assert_eq!(
        source.schedule("4", "1", "", &detail).await.unwrap()[0]["season"],
        1
    );
    source.kind = "movie".into();
    assert_eq!(
        source.collection_data("9", &detail).await.unwrap().title,
        "Films"
    );
    source.kind = "tv".into();
    source.name = "bangumi".into();
    assert_eq!(source.relation_entries("12").await.unwrap()[0]["id"], "13");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    server.abort();
}

#[tokio::test]
async fn rejects_inapplicable_collection_and_schedule_actions_before_fetching() {
    let fields = json!({"_setId":"1","_setMovie":"2"});
    for provider in ["wikidata", "tmdb"] {
        let tv = fixture(provider, "tv", &[]).await;
        assert!(tv.collection_key(&fields).is_none());
        assert!(tv.collection_data("1", &fields).await.is_err());
        assert!(tv.fetch_schedule("..", 0, &[]).await.is_err());
        if provider == "wikidata" {
            assert!(tv.guide_mapping("1", "").is_none());
            assert!(tv.fetch_schedule("Q1", 0, &[]).await.is_err());
        }
    }
    let movie = fixture("tmdb", "movie", &[]).await;
    assert!(movie.fetch_schedule("1", 0, &[]).await.is_err());
}

struct Stalled;
impl Executor for Stalled {
    fn execute<'a>(&'a self, _: Fetch<'a>) -> Response<'a> {
        Box::pin(pending())
    }
}

#[tokio::test(start_paused = true)]
async fn limits_a_stalled_schedule_fetch_to_the_shared_deadline() {
    let mut source = fixture("tmdb", "tv", &[]).await;
    source = source.with_executor(Arc::new(Stalled), Ok(None));
    source.batch = Some(("stalled-schedule".into(), Instant::now()));
    let start = time::Instant::now();
    let error = source.fetch_schedule("438", 0, &[1]).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::FailedPrecondition);
    assert!(start.elapsed() >= Duration::from_secs(24));
}

#[tokio::test]
async fn distinguishes_missing_and_malformed_relations_and_schedules() {
    let tvmaze = fixture("tvmaze", "tv", &[("/shows/1/episodes", json!({}))]).await;
    let tmdb = fixture("tmdb", "tv", &[("/tv/1/season/1", json!({"episodes":{}}))]).await;
    let bangumi = fixture("bangumi", "tv", &[("/subjects/1/subjects", json!({}))]).await;
    for (id, code) in [
        ("1", ErrorCode::FailedPrecondition),
        ("2", ErrorCode::NotFound),
    ] {
        assert_eq!(
            tvmaze.fetch_schedule(id, 1, &[]).await.unwrap_err().code,
            code
        );
        assert_eq!(
            tmdb.fetch_schedule(id, 1, &[1]).await.unwrap_err().code,
            code
        );
        assert_eq!(bangumi.relation_entries(id).await.unwrap_err().code, code);
    }
    assert_eq!(
        bangumi.fetch_schedule("1", 1, &[]).await.unwrap_err().code,
        ErrorCode::NotFound
    );
}
