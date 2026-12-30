use super::{
    bind_address,
    http::{router, with_deadline},
    main, run,
};
use metadata_providers::{
    Catalog,
    api::{Backend, Details, Endpoint, Search, Validate},
    providers::media::{MediaKind, MediaProvider},
};
use reqwest::Client;
use serde_json::json;
use std::{env, process::Command, thread};
use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal as unix_signal};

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
    assert_eq!(
        http.post(format!("{address}/v1/search"))
            .bearer_auth("local-test")
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    let search = || {
        http.post(format!(
            "{address}/mymedia.metadata.v1.MetadataService/Search"
        ))
        .header("connect-protocol-version", "1")
    };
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
            400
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
        429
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
    let timeout = with_deadline(std::future::pending(), 60).await;
    assert_eq!(timeout.status(), 504);
    assert_eq!(timeout.headers()["cache-control"], "no-store");
}

#[test]
fn service_process() {
    // Exercise the entry point only in a subprocess, without modifying the
    // environment or signal handlers of concurrent unit tests.
    if env::var_os("MYMEDIA_TEST_SERVE").is_some() {
        main().unwrap();
    } else {
        let result = Command::new(env::current_exe().unwrap())
            .args(["--exact", thread::current().name().unwrap(), "--nocapture"])
            .env("MYMEDIA_TEST_SERVE", "1")
            .env("MYMEDIA_BIND", "invalid")
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("AddrParseError"));
    }
}

#[tokio::test]
async fn startup_propagates_configuration_and_listener_failures() {
    let busy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = busy.local_addr().unwrap().to_string();
    let invalid_client = Client::builder()
        .user_agent("invalid\nheader")
        .build()
        .map(|client| Catalog::with_client(client, "", ""));
    for (bind, token, catalog, expected) in [
        ("invalid", "valid", Catalog::new("", ""), "address"),
        (&address, "valid", invalid_client, "client"),
        (&address, "", Catalog::new("", ""), "token"),
        (&address, "valid", Catalog::new("", ""), "listener"),
    ] {
        let error = run(
            Some(bind.into()),
            token.into(),
            catalog,
            #[cfg(unix)]
            unix_signal(SignalKind::terminate()),
        )
        .await
        .unwrap_err();
        match expected {
            "address" => assert!(error.is::<std::net::AddrParseError>()),
            "client" => assert!(error.is::<reqwest::Error>()),
            "token" => assert!(error.to_string().contains("TOKEN")),
            _ => assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().kind(),
                std::io::ErrorKind::AddrInUse
            ),
        }
    }
    #[cfg(unix)]
    assert_eq!(
        run(
            Some(address),
            "valid".into(),
            Catalog::new("", ""),
            Err(std::io::Error::other("signal unavailable"))
        )
        .await
        .unwrap_err()
        .to_string(),
        "signal unavailable"
    );
}
