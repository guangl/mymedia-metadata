use super::Source;
use crate::source::people::tests::{fixture, response};
use axum::{
    Json, Router,
    http::{HeaderMap, Uri},
    routing::{get, post},
};
use connectrpc::ErrorCode;
use serde_json::{Value, json};

#[tokio::test]
async fn searches_characters_with_optional_auth_and_normalizes_infobox_aliases() {
    let route = post(
        |uri: Uri, headers: HeaderMap, Json(body): Json<Value>| async move {
            assert_eq!(uri.query(), Some("limit=20"));
            match body["keyword"].as_str() {
                Some("小林") => assert_eq!(headers["authorization"], "Bearer fixture-token"),
                Some("Guest") => assert!(!headers.contains_key("authorization")),
                _ => return Json(json!({"data":null})),
            }
            Json(json!({"data":[
                {"id":0,"name":"Invalid"},{"id":1},
                {"id":1,"name":"Original","name_cn":"小林","summary":"猫".repeat(141),
                 "infobox":[{"key":"简体中文名","value":"小林"},
                    {"key":"别名","value":[{"v":"Lin"},{"v":"小林"}," 小林 ","",null]},
                    {"key":"繁体中文名","value":"林同學"},{"key":"生日","value":"March"}]},
                {"id":1,"name":"Duplicate"},{"id":"2","name":"Second"}
            ]}))
        },
    );
    let mut source = fixture("bangumi", Router::new().route("/search/characters", route)).await;
    let expected = json!([
        {"id":"1","name":"小林","summary":"猫".repeat(140),"aliases":["小林","Lin","林同學"]},
        {"id":"2","name":"Second","summary":"","aliases":[]}
    ]);
    assert_eq!(source.characters(" 小林 ").await.unwrap(), expected);
    source.key.clear();
    assert_eq!(source.characters("Guest").await.unwrap(), expected);
    assert!(source.characters("Malformed").await.is_err());
}

fn profile_routes(profile: Value, subjects: Value, actors: Value) -> Router {
    Router::new()
        .route("/characters/2", response(profile))
        .route("/characters/2/subjects", response(subjects))
        .route("/characters/2/persons", response(actors))
}

#[tokio::test]
async fn character_combines_subjects_voice_cast_and_only_the_selected_portrait() {
    let portrait = if cfg!(debug_assertions) {
        "https://lain.bgm.tv/pic/crt/m/face.jpg"
    } else {
        ""
    };
    let routes=profile_routes(
        json!({"id":2,"name":"Lin","summary":"Main","infobox":[{"key":"别名","value":["小林"]}],
            "images":{"medium":portrait,"large":"https://invalid.test/ignored"}}),
        json!([
            {"id":7,"name":"Series","name_cn":"剧集","staff":"主角","eps":12},
            {"id":7,"name":"Duplicate"},{"id":0,"name":"Invalid"},{"id":8}
        ]),
        json!([
            {"id":10,"name":"Actor","subject_id":7,"subject_name":"Series","subject_name_cn":"剧集","staff":"配音"},
            {"id":11,"name":"Guest","subject_id":"8","subject_name":"Second"},
            {"id":12,"name":"Invalid","subject_id":"0"},{"id":13},{"id":0,"name":"Invalid"}
        ]),
    ).route("/pic/crt/m/face.jpg",get(|headers:HeaderMap|async move{
        assert!(!headers.contains_key("authorization"));
        "photo"
    }));
    let profile = fixture("bangumi", routes)
        .await
        .character("2")
        .await
        .unwrap();
    assert_eq!(profile["id"], "2");
    assert_eq!(profile["name"], "Lin");
    assert_eq!(profile["summary"], "Main");
    assert_eq!(profile["aliases"], json!(["小林"]));
    assert_eq!(
        profile["works"],
        json!([{"id":"7","title":"剧集","role":"主角","episodes":"12","itemId":""}])
    );
    assert_eq!(
        profile["people"],
        json!([
            {"id":"10","name":"Actor","work":"7","title":"剧集","role":"配音"},
            {"id":"11","name":"Guest","work":"8","title":"Second","role":""}
        ])
    );
    #[cfg(debug_assertions)]
    assert_eq!(profile["portraitBase64"], "cGhvdG8=");
}

#[tokio::test]
async fn rejects_incomplete_character_rows_and_mismatched_profiles() {
    let missing = fixture("bangumi", Router::new()).await;
    assert_eq!(
        missing.characters("Lin").await.unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        missing.character("2").await.unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        missing.cast("1").await.unwrap_err().code,
        ErrorCode::NotFound
    );

    let profile = json!({"id":2,"name":"Lin"});
    for routes in [
        profile_routes(json!({"id":2}), json!([]), json!([])),
        profile_routes(json!({"id":3,"name":"other"}), json!([]), json!([])),
        profile_routes(profile.clone(), json!({}), json!([])),
        Router::new()
            .route("/characters/2", response(profile.clone()))
            .route("/characters/2/subjects", response(json!([]))),
        profile_routes(profile, json!([]), json!(null)),
        Router::new().route("/characters/2", response(json!({"id":2,"name":"Lin"}))),
    ] {
        assert!(
            fixture("bangumi", routes)
                .await
                .character("2")
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn character_images_use_only_provider_https_paths_without_credentials() {
    let routes = Router::new().route("/pic/crt/s/file.jpg", get(|| async { "photo" }));
    let source: Source = fixture("bangumi", routes).await;
    let mut public = source.clone();
    public.base = "https://api.bgm.tv/v0".into();
    let image = "https://lain.bgm.tv/pic/crt/m/face.jpg";
    assert_eq!(
        public
            .character_image_url(&json!({"images":{"medium":image}}))
            .as_deref(),
        Some(image)
    );
    for url in [
        "relative",
        "http://lain.bgm.tv/pic/crt/s/file.jpg",
        "https://other.test/pic/crt/s/file.jpg",
        "https://lain.bgm.tv:444/pic/crt/s/file.jpg",
        "https://lain.bgm.tv/pic/cover/s/file.jpg",
        "https://user@lain.bgm.tv/pic/crt/s/file.jpg",
        "https://:secret@lain.bgm.tv/pic/crt/s/file.jpg",
    ] {
        let row = json!({"images":{"large":url}});
        assert!(source.character_image(&row).await.is_none(), "{url}");
    }
    #[cfg(debug_assertions)]
    {
        let row = json!({"images":{"common":"https://lain.bangumi.tv/pic/crt/s/file.jpg"}});
        assert_eq!(
            source.character_image(&row).await.as_deref(),
            Some("cGhvdG8=")
        );
    }
}

#[tokio::test]
async fn cast_links_voice_actors_to_their_character_and_rejects_non_lists() {
    let routes = Router::new()
        .route(
            "/subjects/8/characters",
            response(json!([
                {"id":2,"name":"Lin","relation":"主角","actors":[
                    {"id":4,"name":"Voice","name_cn":"声优"},{"id":0,"name":"Invalid"}
                ]},
                {"id":0,"name":"Invalid"}
            ])),
        )
        .route(
            "/subjects/9/characters",
            response(json!({"message":"missing"})),
        );
    let source = fixture("bangumi", routes).await;
    assert_eq!(
        source.cast("8").await.unwrap(),
        json!([
            {"id":"2","name":"Lin","role":"主角","actors":[{"id":"4","name":"声优"}]}
        ])
    );
    assert!(source.cast("9").await.is_err());
}
