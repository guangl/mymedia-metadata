use super::unique_match;
use crate::source::{Candidate, Executor, Fetch, Response, Source};
use axum::{
    Json, Router,
    extract::Query,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use connectrpc::{ConnectError, ErrorCode};
use serde_json::json;
use std::{collections::HashMap, sync::Arc, time::Instant};
use tokio::net::TcpListener;

#[tokio::test]
async fn tvmaze_work_and_episode_descriptions_are_plain_text_before_translation() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let src = Source {
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        batch: None,
        name: "tvmaze".into(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        key: String::new(),
        lang: "zh-CN".into(),
        kind: "tv".into(),
    };
    let app = Router::new()
        .route("/shows/4908", get(|| async {
            Json(json!({"id":4908,"name":"Pioneer One","summary":"<p>A <b>space</b> drama.</p>"}))
        }))
        .route("/shows/4908/episodebynumber", get(|| async {
            Json(json!({"name":"Arrival","summary":"<p>One &amp; two.</p>"}))
        }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let fields = src.detail("4908", "1", "1", "").await.unwrap();
    assert_eq!(fields["summary"], "A space drama.");
    assert_eq!(fields["episodeTitle"], "Arrival");
    assert_eq!(fields["episodeSummary"], "One & two.");
    server.abort();
}

#[test]
fn matches_scanner_width_without_discarding_significant_punctuation() {
    let mut hits = vec![Candidate {
        title: "超辉夜姬！".into(),
        year: "2026".into(),
        external_id: "1575337".into(),
        ..Default::default()
    }];
    assert_eq!(
        unique_match(&hits, "超辉夜姬!", "2026").as_deref(),
        Some("1575337")
    );
    assert_eq!(unique_match(&hits, "超辉夜姬!", "2013"), None);
    assert_eq!(unique_match(&hits, "超辉夜姬", "2026"), None);
    hits.push(Candidate {
        title: "超辉夜姬!".into(),
        external_id: "2".into(),
        ..hits[0].clone()
    });
    assert_eq!(unique_match(&hits, "超辉夜姬!", "2026"), None);
}

#[test]
fn requires_one_distinct_identity_and_preserves_year_constraints() {
    let candidate = |id: &str, year: &str| Candidate {
        original: "The  Show".into(),
        external_id: id.into(),
        year: year.into(),
        ..Default::default()
    };
    let hits = [
        candidate("7", "2020"),
        candidate("7", "2020"),
        candidate("8", "2021"),
    ];
    assert_eq!(
        unique_match(&hits, "the show", "2020").as_deref(),
        Some("7")
    );
    assert_eq!(unique_match(&hits, "The Show", ""), None);
    assert_eq!(unique_match(&hits, "The Show", "2022"), None);
    assert_eq!(unique_match(&hits, " ", "2020"), None);
}

#[tokio::test]
async fn collects_only_verified_missing_fields_and_rejects_duplicate_numbers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut src = Source {
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        batch: None,
        name: "bangumi".into(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        key: String::new(),
        lang: "zh-CN".into(),
        kind: "tv".into(),
    };
    let app = Router::new()
        .route("/search/subjects",post(||async {Json(json!({"data":[{"name":"Show","id":42,"type":6},{"name":"Anime","id":43,"type":2}]}))}))
        .route("/subjects/42",get(||async {Json(json!({"id":42,"summary":"简介","rating":{"score":8},"tags":[{"name":"科幻"}]}))}))
        .route("/episodes",get(||async {Json(json!({"data":[
            {"subject_id":42,"type":0,"ep":3,"airdate":"2026-01-01","name_cn":"重逢","desc":"第三集剧情"},
            {"subject_id":43,"type":0,"ep":3},
            {"subject_id":42,"type":1,"sort":3},
            {"ep":4},{"ep":4}
        ]}))}));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    assert_eq!(
        src.resolve("12", "Show", "", false, &mut Vec::new())
            .await
            .unwrap()
            .as_deref(),
        Some("12")
    );
    assert_eq!(
        src.resolve("", "Show", "", false, &mut Vec::new())
            .await
            .unwrap()
            .as_deref(),
        Some("42")
    );
    assert_eq!(
        src.resolve("", "Show", "", true, &mut Vec::new())
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        src.resolve("", "Anime", "", true, &mut Vec::new())
            .await
            .unwrap()
            .as_deref(),
        Some("43")
    );
    let mut fields = json!({"title":"主来源","episodeAirDate":"2026-01-01"});
    src.supplement("42", "2", "3", &mut fields).await.unwrap();
    assert_eq!(
        fields,
        json!({"title":"主来源","episodeAirDate":"2026-01-01","summary":"简介","tags":"科幻",
        "episodeTitle":"重逢","episodeSummary":"第三集剧情","bangumiScore":8,"bangumiVotes":null})
    );
    assert!(src.bangumi_episode("42", 2, 4).await.is_err());
    let mut other = json!({"episodeAirDate":"2026-01-02","summary":"已有简介"});
    src.supplement("42", "2", "3", &mut other).await.unwrap();
    assert_eq!(other["summary"], "已有简介");
    assert!(other.get("episodeTitle").is_none());
    src.lang = "en-US".into();
    let mut english = json!({});
    src.supplement("42", "2", "3", &mut english).await.unwrap();
    assert_eq!(english["bangumiScore"], 8);
    assert!(english.get("summary").is_none());
    src.name = "wikidata".into();
    assert!(
        src.resolve("", "Show", "", false, &mut Vec::new())
            .await
            .unwrap()
            .is_none()
    );
    assert!(src.supplement("42", "2", "3", &mut english).await.is_err());
    server.abort();
}

#[tokio::test]
async fn uses_a_complete_bangumi_subject_after_an_outage_only_for_regular_episodes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = Source {
        name: "bangumi".into(),
        base: format!("http://{}/v0", listener.local_addr().unwrap()),
        lang: "zh-CN".into(),
        kind: "tv".into(),
        key: "fixture".into(),
        batch: None,
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
    };
    let app = Router::new()
        .route(
            "/v0/episodes",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer fixture");
                StatusCode::BAD_GATEWAY
            }),
        )
        .route(
            "/subject/42",
            get(|headers: HeaderMap| async move {
                assert!(!headers.contains_key("authorization"));
                Json(json!({"id":42,"type":2,"eps_count":2,"eps":[
                    {"id":10,"sort":1,"type":0},{"id":11,"sort":2,"type":0,"subject_id":42}
                ]}))
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut entries = Vec::new();
    source
        .visit_episodes("42", false, &mut |n, ep| {
            entries.push((n, ep["id"].as_u64().unwrap()));
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(entries, [(1, 10), (2, 11)]);
    let mut called = Vec::new();
    let error = source
        .visit_episodes("42", false, &mut |n, _| {
            called.push(n);
            Err(ConnectError::failed_precondition("episode rejected"))
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::FailedPrecondition);
    assert_eq!(called, [1]);
    assert!(
        source
            .visit_episodes("42", true, &mut |_, _| panic!(
                "specials are not interchangeable"
            ))
            .await
            .is_err()
    );
    server.abort();
}

struct AnimeCache;
impl Executor for AnimeCache {
    fn execute<'a>(&'a self, _: Fetch<'a>) -> Response<'a> {
        Box::pin(async {
            Ok(json!({"ok":true,"data":{"byWeekday":[{"animes":[
                {"kind":"TV","bgmId":"93","animeId":22,"title":{"primary":"Night"}}
            ]}]}}))
        })
    }
}

#[tokio::test]
async fn recovers_anime_details_from_the_host_cache_only_for_public_bangumi_ids() {
    let mut source = Source::new("bangumi", "en", "tv".into(), String::new())
        .unwrap()
        .with_executor(Arc::new(AnimeCache), Ok(None));
    source.batch = Some(("cached-anime-fixture".into(), Instant::now()));
    source.base = "https://api.bgm.tv/v0".into();
    assert!(source.anibt("not-an-id").await.is_none());
    let result = source.anibt("93").await.unwrap();
    assert_eq!(result["title"], "Night");
    assert_eq!(result["_anibt"], 22);
}

async fn origin(routes: Router) -> Source {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut source = Source::new("bangumi", "zh-CN", "tv".into(), String::new()).unwrap();
    source.base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    source
}

#[tokio::test]
async fn never_infers_a_unique_episode_from_an_incomplete_catalogue_or_wrong_legacy_subject() {
    let route = get(|Query(q): Query<HashMap<String, String>>| async move {
        match (q["subject_id"].as_str(), q["offset"].as_str()) {
            ("1", "0") => {
                Json(json!({"data":vec![json!({"ep":0});100],"total":101})).into_response()
            }
            ("1", "100") => Json(json!({"data":[{"ep":8}],"total":101})).into_response(),
            ("2", "0") => Json(json!({"data":[{"ep":8}],"total":30})).into_response(),
            ("3", _) => StatusCode::FORBIDDEN.into_response(),
            ("7", _) => Json(json!({"data":{}})).into_response(),
            ("6", _) => Json(json!({"data":vec![json!({});100],"total":10001})).into_response(),
            ("4", "0") => Json(json!({"data":vec![json!({});100]})).into_response(),
            _ => StatusCode::BAD_GATEWAY.into_response(),
        }
    });
    let mut src = origin(
        Router::new()
            .route("/episodes", route)
            .route(
                "/subject/5",
                get(|| async { Json(json!({"id":6,"type":2})) }),
            )
            .route(
                "/subject/8",
                get(|| async {
                    Json(json!({"id":8,"type":2,"eps_count":2,"eps":[{"type":0,"sort":1,"id":11}]}))
                }),
            ),
    )
    .await;
    assert_eq!(src.bangumi_episode("1", 1, 8).await.unwrap()["ep"], 8);
    assert!(src.bangumi_episode("1", 1, 9).await.is_err());
    for id in ["2", "3", "4", "5", "6", "7", "bad"] {
        assert!(src.bangumi_episode(id, 1, 8).await.is_err());
    }
    assert_eq!(
        src.bangumi_episode("8", 1, 1).await.unwrap_err().code,
        ErrorCode::Unavailable
    );
    src.name = "tvmaze".into();
    assert!(src.bangumi_episode("5", 1, 8).await.is_err());
}

#[tokio::test]
async fn supplements_only_missing_or_foreign_fields_and_rejects_mismatched_ids() {
    let subject = get(|| async {
        Json(json!({"id":1,"name_cn":"春天","summary":"English text","tags":[{"name":"Drama"}]}))
    });
    let episodes = get(|| async {
        Json(json!({"data":[
            {"ep":1,"name_cn":"第一集","desc":"English placeholder","airdate":"2020-01-01"},
            {"ep":2,"name_cn":"相逢","desc":"多年以后他回来了。","airdate":"2020-01-01"}
        ]}))
    });
    let routes = Router::new()
        .route("/subjects/1", subject)
        .route("/subjects/2", get(|| async { Json(json!({"id":3})) }))
        .route("/episodes", episodes);
    let src = origin(routes).await;
    let mut fields = json!({"title":"Spring","summary":"Kept","tags":"原有","episodeAirDate":"2020-01-01","episodeTitle":"Original","episodeSummary":"Old"});
    for id in ["bad", "2", "3"] {
        assert!(src.supplement(id, "1", "1", &mut fields).await.is_err());
    }
    let mut missing = fields.clone();
    assert_eq!(
        src.supplement("1", "1", "999", &mut missing)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    assert_eq!(missing["episodeTitle"], "Original");
    for (s, e) in [("0", "1"), ("1", "0"), ("1", "1")] {
        src.supplement("1", s, e, &mut fields).await.unwrap();
    }
    assert_eq!(fields["title"], "春天");
    assert_eq!(fields["summary"], "Kept");
    assert_eq!(fields["tags"], "原有");
    assert_eq!(fields["episodeTitle"], "Original");
    assert_eq!(fields["episodeSummary"], "Old");
    src.supplement("1", "1", "2", &mut fields).await.unwrap();
    assert_eq!(fields["episodeTitle"], "相逢");
    assert_eq!(fields["episodeSummary"], "多年以后他回来了。");
    for (title, summary) in [
        ("已翻译", "Old"),
        ("Original", "已有剧情"),
        ("已翻译", "已有剧情"),
    ] {
        fields["episodeTitle"] = json!(title);
        fields["episodeSummary"] = json!(summary);
        src.supplement("1", "1", "2", &mut fields).await.unwrap();
        if title == "Original" {
            assert_eq!(fields["episodeTitle"], "相逢");
        }
        if title == "已翻译" {
            assert_eq!(fields["episodeTitle"], title);
        }
        if summary == "已有剧情" {
            assert_eq!(fields["episodeSummary"], summary);
        }
    }
}

#[tokio::test]
async fn remote_failures_leave_local_fields_and_unresolved_candidates_intact() {
    let mut source = origin(Router::new()).await;
    source.endpoint = Err(ConnectError::invalid_argument("invalid service endpoint"));
    let mut hits = vec![Candidate {
        title: "preserved".into(),
        ..Default::default()
    }];
    let error = source
        .resolve("", "Show", "", true, &mut hits)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "preserved");
    let mut fields = json!({"title":"已有片名"});
    let error = source
        .supplement("1", "1", "1", &mut fields)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert_eq!(fields, json!({"title":"已有片名"}));
}
