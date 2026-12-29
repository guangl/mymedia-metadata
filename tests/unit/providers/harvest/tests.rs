use super::{LookupResponse, Outcome, Query, manual::Request, unique};
#[cfg(debug_assertions)]
use crate::ai::tests::{Fixture, in_child, run_child};
use crate::{
    Catalog,
    api::{Backend, Endpoint, Search},
    mymedia::metadata::v1::{DetailsRequest, DetailsResponse, SearchRequest, SearchResponse},
    providers::media::{Candidate, MediaKind, MediaProvider},
};
#[cfg(debug_assertions)]
use axum::{Json, extract::Query as Params, routing::get};
use axum::{Router, body::Bytes, routing::post};
use buffa::Message;
use serde_json::{Value, json};
#[cfg(debug_assertions)]
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
#[cfg(debug_assertions)]
use std::{env, thread};
use tokio::net::TcpListener;

fn work(id: &str) -> Value {
    json!({"provider":"wikidata","id":id,"title":"Film","year":2024,"match_titles":["Alias"],"original_languages":[]})
}

#[test]
fn requires_unique_title_or_public_id_and_reports_source_notes() {
    let candidates: Vec<Candidate> =
        serde_json::from_value(json!([work("Q1"), work("Q2")])).unwrap();
    assert_eq!(unique(&candidates, "film", None), None);
    assert_eq!(unique(&candidates, "Q2", Some(2024)), Some(1));
    assert_eq!(unique(&candidates[..1], "alias", None), Some(0));
    assert_eq!(unique(&candidates, "q1", Some(2025)), None);
    let mut alternate = work("1");
    alternate["provider"] = json!("tmdb");
    let alt: Candidate = serde_json::from_value(alternate).unwrap();
    assert_eq!(unique(&[alt], "1", None), None);
    let mut response = LookupResponse { record: json!({}) };
    assert!(response.source_notes().is_err());
    response.record["sources"] = json!([{},{"provider":"test","note":"missing"}]);
    assert_eq!(response.source_notes().unwrap_err(), "test：missing");
    response.record["fields"] = json!({"title":"Film"});
    assert_eq!(response.source_notes().unwrap(), "test：missing");
}

#[tokio::test]
async fn bypasses_search_for_known_ids_and_never_fetches_ambiguous_details() {
    let (backend, task, count) = fixture().await;
    let mut q = Query {
        query: "Film",
        kind: MediaKind::Movie,
        provider: Some(MediaProvider::Wikidata),
        language: "en",
        year: Some(2024),
        ai: false,
    };
    assert!(matches!(
        q.collect(&backend, "Q1").await.unwrap(),
        Outcome::Ready { .. }
    ));
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(matches!(
        q.collect(&backend, "").await.unwrap(),
        Outcome::Review(_)
    ));
    q.provider = None;
    q.query = "Alias";
    assert!(matches!(
        q.collect(&backend, "").await.unwrap(),
        Outcome::Ready { .. }
    ));
    q.query = "Failure";
    assert!(matches!(q.collect(&backend,"").await,Err(reason) if reason=="source unavailable"));
    assert_eq!(count.load(Ordering::SeqCst), 3);
    task.abort();
}

async fn search_reply(request: SearchRequest) -> Vec<u8> {
    if request.provider.as_deref() == Some("tvmaze") {
        assert!(request.select_match);
        assert_eq!(request.kind, "series");
        let search = Search {
            kind: MediaKind::Series,
            query: request.query,
            language: request.language,
            provider: Some(MediaProvider::Tvmaze),
        };
        let result = Catalog::new("", "")
            .unwrap()
            .search_match(search, request.year.map(|y| y as u16), request.manual)
            .await;
        let Ok((hits, selected)) = result else {
            return vec![255];
        };
        return SearchResponse {
            result_json: json!(hits).to_string(),
            selected: selected.map(|i| i as u32),
            ..Default::default()
        }
        .encode_to_vec();
    }
    if request.query == "NoBackend" {
        return vec![255];
    }
    let hits = match request.query.as_str() {
        "Film" => json!({"candidates":[work("Q1"),work("Q2")],"notes":[]}),
        "Alias" | "Index" => json!({"candidates":[work("Q1")],"notes":[]}),
        "Empty" => json!({"candidates":[],"notes":[]}),
        _ => json!({"candidates":[],"notes":["source unavailable"]}),
    };
    SearchResponse {
        result_json: if request.query == "Malformed" {
            "[]".into()
        } else {
            hits.to_string()
        },
        selected: match (request.select_match, request.query.as_str()) {
            (true, "Index") => Some(2),
            (true, "Alias") => Some(0),
            _ => None,
        },
        ..Default::default()
    }
    .encode_to_vec()
}

async fn fixture() -> (Backend, tokio::task::JoinHandle<()>, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let search = post(move |body: Bytes| async move {
        calls.fetch_add(1, Ordering::SeqCst);
        let request = SearchRequest::decode_from_slice(&body).unwrap();
        (
            [("content-type", "application/proto")],
            search_reply(request).await,
        )
    });
    let details = post(|body: Bytes| async move {
        let request = DetailsRequest::decode_from_slice(&body).unwrap();
        assert_eq!(request.id, "Q1");
        let data = json!({"record":{
            "schema_version":2, "media_type":"movie", "work_id":"Wikidata-Q1",
            "field_sources":{}, "sources":[], "fields":{"title":"Film"}
        }});
        let response = DetailsResponse {
            result_json: data.to_string(),
            ..Default::default()
        };
        (
            [("content-type", "application/proto")],
            response.encode_to_vec(),
        )
    });
    let routes = Router::new()
        .route("/mymedia.metadata.v1.MetadataService/Search", search)
        .route("/mymedia.metadata.v1.MetadataService/Details", details);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Endpoint::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        "fixture",
    )
    .unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let backend = Backend::Remote(endpoint);
    (backend, task, count)
}

#[tokio::test]
async fn no_candidates_and_no_ai_settings_leave_the_choice_for_review() {
    let (backend, task, count) = fixture().await;
    let q = Query {
        query: "Empty",
        kind: MediaKind::Movie,
        provider: None,
        language: "en",
        year: None,
        ai: false,
    };
    let (hits, choice) = q.choose(&backend, false).await.unwrap();
    assert!(hits.candidates.is_empty() && hits.notes.is_empty());
    assert_eq!(choice, None);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    task.abort();
}

#[tokio::test]
async fn rejected_queries_details_and_private_numbers_never_create_ready_items() {
    let (backend, task, _) = fixture().await;
    let q = Query {
        query: "Title",
        kind: MediaKind::Av,
        provider: Some(MediaProvider::Wikidata),
        language: "en",
        year: None,
        ai: false,
    };
    assert!(q.collect(&backend, "").await.is_err());
    assert!(q.collect(&backend, "Q1").await.is_err());
    assert!(super::private(&reqwest::Client::new(), "").await.is_err());
    let mut response = LookupResponse {
        record: json!({"sources":[{"provider":"fixture"}]}),
    };
    assert!(response.source_notes().unwrap_err().contains("未取得"));
    response.record["fields"] = json!({"title":"Film"});
    assert!(response.source_notes().unwrap().is_empty());

    task.abort();
}

#[tokio::test]
async fn rejects_untrusted_selections_and_checks_constraints_before_calling_details() {
    let (remote, task, count) = fixture().await;
    let mut q = Query {
        query: "Alias",
        kind: MediaKind::Movie,
        provider: None,
        language: "en",
        year: Some(2024),
        ai: true,
    };
    assert!(matches!(
        q.collect(&remote, "").await,
        Ok(Outcome::Ready { .. })
    ));
    assert_eq!(count.load(Ordering::SeqCst), 1);
    q.year = Some(2025);
    assert!(q.choose(&remote, false).await.is_err());
    q.provider = Some(MediaProvider::Tmdb);
    assert!(q.choose(&remote, false).await.is_err());
    q.provider = None;
    for title in ["Index", "Malformed", "NoBackend"] {
        q.query = title;
        assert!(q.choose(&remote, true).await.is_err());
    }
    q.kind = MediaKind::Av;
    assert!(q.choose(&remote, true).await.is_err());
    assert_eq!(count.load(Ordering::SeqCst), 6);
    task.abort();
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn harvest_suggestions_preserve_year_and_disambiguate_only_matching_titles() {
    if !in_child() {
        let model = Fixture::chat([
            json!({"index":0,"confident":true}),
            json!({"index":1,"confident":true}),
            json!({"confident":true,"search_title":"Alias"}),
            json!({"search_title":"Empty"}),
            json!({"search_title":"Film"}),
            json!({}),
            json!("invalid"),
            json!({"search_title":"---"}),
            json!({"index":0,"confident":true}),
        ])
        .await;
        let routes = Router::new().route(
            "/TVmaze/search/shows",
            get(|Params(p): Params<HashMap<String, String>>| async move {
                let row =
                    |id, name: &str| json!({"show":{"name":name,"id":id,"premiered":"2024-04-01"}});
                Json(match p["q"].as_str() {
                    "Alias" => json!([row(1, "Alias")]),
                    "Film" => json!([row(1, "Film"), row(2, "Film")]),
                    _ => json!([]),
                })
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        let model_port = model.port.to_string();
        let name = thread::current().name().unwrap().to_owned();
        tokio::task::spawn_blocking(move || {
            run_child(&name, &[("MYMEDIA_FIXTURE_PORT", &port)]);
            run_child(
                &name,
                &[
                    ("MYMEDIA_FIXTURE_PORT", &port),
                    ("MYMEDIA_DEEPSEEK_API_KEY", "unused"),
                    ("MYMEDIA_DEEPSEEK_TEST_PORT", &model_port),
                ],
            );
        })
        .await
        .unwrap();
        assert_eq!(model.requests().len(), 9);
        task.abort();
        return;
    }
    let (remote, task, calls) = fixture().await;
    let catalog = Catalog::new("", "").unwrap();
    let mut query = Query {
        kind: MediaKind::Series,
        provider: Some(MediaProvider::Tvmaze),
        query: "Film",
        language: "en",
        year: Some(2025),
        ai: true,
    };
    if env::var_os("MYMEDIA_DEEPSEEK_API_KEY").is_none() {
        assert_eq!(query.choose(&remote, false).await.unwrap().1, None);
        query.query = "Empty";
        let (empty, choice) = query.choose(&remote, false).await.unwrap();
        assert!(empty.candidates.is_empty() && choice.is_none());
        let mut unavailable = query.search();
        unavailable.kind = MediaKind::Movie;
        assert!(
            catalog
                .search_match(unavailable, None, false)
                .await
                .is_err()
        );
        let mut invalid = query.search();
        invalid.query.clear();
        assert!(catalog.search_match(invalid, None, false).await.is_err());
        task.abort();
        return;
    }
    for (index, expected) in [None, Some(1), Some(0), None, None, None, None]
        .into_iter()
        .enumerate()
    {
        if index == 1 {
            query.year = Some(2024);
        }
        let (hits, choice) = query.choose(&remote, index == 0).await.unwrap();
        assert_eq!(choice, expected);
        assert_eq!(hits.notes.is_empty(), index != 6);
        assert_eq!(hits.candidates.len(), if index == 2 { 1 } else { 2 });
        assert_eq!(calls.load(Ordering::SeqCst), index + 1);
    }
    assert!(query.choose(&remote, true).await.is_err());
    query.query = "Alias";
    let local = Backend::Local(Box::new(catalog));
    assert_eq!(query.choose(&local, true).await.unwrap().1, None);
    assert_eq!(query.choose(&local, false).await.unwrap().1, Some(0));
    assert_eq!(query.choose(&remote, false).await.unwrap().1, Some(0));
    query.ai = false;
    query.year = None;
    assert_eq!(query.choose(&remote, true).await.unwrap().1, Some(0));
    assert_eq!(calls.load(Ordering::SeqCst), 10);
    task.abort();
}

#[test]
fn manual_requests_normalize_ids_and_block_private_suggestions() {
    let mut item: Request =
        serde_json::from_value(json!({"kind":"movie","query":" TMDB：123 "})).unwrap();
    item.submit(false).unwrap();
    let value = json!(item);
    assert_eq!(value["provider"], "tmdb");
    assert_eq!(value["external"], "123");
    assert_eq!(value["languages"], json!(["zh-CN"]));
    let mut bad: Request =
        serde_json::from_value(json!({"kind":"movie","query":"tmdb:bad"})).unwrap();
    assert!(bad.submit(false).is_err());
    let mut private: Request =
        serde_json::from_value(json!({"kind":"av","query":"ABC-123"})).unwrap();
    assert!(private.search_options(true).is_err());
    private.submit(true).unwrap();
    assert_eq!(json!(private)["ai"], false);
}

#[test]
fn groups_by_identity_season_and_private_filename() {
    let mut row = json!({"id":"one","revision":"1","provider":"tmdb","external_id":"42","series":"Show","library_kind":"anime","season":"1","year":"2025","filename":"ABC-123.mp4"});
    let mut rows = vec![row.clone(), row.clone()];
    row["season"] = json!("2");
    rows.push(row.clone());
    row["provider"] = json!("av");
    row["external_id"] = json!("");
    rows.push(row);
    let result = super::library_works(rows, true, "series");
    assert_eq!(result["works"].as_array().unwrap().len(), 3);
    assert_eq!(result["works"][0]["targets"].as_array().unwrap().len(), 2);
    assert_eq!(result["works"][2]["query"], "ABC-123");
    assert!(result["works"][2].get("provider").is_none());
}

#[test]
fn filters_library_before_expanding_a_selection() {
    let mut request = json!({"kind":"movie","external":""});
    super::apply_confirmation(&mut request, &json!({"provider":"tmdb","external":"42"}));
    assert_eq!(request["provider"], "tmdb");
    super::apply_confirmation(&mut request, &json!({"provider":"tvmaze","external":"23"}));
    assert_eq!(request["external"], "42");
    let mut query = json!({"action":"previewLibrary","kind":"movie"});
    for key in ["", "summary", "poster", "episode", "unmatched"] {
        query["missing"] = json!(key);
        let v = super::library_filter(&query).unwrap();
        assert_eq!(
            (v.summary, v.poster, v.episode, v.unmatched),
            (
                key == "summary",
                key == "poster",
                key == "episode",
                key == "unmatched"
            )
        );
        assert!(!v.kinds.contains(&"music"));
    }
    query["kind"] = json!("other");
    assert!(super::library_filter(&query).is_none());
    query["kind"] = json!("series");
    for key in [Value::Null, json!("unknown")] {
        query["missing"] = key;
        assert!(super::library_filter(&query).is_none());
    }
}
mod application;
