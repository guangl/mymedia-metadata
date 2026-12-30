// Adapted for MyMedia from guangl/collect-metadata 4552833 (Apache-2.0).
use super::{asset_url, selected_assets};
use crate::{
    api::Endpoint,
    mymedia::metadata::v1::{ArtworkRequest, ArtworkResponse, TransferRequest, TransferResponse},
};
use axum::{
    Router,
    body::Bytes,
    http::HeaderMap,
    response::Redirect,
    routing::{get, post},
};
use buffa::Message;
use serde_json::json;
use std::{env, process::Command};
use tokio::net::TcpListener;
#[test]
fn finds_tvmaze_stills_and_portraits_and_excludes_untrusted_images() {
    let record = json!({"fields": {"poster_url":"https://static.tvmaze.com.example.org/a.jpg",
        "episodes":[{"still_url":"https://static.tvmaze.com/one.jpg"}]},
        "sources":[{"provider":"TVmaze","fields":{"cover_url":"https://static.tvmaze.com/poster.jpg"},
            "data":{"gallery":[{"thumbnail_url":"https://static.tvmaze.com/one.jpg"},
                {"full_url":"https://static.tvmaze.com/gallery.jpg"}], "_embedded":{
                "episodeswithspecials":[{"image":{"original":"https://static.tvmaze.com/two.jpg"}}],
                "cast":[{"person":{"name":"演员","image":{"original":"https://static.tvmaze.com/actor.jpg"}}},
                    {"voice":true,"person":{"name":"配音","image":{"medium":"https://static.tvmaze.com/voice.jpg"}}}],
                "crew":[{"type":"Screenplay","person":{"name":"编剧","image":{"original":"https://static.tvmaze.com/writer.jpg"}}},
                    {"type":"Producer","person":{"name":"制片人","image":{"original":"https://static.tvmaze.com/producer.jpg"}}}]}}}]});
    let options = json!({"poster":true,"stills":true,"portraits":["actor","voice","writer"]});
    let assets = selected_assets(&record, &options);
    assert_eq!(
        assets
            .iter()
            .map(|item| (item.kind, item.url.path()))
            .collect::<Vec<_>>(),
        [
            ("poster", "/poster.jpg"),
            ("still", "/one.jpg"),
            ("still", "/gallery.jpg"),
            ("still", "/two.jpg"),
            ("actor", "/actor.jpg"),
            ("voice", "/voice.jpg"),
            ("writer", "/writer.jpg"),
        ]
    );
    assert_eq!(assets[5].person.as_deref(), Some("配音"));
    for rejected in [
        "http://static.tvmaze.com/image.jpg",
        "https://static.tvmaze.com:444/image.jpg",
        "https://user@static.tvmaze.com/image.jpg",
        "https://maliciousexampledmm.co.jp/image.jpg",
    ] {
        assert!(asset_url(rejected).is_none());
    }
    assert!(asset_url("https://cdn.dmm.co.jp/image.jpg").is_some());
}
#[test]
fn matches_portable_bangumi_portraits_without_accepting_arbitrary_hosts() {
    let record = json!({"sources":[
        {"provider":"Bangumi","data":{"subject":{"type":2},
            "characters":[{"actors":[
                {"name":"声优","images":{"large":"https://elsewhere.example/voice.jpg","medium":"https://lain.bgm.tv/pic/voice.jpg"}}
            ]}],
            "persons":[
                {"type":1,"name":"导演","relation":"导演","images":{"large":"https://lain.bgm.tv/pic/director.jpg"}},
                {"type":2,"name":"公司","relation":"制作","images":{"large":"https://lain.bgm.tv/pic/company.jpg"}}
            ]
        }},
        {"provider":"Bangumi","data":{"subject":{"type":6},
            "persons":[
                {"type":1,"name":"演员","relation":"主演","images":{"large":"https://lain.bgm.tv/pic/actor.jpg"}},
                {"type":1,"name":"丢弃","relation":"主演","images":{"large":"https://static.tvmaze.com/photo.jpg"}}
            ]
        }}
    ]});
    let options = json!({"portraits":["voice","director","actor"]});
    let assets = selected_assets(&record, &options);
    assert_eq!(
        assets
            .iter()
            .map(|asset| (asset.kind, asset.url.host_str(), asset.person.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("voice", Some("lain.bgm.tv"), Some("声优")),
            ("director", Some("lain.bgm.tv"), Some("导演")),
            ("actor", Some("lain.bgm.tv"), Some("演员")),
        ]
    );
}

#[test]
fn classifies_tmdb_aggregate_credits_and_deduplicates_roles() {
    let record = json!({"sources":[{"provider":"TMDB","data":{
        "aggregate_credits":{
            "cast":[
                {"name":"演员","profile_path":"/face.jpg","character":"主角"},
                {"name":"声优","profile_path":"/voice.png","roles":[{"character":"Cat (Voice)"}]},
                {"name":"无效","profile_path":"/nested/path.jpg"},
                {"name":"无图","profile_path":null}
            ],
            "crew":[{"name":"主创","profile_path":"/crew.png","jobs":[
                {"job":"Series Director"},{"job":"Director"},{"job":"Story"},{"job":"Camera"}
            ]}]
        }
    }}]});
    let options = json!({"portraits":["actor","voice","director","writer","crew"]});
    let assets = selected_assets(&record, &options);
    assert_eq!(
        assets.iter().map(|a| a.kind).collect::<Vec<_>>(),
        ["actor", "voice", "director", "writer", "crew"]
    );
    assert_eq!(
        assets[0].url.as_str(),
        "https://image.tmdb.org/t/p/w185/face.jpg"
    );
}

#[test]
fn ignores_missing_fields_caps_distinct_stills_and_matches_voice_variants() {
    let episodes = (0..30)
        .map(|id| json!({"still_url":format!("https://static.tvmaze.com/{id}.jpg")}))
        .collect::<Vec<_>>();
    let record = json!({"fields":{"episodes":episodes,"backdrop_url":"https://static.tvmaze.com/back.jpg"},"sources":[
        {"provider":"other","data":{}},
        {"provider":"TMDB","data":{"genres":[{"id":16}],"credits":{"cast":[{"name":"A","profile_path":"/a.jpg"}]}}},
        {"provider":"TMDB","data":{"credits":{"cast":[
            {"name":"B","profile_path":"/b.jpg","character":"角色 (Voice: English)"},
            {"name":"C","profile_path":"/c.jpg","character":"配音"},
            {"name":"D","profile_path":"/d.jpg","character":"声优"},
            {"name":"E","profile_path":"/"},
            {"name":"F","profile_path":"/.."}
        ],"crew":[{"job":"Director","profile_path":"not-a-path"}]}}},
        {"provider":"TVmaze","data":{"_embedded":{"crew":[{}],"cast":[{}]}}},
        {"provider":"Bangumi","data":{"subject":{"type":6},"characters":[{"actors":[{}]}],
            "persons":[{"type":1,"name":"编剧","relation":"编剧","images":{"medium":"https://lain.bgm.tv/t.jpg"}}]}}
    ]});
    assert!(selected_assets(&record, &json!({})).is_empty());
    let selected = selected_assets(
        &record,
        &json!({"stills":true,"backdrop":true,"portraits":["voice","writer","actor"]}),
    );
    assert_eq!(selected.iter().filter(|a| a.kind == "still").count(), 20);
    assert_eq!(selected[0].kind, "backdrop");
    assert_eq!(
        selected
            .iter()
            .filter_map(|a| a.person.as_deref())
            .collect::<Vec<_>>(),
        ["A", "B", "C", "D", "编剧"]
    );
}

#[test]
fn validates_private_origins_and_never_accepts_untrusted_redirect_targets() {
    for raw in [
        "not a URL",
        "file:///no",
        "http://dmm.co.jp/x",
        "https://cdn.dmm.com:1234/image",
        "https://:password@dmm.co.jp/x",
        "https://dmm.co.jp.example.org/x",
        "https://fakejdbstatic.com/x",
    ] {
        assert!(asset_url(raw).is_none(), "{raw}");
    }
    for raw in [
        "https://dmm.co.jp/x",
        "https://example.jdbstatic.com/x",
        "https://r18.dev/img",
        "https://www.javdatabase.com/p",
    ] {
        assert!(super::private_url(&asset_url(raw).unwrap()), "{raw}");
    }
    assert!(!super::private_url(
        &asset_url("https://image.tmdb.org/t/p/w185/a.jpg").unwrap()
    ));
}

#[tokio::test]
async fn exports_use_authenticated_rpc_and_private_redirects_stay_on_provider() {
    // Only the child process uses a local image origin. Other tests may run concurrently.
    if let Ok(port) = env::var("MYMEDIA_TEST_EXPORT_PORT") {
        let endpoint = Endpoint::new(&format!("http://127.0.0.1:{port}"), "test-export").unwrap();
        let record = json!({"fields":{"poster_url":"https://static.tvmaze.com/cover.jpg",
            "backdrop_url":"https://pics.dmm.co.jp/private.jpg",
            "episodes":[{"still_url":"https://pics.dmm.co.jp/redirect.jpg"}]}});
        let items = selected_assets(
            &record,
            &json!({"poster":true,"backdrop":true,"stills":true}),
        );
        assert_eq!(items[0].download(Some(&endpoint)).await.unwrap().1, "png");
        if cfg!(debug_assertions) {
            assert_eq!(items[0].download(None).await.unwrap().1, "jpg");
            assert!(
                crate::tests::PEER_ONLY
                    .scope((), items[0].download(None))
                    .await
                    .is_none()
            );
        }
        let mut public = selected_assets(&record, &json!({"poster":true})).remove(0);
        public.url.set_path("/missing.jpg");
        assert!(public.download_from(&endpoint).await.unwrap().is_none());
        assert!(
            endpoint
                .post::<ArtworkResponse>(
                    "Artwork",
                    &ArtworkRequest {
                        address: public.url.to_string(),
                        ..Default::default()
                    }
                )
                .await
                .is_err()
        );
        public.url.set_path("/other.jpg");
        assert!(public.download_from(&endpoint).await.is_err());
        public.url.set_path("/offline.jpg");
        assert!(public.download_from(&endpoint).await.is_err());
        public.url.set_path("/invalid.jpg");
        assert!(public.download_from(&endpoint).await.is_err());
        assert!(items[2].download_from(&endpoint).await.is_err());
        let mut private = selected_assets(&record, &json!({"backdrop":true})).remove(0);
        private.url.set_path("/moved.jpg");
        assert!(private.download_from(&endpoint).await.is_err());
        if cfg!(debug_assertions) {
            assert_eq!(env::var("MYMEDIA_FIXTURE_PORT").unwrap(), port);
            assert_eq!(items[1].download(Some(&endpoint)).await.unwrap().1, "jpg");
            assert!(items[2].download(Some(&endpoint)).await.is_none());
            assert_eq!(items[1].download(None).await.unwrap().1, "jpg");
            assert!(items[2].download(None).await.is_none());
        }
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let app = Router::new()
        .route(
            "/mymedia.metadata.v1.MetadataService/Artwork",
            post(|headers: HeaderMap, body: Bytes| async move {
                assert_eq!(headers["authorization"], "Bearer test-export");
                assert_eq!(headers["connect-protocol-version"], "1");
                assert_eq!(headers["content-type"], "application/proto");
                let input = ArtworkRequest::decode_from_slice(&body).unwrap();
                if input.address.ends_with("/missing.jpg") {
                    return (
                        axum::http::StatusCode::NOT_FOUND,
                        br#"{"code":"not_found"}"#.to_vec(),
                    );
                }
                if input.address.ends_with("/other.jpg") {
                    return (
                        axum::http::StatusCode::NOT_FOUND,
                        br#"{"code":"unknown"}"#.to_vec(),
                    );
                }
                if input.address.ends_with("/offline.jpg") {
                    return (axum::http::StatusCode::NOT_FOUND, vec![]);
                }
                if input.address.ends_with("/invalid.jpg") {
                    return (
                        axum::http::StatusCode::OK,
                        ArtworkResponse::default().encode_to_vec(),
                    );
                }
                assert_eq!(input.address, "https://static.tvmaze.com/cover.jpg");
                assert!(!input.cover);
                let result = ArtworkResponse {
                    image: b"\x89PNG\r\n\x1a\n".to_vec(),
                    ..Default::default()
                };
                (axum::http::StatusCode::OK, result.encode_to_vec())
            }),
        )
        .route(
            "/mymedia.metadata.v1.MetadataService/Transfer",
            post(|headers: HeaderMap, body: Bytes| async move {
                assert_eq!(headers["authorization"], "Bearer test-export");
                let q = TransferRequest::decode_from_slice(&body).unwrap();
                let crate::transfer::Query::Asset(url) =
                    serde_json::from_str(&q.query_json).unwrap()
                else {
                    panic!()
                };
                assert!(url.starts_with("https://pics.dmm.co.jp/"));
                if url.ends_with("redirect.jpg") {
                    return (axum::http::StatusCode::BAD_GATEWAY, vec![]);
                }
                let mut data = Vec::new();
                let mut zip = flate2::write::GzEncoder::new(&mut data, flate2::Compression::fast());
                serde_json::to_writer(&mut zip, &vec![255u8, 216, 255]).unwrap();
                zip.finish().unwrap();
                (
                    if url.ends_with("moved.jpg") {
                        axum::http::StatusCode::FOUND
                    } else {
                        axum::http::StatusCode::OK
                    },
                    TransferResponse {
                        data,
                        ..Default::default()
                    }
                    .encode_to_vec(),
                )
            }),
        )
        .route(
            "/images/cover.jpg",
            get(|| async { b"\xff\xd8\xff".to_vec() }),
        )
        .route(
            "/images/private.jpg",
            get(|| async { Redirect::temporary("/same-provider.jpg") }),
        )
        .route(
            "/images/same-provider.jpg",
            get(|headers: HeaderMap| async move {
                assert!(!headers.contains_key("authorization"));
                b"\xff\xd8\xff".to_vec()
            }),
        )
        .route(
            "/images/redirect.jpg",
            get(|| async { Redirect::temporary("https://static.tvmaze.com/cross-origin.jpg") }),
        )
        .route(
            "/images/cross-origin.jpg",
            get(|| async { b"GIF87a".to_vec() }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let test = std::thread::current().name().unwrap().to_owned();
    let output = tokio::task::spawn_blocking(move || {
        Command::new(env::current_exe().unwrap())
            .args(["--exact", &test])
            .env("MYMEDIA_TEST_EXPORT_PORT", &port)
            .env("MYMEDIA_FIXTURE_PORT", &port)
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    server.abort();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn selects_source_episode_stills_even_when_requested_covers_are_unavailable() {
    let record = json!({"sources":[{"fields":{
        "poster_url":"https://untrusted.invalid/cover.jpg",
        "episodes":[{},{"still_url":"https://static.tvmaze.com/image.jpg"}]
    }}]});
    let assets = selected_assets(
        &record,
        &json!({"poster":true,"backdrop":true,"stills":true}),
    );
    assert_eq!(assets.len(), 1);
    assert_eq!(assets[0].kind, "still");
    assert_eq!(assets[0].url.path(), "/image.jpg");
}
