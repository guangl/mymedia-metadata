use crate::Catalog;
use crate::api::{Backend, Details, Endpoint, Search, Validate};
use crate::collect::{Source, encode, make_lookup};
use crate::document::{Document, Operation};
use crate::providers::media::{MediaKind, MediaProvider};
use crate::providers::tmdb_auth;
use crate::subscriptions::Query;
use axum::response::IntoResponse;
use axum::{Json, Router, http::StatusCode, routing::post};
use reqwest::{Client, header::AUTHORIZATION};
use serde_json::{Value, json};
use std::collections::BTreeMap;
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
    assert!(get(&"z".repeat(32)).headers().contains_key(AUTHORIZATION));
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

#[test]
fn subscription_ids_and_credentials_are_scoped_to_one_provider() {
    let catalog = Catalog::new("secret", "private").unwrap();
    let query: Query = serde_json::from_value(json!({"op":"tmdb_people","query":"名"})).unwrap();
    let request = catalog.subscription(&query).unwrap().build().unwrap();
    assert_eq!(request.url().host_str(), Some("api.themoviedb.org"));
    assert_eq!(request.headers()[AUTHORIZATION], "Bearer secret");
    let show = "https://api.tvmaze.com/shows/";
    assert_eq!(query.lookup_id(&format!("{show}1")), None);
    let lookup: Query =
        serde_json::from_value(json!({"op":"maze_lookup","imdb":"tt1234567"})).unwrap();
    for id in ["", "01", "1234567890123", "+2", "23/", "2?q=1"] {
        assert_eq!(lookup.lookup_id(&format!("{show}{id}")), None);
    }
    assert_eq!(lookup.lookup_id(&format!("{show}123")), Some(123));
    assert!(
        !catalog
            .subscription(&lookup)
            .unwrap()
            .build()
            .unwrap()
            .headers()
            .contains_key(AUTHORIZATION)
    );
    assert!(Catalog::new("", "").unwrap().subscription(&query).is_none());
}

#[test]
fn document_clients_validate_inputs_and_build_distinct_routes() {
    let catalog = Catalog::new("fixture", "secret").unwrap();
    let endpoint = Endpoint::new("https://meta.test/prefix/", "internal").unwrap();
    for (url, token) in [
        ("bad", "key"),
        ("https://:pass@host", "key"),
        ("http://host", ""),
    ] {
        assert!(Endpoint::new(url, token).is_err());
    }
    let mut doc = Document {
        provider: MediaProvider::Bangumi,
        language: "zh-CN".into(),
        movie: false,
        operation: Operation::Work {
            id: "42".into(),
            basic: true,
        },
    };
    assert_eq!(
        endpoint.document(&doc).build().unwrap().url().path(),
        "/prefix/v1/work/document"
    );
    assert_eq!(
        catalog.document(&doc).unwrap().build().unwrap().headers()[AUTHORIZATION],
        "Bearer secret"
    );
    for id in ["abc", "0", ""] {
        doc.operation = Operation::Work {
            id: id.into(),
            basic: true,
        };
        assert!(catalog.document(&doc).is_none());
    }
    for (language, title, year) in [
        ("zh?", "test", ""),
        (&"x".repeat(36), "test", ""),
        ("zh", "", ""),
        ("zh", &"a".repeat(1025), ""),
        ("zh", "name", "123456789"),
        ("zh", "a\0", ""),
    ] {
        doc.language = language.into();
        doc.operation = Operation::Candidates {
            title: title.into(),
            year: year.into(),
            anime: false,
        };
        assert!(catalog.document(&doc).is_none());
    }
    assert_eq!(
        endpoint.document(&doc).build().unwrap().url().path(),
        "/prefix/v1/search/document"
    );
}

#[tokio::test]
async fn remote_checks_every_field_and_rejects_invalid_or_oversized_payloads() {
    let app=Router::new()
        .route("/v1/details",post(|Json(q):Json<Details>|async move{
            let mut record=json!({"schema_version":2,"media_type":"movie","work_id":format!("TMDB-movie-{}",q.id),"fields":{},"field_sources":{},"sources":[]});
            if let Some(key)=["schema_version","media_type","work_id","fields","field_sources","sources"].get(q.id.parse::<usize>().unwrap()-1){
                record[key]=Value::Null;
            }
            Json(json!({"record":record}))
        }))
        .route("/v1/search",post(|Json(q):Json<Search>|async move{
            match q.query.as_str(){
                "busy"=>StatusCode::TOO_MANY_REQUESTS.into_response(),
                "large"=>vec![b'x';16*1024*1024+1].into_response(),
                "bad"=>StatusCode::UNPROCESSABLE_ENTITY.into_response(),
                _=>"malformed".into_response()
            }
        }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let remote = Backend::Remote(Endpoint::new(&address, "token").unwrap());
    for i in 0..=7 {
        assert_eq!(
            remote
                .details(Details {
                    kind: MediaKind::Movie,
                    provider: MediaProvider::Tmdb,
                    id: i.to_string(),
                    language: "en".into()
                })
                .await
                .is_ok(),
            i == 7
        );
    }
    let local = Backend::Local(Box::new(Catalog::new("", "").unwrap()));
    for language in ["", "zh_", &"a".repeat(36)] {
        assert!(
            local
                .search(Search {
                    kind: MediaKind::Movie,
                    provider: None,
                    language: language.into(),
                    query: "q".into()
                })
                .await
                .is_err()
        );
    }
    assert!(
        local
            .details(Details {
                kind: MediaKind::Movie,
                provider: MediaProvider::Wikidata,
                id: "Q?".into(),
                language: "en".into()
            })
            .await
            .is_err()
    );
    assert!(
        local
            .validate(Validate {
                provider: MediaProvider::Tvmaze
            })
            .await
            .is_err()
    );
    for query in ["busy", "large", "bad", "malformed"] {
        assert!(
            remote
                .search(Search {
                    kind: MediaKind::Movie,
                    provider: None,
                    language: "en".into(),
                    query: query.into()
                })
                .await
                .is_err()
        );
    }
    task.abort();
    let _ = task.await;
    assert!(
        remote
            .validate(Validate {
                provider: MediaProvider::Tmdb
            })
            .await
            .is_err()
    );
}

#[test]
fn rejects_invalid_json_object_keys() {
    assert!(encode(BTreeMap::from([((1, 2), true)])).is_err());
}
