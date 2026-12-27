use super::{
    bind_address,
    http::{router, with_deadline},
};
use metadata_providers::{
    Catalog,
    api::{Backend, Details, Endpoint, Search, Validate},
    providers::media::{MediaKind, MediaProvider},
};
use reqwest::Client;
use serde_json::json;
use tokio::net::TcpListener;

#[tokio::test]
async fn authenticates_before_parsing_and_rejects_private_queries() {
    assert!(router(Catalog::new("", "").unwrap(), "bad token".into()).is_err());
    assert!(router(Catalog::new("", "").unwrap(), String::new()).is_err());
    let app = router(Catalog::new("", "").unwrap(), "local-test".into()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = Client::new();
    assert_eq!(
        http.get(format!("{address}/health"))
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    let search = || http.post(format!("{address}/v1/search"));
    assert_eq!(search().send().await.unwrap().status(), 401);
    for value in [
        json!({"kind":"av","language":"zh-CN","query":"test"}),
        json!({"kind":"movie","language":"zh-CN","query":"test","path":"/private"}),
    ] {
        assert_eq!(
            search()
                .bearer_auth("local-test")
                .json(&value)
                .send()
                .await
                .unwrap()
                .status(),
            422
        );
    }
    assert_eq!(
        search()
            .bearer_auth("local-test")
            .json(&"x".repeat(5000))
            .send()
            .await
            .unwrap()
            .status(),
        413
    );
    let remote = Backend::Remote(Endpoint::new(&address, "local-test").unwrap());
    let results = remote
        .search(Search {
            kind: MediaKind::Movie,
            query: "Film".into(),
            provider: Some(MediaProvider::Tmdb),
            language: "zh-CN".into(),
        })
        .await
        .unwrap();
    assert!(results.candidates.is_empty());
    assert!(results.notes[0].contains("TMDB"));
    let error = remote
        .details(Details {
            kind: MediaKind::Movie,
            provider: MediaProvider::Tmdb,
            id: "42".into(),
            language: "en".into(),
        })
        .await
        .err()
        .unwrap();
    assert!(error.contains("TMDB"));
    assert!(
        remote
            .validate(Validate {
                provider: MediaProvider::Tmdb
            })
            .await
            .unwrap_err()
            .contains("TMDB")
    );
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn deadline_is_bounded_and_default_bind_is_local() {
    assert_eq!(bind_address(None).unwrap().to_string(), "127.0.0.1:8789");
    assert!(bind_address(Some("bad".into())).is_err());
    let timeout = with_deadline(std::future::pending()).await;
    assert_eq!(timeout.status(), 504);
    assert_eq!(timeout.headers()["cache-control"], "no-store");
}
