use super::{Bangumi, episodes::episode_fields, subjects::image};
use crate::providers::media::MediaKind;
use axum::{
    Json, Router,
    extract::{Path, Query},
    http::StatusCode,
    response::IntoResponse,
    routing::get,
};
use reqwest::{Client, Url};
use serde_json::json;
use std::{collections::HashMap, sync::Arc};
use tokio::net::TcpListener;

#[test]
fn validates_authentication_images_and_fractional_episode_bounds() {
    for key in ["bad key", "bad\nkey", &"a".repeat(8193)] {
        assert!(Bangumi::authenticated(key).is_none());
    }
    assert!(episode_fields(&json!({"type":0})).is_none());
    assert!(episode_fields(&json!({"id":1})).is_none());
    let overflow = episode_fields(&json!({"id":1, "type":0, "duration_seconds":u64::MAX})).unwrap();
    assert!(overflow["runtime_minutes"].is_null());
    for url in [
        "bad url",
        "http://lain.bgm.tv/pic/a",
        "https://other/pic/a",
        "https://lain.bgm.tv:8443/pic/a",
        "https://user@lain.bgm.tv/pic/a",
        "https://:key@lain.bgm.tv/pic/a",
        "https://lain.bgm.tv/other/a",
    ] {
        assert!(image(&json!({"large":url}), &["large"]).is_none());
    }
    assert!(image(&json!({"large":"https://lain.bgm.tv/r/a"}), &["large"]).is_some());
    assert!(image(&json!({"large":"https://lain.bgm.tv/pic/a"}), &["large"]).is_some());
    let episode = episode_fields(&json!({"id":1,"type":0,"sort":4294967296u64})).unwrap();
    assert_eq!(episode["number"].as_f64(), Some(4294967296.0));
    for number in [1.0, 1.5] {
        let row = episode_fields(&json!({"id":1,"type":0,"sort":number})).unwrap();
        assert_eq!(row["number"].as_f64(), Some(number));
    }
}

#[tokio::test]
async fn handles_malformed_pagination_and_mismatched_subjects() {
    let app=Router::new()
        .route("/me",get(||async{Json(json!({"id":0}))}))
        .route("/subjects/{id}",get(|Path(id):Path<u32>|async move{
            Json(match id{
                2=>json!({"id":2,"type":1,"platform":"其他"}),
                3=>json!({"id":3,"type":2,"platform":"其他","name":"Orbit","eps":0}),
                4=>json!({"id":4,"type":2,"platform":"TV","name":"Orbit"}),
                _=>json!({"id":253})
            })
        }))
        .route("/episodes",get(|Query(params):Query<HashMap<String,String>>|async move{
            match params["subject_id"].as_str(){
                "1"=>StatusCode::NOT_FOUND.into_response(),
                "2"=>Json(json!({})).into_response(),
                "3"=>Json(json!({"total":2,"offset":3})).into_response(),
                "4"=>Json(json!({"total":2,"offset":0})).into_response(),
                _=>Json(json!({"total":2,"offset":params["offset"].parse::<u64>().unwrap(),"data":[{}]})).into_response()
            }
        }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut api = Bangumi {
        api_root: Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap(),
        ..Default::default()
    };
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::new();
    assert!(api.validate(&client).await.is_ok());
    api.authorization = Bangumi::authenticated("abc").unwrap().authorization;
    assert!(api.validate(&client).await.is_err());
    assert!(api.subject(&client, 1).await.is_err());
    assert!(api.search_id(&client, MediaKind::Series, 2).await.is_err());
    assert!(api.search_id(&client, MediaKind::Av, 3).await.is_err());
    assert!(api.search_id(&client, MediaKind::Series, 3).await.is_ok());
    assert!(
        api.details(&client, MediaKind::Movie, 4)
            .await
            .fields
            .is_empty()
    );
    assert_eq!(
        api.details(&client, MediaKind::Series, 3).await.status,
        "partial"
    );
    for id in 1..=4 {
        assert!(!api.episodes(&client, id, MediaKind::Series).await.1);
    }
    api.cache.insert("episodes:series:5", Arc::new(json!({})));
    assert_eq!(api.episodes(&client, 5, MediaKind::Series).await.0.len(), 2);
    task.abort();
    let _ = task.await;
    assert!(api.episodes(&client, 5, MediaKind::Series).await.1);
    assert!(api.validate(&client).await.is_err());
    api.authorization = None;
    api.cache = Default::default();
    assert!(api.validate(&client).await.is_err());
}
