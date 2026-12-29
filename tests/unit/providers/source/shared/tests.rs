use super::{
    COOLDOWN, Cache, MAX_AGE, MAX_BYTES, MAX_ENTRIES, MIN_RETRY_DELAY, Source, slot, trim,
};
use crate::source::{Executor, Fetch, Response};
use axum::{
    Json, Router,
    extract::{Path, Query},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
};
use chrono::NaiveDate;
use connectrpc::{ConnectError, ErrorCode};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::net::TcpListener;

#[tokio::test]
async fn reads_public_episodes_after_a_rejected_optional_token_and_still_checks_identity() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut source = Source {
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        name: "bangumi".into(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        lang: "zh-CN".into(),
        kind: "tv".into(),
        key: "expired".into(),
        batch: Some(("episodes".into(), Instant::now())),
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let public = calls.clone();
    let app = Router::new()
        .route(
            "/episodes",
            get(|headers: HeaderMap| async move {
                if headers.contains_key("authorization") {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                Json(
                    json!({"total":1,"data":[{"id":11,"subject_id":42,"sort":1,"type":0,
                "airdate":"2026-01-01","name":"One","name_cn":"一","desc":"首集"}]}),
                )
                .into_response()
            }),
        )
        .route(
            "/episodes/{id}",
            get(move |Path(id): Path<u32>, headers: HeaderMap| {
                let public = public.clone();
                async move {
                    if headers.contains_key("authorization") {
                        return match id {
                            13 => StatusCode::FORBIDDEN.into_response(),
                            14 => StatusCode::TOO_MANY_REQUESTS.into_response(),
                            15 => {
                                (StatusCode::UNAUTHORIZED, [("retry-after", "60")]).into_response()
                            }
                            _ => StatusCode::UNAUTHORIZED.into_response(),
                        };
                    }
                    public.fetch_add(1, Ordering::Relaxed);
                    Json(json!({"id":id,"subject_id":42,"airdate":"2026-01-01"})).into_response()
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let day = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
    let row = source.linked_episode(42, 11, day, None).await.unwrap();
    assert_eq!(row["name_cn"], "一");
    assert_eq!(source.bangumi_episode("42", 1, 1).await.unwrap()["id"], 11);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    for _ in 0..2 {
        let row = source.linked_episode(42, 12, day, None).await.unwrap();
        assert_eq!(row["id"], 12);
    }
    assert!(source.linked_episode(43, 12, day, None).await.is_err());
    assert!(
        source
            .linked_episode(42, 12, day.succ_opt().unwrap(), None)
            .await
            .is_err()
    );
    assert_eq!(source.key, "expired");
    for id in 13..=15 {
        assert!(source.linked_episode(42, id, day, None).await.is_err());
    }
    source.name = "tmdb".into();
    assert!(source.linked_episode(42, 16, day, None).await.is_err());
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    server.abort();
}

#[tokio::test]
async fn only_transport_failures_allow_a_same_id_detail_fallback() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut source = Source {
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        name: "tmdb".into(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        lang: "zh-TW".into(),
        kind: "movie".into(),
        key: "fixture".into(),
        batch: Some(("detail".into(), Instant::now())),
    };
    let reduced = Arc::new(AtomicUsize::new(0));
    let attempts = reduced.clone();
    let app = Router::new()
        .route(
            "/movie/{id}",
            get(
                move |Path(id): Path<u64>,
                      Query(q): Query<HashMap<String, String>>,
                      headers: HeaderMap| {
                    let attempts = attempts.clone();
                    async move {
                        assert_eq!(q["language"], "zh-TW");
                        assert_eq!(headers["authorization"], "Bearer fixture");
                        if q.contains_key("append_to_response") {
                            return match id {
                                1 => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                                2 => StatusCode::NOT_FOUND.into_response(),
                                3 => StatusCode::UNAUTHORIZED.into_response(),
                                4 => StatusCode::FORBIDDEN.into_response(),
                                5 => StatusCode::TOO_MANY_REQUESTS.into_response(),
                                6 => (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", "60")])
                                    .into_response(),
                                7 => Json(
                                    json!({"success":false,"status_message":"sensitive detail"}),
                                )
                                .into_response(),
                                8 => Json(json!({"id":42,"title":"Other work"})).into_response(),
                                _ => StatusCode::BAD_REQUEST.into_response(),
                            };
                        }
                        let attempt = attempts.fetch_add(1, Ordering::Relaxed);
                        let answer = if attempt == 0 { 42 } else { id };
                        Json(json!({"id":answer,"title":"旅程","overview":"相同編號的基礎資料。"}))
                            .into_response()
                    }
                },
            ),
        )
        .route(
            "/shows/26",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                if q.contains_key("embed") {
                    StatusCode::BAD_GATEWAY.into_response()
                } else {
                    Json(json!({"id":26,"name":"Series","summary":"<p>A show.</p>"}))
                        .into_response()
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for id in ["2", "3", "4", "5", "6", "7", "8", "9"] {
        let error = source.detail(id, "", "", "").await.unwrap_err();
        assert!(!Source::transient(&error));
        let diagnostic = format!("{error:?}");
        assert!(!diagnostic.contains("sensitive detail") && !diagnostic.contains("fixture"));
    }
    assert_eq!(reduced.load(Ordering::Relaxed), 0);
    // A mismatched answer is rejected before it can poison the shared cache.
    assert!(source.detail("1", "", "", "").await.is_err());
    let (first, second) = tokio::join!(
        source.detail("1", "", "", ""),
        source.detail("1", "", "", "")
    );
    assert_eq!(first.unwrap()["summary"], "相同編號的基礎資料。");
    assert_eq!(second.unwrap()["title"], "旅程");
    assert_eq!(reduced.load(Ordering::Relaxed), 2);
    source.name = "tvmaze".into();
    source.kind = "tv".into();
    source.key.clear();
    assert_eq!(
        source.detail("26", "", "", "").await.unwrap()["summary"],
        "A show."
    );
    server.abort();
}

#[tokio::test]
async fn api_envelopes_do_not_block_recovery_or_become_empty_search_results() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = Source {
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        name: "tmdb".into(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        lang: "en-US".into(),
        kind: "movie".into(),
        key: String::new(),
        batch: Some(("search".into(), Instant::now())),
    };
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = attempts.clone();
    let app = Router::new().route(
        "/search/movie",
        get(move || {
            let n = count.fetch_add(1, Ordering::Relaxed);
            async move {
                Json(if n == 0 {
                    json!({"success":false,"status_code":7,"results":[]})
                } else {
                    json!({"results":[{"id":123,"title":"Film","release_date":"2020-01-01"}]})
                })
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    assert!(source.candidates("Film", "2020", false).await.is_err());
    for _ in 0..2 {
        let hits = source.candidates("Film", "2020", false).await.unwrap();
        assert_eq!(hits[0].external_id, "123");
    }
    assert_eq!(attempts.load(Ordering::Relaxed), 2);
    server.abort();
}

#[tokio::test]
async fn never_reuses_a_wiki_error_as_metadata_and_shares_one_overload_retry() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut source = Source {
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        name: "wikidata".into(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        lang: "zh-TW".into(),
        kind: "movie".into(),
        key: String::new(),
        batch: Some(("movie".into(), Instant::now())),
    };
    let transient = json!({"error":{"code":"cirrussearch-too-busy-error","info":"internal"}});
    assert_eq!(
        source.wiki_error(&transient),
        Some("cirrussearch-too-busy-error")
    );
    assert_eq!(
        source.wiki_error(&json!({"errors":[{"code":"maxlag"}]})),
        Some("maxlag")
    );
    assert_eq!(source.wiki_error(&json!({"warnings":{},"query":{}})), None);
    let recovered = Arc::new(AtomicUsize::new(0));
    let busy = Arc::new(AtomicUsize::new(0));
    let endpoint = |count: Arc<AtomicUsize>, failures| {
        let error = transient.clone();
        get(move || {
            let result = if count.fetch_add(1, Ordering::Relaxed) < failures {
                error.clone()
            } else {
                json!({"query":{"search":[{"title":"Q925587"}]}})
            };
            async move { Json(result) }
        })
    };
    let app = Router::new()
        .route("/recovered", endpoint(recovered.clone(), 1))
        .route("/busy", endpoint(busy.clone(), 2))
        .route(
            "/rate",
            get(|| async { Json(json!({"error":{"code":"ratelimited"}})) }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (first, second, failed) = tokio::join!(
        source.shared(source.get("/recovered")),
        source.shared(source.get("/recovered")),
        source.shared(source.get("/busy"))
    );
    assert!(Arc::ptr_eq(&first.unwrap(), &second.unwrap()));
    let error = failed.unwrap_err();
    assert_eq!(error.code, ErrorCode::ResourceExhausted);
    assert!(!error.message.unwrap().contains("internal"));
    assert_eq!(busy.load(Ordering::Relaxed), 2);
    for path in ["/recovered", "/busy"] {
        let data = source.shared(source.get(path)).await.unwrap();
        assert_eq!(data["query"]["search"][0]["title"], "Q925587");
    }
    assert_eq!(recovered.load(Ordering::Relaxed), 2);
    assert_eq!(busy.load(Ordering::Relaxed), 3);
    source.batch = None;
    assert!(source.shared(source.get("/rate")).await.is_err());
    source.name = "tvmaze".into();
    assert!(source.wiki_error(&transient).is_none());
    server.abort();
}

#[test]
fn respects_expiry_and_capacity() {
    let mut cache = Cache::new();
    let key = blake3::hash(b"first");
    let due = Instant::now() - MAX_AGE;
    let first = slot(&mut cache, key, due, due);
    assert!(Arc::ptr_eq(&first, &slot(&mut cache, key, due, due)));
    cache.get_mut(&key).unwrap().started = due;
    trim(&mut cache);
    assert!(cache.is_empty());
    let failed = slot(&mut cache, key, due, due);
    failed
        .set(Err((
            Instant::now() - COOLDOWN,
            ConnectError::unavailable("offline"),
        )))
        .unwrap();
    assert!(!Arc::ptr_eq(&failed, &slot(&mut cache, key, due, due)));
    for n in 0..=MAX_ENTRIES {
        slot(&mut cache, blake3::hash(&n.to_le_bytes()), due, due);
    }
    assert_eq!(cache.len(), MAX_ENTRIES);
}

#[tokio::test]
async fn retries_an_outage_only_for_a_later_queue_batch_and_preserves_rate_limits() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = Source {
        name: "tmdb".into(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        lang: "en".into(),
        kind: "movie".into(),
        key: String::new(),
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        batch: None,
    };
    let app = Router::new()
        .route(
            "/unavailable",
            get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
        )
        .route("/rate", get(|| async { StatusCode::TOO_MANY_REQUESTS }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut cache = Cache::new();
    let since = Instant::now() - MAX_AGE;
    for path in ["/unavailable", "/rate"] {
        let error = source.shared(source.get(path)).await.unwrap_err();
        let key = blake3::hash(path.as_bytes());
        let failed = slot(&mut cache, key, since, since);
        failed
            .set(Err((Instant::now() - MIN_RETRY_DELAY, error)))
            .unwrap();
        assert!(Arc::ptr_eq(&failed, &slot(&mut cache, key, since, since)));
        let next = slot(&mut cache, key, since, Instant::now());
        assert_eq!(Arc::ptr_eq(&failed, &next), path == "/rate");
    }
    server.abort();
}

#[tokio::test]
async fn shares_responses_and_cools_down_transient_failures() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut src = Source {
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        name: "bangumi".into(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        key: String::new(),
        lang: "zh-CN".into(),
        kind: "tv".into(),
        batch: Some(("a".into(), Instant::now())),
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/",
        get(move || {
            let n = calls.fetch_add(1, Ordering::Relaxed);
            async move {
                if n == 0 {
                    "invalid".to_owned()
                } else {
                    n.to_string()
                }
            }
        }),
    );
    let failures = Arc::new(AtomicUsize::new(0));
    let counter = failures.clone();
    let app = app.route(
        "/slow",
        get(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            async { StatusCode::SERVICE_UNAVAILABLE }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let post = |body: &str| {
        super::super::HTTP
            .post("http://localhost/search")
            .body(body.to_owned())
    };
    assert_ne!(
        src.request_key("a", &post("one")),
        src.request_key("a", &post("two"))
    );
    let (left, right) = tokio::join!(src.shared(src.get("/slow")), src.shared(src.get("/slow")));
    assert!(left.is_err() && right.is_err());
    assert!(src.shared(src.get("/slow")).await.is_err());
    assert_eq!(failures.load(Ordering::Relaxed), 1);
    assert!(src.shared(src.get("/")).await.is_err());
    let (a, b) = tokio::join!(src.shared(src.get("/")), src.shared(src.get("/")));
    assert!(Arc::ptr_eq(&a.unwrap(), &b.unwrap()));
    assert_eq!(*src.shared(src.get("/")).await.unwrap(), 1);
    // A different request must not inherit even an identical batch's failure.
    let separate = src.clone().with_responses(Default::default());
    assert!(separate.shared(separate.get("/slow")).await.is_err());
    assert_eq!(failures.load(Ordering::Relaxed), 2);
    assert!(src.shared(src.get("/slow")).await.is_err());
    assert_eq!(failures.load(Ordering::Relaxed), 2);
    src.batch = Some(("a".into(), Instant::now()));
    assert_eq!(*src.shared(src.get("/")).await.unwrap(), 2);
    src.lang = "ja".into();
    assert_eq!(*src.shared(src.get("/")).await.unwrap(), 3);
    src.key = "new".into();
    assert_eq!(*src.shared(src.get("/")).await.unwrap(), 4);
    src.batch = Some(("b".into(), Instant::now() - MAX_AGE));
    assert_eq!(*src.shared(src.get("/")).await.unwrap(), 5);
    src.batch = None;
    assert_eq!(*src.shared(src.get("/")).await.unwrap(), 6);
    server.abort();
}

#[test]
fn cache_evicts_expired_and_large_entries_without_bypassing_a_recent_failure() {
    let mut cache = Cache::new();
    let key = blake3::hash(b"single");
    let since = Instant::now() - MAX_AGE;
    let old = slot(&mut cache, key, since, since);
    cache.get_mut(&key).unwrap().started = since;
    let current = slot(&mut cache, key, since, since);
    assert!(!Arc::ptr_eq(&current, &old));
    current
        .set(Err((Instant::now(), ConnectError::unavailable("offline"))))
        .unwrap();
    assert!(Arc::ptr_eq(
        &current,
        &slot(&mut cache, key, since, Instant::now())
    ));
    let other = blake3::hash(b"heavy");
    let heavy = slot(&mut cache, other, since, since);
    heavy.set(Ok((Arc::new(json!({})), MAX_BYTES + 1))).unwrap();
    trim(&mut cache);
    assert!(!cache.contains_key(&other));
}

struct History {
    stored: Option<Value>,
    writes: Mutex<Vec<Value>>,
}

impl Executor for History {
    fn execute<'a>(&'a self, job: Fetch<'a>) -> Response<'a> {
        Box::pin(async move {
            if let Some(value) = self.stored.as_ref().filter(|value| job.accepts(value)) {
                return Ok(value.clone());
            }
            let value = job.run().await?;
            self.writes.lock().unwrap().push(value.clone());
            Ok(value)
        })
    }
}

#[tokio::test]
async fn validates_persistent_hits_and_only_writes_verified_records() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let valid = get(move || async move {
        count.fetch_add(1, Ordering::Relaxed);
        Json(json!({"id":7}))
    });
    let app = Router::new()
        .route("/detail", valid.clone())
        .route("/search/people", valid)
        .route("/rejected", get(|| async { Json(json!({"id":8})) }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (i, stored) in [
        None,
        Some(json!({"success":false})),
        Some(json!({"id":8})),
        Some(json!({"id":7})),
    ]
    .into_iter()
    .enumerate()
    {
        let history = Arc::new(History {
            stored,
            writes: Mutex::default(),
        });
        let mut source = Source::new("tmdb", "en", "movie".into(), String::new())
            .unwrap()
            .with_executor(history.clone(), Ok(None));
        source.base = base.clone();
        source.batch = Some((format!("verified-{i}"), Instant::now()));
        let live = source
            .shared_checked(source.get("/detail"), &|v| v["id"] == 7)
            .await
            .unwrap();
        assert_eq!(live["id"], 7);
        assert!(
            source
                .shared_checked(source.get("/rejected"), &|_| false)
                .await
                .is_err()
        );
        assert_eq!(
            source.shared(source.get("/search/people")).await.unwrap()["id"],
            7
        );
        let writes = history.writes.lock().unwrap();
        assert_eq!(writes.len(), usize::from(i < 3));
        assert!(writes.iter().all(|v| v["id"] == 7));
    }
    assert_eq!(calls.load(Ordering::Relaxed), 7);
}

#[tokio::test]
async fn discards_failed_shared_reads_and_never_retries_non_wikidata_overload() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut source = Source::wikipedia();
    source.base = format!("http://{}", listener.local_addr().unwrap());
    source.batch = Some(("wiki-invalid".into(), Instant::now()));
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    let app = Router::new()
        .route(
            "/busy",
            get(move || async move {
                counter.fetch_add(1, Ordering::Relaxed);
                Json(json!({"error":{"code":"cirrussearch-too-busy-error"}}))
            }),
        )
        .route(
            "/missing",
            get(|| async { Json(json!({"error":{"code":"missingtitle"}})) }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (a, b) = tokio::join!(
        source.shared(source.get("/busy")),
        source.shared(source.get("/busy"))
    );
    for result in [a, b] {
        assert_eq!(result.unwrap_err().code, ErrorCode::ResourceExhausted);
    }
    assert_eq!(requests.load(Ordering::Relaxed), 1);
    assert_eq!(
        source
            .shared(source.get("/missing"))
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let bad = source.get("/busy").header("X-Broken", "bad\nheader");
    assert!(source.shared(bad).await.is_err());
    assert_eq!(requests.load(Ordering::Relaxed), 1);
}

#[test]
fn streaming_requests_never_produce_a_cache_key() {
    let source = Source::series_wikidata("zh");
    let request = source
        .get("/test")
        .body(reqwest::Body::wrap(reqwest::Body::from("stream")));
    assert!(source.request_key("library", &request).is_none());
    assert!(
        source
            .key_for_request("library", &request.build().unwrap())
            .is_none()
    );
}

#[tokio::test]
async fn failed_wikidata_overload_retry_preserves_the_second_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut source = Source::series_wikidata("en");
    source.base = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app = Router::new().route(
        "/query",
        get(move || {
            let call = count.fetch_add(1, Ordering::SeqCst);
            async move {
                if call == 0 {
                    Json(json!({"error":{"code":"cirrussearch-too-busy-error"}})).into_response()
                } else {
                    StatusCode::NOT_FOUND.into_response()
                }
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    assert_eq!(
        source.shared(source.get("/query")).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    server.abort();
}
