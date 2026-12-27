use super::{Failure, download_text, request_text};
use axum::{Router, http::Response};
use reqwest::{Client, Url};
use std::time::Duration;
use tokio::net::TcpListener;

#[tokio::test]
async fn handles_timeouts_request_errors_and_uncacheable_streams() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = format!("http://{}", listener.local_addr().unwrap());
    let client = Client::builder()
        .timeout(Duration::from_millis(50))
        .build()
        .unwrap();
    for host in ["r18.dev", "www.javdatabase.com", "javdb.com", "s1s1s1.com"] {
        let url = Url::parse(&format!("https://{host}/test")).unwrap();
        let result = download_text(&url, |_| client.get(&local)).await;
        assert!(matches!(result, Err(Failure::Transient(message)) if message.contains("超时")));
    }
    let app = Router::new().fallback(|| async { "{}" });
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = Url::parse("https://api.bgm.tv/v0/search/subjects").unwrap();
    assert!(
        request_text(&url, |_| client.get("not a URL"))
            .await
            .is_err()
    );
    let result = request_text(&url, |_| {
        let response = reqwest::Response::from(Response::new("example"));
        client.post(&local).body(response)
    })
    .await;
    assert_eq!(result.ok().as_deref(), Some("{}"));
    task.abort();
}
