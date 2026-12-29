use super::{Source, with_portrait};
use crate::{
    api::Endpoint,
    mymedia::metadata::v1::{ResolveRequest, ResolveResponse},
};
use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, Uri},
    routing::{MethodRouter, get, post},
};
use buffa::Message;
use connectrpc::ErrorCode;
use serde_json::{Value, json};
use tokio::net::TcpListener;

pub(in crate::source) async fn fixture(provider: &str, routes: Router) -> Source {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = Source {
        name: provider.into(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        key: "fixture-token".into(),
        lang: "zh-CN".into(),
        kind: "tv".into(),
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        batch: None,
    };
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    source
}

pub(in crate::source) fn response(value: Value) -> MethodRouter {
    get(move || async move { Json(value) })
}

#[tokio::test]
async fn search_trims_the_query_and_filters_people_and_credits_in_source_order() {
    let route = get(|uri: Uri, headers: HeaderMap| async move {
        assert_eq!(headers["authorization"], "Bearer fixture-token");
        let query = uri.query().unwrap();
        assert!(query.contains("language=zh-CN"));
        assert!(query.contains("query=Alex+Lee") && !query.contains("Alex+Lee+"));
        let mut rows = vec![
            json!({"id":0,"name":"invalid"}),
            json!({"id":2,"name":" "}),
            json!({"id":2,"name":" 李 ","original_name":"Alex Lee","known_for":[
                {},{"title":"A","name":"ignored"},{"name":"B"},{"original_title":"C"},
                {"original_name":"D"},{"title":"ignored"}
            ]}),
            json!({"id":2,"name":"duplicate"}),
            json!({"id":"3","original_name":"Lee"}),
        ];
        rows.resize(20, Value::Null);
        rows.push(json!({"id":21,"name":"out of window"}));
        Json(json!({"results":rows}))
    });
    let source = fixture("tmdb", Router::new().route("/search/person", route)).await;
    assert_eq!(
        source.people("  Alex Lee  ").await.unwrap(),
        json!([
            {"id":"2","name":"李","original":"Alex Lee","knownFor":"A、B、C、D","photo":""},
            {"id":"3","name":"Lee","original":"Lee","knownFor":"","photo":""}
        ])
    );
}

#[tokio::test]
async fn profile_keeps_distinct_roles_and_never_sends_the_provider_key_to_the_portrait() {
    let route = get(|uri: Uri| async move {
        assert!(
            uri.query()
                .unwrap()
                .contains("append_to_response=combined_credits")
        );
        let photo = if cfg!(debug_assertions) {
            "/face-1.jpg"
        } else {
            ""
        };
        Json(json!({
            "id":7,"original_name":"Actor","also_known_as":["A",null,2,"B"],
            "birthday":"1980-03-21","place_of_birth":"City","biography":"Acting",
            "profile_path":photo,
            "combined_credits":{
                "cast":[
                    {"id":9,"media_type":"tv","name":"Series","first_air_date":"2020-04-02","character":"A","vote_average":8.5},
                    {"id":9,"media_type":"tv","name":"Series","character":"A"},
                    {"id":9,"media_type":"tv","name":"Series","character":"B"},
                    {"id":10,"media_type":"music","title":"Ignored"},
                    {"id":0,"media_type":"tv","name":"Invalid"},
                    {"id":12,"media_type":"movie"}
                ],
                "crew":[
                    {"id":9,"media_type":"movie","title":"Film","release_date":"2024-01-02","job":"Director"},
                    {"id":9,"media_type":"movie","title":"Film","job":"Writer"},
                    {"id":9,"media_type":"movie","title":"Film","job":"Producer"},
                    {"id":9,"media_type":"movie","title":"Film","job":"Editor"},
                    {"id":9,"media_type":"movie","title":"Film"}
                ]
            }
        }))
    });
    let routes = Router::new().route("/person/7", route).route(
        "/photo/face-1.jpg",
        get(|headers: HeaderMap| async move {
            assert!(!headers.contains_key("authorization"));
            "photo"
        }),
    );
    let person = fixture("tmdb", routes).await.person("7").await.unwrap();
    assert_eq!(person["id"], "7");
    assert_eq!(person["name"], "Actor");
    assert_eq!(person["url"], "https://www.themoviedb.org/person/7");
    assert_eq!(person["aliases"], json!(["A", "B"]));
    assert_eq!(person["birthday"], "1980-03-21");
    assert_eq!(person["birthplace"], "City");
    assert_eq!(person["biography"], "Acting");
    let works = person["works"].as_array().unwrap();
    assert_eq!(
        works[0],
        json!({"id":"9","kind":"tv","title":"Series","year":"2020","rating":"8.5","role":"演员","character":"A","itemId":"","favorite":false})
    );
    assert_eq!(works[1]["character"], "B");
    assert_eq!(works[2]["year"], "2024");
    assert_eq!(
        works
            .iter()
            .map(|work| work["role"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["演员", "演员", "导演", "编剧", "制片人", "Editor", ""]
    );
    #[cfg(debug_assertions)]
    assert_eq!(person["portraitBase64"], "cGhvdG8=");
}

#[tokio::test]
async fn rejects_bad_profiles_and_skips_unsafe_or_oversized_photos() {
    let routes = Router::new()
        .route("/search/person",response(json!({"results":{}})))
        .route("/person/1",response(json!({"id":2,"name":"Wrong"})))
        .route("/person/2",response(json!({"id":2})))
        .route("/person/3",response(json!({"id":3,"name":"Incomplete","combined_credits":{"cast":[]}})))
        .route("/person/4",response(json!({"id":4,"name":"Valid","profile_path":"/../photo.jpg","combined_credits":{"cast":[],"crew":[]}})));
    let source = fixture("tmdb", routes).await;
    assert!(source.people("Alex").await.is_err());
    let missing = fixture("tmdb", Router::new()).await;
    assert_eq!(
        missing.people("Alex").await.unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        missing.person("7").await.unwrap_err().code,
        ErrorCode::NotFound
    );
    for id in ["1", "2", "3"] {
        assert!(source.person(id).await.is_err());
    }
    assert!(
        source
            .person("4")
            .await
            .unwrap()
            .get("portraitBase64")
            .is_none()
    );
    for path in [
        "a.jpg",
        "/a.png",
        "/a/b.jpg",
        "/a .jpg",
        "/a.jpg?key=foo",
        &format!("/{}.jpg", "a".repeat(125)),
    ] {
        assert!(source.portrait(&json!(path)).await.is_none());
    }
    #[cfg(debug_assertions)]
    assert!(source.portrait(&json!("/missing.jpg")).await.is_none());
    let mut public = source.clone();
    public.base = "https://api.themoviedb.org/3".into();
    assert_eq!(
        public.portrait_url(&json!("/face.jpg")).as_deref(),
        Some("https://image.tmdb.org/t/p/w500/face.jpg")
    );
    let profile = json!({"name":"Valid"});
    assert_eq!(
        with_portrait(profile.clone(), Some("A".repeat(8 * 1024 * 1024))),
        profile
    );
}

#[tokio::test]
async fn rejects_cross_provider_requests_and_invalid_identifiers_before_lookup() {
    let tmdb = fixture("tmdb", Router::new()).await;
    let bangumi = fixture("bangumi", Router::new()).await;
    for query in ["  ", "A\nB", &"a".repeat(301)] {
        assert_eq!(
            tmdb.people(query).await.unwrap_err().code,
            ErrorCode::FailedPrecondition
        );
        assert_eq!(
            bangumi.characters(query).await.unwrap_err().code,
            ErrorCode::FailedPrecondition
        );
    }
    for id in ["0", "01", "..", "Q1"] {
        assert!(tmdb.person(id).await.is_err());
        assert!(bangumi.character(id).await.is_err());
        assert!(bangumi.cast(id).await.is_err());
    }
    assert!(tmdb.characters("Alex").await.is_err());
    assert!(tmdb.character("4").await.is_err());
    assert!(tmdb.cast("4").await.is_err());
    assert!(bangumi.people("Alex").await.is_err());
    assert!(bangumi.person("4").await.is_err());
}

#[tokio::test]
async fn remote_profile_is_a_single_call_without_source_credentials() {
    let route = post(|headers: HeaderMap, body: Bytes| async move {
        let request = ResolveRequest::decode_from_slice(&body).unwrap();
        assert_eq!(headers["authorization"], "Bearer service-token");
        assert_eq!(request.provider, "tmdb");
        assert!(
            !body
                .windows(b"fixture-token".len())
                .any(|v| v == b"fixture-token")
        );
        assert_eq!(
            serde_json::from_str::<Value>(&request.action_json).unwrap(),
            json!({"Profiles":{"Person":"23"}})
        );
        (
            [("content-type", "application/proto")],
            ResolveResponse {
                result_json: json!({"id":"23","name":"Actor","portraitBase64":"cGhvdG8="})
                    .to_string(),
                ..Default::default()
            }
            .encode_to_vec(),
        )
    });
    let mut source = fixture(
        "tmdb",
        Router::new().route("/mymedia.metadata.v1.MetadataService/Resolve", route),
    )
    .await;
    source.endpoint = Ok(Some(Endpoint::new(&source.base, "service-token").unwrap()));
    let profile = source.person("23").await.unwrap();
    assert_eq!(profile["portraitBase64"], "cGhvdG8=");
}
