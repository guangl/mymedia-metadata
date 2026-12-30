use super::{
    allowed, checked, cover, download, extension, fetch, original_url, preview, tmdb_parts,
    tmdb_url, transfer,
};
use crate::mapping::tests::truncated_response;
use crate::{
    api::Endpoint,
    mymedia::metadata::v1::{ArtworkRequest, ArtworkResponse},
};
use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, HeaderValue, StatusCode},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use buffa::Message;
use reqwest::{Client, Url};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

#[test]
fn restricts_artwork_hosts_and_cache_keys() {
    let address = tmdb_url("original", "a.jpg").unwrap();
    assert_eq!(
        preview(&address).unwrap(),
        "https://image.tmdb.org/t/p/w342/a.jpg"
    );
    assert_eq!(tmdb_parts(&address).unwrap(), ("original", "a.jpg"));
    assert!(tmdb_parts("https://image.tmdb.org/t/p/w342").is_none());
    assert!(tmdb_url("unknown", "a.jpg").is_none());
    assert!(tmdb_parts("https://image.tmdb.org/t/p/w500/../a.jpg").is_none());
    for address in [
        "https://host.test/x",
        "http://image.tmdb.org/t/p/w500/a.jpg",
        "https://other@image.tmdb.org/t/p/x.jpg",
        "https://image.tmdb.org:444/a.jpg",
        "https://image.tmdb.org/a#fragment",
    ] {
        assert!(!allowed(&Url::parse(address).unwrap()), "{address}");
        assert!(original_url(address).is_none());
    }
}

#[test]
fn identifies_only_image_signatures() {
    assert_eq!(extension(b"\xff\xd8\xff"), Some("jpg"));
    assert_eq!(extension(b"\x89PNG\r\n\x1a\n"), Some("png"));
    assert_eq!(extension(b"RIFF....WEBP"), Some("webp"));
    assert_eq!(extension(b"GIF89a"), Some("gif"));
    assert_eq!(extension(b"GIF87a"), Some("gif"));
    assert_eq!(extension(b"<html>"), None);
    assert_eq!(extension(b"RIFF....WAVE"), None);
    assert!(checked(vec![0; 12 * 1024 * 1024 + 1]).is_none());
}

#[test]
fn normalizes_provider_sizes_without_rewriting_other_paths_or_signed_links() {
    for (url, original) in [
        (
            "https://image.tmdb.org/t/p/w342/a.jpg",
            "https://image.tmdb.org/t/p/original/a.jpg",
        ),
        (
            "https://lain.bgm.tv/pic/cover/m/12/3.jpg",
            "https://lain.bgm.tv/pic/cover/l/12/3.jpg",
        ),
        (
            "https://static.tvmaze.com/uploads/images/medium_portrait/1/a.jpg",
            "https://static.tvmaze.com/uploads/images/original_untouched/1/a.jpg",
        ),
    ] {
        assert_eq!(original_url(url).as_deref(), Some(original));
        assert_eq!(original_url(original).as_deref(), Some(original));
        assert!(preview(url).is_none());
        assert!(original_url(&format!("{url}?signature=private")).is_none());
    }
    assert!(original_url("https://artworks.thetvdb.com/other/a.jpg").is_none());
    for invalid in [
        "not a URL",
        "https://image.tmdb.org/bad",
        "https://lain.bgm.tv/pic/cover/m",
        "https://image.tmdb.org/t/p/w500",
        "https://lain.bgm.tv/pic/crt/m/a.jpg",
        "https://static.tvmaze.com/other/a.jpg",
        "https://upload.wikimedia.org/a.jpg",
    ] {
        assert!(original_url(invalid).is_none());
    }
}

#[tokio::test]
async fn artwork_client_revalidates_remote_image_bytes_and_enforces_cover_limits() {
    let route = post(|headers: HeaderMap, body: Bytes| async move {
        assert_eq!(headers["authorization"], "Bearer asset-token");
        let request = ArtworkRequest::decode_from_slice(&body).unwrap();
        assert_eq!(request.cover, !request.address.ends_with("/asset.png"));
        let mut image = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=").unwrap();
        if request.address.ends_with("/huge.png") {
            image[16..20].copy_from_slice(&10000u32.to_be_bytes());
            image[20..24].copy_from_slice(&10000u32.to_be_bytes());
        } else if request.address.ends_with("/truncated.png") {
            image.truncate(8);
        } else if request.address.ends_with("/bad.png") {
            image = b"<html>denied".to_vec();
        }
        (
            [("content-type", "application/proto")],
            ArtworkResponse {
                image,
                ..Default::default()
            }
            .encode_to_vec(),
        )
    });
    let routes = Router::new().route("/mymedia.metadata.v1.MetadataService/Artwork", route);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Endpoint::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        "asset-token",
    )
    .unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let remote = Some(&endpoint);
    assert!(
        cover(
            remote,
            &format!("https://image.tmdb.org/{}", "x".repeat(3072))
        )
        .await
        .is_none()
    );
    let image = cover(remote, "https://image.tmdb.org/t/p/w500/a.png")
        .await
        .unwrap();
    assert_eq!(extension(&image), Some("png"));
    assert_eq!(
        fetch(remote, "https://upload.wikimedia.org/asset.png").await,
        Some(image)
    );
    for url in [
        "https://image.tmdb.org/t/p/w500/huge.png",
        "https://image.tmdb.org/t/p/w500/bad.png",
        "https://image.tmdb.org/t/p/w500/truncated.png",
        "https://upload.wikimedia.org/other.png",
        "https://other.test/x.png",
        "malformed",
    ] {
        assert!(cover(remote, url).await.is_none(), "{url}");
    }
    assert!(fetch(None, "https://other.test/asset.png").await.is_none());
    task.abort();
}

#[tokio::test]
async fn rejects_broken_redirects_and_unavailable_image_sources() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let routes = Router::new()
        .route("/missing", get(|| async { StatusCode::FOUND }))
        .route(
            "/invalid",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [("location", HeaderValue::from_bytes(b"\xff").unwrap())],
                )
            }),
        )
        .route(
            "/redirect",
            get(|| async { (StatusCode::FOUND, [("location", "https://[invalid")]) }),
        );
    let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let endpoint = Endpoint::new(&base, "token").unwrap();
    assert!(
        fetch(Some(&endpoint), "https://image.tmdb.org/t/p/w500/a.jpg")
            .await
            .is_none()
    );
    let address = format!("{base}/redirect");
    let local = |url: &Url| url.host_str() == Some("127.0.0.1");
    assert!(download(&address, local).await.unwrap().is_none());
    for path in ["missing", "invalid"] {
        assert!(
            download(&format!("{base}/{path}"), local)
                .await
                .unwrap()
                .is_none()
        );
    }
    assert!(download("bad url", local).await.unwrap().is_none());
    let url = Url::parse(&address).unwrap();
    let semaphore = Semaphore::new(1);
    assert!(
        transfer(url.clone(), local, false, None, &semaphore)
            .await
            .is_err()
    );
    semaphore.close();
    assert!(
        transfer(url, local, false, Some(&Client::new()), &semaphore)
            .await
            .is_err()
    );
    assert!(download(&truncated_response().await, local).await.is_err());
    task.abort();
    let _ = task.await;
    assert!(download(&address, local).await.is_err());
}
