use super::{Identification, Identify, Source};
#[cfg(debug_assertions)]
use crate::Catalog;
use crate::{
    api::Endpoint,
    mymedia::metadata::v1::{ResolveRequest, ResolveResponse},
    source::Candidate,
};
#[cfg(debug_assertions)]
use axum::extract::Query;
use axum::{
    Json, Router,
    body::Bytes,
    http::StatusCode,
    routing::{get, post},
};
use buffa::Message;
use connectrpc::ErrorCode;
use serde_json::{Value, json};
#[cfg(debug_assertions)]
use std::{collections::HashMap, env, process::Command, thread};
use tokio::net::TcpListener;

fn query(title: &str) -> Identify {
    Identify {
        title: title.into(),
        year: "2010".into(),
        anime: false,
        season: String::new(),
        episode: String::new(),
        group: String::new(),
        allow_movie_alias: false,
        allow_series_alias: false,
    }
}

async fn site(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

fn movie(base: &str) -> Source {
    let mut source = Source::new("tmdb", "en", "movie".into(), String::new()).unwrap();
    source.base = base.into();
    source
}

#[tokio::test]
async fn rejects_untrusted_work_ids_unapproved_aliases_and_invalid_candidates() {
    let route = post(|body: Bytes| async move {
        let req = ResolveRequest::decode_from_slice(&body).unwrap();
        let action: Value = serde_json::from_str(&req.action_json).unwrap();
        let work = |provider: &str, id: &str, fields: Value| json!({"Work":{"provider":provider,"id":id,"fields":fields}});
        let hits = |id: &str| json!({"Unresolved":[Candidate {external_id:id.into(), ..Default::default()}]});
        let value = match action["Collect"]["title"].as_str().unwrap() {
            "alias" => work("wikidata", "Q8", json!({"title":"Film"})),
            "other" => work("tvmaze", "8", json!({})),
            "bad id" => work("tmdb", "Q8", json!({})),
            "bad fields" => work("tmdb", "8", json!([])),
            "valid hit" => hits("9"),
            "invalid hit" => hits("0"),
            _ => json!({"malformed":true}),
        };
        (
            [("content-type", "application/proto")],
            ResolveResponse {
                result_json: value.to_string(),
                ..Default::default()
            }
            .encode_to_vec(),
        )
    });
    let base =
        site(Router::new().route("/mymedia.metadata.v1.MetadataService/Resolve", route)).await;
    let mut source = movie(&base);
    source.endpoint = Ok(Some(Endpoint::new(&base, "token").unwrap()));
    for (title, allow) in [
        ("alias", false),
        ("other", true),
        ("bad id", true),
        ("bad fields", false),
        ("invalid hit", false),
        ("invalid shape", false),
    ] {
        let mut input = query(title);
        input.allow_movie_alias = allow;
        assert_eq!(
            source.identify(input).await.err().unwrap().code,
            ErrorCode::FailedPrecondition
        );
    }
    let mut alias = query("alias");
    alias.allow_movie_alias = true;
    let Identification::Work {
        provider,
        id,
        fields,
    } = source.identify(alias).await.unwrap()
    else {
        panic!("expected verified alias")
    };
    assert_eq!((provider.as_str(), id.as_str()), ("wikidata", "Q8"));
    assert_eq!(fields["title"], "Film");
    let Identification::Unresolved(hits) = source.identify(query("valid hit")).await.unwrap()
    else {
        panic!("expected a review candidate")
    };
    assert_eq!(hits[0].external_id, "9");
}

#[tokio::test]
async fn verifies_one_exact_work_and_keeps_ambiguous_or_empty_results_for_review() {
    let app = Router::new()
        .route(
            "/search/movie",
            get(|| async {
                Json(json!({"results":[
                    {"id":9,"title":"Film","release_date":"2010-06-01"},
                    {"id":10,"title":"Film","release_date":"2010-04-02"},
                    {"id":11,"title":"Only","release_date":"2010-04-02"}
                ]}))
            }),
        )
        .route(
            "/movie/11",
            get(|| async { Json(json!({"id":11,"title":"Only"})) }),
        );
    let source = movie(&site(app).await);
    assert_eq!(
        source
            .identified("99".into(), &query("Gone"))
            .await
            .err()
            .unwrap()
            .code,
        ErrorCode::NotFound
    );
    let Identification::Work {
        provider,
        id,
        fields,
    } = source.identify(query("Only")).await.unwrap()
    else {
        panic!("expected single hit")
    };
    assert_eq!(provider, "tmdb");
    assert_eq!(id, "11");
    assert_eq!(fields["title"], "Only");
    let Identification::Unresolved(hits) = source.identify(query("Film")).await.unwrap() else {
        panic!("ambiguous movie accepted")
    };
    assert_eq!(hits.len(), 3);
    let base = site(
        Router::new()
            .route(
                "/search/movie",
                get(|| async { Json(json!({"results":[]})) }),
            )
            .route("/search/shows", get(|| async { Json(json!([])) })),
    )
    .await;
    let source = movie(&base);
    let mut input = query("Absent");
    for allow in [false, true] {
        input.allow_movie_alias = allow;
        input.year = String::new();
        assert!(
            matches!(source.identify(input.clone()).await.unwrap(), Identification::Unresolved(hits) if hits.is_empty())
        );
    }
    let mut tv = Source::new("tvmaze", "en", "tv".into(), String::new()).unwrap();
    tv.base = base;
    assert!(
        matches!(tv.identify(input.clone()).await.unwrap(),Identification::Unresolved(hits) if hits.is_empty())
    );
    input.allow_series_alias = true;
    assert!(
        matches!(tv.identify(input).await.unwrap(),Identification::Unresolved(hits) if hits.is_empty())
    );
}

#[tokio::test]
async fn preserves_the_primary_failure_when_no_alias_is_verified() {
    for status in [StatusCode::UNAUTHORIZED, StatusCode::BAD_GATEWAY] {
        let base =
            site(Router::new().route("/search/movie", get(move || async move { status }))).await;
        let mut input = query("Film");
        input.year.clear();
        assert!(movie(&base).identify(input.clone()).await.is_err());
        input.allow_movie_alias = true;
        let error = movie(&base).identify(input).await.err().unwrap();
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert_eq!(Source::transient(&error), status.is_server_error());
    }
}

// Only the child sees the loopback origin for the second, internally created source.
#[cfg(debug_assertions)]
#[tokio::test]
async fn verifies_movie_and_series_aliases_against_the_fallback_edition() {
    const CHILD: &str = "MYMEDIA_TEST_IDENTIFY_PORT";
    if let Ok(port) = env::var(CHILD) {
        assert_eq!(env::var("MYMEDIA_FIXTURE_PORT").unwrap(), port);
        let mut input = query("Film");
        input.allow_movie_alias = true;
        for path in ["empty", "outage"] {
            let source = movie(&format!("http://127.0.0.1:{port}/{path}"));
            let Identification::Work {
                provider,
                id,
                fields,
            } = source.identify(input.clone()).await.unwrap()
            else {
                panic!("verified movie missing")
            };
            assert_eq!((provider.as_str(), id.as_str()), ("wikidata", "Q1"));
            assert_eq!(fields["title"], "Film");
        }
        let mut input = query("远方");
        input.allow_series_alias = true;
        input.season = "1".into();
        input.episode = "2".into();
        let tv = Source::new("tvmaze", "zh-CN", "tv".into(), String::new()).unwrap();
        let mut invalid = input.clone();
        invalid.title = "查询失败".into();
        assert!(tv.search(&invalid.title, "2010", true).await.is_err());
        assert!(tv.identify(invalid).await.is_err());
        let mut unmatched = query("查询失败");
        unmatched.allow_movie_alias = true;
        assert!(
            movie(&format!("http://127.0.0.1:{port}/empty"))
                .identify(unmatched)
                .await
                .is_err()
        );
        let rejected = Catalog::new("", "")
            .unwrap()
            .resolve(ResolveRequest {
                provider: "tvmaze".into(),
                kind: "tv".into(),
                language: "zh-CN".into(),
                action_json: json!({"Series":{"title":"查询失败","year":"2010"}}).to_string(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert_eq!(rejected.code, ErrorCode::FailedPrecondition);
        let mut invalid = input.clone();
        invalid.episode = "3".into();
        assert_eq!(
            tv.identify(invalid).await.err().unwrap().code,
            ErrorCode::NotFound
        );
        let mut missing_episode = input.clone();
        missing_episode.episode.clear();
        missing_episode.season.clear();
        assert!(tv.identify(missing_episode).await.is_err());
        let results = tv.search("远方", "2010", true).await.unwrap();
        assert_eq!(results[0].external_id, "77");
        let Identification::Work {
            provider,
            id,
            fields,
        } = tv.identify(input).await.unwrap()
        else {
            panic!("verified series missing")
        };
        assert_eq!((provider.as_str(), id.as_str()), ("tvmaze", "77"));
        assert_eq!(fields["title"], "远方");
        assert_eq!(fields["episodeTitle"], "Arrival");
        assert_eq!(fields["wikidata"], "Q2");
        return;
    }
    let wiki = get(|Query(params): Query<HashMap<String, String>>| async move {
        if params
            .get("srsearch")
            .is_some_and(|q| q.contains("查询失败"))
        {
            return Json(json!({"query":{}}));
        }
        let claim = |v: Value| json!({"mainsnak":{"datavalue":{"value":v}}});
        let date = claim(json!({"time":"+2010-02-03T00:00:00Z","precision":11}));
        let film = json!({"id":"Q1","labels":{"en":{"value":"Film"}},
            "claims":{"P31":[claim(json!({"id":"Q11424"}))],"P577":[date]}});
        let show = json!({"id":"Q2","labels":{"zh":{"value":"远方"},"en":{"value":"Away"}},
            "claims":{"P31":[claim(json!({"id":"Q5398426"}))],"P580":[date],"P8600":[claim(json!("77"))]}});
        Json(if params["action"] == "query" {
            json!({"query":{"search":[{"title":"Q1"},{"title":"Q2"}]}})
        } else {
            json!({"entities":{"Q1":film,"Q2":show}})
        })
    });
    let app = Router::new()
        .route("/wikidata/w/api.php", wiki)
        .route(
            "/empty/search/movie",
            get(|| async { Json(json!({"results":[]})) }),
        )
        .route(
            "/outage/search/movie",
            get(|| async { StatusCode::BAD_GATEWAY }),
        )
        .route("/tvmaze/search/shows", get(|| async { Json(json!([])) }))
        .route(
            "/tvmaze/shows/77",
            get(|| async { Json(json!({"id":77,"name":"Away","premiered":"2010-02-03"})) }),
        )
        .route(
            "/tvmaze/shows/77/episodebynumber",
            get(|Query(params): Query<HashMap<String, String>>| async move {
                if params["number"] != "2" {
                    return Err(StatusCode::NOT_FOUND);
                }
                Ok(Json(
                    json!({"season":1,"number":2,"type":"regular","name":"Arrival"}),
                ))
            }),
        );
    let base = site(app).await;
    let name = thread::current().name().unwrap().to_owned();
    let result = tokio::task::spawn_blocking(move || {
        let port = base.rsplit_once(':').unwrap().1;
        Command::new(env::current_exe().unwrap())
            .args(["--exact", &name])
            .env(CHILD, port)
            .env("MYMEDIA_FIXTURE_PORT", port)
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
        "{result:?}"
    );
}
