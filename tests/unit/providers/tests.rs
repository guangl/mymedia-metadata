use crate::api::{
    Backend, Details, Endpoint, Search, Validate, configured_provider, credential_sources,
    decode_record,
};
use crate::collect::{Source, encode, make_lookup};
use crate::diagnostics;
use crate::document::{Document, Operation};
use crate::mymedia::metadata::v1::{
    DetailsRequest, DetailsResponse, DocumentResponse, LookupRequest, LookupResponse,
    ResolveResponse, SearchRequest,
};
use crate::providers::media::{MediaKind, MediaProvider};
use crate::providers::tmdb_auth;
use crate::source::detail::Query as DetailQuery;
use crate::subscriptions::Query;
use crate::{Catalog, work_key};
use axum::body::Bytes;
use axum::response::IntoResponse;
use axum::{Json, Router, http::StatusCode, routing::post};
use buffa::Message;
use log::{Level, LevelFilter, Log, Metadata, Record};
use reqwest::{
    Client, RequestBuilder, Url,
    header::{AUTHORIZATION, HeaderValue},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    process::Command,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

tokio::task_local! {
    pub(crate) static PEER_ONLY: ();
}

#[tokio::test]
async fn peer_only_denies_direct_provider_requests() {
    let url = Url::parse("http://127.0.0.1:1").unwrap();
    let client = Client::new();
    assert!(matches!(
        PEER_ONLY.scope((), crate::providers::request(&client,&url,"application/json")).await,
        Err(crate::providers::Failure::Transient(message)) if message.contains("元数据服务")
    ));
}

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
        .route("/meta/mymedia.metadata.v1.MetadataService/Search",post(|| async{(StatusCode::TEMPORARY_REDIRECT,[("location","/other")])}))
        .route("/other",post(||async{Json(json!({"candidates":[],"notes":[]}))}))
        .route("/meta/mymedia.metadata.v1.MetadataService/Validate",post(||async{StatusCode::UNAUTHORIZED}))
        .route("/meta/mymedia.metadata.v1.MetadataService/Details",post(||async{Json(json!({"record":{"schema_version":2,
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
fn document_clients_validate_inputs_and_use_the_document_rpc() {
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
        "/prefix/mymedia.metadata.v1.MetadataService/Document"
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
        "/prefix/mymedia.metadata.v1.MetadataService/Document"
    );
}

#[tokio::test]
async fn remote_checks_every_field_and_rejects_invalid_or_oversized_payloads() {
    let app=Router::new()
        .route("/mymedia.metadata.v1.MetadataService/Details",post(|data:Bytes|async move{
 let q=DetailsRequest::decode_from_slice(&data).unwrap();
            let mut record=json!({"schema_version":2,"media_type":"movie","work_id":format!("TMDB-movie-{}",q.id),"fields":{},"field_sources":{},"sources":[]});
            if let Some(key)=["schema_version","media_type","work_id","fields","field_sources","sources"].get(q.id.parse::<usize>().unwrap()-1){
                record[key]=Value::Null;
            }
            let result_json = if q.id == "8" { "invalid JSON".into() } else { json!({"record":record}).to_string() };
            DetailsResponse{result_json,..Default::default()}.encode_to_vec()
        }))
        .route("/mymedia.metadata.v1.MetadataService/Search",post(|data:Bytes|async move{
 let q=SearchRequest::decode_from_slice(&data).unwrap();
            match q.query.as_str(){
                "unauthorized"=>StatusCode::FORBIDDEN.into_response(),
                "rejected"=>(StatusCode::UNPROCESSABLE_ENTITY,Json(json!({"code":"invalid_argument","message":"unsupported"}))).into_response(),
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
    for i in 0..=8 {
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
    for (query, message) in [("unauthorized", "令牌"), ("rejected", "unsupported")] {
        let result = remote
            .search(Search {
                kind: MediaKind::Series,
                provider: None,
                language: "en".into(),
                query: query.into(),
            })
            .await;
        assert!(matches!(result, Err(ref error) if error.contains(message)));
    }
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

/// The HTTP contract suite replays this test with its loopback sources, in a
/// separate process so no worker changes the environment of a running test.
#[tokio::test]
async fn catalogue_routes_keep_credentials_local() {
    let catalog = Catalog::new("sample-key", "sample-token")
        .unwrap()
        .for_request();
    assert_eq!(catalog.key(MediaProvider::Tmdb), Some("sample-key"));
    assert_eq!(catalog.key(MediaProvider::Bangumi), Some("sample-token"));
    let fixture = cfg!(debug_assertions) && env::var("MYMEDIA_FIXTURE_PORT").is_ok();
    for provider in [
        MediaProvider::Bangumi,
        MediaProvider::Tmdb,
        MediaProvider::Tvmaze,
        MediaProvider::Wikidata,
    ] {
        for movie in [false, true] {
            for basic in [false, true] {
                for operation in [
                    Operation::Work {
                        id: if provider == MediaProvider::Wikidata {
                            "Q8"
                        } else {
                            "7"
                        }
                        .into(),
                        basic,
                    },
                    Operation::Candidates {
                        title: "Orbit".into(),
                        year: if basic { "2024" } else { "" }.into(),
                        anime: basic,
                    },
                ] {
                    let doc = Document {
                        provider,
                        movie,
                        language: "zh-CN".into(),
                        operation,
                    };
                    let req = catalog.document(&doc).unwrap().build().unwrap();
                    assert_eq!(req.url().host_str() == Some("127.0.0.1"), fixture);
                    assert_eq!(
                        req.headers().contains_key(AUTHORIZATION),
                        !fixture
                            && matches!(provider, MediaProvider::Tmdb | MediaProvider::Bangumi)
                    );
                }
            }
        }
    }
    let query = Query::TmdbPeople {
        query: "Alex".into(),
    };
    let req = catalog.subscription(&query).unwrap().build().unwrap();
    assert_eq!(req.headers().contains_key(AUTHORIZATION), !fixture);
    assert_eq!(req.url().host_str() == Some("127.0.0.1"), fixture);
    let backend = Backend::Local(Box::new(catalog));
    let search = |kind, provider, term: &str| {
        backend.search(Search {
            kind,
            query: term.into(),
            provider,
            language: "zh-CN".into(),
        })
    };
    assert!(search(MediaKind::Av, None, "Orbit").await.is_err());
    if !fixture {
        return;
    }
    let manual = crate::harvest::Query {
        kind: MediaKind::Series,
        provider: Some(MediaProvider::Tmdb),
        query: "Orbit",
        year: None,
        language: "zh-CN",
        ai: true,
    };
    let (hits, choice) = manual.choose(&backend, true).await.unwrap();
    assert!(!hits.candidates.is_empty());
    assert!(choice.is_none());
    for provider in [MediaProvider::Tmdb, MediaProvider::Bangumi] {
        backend.validate(Validate { provider }).await.unwrap();
    }
    for term in ["Orbit", "Merge", "tmdb:7", "bangumi:42"] {
        let result = search(MediaKind::Series, None, term).await.unwrap();
        assert!(!result.candidates.is_empty(), "{term}: {:?}", result.notes);
    }
    for (provider, id) in [
        (MediaProvider::Tvmaze, "5"),
        (MediaProvider::Wikidata, "Q8"),
        (MediaProvider::Tmdb, "7"),
        (MediaProvider::Bangumi, "42"),
    ] {
        let result = search(MediaKind::Series, Some(provider), "Orbit")
            .await
            .unwrap();
        assert_eq!(result.candidates[0].id, id);
        let record = backend
            .details(Details {
                kind: MediaKind::Series,
                provider,
                id: id.into(),
                language: "zh-CN".into(),
            })
            .await
            .unwrap();
        assert!(record.has_fields());
    }
    for (provider, kind, id, valid) in [
        (MediaProvider::Wikidata, MediaKind::Movie, "Q8", false),
        (MediaProvider::Wikidata, MediaKind::Series, "Q10", true),
        (MediaProvider::Tvmaze, MediaKind::Movie, "5", false),
        (MediaProvider::Tmdb, MediaKind::Movie, "7", true),
    ] {
        let response = backend
            .details(Details {
                kind,
                provider,
                id: id.into(),
                language: "zh-CN".into(),
            })
            .await;
        assert_eq!(response.is_ok(), valid, "{kind:?} {id}");
    }
    for (kind, id) in [
        (MediaKind::Movie, "43"),
        (MediaKind::Series, "44"),
        (MediaKind::Series, "45"),
    ] {
        let record = backend
            .details(Details {
                kind,
                provider: MediaProvider::Bangumi,
                id: id.into(),
                language: "zh-CN".into(),
            })
            .await
            .unwrap();
        assert!(record.has_fields());
    }
}

#[test]
fn subscription_routes_bind_parameters_and_reject_invalid_identifiers() {
    let catalog = Catalog::new("sample-key", "").unwrap();
    let build = |body: Value| {
        let query: Query = serde_json::from_value(body).unwrap();
        catalog.subscription(&query).map(|req| req.build().unwrap())
    };
    for body in [
        json!({"op":"tmdb_credit","id":"1"}),
        json!({"op":"tmdb_credit","id":"z".repeat(24)}),
        json!({"op":"maze_lookup","imdb":"tt1"}),
        json!({"op":"maze_lookup","imdb":"tt123456x"}),
        json!({"op":"wiki_credits","id":"bad","director":false}),
        json!({"op":"wiki_entities","ids":[],"aliases":false}),
        json!({"op":"wiki_entities","ids":["Q0"],"aliases":true}),
        json!({"op":"bangumi_search","query":".."}),
    ] {
        assert!(build(body).is_none());
    }
    for flag in [true, false] {
        for (body, expected) in [
            (
                json!({"op":"tmdb_credits","id":1,"movie":flag}),
                if flag { "movie_credits" } else { "tv_credits" },
            ),
            (
                json!({"op":"tmdb_season","id":1,"season":2,"detail":flag}),
                if flag {
                    "/season/2"
                } else {
                    "append_to_response=season%2F2"
                },
            ),
            (
                json!({"op":"maze_credits","id":1,"guest":flag}),
                if flag {
                    "guestcastcredits"
                } else {
                    "castcredits?embed=show"
                },
            ),
            (
                json!({"op":"maze_show","id":5,"seasons":flag}),
                if flag { "embed=seasons" } else { "/shows/5" },
            ),
            (
                json!({"op":"wiki_credits","id":"Q5","director":flag}),
                if flag { "P57" } else { "P161" },
            ),
            (
                json!({"op":"wiki_entities","ids":["Q5"],"aliases":flag}),
                if flag { "aliases" } else { "descriptions" },
            ),
        ] {
            let request = build(body).unwrap();
            assert!(
                request.url().as_str().contains(expected),
                "{}",
                request.url()
            );
        }
    }
    for (body, part) in [
        (json!({"op":"tmdb_credit","id":"a".repeat(24)}), "/credit/"),
        (json!({"op":"maze_people","query":"Sam"}), "/search/people"),
        (json!({"op":"maze_shows","query":"Orbit"}), "/search/shows"),
        (json!({"op":"maze_episodes","id":5}), "/seasons/5/episodes"),
        (json!({"op":"wiki_people","query":"Sam"}), "P31"),
        (json!({"op":"wiki_series","query":"Orbit"}), "Orbit"),
        (json!({"op":"bangumi_episodes","id":7}), "subject_id=7"),
        (
            json!({"op":"bangumi_related","id":7}),
            "/subjects/7/subjects",
        ),
        (json!({"op":"bangumi_calendar"}), "/calendar"),
        (
            json!({"op":"bangumi_search","query":"1/2"}),
            "/search/subject/1%2F2",
        ),
    ] {
        let req = build(body).unwrap();
        assert!(req.url().as_str().contains(part), "{}", req.url());
    }
}

#[test]
fn malformed_roots_and_credentials_never_produce_authenticated_requests() {
    let mut catalog = Catalog::new("", "").unwrap();
    let mut doc = Document {
        provider: MediaProvider::Tmdb,
        language: "en".into(),
        movie: false,
        operation: Operation::Candidates {
            title: "Orbit".into(),
            year: String::new(),
            anime: false,
        },
    };
    assert!(catalog.document(&doc).is_none());
    doc.provider = MediaProvider::Bangumi;
    catalog.bangumi.authorization = Some(HeaderValue::from_bytes(b"\xff").unwrap());
    let request = catalog.document(&doc).unwrap().build().unwrap();
    assert!(!request.headers().contains_key(AUTHORIZATION));
    assert!(work_key(MediaKind::Series, MediaProvider::Bangumi, "4294967296").is_err());
    doc.provider = MediaProvider::Tvmaze;
    assert!(doc.request(&Client::new(), "bad url", "").is_none());
    let maze = Query::MazeShows {
        query: "Orbit".into(),
    };
    let bangumi = Query::BangumiSearch {
        query: "Orbit".into(),
    };
    assert!(catalog.subscription_at(&maze, "bad url").is_none());
    for base in ["bad url", "mailto:opaque"] {
        assert!(catalog.subscription_at(&bangumi, base).is_none());
    }
}

#[tokio::test]
async fn both_backends_reject_invalid_languages_before_lookup() {
    for backend in [
        Backend::Local(Box::new(Catalog::new("", "").unwrap())),
        Backend::Remote(Endpoint::new("http://127.0.0.1:1", "token").unwrap()),
    ] {
        let search = backend
            .search(Search {
                kind: MediaKind::Movie,
                query: "Orbit".into(),
                language: "bad?".into(),
                provider: None,
            })
            .await;
        assert!(search.err().unwrap().contains("语言"));
        let detail = backend
            .details(Details {
                kind: MediaKind::Movie,
                provider: MediaProvider::Tmdb,
                id: "8".into(),
                language: "bad?".into(),
            })
            .await;
        assert!(detail.err().unwrap().contains("语言"));
    }
}

#[tokio::test]
async fn remote_rejects_truncated_and_disconnected_search_responses() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let remote = Backend::Remote(Endpoint::new(&address, "token").unwrap());
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = vec![];
        while !request.ends_with(b"\r\n\r\n") {
            request.push(stream.read_u8().await.unwrap());
        }
        let length = std::str::from_utf8(&request)
            .unwrap()
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length: ")?
                    .parse::<usize>()
                    .ok()
            })
            .unwrap();
        stream.read_exact(&mut vec![0; length]).await.unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 64\r\nConnection: close\r\n\r\n{}")
            .await
            .unwrap();
        stream.shutdown().await.unwrap();
    });
    let search = || {
        remote.search(Search {
            kind: MediaKind::Series,
            provider: None,
            query: "Orbit".into(),
            language: "en".into(),
        })
    };
    assert!(search().await.err().unwrap().contains("响应无效"));
    server.await.unwrap();
    assert!(search().await.err().unwrap().contains("无法连接"));
}

// A host using only the log facade must still receive provider diagnostics.
// Run in a fresh process because both the logger and tracing dispatch are global.
#[test]
fn embedded_warning_reaches_log_without_a_tracing_subscriber() {
    const CHILD: &str = "MYMEDIA_TEST_LOG_HOST";
    if env::var_os(CHILD).is_none() {
        let test = "tests::embedded_warning_reaches_log_without_a_tracing_subscriber";
        let result = Command::new(env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    }

    struct HostLog(AtomicBool);
    impl Log for HostLog {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            metadata.level() == Level::Warn && metadata.target().ends_with("::diagnostics")
        }
        fn log(&self, record: &Record<'_>) {
            let message = record.args().to_string();
            if self.enabled(record.metadata())
                && message.contains("元数据请求失败")
                && message.contains("source_request_failed")
                && message.contains("TVmaze")
            {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        fn flush(&self) {}
    }
    static LOGGER: HostLog = HostLog(AtomicBool::new(false));
    log::set_logger(&LOGGER).unwrap();
    log::set_max_level(LevelFilter::Warn);
    diagnostics::warn("source_request_failed", json!({"provider":"TVmaze"}));
    assert!(LOGGER.0.load(Ordering::Relaxed));
}

#[test]
fn shared_credentials_are_trimmed_and_exclude_unconfigured_sources() {
    const CHILD: &str = "MYMEDIA_TEST_CREDENTIALS";
    if env::var_os(CHILD).is_none() {
        let output = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::shared_credentials_are_trimmed_and_exclude_unconfigured_sources",
            ])
            .env(CHILD, "1")
            .env("MYMEDIA_TMDB_API_KEY", "  fixture-key ")
            .env("MYMEDIA_BANGUMI_TOKEN", " ")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }
    let names: Vec<_> = credential_sources().map(MediaProvider::code).collect();
    assert_eq!(names, ["tmdb", "bangumi"]);
    assert_eq!(
        MediaProvider::Tmdb.managed_key().as_deref(),
        Some("fixture-key")
    );
    assert!(MediaProvider::Bangumi.managed_key().is_none());
    assert!(MediaProvider::Tvmaze.managed_key().is_none());
    let catalog = Catalog::from_environment().unwrap();
    assert_eq!(catalog.key(MediaProvider::Tmdb), Some("fixture-key"));
    assert_eq!(catalog.key(MediaProvider::Bangumi), Some(""));
}

#[tokio::test]
async fn credential_checks_accept_only_configurable_origins_and_hide_secrets() {
    let client = Client::builder().no_proxy().build().unwrap();
    for (name, origin) in [
        ("tmdb", "https://api.themoviedb.org"),
        ("bangumi", "https://api.bgm.tv"),
    ] {
        let provider = configured_provider(name).unwrap();
        assert_eq!(provider.service_root(), origin);
        let error = provider.verify(&client, "private token").await.unwrap_err();
        assert!(!error.contains("private"));
    }
    for name in ["tvmaze", "wikidata", "https://example.org"] {
        assert!(configured_provider(name).is_none());
    }
}

#[test]
fn lookup_keeps_episode_selection_and_partitions_cache_by_endpoint_and_token() {
    let endpoint = Endpoint::new("https://example.test/meta", "token").unwrap();
    assert_eq!(
        endpoint.scope(),
        Endpoint::new("https://example.test/meta/", "token")
            .unwrap()
            .scope()
    );
    for (base, token) in [
        ("https://example.test/meta", "other"),
        ("https://example.test/another", "token"),
    ] {
        assert_ne!(
            endpoint.scope(),
            Endpoint::new(base, token).unwrap().scope()
        );
    }
    let request = endpoint
        .lookup(&DetailQuery {
            provider: MediaProvider::Tmdb,
            id: "23".into(),
            language: "zh-CN".into(),
            movie: false,
            season: Some(0),
            episode: Some(7),
            group: "edition".into(),
            batch: true,
            refresh: true,
            cache_scope: "opaque".into(),
        })
        .build()
        .unwrap();
    assert_eq!(
        request.url().path(),
        "/meta/mymedia.metadata.v1.MetadataService/Lookup"
    );
    assert_eq!(request.headers()[AUTHORIZATION], "Bearer token");
    let data =
        LookupRequest::decode_from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
    assert_eq!(data.provider, "tmdb");
    assert_eq!(data.id, "23");
    assert_eq!(data.language, "zh-CN");
    assert_eq!(data.season, Some(0));
    assert_eq!(data.episode, Some(7));
    assert_eq!(data.group, "edition");
    assert!(!data.movie && data.batch && data.refresh);
    assert_eq!(data.cache_scope, "opaque");
}

#[test]
fn decodes_only_supported_record_envelopes_with_valid_json() {
    let record = json!({"id":"7","title":"Orbit"});
    let lookup = LookupResponse {
        fields_json: record.to_string(),
        ..Default::default()
    };
    let resolve = ResolveResponse {
        result_json: record.to_string(),
        ..Default::default()
    };
    let document = DocumentResponse {
        result_json: record.to_string(),
        ..Default::default()
    };
    for (method, body) in [
        ("Lookup", lookup.encode_to_vec()),
        ("Resolve", resolve.encode_to_vec()),
        ("Document", document.encode_to_vec()),
    ] {
        assert_eq!(decode_record(method, &body).as_ref(), Some(&record));
        assert!(decode_record(method, &[0xff]).is_none());
        assert!(decode_record(method, &[]).is_none());
        assert!(decode_record("Other", &body).is_none());
    }
}

#[tokio::test]
async fn credential_checks_do_not_treat_unreachable_hosts_as_success() {
    // A local proxy replies with an error to every CONNECT request. Never reach the real provider.
    let routes = Router::new().fallback(|| async { StatusCode::BAD_GATEWAY });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = reqwest::Proxy::all(format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let client = Client::builder().proxy(proxy).build().unwrap();
    for (provider, secret) in [
        (MediaProvider::Tmdb, "fixture-token"),
        (MediaProvider::Bangumi, ""),
        (MediaProvider::Bangumi, "fixture-token"),
        (MediaProvider::Tvmaze, "fixture-token"),
    ] {
        let message = provider.verify(&client, secret).await.unwrap_err();
        assert!(!message.contains("fixture-token"));
    }
    task.abort();
}

#[tokio::test]
async fn rejects_empty_search_after_removing_title_delimiters() {
    let catalog = Catalog::new("", "").unwrap();
    for query in ["", "  ", "《  》"] {
        assert!(
            catalog
                .gather_candidates(MediaKind::Movie, query, None, "en")
                .await
                .is_err()
        );
    }
}

// A subscriber or logger installed by another test would change event routing.
pub(crate) fn log_only_host() -> Option<&'static Mutex<Vec<String>>> {
    const CHILD: &str = "MYMEDIA_TEST_LOG_ONLY";
    if env::var_os(CHILD).is_none() {
        let test = std::thread::current();
        let output = Command::new(env::current_exe().unwrap())
            .args(["--exact", test.name().unwrap()])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        return None;
    }
    struct Capture(Mutex<Vec<String>>);
    impl Log for Capture {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn log(&self, record: &Record<'_>) {
            self.0.lock().unwrap().push(record.args().to_string());
        }
        fn flush(&self) {}
    }
    static LOGGER: Capture = Capture(Mutex::new(Vec::new()));
    log::set_logger(&LOGGER).unwrap();
    log::set_max_level(LevelFilter::Info);
    Some(&LOGGER.0)
}

#[test]
fn credential_loader_only_requests_supported_providers() {
    assert_eq!(MediaProvider::Tvmaze.managed_key(), None);
    assert_eq!(MediaProvider::Wikidata.managed_key(), None);
    let catalog = Catalog::with_credentials(Client::new(), |source| match source {
        MediaProvider::Tmdb => "fixture".to_owned(),
        MediaProvider::Bangumi => String::new(),
        _ => panic!("unexpected credential request"),
    });
    assert!(catalog.tmdb.is_some());
}

// Scope loopback routing to the calling test. Keep the original host in the path
// so fixtures check both the selected provider and its request path.
tokio::task_local! {
    static SITE: u16;
}

pub(crate) async fn websites<T>(app: Router, test: impl Future<Output = T>) -> T {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = SITE.scope(port, test).await;
    server.abort();
    result
}

pub(crate) fn routed(request: RequestBuilder) -> RequestBuilder {
    let Ok(port) = SITE.try_with(|v| *v) else {
        return request;
    };
    let (client, request) = request.build_split();
    let mut request = request.unwrap();
    let url = request.url_mut();
    let mut local = Url::parse(&format!(
        "http://127.0.0.1:{port}/{}{}",
        url.host_str().unwrap(),
        url.path()
    ))
    .unwrap();
    local.set_query(url.query());
    *url = local;
    RequestBuilder::from_parts(client, request)
}
