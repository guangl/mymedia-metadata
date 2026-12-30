use super::{Action, episode_fields, merge, select, service_error};
use crate::{
    Catalog,
    api::Endpoint,
    mymedia::metadata::v1::{LookupRequest, ResolveRequest, ResolveResponse},
    source::{Candidate, Identify, Source},
};
use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use buffa::Message;
use connectrpc::{ConnectError, ErrorCode};
use serde_json::{Value, json};
use std::time::Instant;
use tokio::net::TcpListener;

async fn site(routes: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    base
}

fn request(provider: &str, action: Value) -> ResolveRequest {
    ResolveRequest {
        provider: provider.into(),
        kind: "tv".into(),
        language: "en".into(),
        action_json: action.to_string(),
        ..Default::default()
    }
}

#[tokio::test]
async fn rejects_unknown_operations_invalid_locales_and_malformed_scopes_before_lookup() {
    let catalog = Catalog::new("", "").unwrap();
    for (provider, lang, kind, scope) in [
        ("unknown", "zh", "tv", ""),
        ("tvmaze", "", "tv", ""),
        ("tvmaze", &"x".repeat(36), "tv", ""),
        ("tvmaze", "en/us", "tv", ""),
        ("tvmaze", "zh-CN", "file", ""),
        ("tvmaze", "zh_CN", "tv", &"f".repeat(65)),
        ("tvmaze", "en", "tv", "abcg"),
        ("wikipedia", "ja", "tv", ""),
    ] {
        let error = catalog
            .client_for(provider, lang, kind, true, false, scope.into())
            .err()
            .unwrap();
        assert_eq!(error.code, ErrorCode::InvalidArgument);
    }
    let missing = catalog
        .client_for("tmdb", "en", "movie", false, false, String::new())
        .err()
        .unwrap();
    assert_eq!(missing.code, ErrorCode::FailedPrecondition);
    for action in [
        json!({"Find":{"tvdb":10,"url":"file:///invalid"}}),
        json!({"Unknown":{}}),
        json!({"Plot":{"fields":null}}),
        json!({"Title":{"maze":"2","fields":[]}}),
        json!({"Supplement":{"id":"2","season":"","episode":"","fields":false}}),
        json!({"Episode":{"season":"1","episode":"2","fields":123}}),
        json!({"Chinese":{"maze":"2","locale":"zh","season":"1","episode":"2","fields":"bad"}}),
    ] {
        let error = catalog
            .resolve(request("tvmaze", action))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidArgument);
    }
    assert_eq!(
        catalog
            .lookup(LookupRequest::default())
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    for movie in [true, false] {
        let input = LookupRequest {
            provider: "tvmaze".into(),
            language: "en".into(),
            movie,
            id: "Q1".into(),
            season: Some(1),
            episode: Some(2),
            ..Default::default()
        };
        assert_eq!(
            catalog.lookup(input).await.unwrap_err().code,
            ErrorCode::FailedPrecondition
        );
    }
}

#[tokio::test]
async fn batches_use_an_endpoint_specific_partition_and_send_only_verification_fields() {
    let original = json!({"title":"Film","date":"2010","imdb":"tt1234567","episodeTitle":"Act I",
        "summary":{"private":"secret"},"episodeSummary":["secret"],"path":"secret","_tvmazeEpisode":true});
    let projected = episode_fields(&original);
    assert_eq!(
        projected,
        json!({"title":"Film","date":"2010","imdb":"tt1234567","episodeTitle":"Act I","_tvmazeEpisode":true})
    );
    assert_eq!(
        select(&original, &["summary", "episodeSummary", "missing"]),
        json!({})
    );
    let mut patched = original.clone();
    merge(
        &mut patched,
        &json!({"title":"New","path":"injected"}),
        &["title", "episodeTitle"],
    );
    assert_eq!(patched["title"], "New");
    assert_eq!(patched["episodeTitle"], "Act I");
    assert_eq!(patched["path"], "secret");
    let route = post(|headers: HeaderMap, body: Bytes| async move {
        assert_eq!(headers["authorization"], "Bearer access");
        let req = ResolveRequest::decode_from_slice(&body).unwrap();
        assert_eq!(req.language, "zh-CN");
        assert_eq!(req.kind, "tv");
        assert_eq!(req.provider, "wikipedia");
        assert!(req.batch && req.refresh);
        assert_eq!(req.cache_scope.len(), 64);
        assert!(req.cache_scope.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(!req.action_json.contains("secret"));
        let action: Value = serde_json::from_str(&req.action_json).unwrap();
        assert_eq!(action["Episode"]["fields"]["episodeTitle"], "Act I");
        let response = ResolveResponse {
            result_json: json!({"episodeSummary":"Verified","title":"injected"}).to_string(),
            ..Default::default()
        };
        (
            [("content-type", "application/proto")],
            response.encode_to_vec(),
        )
    });
    let base =
        site(Router::new().route("/mymedia.metadata.v1.MetadataService/Resolve", route)).await;
    let mut source = Source::wikipedia();
    source.lang = "zh-CN".into();
    assert!(source.partition().is_empty());
    assert!(
        source
            .remote::<Value>(Action::Find { tvdb: 2 })
            .await
            .is_none()
    );
    source.endpoint = Err(ConnectError::invalid_argument("configuration"));
    assert_eq!(
        source.find_episode(2).await.unwrap_err().code,
        ErrorCode::InvalidArgument
    );
    source.endpoint = Ok(Some(Endpoint::new(&base, "access").unwrap()));
    assert!(source.partition().is_empty());
    source.batch = Some(("library-secret".into(), Instant::now()));
    source.refresh = Some(true);
    let scope = source.partition();
    assert_eq!(scope, source.clone().partition());
    let mut other = source.clone();
    other.batch = Some(("different-library".into(), Instant::now()));
    assert_ne!(scope, other.partition());
    other.batch = source.batch.clone();
    other.endpoint = Ok(Some(Endpoint::new(&base, "rotated").unwrap()));
    assert_ne!(scope, other.partition());
    let mut update = original;
    source
        .supplement_episode_summary(&mut update, "1", "2")
        .await
        .unwrap();
    assert_eq!(update["episodeSummary"], "Verified");
    assert_eq!(update["title"], "Film");
}

#[tokio::test]
async fn error_translation_keeps_authorization_quota_and_transient_failures_distinct() {
    let mut source = Source::new("tmdb", "en", "tv".into(), String::new()).unwrap();
    let routes = Router::new()
        .route(
            "/find/503",
            get(|| async { (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", "30")]) }),
        )
        .fallback(get(|uri: axum::http::Uri| async move {
            StatusCode::from_u16(uri.path().rsplit('/').next().unwrap().parse().unwrap()).unwrap()
        }));
    source.base = site(routes).await;
    for (status, code) in [
        (400, ErrorCode::FailedPrecondition),
        (401, ErrorCode::Unauthenticated),
        (403, ErrorCode::PermissionDenied),
        (404, ErrorCode::NotFound),
        (409, ErrorCode::FailedPrecondition),
        (429, ErrorCode::ResourceExhausted),
        (502, ErrorCode::Unavailable),
        (503, ErrorCode::ResourceExhausted),
        (504, ErrorCode::DeadlineExceeded),
    ] {
        let error = source
            .execute(Action::Find { tvdb: status })
            .await
            .unwrap_err();
        let mapped = service_error(error);
        assert_eq!(mapped.code, code, "status {status}");
        assert_eq!(Source::transient(&mapped), matches!(status, 502 | 504));
    }
}

#[tokio::test]
async fn handles_each_operation_without_unverified_external_identifiers() {
    let catalog = Catalog::new("", "").unwrap();
    let mut input = request(
        "wikidata",
        json!({"Identify":{"title":"Film","year":"2010","anime":false}}),
    );
    input.batch = true;
    input.cache_scope = "a".repeat(64);
    assert_eq!(catalog.resolve(input).await.unwrap(), json!([null, []]));
    let collect = json!({"Collect":{"title":"Film","year":"2010","season":"","episode":"","group":"",
        "anime":false,"allow_movie_alias":false,"allow_series_alias":false}});
    assert_eq!(
        catalog.resolve(request("wikidata", collect)).await.unwrap(),
        json!({"Unresolved":[]})
    );
    for (provider, action) in [
        ("wikidata", json!({"SeasonCast":["bad","1"]})),
        ("bangumi", json!({"Staff":"bad"})),
        (
            "wikidata",
            json!({"LinkedFields":["bad","tmdb","bad","",false]}),
        ),
        ("tvmaze", json!({"Maze":["bad","bad",["1","2"]]})),
        ("wikidata", json!({"Tvdb":["bad","bad",["1","2"]]})),
        ("wikidata", json!({"Douban":["bad","bad",false]})),
        ("wikidata", json!({"Movie":{"title":"Film","year":""}})),
        ("tvmaze", json!({"Series":{"title":"Film","year":""}})),
        ("tvmaze", json!({"Anime":{"id":"1"}})),
        ("wikidata", json!({"Title":{"maze":"2","fields":{}}})),
        ("wikipedia", json!({"Plot":{"fields":{}}})),
        (
            "wikipedia",
            json!({"Episode":{"season":"","episode":"","fields":{}}}),
        ),
        (
            "wikipedia",
            json!({"Chinese":{"maze":"2","locale":"zh","season":"1","episode":"2","fields":{}}}),
        ),
    ] {
        let mut input = request(provider, action);
        if input.action_json.contains("Chinese") {
            input.language = "zh".into();
        }
        assert!(catalog.resolve(input).await.unwrap().is_null());
    }
    for action in [
        json!({"Linked":{"subject":1,"episode":2,"air":"invalid","verified_number":null}}),
        json!({"Profiles":{"Person":"1"}}),
        json!({"Auxiliary":{"Relations":{"id":"1"}}}),
    ] {
        assert_eq!(
            catalog
                .resolve(request("tvmaze", action))
                .await
                .unwrap_err()
                .code,
            ErrorCode::FailedPrecondition
        );
    }
}

#[tokio::test]
async fn executes_search_broadcast_and_supplement_against_one_origin() {
    let app = Router::new()
        .route(
            "/search/subjects",
            post(|| async { Json(json!({"data":[{"id":7,"name":"Film"}]})) }),
        )
        .route(
            "/episodes/3",
            get(|| async { Json(json!({"id":3,"subject_id":7,"type":0,"airdate":"2010-02-03"})) }),
        )
        .route(
            "/subjects/7",
            get(|| async {
                Json(json!({"id":7,"name_cn":"长夜","rating":{"score":9,"total":12}}))
            }),
        );
    let mut source = Source::new("bangumi", "zh-CN", "tv".into(), String::new()).unwrap();
    source.base = site(app).await;
    let search = source
        .execute(Action::Search {
            title: "Film".into(),
            year: String::new(),
            series: false,
        })
        .await
        .unwrap();
    assert_eq!(search[0]["external_id"], "7");
    let linked = source
        .execute(Action::Linked {
            subject: 7,
            episode: 3,
            air: "2010-02-03".into(),
            verified_number: None,
        })
        .await
        .unwrap();
    assert_eq!(linked["subject_id"], 7);
    let fields = source
        .execute(Action::Supplement {
            id: "7".into(),
            season: String::new(),
            episode: String::new(),
            fields: json!({"title":"Night"}),
        })
        .await
        .unwrap();
    assert_eq!(fields["title"], "长夜");
    assert_eq!(fields["bangumiScore"], 9);
}

fn dispatch(action: Action) -> Value {
    let candidate = Candidate {
        external_id: "42".into(),
        title: "Night".into(),
        ..Default::default()
    };
    match action {
        Action::Search { .. } => json!([candidate]),
        Action::Identify { .. } => json!([null, [candidate]]),
        Action::Linked {
            subject, episode, ..
        } => json!({"subject_id":subject,"id":episode}),
        Action::Find { tvdb } => json!({"tvdb":tvdb}),
        Action::Anime { id } => json!({"bangumiId":id}),
        Action::Supplement { fields, .. } => {
            assert!(fields.get("path").is_none());
            json!({"title":"长夜","path":"injected"})
        }
        Action::SeasonCast(..)
        | Action::Staff(..)
        | Action::LinkedFields(..)
        | Action::Maze(..)
        | Action::Tvdb(..)
        | Action::Douban(..) => Value::Null,
        _ => panic!("unexpected operation"),
    }
}

#[tokio::test]
async fn forwards_typed_results_and_restricts_fields_applied_by_the_collector() {
    let route = post(|body: Bytes| async move {
        let req = ResolveRequest::decode_from_slice(&body).unwrap();
        let action: Action = serde_json::from_str(&req.action_json).unwrap();
        let response = ResolveResponse {
            result_json: dispatch(action).to_string(),
            ..Default::default()
        };
        (
            [("content-type", "application/proto")],
            response.encode_to_vec(),
        )
    });
    let url =
        site(Router::new().route("/mymedia.metadata.v1.MetadataService/Resolve", route)).await;
    let endpoint = Endpoint::new(&url, "fixture").unwrap();
    let source = Source::configured_client(
        "bangumi",
        "zh-CN",
        "tv".into(),
        String::new(),
        Some(endpoint.clone()),
    )
    .unwrap();
    let mut unresolved = vec![];
    assert!(
        source
            .resolve("", "Night", "", true, &mut unresolved)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(unresolved[0].external_id, "42");
    assert_eq!(
        source.search("Night", "", false).await.unwrap()[0].title,
        "Night"
    );
    assert_eq!(source.anibt("42").await.unwrap()["bangumiId"], "42");
    let mut local =
        Source::configured_client("bangumi", "en", "tv".into(), String::new(), None).unwrap();
    local.base = "http://127.0.0.1:1".into();
    for s in [&source, &local] {
        let coord = Some(("1", "2"));
        assert!(s.subject_staff("42").await.is_none());
        assert!(s.season_cast("42", "1").await.is_none());
        assert!(s.by_imdb("tt1234567", "42", coord).await.is_none());
        assert!(
            s.linked_fields("Q1", "tmdb", "42", "", false)
                .await
                .is_none()
        );
        assert!(s.tvdb("42", "", coord).await.is_none());
        assert!(s.douban("42", "", false).await.is_none());
    }
    let aired = "2010-02-03".parse().unwrap();
    assert_eq!(
        source.linked_episode(42, 9, aired, None).await.unwrap()["id"],
        9
    );
    let mut fields = json!({"title":"Night","path":"private"});
    source
        .supplement("42", "1", "1", &mut fields)
        .await
        .unwrap();
    assert_eq!(fields, json!({"title":"长夜","path":"private"}));
    let tmdb = Source::configured_client("tmdb", "en", "tv".into(), String::new(), Some(endpoint))
        .unwrap();
    assert_eq!(tmdb.find_episode(71).await.unwrap()["tvdb"], 71);
}

#[tokio::test]
async fn propagates_provider_errors_without_manufacturing_empty_results() {
    let base = site(Router::new().fallback(|| async { StatusCode::FORBIDDEN })).await;
    let mut source = Source::new("tvmaze", "en", "tv".into(), String::new()).unwrap();
    source.base = base.clone();
    for action in [
        Action::Collect(Identify {
            title: "Title".into(),
            year: "2010".into(),
            anime: false,
            season: "1".into(),
            episode: "1".into(),
            group: String::new(),
            allow_movie_alias: false,
            allow_series_alias: false,
        }),
        Action::Identify {
            title: "Title".into(),
            year: "2010".into(),
            anime: false,
        },
        Action::Search {
            title: "Title".into(),
            year: "2010".into(),
            series: false,
        },
    ] {
        assert_eq!(
            service_error(source.execute(action).await.unwrap_err()).code,
            ErrorCode::PermissionDenied
        );
    }
    assert_eq!(
        source
            .execute(Action::Supplement {
                id: "8".into(),
                season: String::new(),
                episode: String::new(),
                fields: json!({})
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::FailedPrecondition
    );
    let mut wiki = Source::new("wikidata", "en", "movie".into(), String::new()).unwrap();
    wiki.base = base;
    let error = wiki
        .execute(Action::Movie {
            title: "Title".into(),
            year: "2010".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(service_error(error).code, ErrorCode::PermissionDenied);
    let catalog = Catalog::new("", "").unwrap();
    assert_eq!(
        catalog
            .resolve(request("missing", json!({"Find":{"tvdb":1}})))
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    let unknown = ConnectError::unavailable("offline")
        .with_source(std::io::Error::other("connection closed"));
    assert_eq!(service_error(unknown).code, ErrorCode::ResourceExhausted);
}
