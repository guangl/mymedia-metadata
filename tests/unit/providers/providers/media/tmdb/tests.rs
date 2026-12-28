// Adapted for MyMedia from guangl/collect-metadata 4552833 (Apache-2.0).
use super::{Tmdb, artwork, candidate, fields, image, namespace, rating};
use crate::providers::media::MediaKind;
use axum::{
    Json, Router,
    extract::{Path, Query},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
};
use reqwest::{Client, Url};
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::net::TcpListener;

#[tokio::test]
async fn reports_partial_metadata_only_for_the_requested_movie_after_a_recoverable_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut tmdb = Tmdb::new("fixture").unwrap();
    tmdb.api_root = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let attempts = calls.clone();
    let app = Router::new().route(
        "/movie/{id}",
        get(
            move |Path(id): Path<u32>,
                  Query(query): Query<HashMap<String, String>>,
                  headers: HeaderMap| {
                let extended = query.contains_key("append_to_response");
                attempts.lock().unwrap().push((id, extended));
                async move {
                    assert_eq!(query["language"], "zh-CN");
                    assert_eq!(headers["authorization"], "Bearer fixture");
                    if extended {
                        return match id {
                            1 | 2 => StatusCode::BAD_GATEWAY.into_response(),
                            3 => StatusCode::UNAUTHORIZED.into_response(),
                            4 => StatusCode::TOO_MANY_REQUESTS.into_response(),
                            5 => (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", "60")])
                                .into_response(),
                            _ => Json(json!({"success":false,"id":id,"title":"Blocked"}))
                                .into_response(),
                        };
                    }
                    Json(json!({"id":1,"title":"追光","release_date":"2008-01-01"})).into_response()
                }
            },
        ),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::new();
    let answer = tmdb.details(&client, MediaKind::Movie, 1, "zh-CN").await;
    assert_eq!(answer.status, "partial");
    assert_eq!(answer.data["title"], "追光");
    assert!(answer.note.unwrap().contains("扩展资料"));
    for id in 2..=6 {
        let result = tmdb.details(&client, MediaKind::Movie, id, "zh-CN").await;
        assert_eq!(result.status, "unavailable");
        assert!(result.fields.is_empty());
    }
    assert_eq!(
        *calls.lock().unwrap(),
        [
            (1, true),
            (1, false),
            (2, true),
            (2, false),
            (3, true),
            (4, true),
            (5, true),
            (6, true)
        ]
    );
    server.abort();
}

#[test]
fn separates_localized_landscape_from_clean_background_and_keeps_png_logos() {
    let data = json!({"original_language":"ja","images":{
        "backdrops":[
            {"file_path":"/background.jpg","width":1920,"aspect_ratio":1.78,"iso_639_1":null},
            {"file_path":"/landscape.jpg","width":1920,"aspect_ratio":1.78,"iso_639_1":"ja"}],
        "logos":[{"file_path":"/text.svg","width":800,"iso_639_1":"zh"},
            {"file_path":"/text.png","width":800,"iso_639_1":"ja"}]
    }});
    let result = fields(MediaKind::Series, 100, &data, "zh-CN");
    assert_eq!(
        result["backdrop_url"],
        "https://image.tmdb.org/t/p/w1280/background.jpg"
    );
    assert_eq!(
        result["landscape_url"],
        "https://image.tmdb.org/t/p/w1280/landscape.jpg"
    );
    assert_eq!(
        result["logo_url"],
        "https://image.tmdb.org/t/p/w500/text.png"
    );
}

#[test]
fn maps_tmdb_movies_and_series_without_confusing_localized_and_original_fields() {
    let movie = json!({
        "id": 496243, "title": "寄生虫", "original_title": "기생충", "original_language": "ko",
        "release_date": "2019-05-30", "poster_path": "/test.jpg",
        "credits": {"crew": [{"job": "Director", "name": "Bong Joon Ho"}]},
        "external_ids": {"imdb_id": "tt6751668"}, "vote_average": 8.5, "vote_count": 10,
        "translations": {"translations": [{"iso_639_1":"ko","data":{"overview":"원문"}}]},
        "release_dates": {"results": [{"iso_3166_1":"CN","release_dates":[{"certification":"R"}]}]},
        "videos":{"results":[
            {"type":"Trailer","key":"unofficial","site":"YouTube","official":false},
            {"type":"Trailer","key":"official","site":"YouTube","official":true},
            {"type":"Behind the Scenes","key":"12345","site":"Vimeo"},
            {"type":"Trailer","key":"x?y","site":"YouTube"}
        ]}
    });
    let hit = candidate(MediaKind::Movie, &movie).unwrap();
    assert_eq!(hit.match_titles, ["寄生虫", "기생충"]);
    assert_eq!(hit.original_languages, ["ko"]);
    assert_eq!(hit.year, Some(2019));
    let movie_fields = fields(MediaKind::Movie, 496243, &movie, "zh-CN");
    assert_eq!(movie_fields["imdb_id"], "tt6751668");
    assert_eq!(movie_fields["description_original"], "원문");
    assert_eq!(movie_fields["official_rating"], "R");
    assert_eq!(
        movie_fields["trailer_url"],
        "https://www.youtube.com/watch?v=official"
    );
    assert_eq!(movie_fields["videos"].as_array().unwrap().len(), 3);
    assert_eq!(movie_fields["directors"][0], "Bong Joon Ho");
    assert_eq!(
        movie_fields["cover_url"],
        "https://image.tmdb.org/t/p/original/test.jpg"
    );

    let show = json!({
        "name": "暗黑", "original_language": "de", "number_of_seasons": 3,
        "first_air_date": "2017-12-01", "in_production": false, "last_air_date": "2020-06-27",
        "season_details": [{"season_number": 0, "episodes": [{"season_number":0,"episode_number":1,"name":"Special"}]}]
    });
    let show_fields = fields(MediaKind::Series, 70523, &show, "zh-CN");
    assert_eq!(show_fields["original_languages"][0], "de");
    assert_eq!(show_fields["end_date"], "2020-06-27");
    assert_eq!(show_fields["episodes"][0]["season"], 0);
    assert_eq!(
        show_fields["episodes"][0]["url"],
        "https://www.themoviedb.org/tv/70523/season/0/episode/1"
    );
}

#[test]
fn skips_unrelated_english_logo() {
    let data = json!({"original_language":"ja","images":{"logos":[{"file_path":"/en.png","width":800,"iso_639_1":"en"}]}});
    assert!(!fields(MediaKind::Movie, 100, &data, "zh-CN").contains_key("logo_url"));
}

#[test]
fn filters_bad_ids_artwork_video_keys_and_empty_ratings() {
    for key in ["a b", &"x".repeat(8193)] {
        assert!(Tmdb::new(key).is_none());
    }
    assert!(Tmdb::new("a-b_c.d").is_some());
    assert!(candidate(MediaKind::Movie, &json!({"id":0,"title":"Orbit"})).is_none());
    for path in ["/", "/../../", "/url?p"] {
        assert!(image(&json!(path), "w342").is_none());
    }
    assert!(rating(&json!({"vote_count":0,"vote_average":8})).is_null());
    let images = json!({"original_language":"ja","images":{
        "backdrops":[
            {"file_path":"/small.jpg","width":600,"aspect_ratio":1.77},
            {"file_path":"/small.jpg","width":600,"aspect_ratio":1.77,"iso_639_1":"ja"},
            {"file_path":"/portrait.jpg","width":1200,"aspect_ratio":0.7},
            {"file_path":"/valid.jpg","width":1400,"aspect_ratio":1.77,"iso_639_1":"ja"},
            {"file_path":"/en.jpg","width":1200,"aspect_ratio":1.77,"iso_639_1":"en"},
            {"file_path":"/other.jpg","width":1200,"aspect_ratio":1.77,"iso_639_1":"ja"},
            {"file_path":"/alt.jpg","width":1200,"aspect_ratio":1.77,"iso_639_1":"de"}
        ],
        "logos":[{"file_path":"/small.png","width":50,"iso_639_1":"zh"}]}});
    assert!(artwork(&images, "logos", "zh-CN", true, "original").is_none());
    assert!(artwork(&images, "backdrops", "zh-CN", false, "original").is_none());
    assert!(
        artwork(&images, "backdrops", "zh-CN", true, "original")
            .unwrap()
            .ends_with("/valid.jpg")
    );
    let data = json!({"id":1,"name":"Orbit","original_language":"en",
        "videos":{"results":[{"key":"missing-site"},{"key":""},{"key":"a".repeat(65)},{"key":"123","site":"Vimeo"},{"key":"abc","site":"Vimeo"}]},
        "content_ratings":{"results":[{"iso_3166_1":"CN","rating":"PG"}]},"watch/providers":{"results":{"US":{}}},
        "translations":{"translations":[{},{"iso_639_1":"de"},{"iso_639_1":"en","data":{"overview":"Story"}}]},
        "production_countries":[{"name":"China"}],"external_ids":{"tvdb_id":12}});
    assert!(artwork(&images, "backdrops", "ja", true, "original").is_some());
    let mut original = images.clone();
    original["original_language"] = json!("fr");
    assert!(
        artwork(&original, "backdrops", "de", true, "original")
            .unwrap()
            .ends_with("/alt.jpg")
    );
    original["images"]["backdrops"][6]["iso_639_1"] = json!("en");
    assert!(
        artwork(&original, "backdrops", "de", true, "original")
            .unwrap()
            .ends_with("/valid.jpg")
    );
    let synopsis = fields(
        MediaKind::Movie,
        1,
        &json!({"original_language":"en","overview":"Text"}),
        "en",
    );
    assert!(synopsis.values().any(|v| v == "Text"));
    let mut data = data;
    data["aggregate_credits"] = json!({"crew":[{"name":"Tom","jobs":[{"job":"Director"}]}]});
    data["season_details"] = json!([{"episodes":[{"id":1}]}]);
    let mapped = fields(MediaKind::Series, 1, &data, "zh-CN");
    assert_eq!(mapped["videos"].as_array().unwrap().len(), 1);
    assert_eq!(mapped["videos"][0]["url"], "https://vimeo.com/123");
}

#[tokio::test]
async fn handles_partial_seasons_video_fallback_and_provider_errors() {
    let app=Router::new()
        .route("/authentication",get(||async{Json(json!({"success":1}))}))
        .route("/tv/{id}",get(|Path(id):Path<u32>|async move{
            match id {
                1=>Json(json!({"id":42})).into_response(),
                2=>StatusCode::NOT_FOUND.into_response(),
                3=>StatusCode::UNAUTHORIZED.into_response(),
                4=>Json(json!({"id":4})).into_response(),
                _=>Json(json!({"id":id,"name":"Orbit","seasons":[{"season_number":1},{"season_number":2},{"season_number":3}],
                    "videos":{"results":if id==9{json!([{"type":"Trailer"}])}else{json!([])}}})).into_response()
            }
        }))
        .route("/tv/{id}/videos",get(|Path(id):Path<u32>|async move{
            match id {5=>StatusCode::NOT_FOUND.into_response(),6=>Json(json!({"id":6})).into_response(),
            7=>Json(json!({"id":7,"results":[]})).into_response(),_=>Json(json!({"id":99})).into_response()}
        }))
        .route("/tv/{id}/season/{n}", get(|Path((_,n)):Path<(u32,u32)>|async move{
            Json(match n{1=>json!({"season_number":1,"episodes":[{"episode_number":1,"season_number":1}]}),2=>json!({"season_number":2}),_=>json!({"season_number":7,"episodes":[]})})
        }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut api = Tmdb::new("fixture").unwrap();
    api.api_root = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::new();
    assert!(api.validate(&client).await.is_err());
    let rows = api
        .search_id(&client, MediaKind::Series, 5, "zh")
        .await
        .ok()
        .unwrap();
    assert_eq!(rows[0].title, "Orbit");
    assert!(candidate(MediaKind::Series, &json!({"id":0,"name":"invalid"})).is_none());
    for id in 1..=3 {
        let result = api.search_id(&client, MediaKind::Series, id, "en").await;
        assert_eq!(result.is_ok(), id == 2);
    }
    assert!(
        api.details(&client, MediaKind::Series, 4, "zh")
            .await
            .fields
            .is_empty()
    );
    for id in 5..=10 {
        let result = api
            .details(
                &client,
                MediaKind::Series,
                id,
                if id == 10 { "en" } else { "zh" },
            )
            .await;
        assert_eq!(result.status, "partial");
        assert_eq!(result.data["season_details"].as_array().unwrap().len(), 1);
        assert_eq!(result.data["videos_fallback_en"].is_object(), id == 7);
    }
    assert_eq!(
        api.work_details(&client, MediaKind::Series, 5, "zh", false)
            .await
            .status,
        "ok"
    );
    task.abort();
    let _ = task.await;
    assert!(api.validate(&client).await.is_err());
}

#[test]
#[should_panic(expected = "TMDB only provides movie and series metadata")]
fn no_private_namespace() {
    namespace(MediaKind::Av);
}

#[test]
fn rejects_incomplete_candidates_and_artwork_without_a_valid_path() {
    assert!(
        candidate(
            MediaKind::Movie,
            &json!({"id":2147483648u64,"title":"Orbit"})
        )
        .is_none()
    );
    assert!(candidate(MediaKind::Movie, &json!({"id":1})).is_none());
    let data = json!({"images":{"backdrops":[
        {}, {"file_path":"/a"}, {"file_path":"/b","width":2000},
        {"file_path":"relative.jpg","width":1600,"aspect_ratio":1.78}
    ]}});
    assert!(artwork(&data, "backdrops", "zh-CN", false, "original").is_none());
}
