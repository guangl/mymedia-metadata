use super::{allowed_url, front_width, jacket_url};
#[cfg(debug_assertions)]
use super::{choose, private_poster};
#[cfg(debug_assertions)]
use crate::av::tests::Shelf;
#[cfg(debug_assertions)]
use axum::{Router, body::Body, http::StatusCode, routing::get};
#[cfg(debug_assertions)]
use futures_util::stream;
#[cfg(debug_assertions)]
use reqwest::Client;
#[cfg(debug_assertions)]
use serde_json::json;
#[cfg(debug_assertions)]
use std::{convert::Infallible, env, process::Command, thread};
#[cfg(debug_assertions)]
use tokio::net::TcpListener;

#[test]
fn distinguishes_previews_from_full_jackets() {
    assert_eq!(front_width(147, 200), 147);
    assert_eq!(front_width(800, 538), 400);
    assert_eq!(front_width(480, 720), 480);
    assert_eq!(
        jacket_url("ABC-123").as_deref(),
        Some("https://pics.dmm.co.jp/digital/video/abc00123/abc00123pl.jpg")
    );
    assert!(jacket_url("ABC-123/extra").is_none());
}

#[test]
fn checks_the_cover_origin_before_requesting_bytes() {
    for address in [
        "https://pics.dmm.co.jp/title.jpg",
        "https://www.javdatabase.com/name.jpg",
    ] {
        assert!(allowed_url(address).is_some());
    }
    for address in [
        "https://other.test/title",
        "http://pics.dmm.co.jp/img.jpg",
        "https://user@pics.dmm.co.jp/x",
        "https://:pass@pics.dmm.co.jp/x",
        "https://pics.dmm.co.jp:444/x",
        "https://pics.dmm.co.jp/x?secret=1",
        "local_file",
    ] {
        assert!(allowed_url(address).is_none());
    }
    for invalid in ["123", "-123", "ABC-", "ABC1-123"] {
        assert!(jacket_url(invalid).is_none());
    }
}

#[cfg(debug_assertions)]
fn png_header(width: u32) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    bytes.extend(width.to_be_bytes());
    bytes.extend(600u32.to_be_bytes());
    bytes.extend([0; 16]);
    bytes
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn considers_only_safe_bounded_images_and_never_downgrades_stored_art() {
    const CHILD: &str = "MYMEDIA_TEST_PRIVATE_ART";
    if let Ok(port) = env::var(CHILD) {
        assert_eq!(env::var("MYMEDIA_FIXTURE_PORT").unwrap(), port);
        assert!(port.parse::<u16>().is_ok());
        let client = Client::builder().no_proxy().build().unwrap();
        let url = |name: &str| format!("https://pics.dmm.co.jp/{name}");
        let catalog = crate::Catalog::new("", "").unwrap();
        assert!(
            catalog
                .transfer(crate::transfer::Query::Jacket(url("large")))
                .await
                .unwrap()
                .starts_with(&[31, 139])
        );
        assert!(
            private_poster(&client, "https://not-approved.invalid/x")
                .await
                .is_none()
        );
        for id in ["missing", "too-big", "stream", "truncated", "html"] {
            assert!(private_poster(&client, &url(id)).await.is_none());
        }
        let mut shelf = Shelf {
            peer: None,
            current: (120, 220, false),
            patch: json!({}),
            fail: false,
        };
        assert!(
            choose(
                &client,
                &shelf,
                "other",
                url("small"),
                url("missing"),
                String::new()
            )
            .await
            .is_none()
        );
        let result = choose(
            &client,
            &shelf,
            "other",
            url("small"),
            url("large"),
            url("large"),
        )
        .await;
        assert_eq!(result.as_deref(), Some("stored:480"));
        let result = choose(
            &client,
            &shelf,
            "other",
            url("preview"),
            url("preview"),
            url("equal"),
        )
        .await;
        assert_eq!(result.as_deref(), Some("stored:240"));
        shelf.current = (480, 360, true);
        shelf.fail = true;
        assert!(
            choose(
                &client,
                &shelf,
                "other",
                url("large"),
                url("equal"),
                url("missing")
            )
            .await
            .is_none()
        );
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let app = Router::new()
        .route("/images/missing", get(|| async { StatusCode::NOT_FOUND }))
        .route("/images/html", get(|| async { "<html>no picture</html>" }))
        .route(
            "/images/truncated",
            get(|| async {
                // Send the header before interrupting the transfer. A partial PNG
                // can contain valid dimensions and must still be discarded.
                let data = stream::unfold(0, |step| async move {
                    match step {
                        0 => Some((Ok(png_header(480)), 1)),
                        1 => {
                            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                            Some((Err(std::io::Error::other("interrupted")), 2))
                        }
                        _ => None,
                    }
                });
                Body::from_stream(data)
            }),
        )
        .route(
            "/images/too-big",
            get(|| async { vec![0u8; 8 * 1024 * 1024 + 1] }),
        )
        .route(
            "/images/stream",
            get(|| async {
                Body::from_stream(stream::iter(
                    (0..129).map(|_| Ok::<_, Infallible>(vec![0u8; 65536])),
                ))
            }),
        )
        .route("/images/small", get(|| async { png_header(48) }))
        .route("/images/equal", get(|| async { png_header(240) }))
        .route("/images/preview", get(|| async { png_header(240) }))
        .route("/images/large", get(|| async { png_header(480) }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let test = thread::current().name().unwrap().to_owned();
    let output = tokio::task::spawn_blocking(move || {
        Command::new(env::current_exe().unwrap())
            .args(["--exact", &test])
            .env(CHILD, &port)
            .env("MYMEDIA_FIXTURE_PORT", &port)
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    server.abort();
    assert!(output.status.success(), "{output:?}");
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn unreachable_poster_origin_without_a_fixture_returns_no_image() {
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", proxy.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let _ = proxy.accept().await;
    });
    let client = Client::builder()
        .proxy(reqwest::Proxy::all(address).unwrap())
        .build()
        .unwrap();
    assert!(
        private_poster(&client, "https://pics.dmm.co.jp/test.jpg")
            .await
            .is_none()
    );
    task.abort();
}

#[tokio::test]
async fn peer_only_denies_direct_access() {
    crate::tests::PEER_ONLY
        .scope((), async {
            assert!(
                super::download(
                    &reqwest::Client::new(),
                    reqwest::Url::parse("http://127.0.0.1:1").unwrap()
                )
                .await
                .is_none()
            );
        })
        .await;
}
