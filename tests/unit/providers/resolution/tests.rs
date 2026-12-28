use super::{Candidate, Choice, MediaProvider};
use crate::{
    Catalog,
    ai::tests::{Fixture, in_child, isolated},
    api::Endpoint,
    mymedia::metadata::v1::{
        LookupRequest, LookupResponse, ResolveRequest, ResolveResponse, ValidateRequest,
        ValidateResponse,
    },
};
use axum::{Router, body::Bytes, routing::post};
use buffa::Message;
use serde_json::json;
use tokio::net::TcpListener;

async fn fixture() -> (Endpoint, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Endpoint::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        "internal",
    )
    .unwrap();
    let router = Router::new()
        .route(
            "/mymedia.metadata.v1.MetadataService/Validate",
            post(|body: Bytes| async move {
                assert!(
                    ValidateRequest::decode_from_slice(&body)
                        .unwrap()
                        .check_matching
                );
                ValidateResponse {
                    matching_configured: Catalog::new("", "").unwrap().matching_configured(),
                    ..Default::default()
                }
                .encode_to_vec()
            }),
        )
        .route(
            "/mymedia.metadata.v1.MetadataService/Resolve",
            post(|body: Bytes| async move {
                let query = ResolveRequest::decode_from_slice(&body).unwrap();
                assert_eq!(query.cache_scope.len(), 64);
                let result = Catalog::new("", "").unwrap().resolve(query).await.unwrap();
                ResolveResponse {
                    result_json: result.to_string(),
                    ..Default::default()
                }
                .encode_to_vec()
            }),
        )
        .route(
            "/mymedia.metadata.v1.MetadataService/Lookup",
            post(|body: Bytes| async move {
                let query = LookupRequest::decode_from_slice(&body).unwrap();
                let result = Catalog::new("", "").unwrap().lookup(query).await.unwrap();
                LookupResponse {
                    fields_json: result.to_string(),
                    ..Default::default()
                }
                .encode_to_vec()
            }),
        );
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (endpoint, task)
}

#[tokio::test]
async fn no_service_or_model_never_triggers_a_local_model_fallback() {
    if !in_child() {
        isolated(&[]);
        return;
    }
    let (endpoint, task) = fixture().await;
    assert!(!endpoint.matching_configured().await);
    assert!(
        endpoint
            .resolve_candidates("x", "Series", "", false, vec![])
            .await
            .is_none()
    );
    assert!(
        endpoint
            .lookup_fields("x", json!({}), &["tags"], "en")
            .execute()
            .await
            .is_none()
    );
    task.abort();
    let endpoint = Endpoint::new("http://127.0.0.1:0", "internal").unwrap();
    assert!(!endpoint.matching_configured().await);
    assert!(
        endpoint
            .resolve_candidates("x", "Film", "", true, vec![])
            .await
            .is_none()
    );
    assert!(
        endpoint
            .lookup_fields("x", json!({}), &["tags"], "en")
            .execute()
            .await
            .is_none()
    );
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn only_the_service_resolves_credentials_and_receives_public_evidence() {
    if !in_child() {
        let model =
            Fixture::chat([json!({"confident":true,"index":0}), json!({"tags":"Space"})]).await;
        model.automatic().await;
        assert_eq!(model.requests().len(), 2);
        return;
    }
    let (endpoint, task) = fixture().await;
    assert!(endpoint.matching_configured().await);
    let hit = Candidate {
        title: "Film".into(),
        external_id: "71".into(),
        ..Default::default()
    };
    assert!(
        matches!(endpoint.resolve_candidates("library","Film","",true,vec![("tmdb",vec![hit])]).await,Some(Choice::Match(MediaProvider::Tmdb,id)) if id=="71")
    );
    let job = || endpoint.lookup_fields("library", json!({"title":"Film"}), &["tags"], "en");
    let original = job().key();
    assert_eq!(job().key(), original);
    for other in [
        endpoint.lookup_fields("other", json!({"title":"Film"}), &["tags"], "en"),
        endpoint.lookup_fields("library", json!({"title":"Film"}), &["tags"], "zh"),
        endpoint.lookup_fields("library", json!({"title":"Other"}), &["tags"], "en"),
        endpoint.lookup_fields("library", json!({"title":"Film"}), &["genres"], "en"),
    ] {
        assert_ne!(other.key(), original);
    }
    assert_eq!(job().execute().await, Some(json!({"tags":"Space"})));
    task.abort();
}

#[tokio::test]
async fn rejects_invalid_and_mismatched_field_replies() {
    for text in ["{", "42"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint =
            Endpoint::new(&format!("http://{}", listener.local_addr().unwrap()), "key").unwrap();
        let router = Router::new().route(
            "/mymedia.metadata.v1.MetadataService/Lookup",
            post(move || async move {
                LookupResponse {
                    fields_json: text.to_string(),
                    ..Default::default()
                }
                .encode_to_vec()
            }),
        );
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        assert!(
            endpoint
                .lookup_fields("x", json!({}), &["tags"], "en")
                .execute()
                .await
                .is_none()
        );
        task.abort();
    }
}
