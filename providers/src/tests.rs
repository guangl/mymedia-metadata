use crate::api::{Backend, Details, Endpoint, Search, Validate};
use crate::collect::{Source, make_lookup};
use crate::document::{Document, Operation};
use crate::providers::media::{MediaKind, MediaProvider};
use crate::providers::tmdb_auth;
use axum::{Json, Router, http::StatusCode, routing::post};
use reqwest::{Client, header::AUTHORIZATION};
use serde_json::json;
use tokio::net::TcpListener;

#[test]
fn preserves_first_provider_for_each_field_and_retains_all_sources() {
    let source = |provider, fields| Source {
        provider,
        url: String::new(),
        status: "ok",
        note: None,
        fields,
        data: json!(null),
    };
    let sources = vec![
        source("first", [("title", json!("Orbit"))].into()),
        source(
            "second",
            [("title", json!("Other")), ("year", json!(2026))].into(),
        ),
    ];
    let result = make_lookup(MediaKind::Movie, "Orbit", Some("movie-1"), sources).unwrap();
    assert_eq!(
        result.record["fields"],
        json!({"title":"Orbit","year":2026})
    );
    assert_eq!(
        result.record["field_sources"],
        json!({"title":"first","year":"second"})
    );
    assert_eq!(result.record["sources"][1]["fields"]["title"], "Other");
    assert_eq!(result.record["work_id"], "movie-1");

    let empty = make_lookup(MediaKind::Movie, "unknown", None, vec![]).unwrap();
    assert!(!empty.has_fields());
    assert!(empty.record.get("work_id").is_none());
}

#[test]
fn tmdb_uses_one_authentication_method_per_request() {
    let client = Client::new();
    let get = |secret: &str| {
        tmdb_auth(
            client.get("https://api.themoviedb.org/3/movie/1?language=zh-CN"),
            secret,
        )
        .build()
        .unwrap()
    };
    let key = get(" 0123456789abcdef0123456789ABCDEF ");
    assert_eq!(
        key.url().query(),
        Some("language=zh-CN&api_key=0123456789abcdef0123456789ABCDEF")
    );
    assert!(!key.headers().contains_key(AUTHORIZATION));
    let bearer = get(" read.token.value ");
    assert_eq!(bearer.url().query(), Some("language=zh-CN"));
    assert_eq!(bearer.headers()[AUTHORIZATION], "Bearer read.token.value");
    assert!(bearer.headers()[AUTHORIZATION].is_sensitive());
    assert!(!get("").headers().contains_key(AUTHORIZATION));
}

#[test]
fn restricts_document_operations_and_preserves_provider_search_filters() {
    let client = Client::new();
    let mut query = Document {
        provider: MediaProvider::Tmdb,
        language: "zh-TW".into(),
        movie: false,
        operation: Operation::Candidates {
            title: "星 & 月".into(),
            year: "2025".into(),
            anime: true,
        },
    };
    let build = |q: &Document| {
        q.request(&client, q.base(), "token")
            .unwrap()
            .build()
            .unwrap()
    };
    let request = build(&query);
    assert_eq!(request.url().path(), "/3/search/tv");
    assert!(
        request
            .url()
            .query_pairs()
            .any(|(key, value)| key == "first_air_date_year" && value == "2025")
    );
    query.provider = MediaProvider::Bangumi;
    let request = build(&query);
    let body: serde_json::Value =
        serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
    assert_eq!(body["filter"]["type"], json!([2]));
    query.provider = MediaProvider::Tvmaze;
    let request = build(&query);
    assert_eq!(request.url().query_pairs().next().unwrap().1, "星 & 月");
    assert!(!request.headers().contains_key(AUTHORIZATION));
    query.provider = MediaProvider::Wikidata;
    query.operation = Operation::Work {
        id: "Q123".into(),
        basic: false,
    };
    assert_eq!(
        build(&query).url().path(),
        "/wiki/Special:EntityData/Q123.json"
    );
    query.operation = Operation::Work {
        id: "../123".into(),
        basic: false,
    };
    assert!(query.request(&client, query.base(), "").is_none());
}

#[tokio::test]
async fn refuses_redirects_wrong_work_and_invalid_endpoints() {
    for url in [
        "file:///a",
        "https://name@host",
        "https://host?q=1",
        "https://host/#x",
    ] {
        assert!(Endpoint::new(url, "token").is_err());
    }
    assert!(Endpoint::new("https://host", "invalid\ntoken").is_err());
    let app=Router::new()
        .route("/meta/v1/search",post(|| async{(StatusCode::TEMPORARY_REDIRECT,[("location","/other")])}))
        .route("/other",post(||async{Json(json!({"candidates":[],"notes":[]}))}))
        .route("/meta/v1/validate",post(||async{StatusCode::UNAUTHORIZED}))
        .route("/meta/v1/details",post(||async{Json(json!({"record":{"schema_version":2,
            "media_type":"movie","work_id":"TMDB-movie-99","fields":{},"sources":[],"field_sources":{}}}))}));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/meta/", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let backend = Backend::Remote(Endpoint::new(&address, "secret").unwrap());
    assert!(
        backend
            .search(Search {
                kind: MediaKind::Movie,
                provider: None,
                query: "Film".into(),
                language: "en".into()
            })
            .await
            .is_err()
    );
    assert!(
        backend
            .validate(Validate {
                provider: MediaProvider::Tmdb
            })
            .await
            .unwrap_err()
            .contains("令牌")
    );
    assert!(
        backend
            .details(Details {
                kind: MediaKind::Movie,
                provider: MediaProvider::Tmdb,
                id: "42".into(),
                language: "en".into()
            })
            .await
            .is_err()
    );
    task.abort();
}
