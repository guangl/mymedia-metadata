use super::{Failure, request_text};
use axum::{
    Router,
    http::{HeaderMap, HeaderValue, Response, StatusCode, Uri},
    response::IntoResponse,
};
use reqwest::{Client, Url, redirect::Policy};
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
    for host in [
        "r18.dev",
        "www.javdatabase.com",
        "javdb.com",
        "s1s1s1.com",
        "moodyz.com",
        "ideapocket.com",
        "madonna-av.com",
        "attackers.net",
        "premium-beauty.com",
        "www.i-dol.tv",
    ] {
        let url = Url::parse(&format!("https://{host}/test")).unwrap();
        let result = request_text(&url, &|_| client.get(&local)).await;
        assert!(matches!(result, Err(Failure::Transient(message)) if message.contains("超时")));
    }
    let app = Router::new().fallback(|| async { "{}" });
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = Url::parse("https://api.bgm.tv/v0/search/subjects").unwrap();
    assert!(
        request_text(&url, &|_| client.get("not a URL"))
            .await
            .is_err()
    );
    let result = request_text(&url, &|_| {
        let response = reqwest::Response::from(Response::new("example"));
        client.post(&local).body(response)
    })
    .await;
    assert_eq!(result.ok().as_deref(), Some("{}"));
    task.abort();
}

#[tokio::test]
async fn request_policy_handles_streams_statuses_and_redirects() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(|uri: Uri, headers: HeaderMap| async move {
        match uri.path() {
            "/check" => axum::Json(serde_json::json!([headers["x-fixture-provider"]
                .to_str()
                .unwrap()]))
            .into_response(),
            "/timeout" => std::future::pending().await,
            "/401" => StatusCode::UNAUTHORIZED.into_response(),
            "/429" => StatusCode::TOO_MANY_REQUESTS.into_response(),
            "/404" => StatusCode::NOT_FOUND.into_response(),
            "/500" => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            "/retry" => (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", "20")]).into_response(),
            "/invalid-location" => (
                StatusCode::FOUND,
                [("location", HeaderValue::from_bytes(b"\xff").unwrap())],
            )
                .into_response(),
            "/loop" => (StatusCode::FOUND, [("location", "/loop")]).into_response(),
            "/unsafe" => {
                (StatusCode::FOUND, [("location", "https://other.invalid/")]).into_response()
            }
            "/large" => vec![b'x'; 4 * 1024 * 1024 + 1].into_response(),
            "/utf8" => vec![0xff_u8].into_response(),
            _ => "{}".into_response(),
        }
    });
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .build()
        .unwrap();
    // Exercise the same request builder under both normal and fixture routing.
    // Only the last path component is copied to the isolated loopback service.
    let probe = |host: &str, path: &str| {
        let url = Url::parse(&format!("https://{host}/{path}")).unwrap();
        let client = &client;
        let base = &base;
        async move {
            request_text(&url, &|target| {
                let key = target.path().rsplit('/').next().unwrap();
                let local = format!("{base}/{key}");
                match key {
                    "stream" => client
                        .post(local)
                        .body(reqwest::Response::from(Response::new("example"))),
                    "json" => client.post(local).body("{}"),
                    "timeout" => client.get(local).timeout(Duration::from_millis(100)),
                    "invalid" => client.get("not a url"),
                    "check" => client
                        .get(local)
                        .header("x-fixture-provider", url.host_str().unwrap()),
                    _ => client.get(local),
                }
            })
            .await
        }
    };
    for host in [
        "api.bgm.tv",
        "api.tvmaze.com",
        "www.wikidata.org",
        "r18.dev",
        "www.javdatabase.com",
        "javdb.com",
        "s1s1s1.com",
        "test.invalid",
    ] {
        assert_eq!(
            probe(host, "check").await.ok(),
            Some(serde_json::json!([host]).to_string())
        );
    }
    let tmdb = "api.themoviedb.org";
    for path in ["3/authentication", "stream", "json"] {
        assert_eq!(probe(tmdb, path).await.ok().as_deref(), Some("{}"));
    }
    assert!(matches!(
        probe(tmdb, "invalid").await,
        Err(Failure::Unavailable(_))
    ));
    assert!(matches!(
        probe("test.invalid", "invalid").await,
        Err(Failure::Unavailable(_))
    ));
    assert!(
        matches!(probe(tmdb,"timeout").await,Err(Failure::Transient(message)) if message.contains("超时"))
    );
    assert!(matches!(
        probe(tmdb, "500").await,
        Err(Failure::Transient(_))
    ));
    assert!(matches!(probe(tmdb, "404").await, Err(Failure::NotFound)));
    assert!(
        matches!(probe("api.tvmaze.com","401").await,Err(Failure::Unavailable(message)) if message.contains("限制"))
    );
    for (path, expected) in [
        ("401", "凭据"),
        ("429", "频率"),
        ("retry", "503"),
        ("loop", "重定向"),
        ("invalid-location", "格式"),
        ("unsafe", "格式"),
        ("large", "大小"),
        ("utf8", "UTF-8"),
    ] {
        let error = probe(tmdb, path).await.err().unwrap();
        assert!(
            error.description().contains(expected),
            "{path}: {}",
            error.description()
        );
    }
    task.abort();
}
