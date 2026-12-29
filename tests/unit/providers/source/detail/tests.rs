use super::{Source, wikidata};
use crate::{
    api::Endpoint,
    mymedia::metadata::v1::{LookupRequest, LookupResponse},
};
use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, StatusCode},
    routing::{MethodRouter, get, post},
};
use buffa::Message;
use connectrpc::{ConnectError, ErrorCode};
use serde_json::{Value, json};
use std::time::Instant;
use tokio::net::TcpListener;

async fn fixture(provider: &str, router: Router) -> Source {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Source {
        name: provider.into(),
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        batch: None,
        base,
        key: String::new(),
        lang: "zh-CN".into(),
        kind: "tv".into(),
    }
}

fn response(value: Value) -> MethodRouter {
    get(move || async move { Json(value) })
}

#[tokio::test]
async fn lookup_sends_one_typed_request_and_rejects_missing_remote_titles() {
    let route = post(|headers: HeaderMap, body: Bytes| async move {
        assert_eq!(headers["authorization"], "Bearer fixture");
        assert_eq!(headers["content-type"], "application/proto");
        assert_eq!(headers["connect-protocol-version"], "1");
        let q = LookupRequest::decode_from_slice(&body).unwrap();
        assert_eq!(q.provider, "tmdb");
        assert_eq!(q.language, "zh-CN");
        assert_eq!(q.group, "order");
        assert_eq!((q.season, q.episode), (Some(2), Some(4)));
        let fields = match q.id.as_str() {
            "1" => json!({"title":"剧集","episodeTitle":"归途"}),
            "2" => json!({"title":"  "}),
            _ => return (StatusCode::NOT_FOUND, vec![]),
        };
        (
            StatusCode::OK,
            LookupResponse {
                fields_json: fields.to_string(),
                ..Default::default()
            }
            .encode_to_vec(),
        )
    });
    let mut source = fixture(
        "tmdb",
        Router::new().route("/mymedia.metadata.v1.MetadataService/Lookup", route),
    )
    .await;
    source.endpoint = Ok(Some(Endpoint::new(&source.base, "fixture").unwrap()));
    let fields = source.detail("1", "2", "4", "order").await.unwrap();
    assert_eq!(fields["episodeTitle"], "归途");
    assert_eq!(
        source
            .detail("2", "2", "4", "order")
            .await
            .unwrap_err()
            .code,
        ErrorCode::FailedPrecondition
    );
    let missing = source.detail("3", "2", "4", "order").await.unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert!(missing.to_string().contains("S02E04"));
    source.endpoint = Err(ConnectError::invalid_argument("invalid service endpoint"));
    assert_eq!(
        source
            .detail("1", "2", "4", "order")
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
}

#[tokio::test]
async fn rejects_unsupported_sources_bad_work_ids_and_malformed_locales_before_fetching() {
    let mut source = fixture("wikipedia", Router::new()).await;
    assert_eq!(
        source.detail("1", "", "", "").await.unwrap_err().code,
        ErrorCode::FailedPrecondition
    );
    source.name = "tvmaze".into();
    assert_eq!(
        source.work_response("../1").await.unwrap_err().code,
        ErrorCode::FailedPrecondition
    );
    source.lang = "zh/CN".into();
    assert_eq!(
        source.work_response("1").await.unwrap_err().code,
        ErrorCode::FailedPrecondition
    );
}

#[tokio::test]
async fn tmdb_prefers_direct_images_and_drops_untrusted_credits_and_invalid_ratings() {
    let work = json!({
        "id":7,"name":"旅途","poster_path":"/cover.jpg","backdrop_path":"/wide.jpg",
        "production_countries":[{"name":"Japan"}],"origin_country":["JP"],
        "content_ratings":{"results":[{"rating":"G"},{"iso_3166_1":"CN"},{"iso_3166_1":"JP","rating":"G"}]},
        "images":{"backdrops":[{"file_path":"invalid"},{"file_path":format!("/{}.jpg","a".repeat(512))},{"file_path":"/still.jpg"}]},
        "seasons":[{"season_number":1,"name":"第一季"}],
        "credits":{"cast":[{"name":"Invalid","id":0},{"name":"  ","id":2},{"id":1,"name":"Actor"}]}
    });
    let source = fixture("tmdb", Router::new().route("/tv/7", response(work))).await;
    let result = source.detail("7", "2", "", "").await.unwrap();
    assert_eq!(
        result["poster"],
        "https://image.tmdb.org/t/p/original/cover.jpg"
    );
    assert_eq!(
        result["backdrop"],
        "https://image.tmdb.org/t/p/w500/wide.jpg"
    );
    assert_eq!(
        result["gallery"],
        "https://image.tmdb.org/t/p/w500/still.jpg"
    );
    assert_eq!(result["classification"], "JP G");
    assert_eq!(result["country"], "Japan");
    assert_eq!(
        result["_credits"],
        json!([{"id":"1","name":"Actor","role":"actors","character":""}])
    );
    assert!(result.get("seasonTitle").is_none());
    let series = source.query("7", "", "", "").unwrap();
    assert!(series.same_work(&json!({"id":7,"name":"Series"})));
    assert!(!series.same_work(&json!({"id":7,"title":"Film"})));
    let mut movie = source;
    movie.kind = "movie".into();
    let query = movie.query("7", "", "", "").unwrap();
    assert!(query.same_work(&json!({"id":7,"title":"Film"})));
    assert!(!query.same_work(&json!({"id":7,"name":"Series"})));
}

#[tokio::test]
async fn tmdb_batch_uses_only_a_matching_localized_regular_episode() {
    let series = json!({"id":1,"name":"归程"});
    let listing = json!({"season_number":2,"episodes":[{"season_number":2,"episode_number":1,
        "show_id":1,"name":"重逢","overview":"久别重逢","air_date":"2024-06-21","still_path":"/scene.jpg"}]});
    let routes = Router::new()
        .route("/tv/1", response(series))
        .route(
            "/tv/episode_group/edition",
            response(json!({
                "groups":[{"order":2,"episodes":[{"order":0,"name":"开端"}]}]
            })),
        )
        .route("/tv/1/season/2", response(listing))
        .route(
            "/tv/1/season/2/episode/1",
            response(json!({"name":"Reunion"})),
        )
        .route("/tv/1/season/2/episode/2", response(json!({"name":"远行"})))
        .route("/tv/1/season/3", get(|| async { StatusCode::BAD_GATEWAY }))
        .route("/tv/1/season/3/episode/1", response(json!({"name":"出发"})))
        .route("/tv/1/season/0/episode/1", response(json!({"name":"番外"})))
        .route("/tv/1/season/1/episode/0", response(json!({"name":"序曲"})))
        .route(
            "/tv/1/season/2/episode/3",
            response(json!({"season_number":5,"episode_number":3})),
        );
    let mut source = fixture("tmdb", routes).await;
    source.batch = Some((source.base.clone(), Instant::now()));
    for (season, episode, title) in [
        ("2", "1", "重逢"),
        ("2", "2", "远行"),
        ("3", "1", "出发"),
        ("0", "1", "番外"),
        ("1", "0", "序曲"),
    ] {
        let result = source.detail("1", season, episode, "").await.unwrap();
        assert_eq!(result["episodeTitle"], title);
    }
    for (season, episode, group) in [
        ("2", "3", "".to_string()),
        ("2", "0", "edition".to_owned()),
        ("3", "1", "edition".to_owned()),
        ("2", "2", "edition".to_owned()),
        ("2", "1", "a".repeat(129)),
        ("2", "1", "group_1/invalid".to_owned()),
    ] {
        assert_eq!(
            source
                .detail("1", season, episode, &group)
                .await
                .unwrap_err()
                .code,
            ErrorCode::FailedPrecondition
        );
    }
    assert_eq!(
        source
            .detail("1", "2", "1", "missing")
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    source.lang = "en-US".into();
    assert_eq!(
        source.detail("1", "2", "1", "").await.unwrap()["episodeTitle"],
        "Reunion"
    );
}

#[tokio::test]
async fn tvmaze_marks_only_the_requested_regular_episode_and_collects_named_actors() {
    for (work, number, kind, expected) in [
        (json!(1), 1, "regular", true),
        (Value::Null, 1, "regular", false),
        (json!(1), 2, "regular", false),
        (json!(1), 1, "special", false),
    ] {
        let mut show = json!({"name":"Story","_embedded":{"cast":[{"person":{"name":"Alice"}},{"person":{}},{"person":{"name":"Bob"}}]}});
        if !work.is_null() {
            show["id"] = work;
        }
        let detail = json!({"season":2,"number":number,"type":kind,"name":"Episode","summary":"<p>Plot</p>"});
        let source = fixture(
            "tvmaze",
            Router::new()
                .route("/shows/1", response(show))
                .route("/shows/1/episodebynumber", response(detail)),
        )
        .await;
        let result = source.detail("1", "2", "1", "").await.unwrap();
        assert_eq!(result["_tvmazeEpisode"] == true, expected);
        assert_eq!(result["actors"], "Alice、Bob");
        assert_eq!(result["episodeSummary"], "Plot");
    }
}

#[tokio::test]
async fn bangumi_selects_the_episode_by_subject_and_propagates_work_failures() {
    let router=Router::new()
        .route("/subjects/7",response(json!({"id":7,"name_cn":"故事","type":2})))
        .route("/subjects/8",get(||async {StatusCode::BAD_GATEWAY}))
        .route("/episodes",response(json!({"data":[
            {"subject_id":8,"type":0,"ep":3,"name_cn":"错误"},
            {"subject_id":7,"type":0,"ep":3,"name_cn":"再会","desc":"归来","airdate":"2024-01-01"}
        ]})));
    let source = fixture("bangumi", router).await;
    let result = source.detail("7", "1", "3", "").await.unwrap();
    assert_eq!(result["episodeTitle"], "再会");
    assert_eq!(result["episodeSummary"], "归来");
    assert_eq!(result["episodeAirDate"], "2024-01-01");
    assert_eq!(
        source.detail("7", "1", "4", "").await.unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        source.detail("8", "", "", "").await.unwrap_err().code,
        ErrorCode::Unavailable
    );
}

#[tokio::test]
async fn wikidata_checks_identity_before_trusting_links_or_promoting_an_article() {
    let source = fixture("wikidata", Router::new()).await;
    let query = source.query("Q7", "", "", "").unwrap();
    for item in [
        Value::Null,
        json!({"id":"Q7","missing":""}),
        json!({"id":"Q8"}),
    ] {
        assert!(!query.consistent(&json!({"entities":{"Q7":item}})));
        assert!(wikidata::fields(&item, "Q7", "en").is_none());
    }
    assert!(!query.same_work(&json!({"entities":{"Q7":{"id":"Q7"}}})));
    assert!(wikidata::fields(&json!({"id":"Q7"}), "Q7", "en").is_none());
    let mut item = json!({"labels":{"en":{"value":"Film"}},
        "sitelinks":{"enwiki":{"site":"enwiki","title":"Film"}},
        "claims":{"P31":[{"mainsnak":{"datavalue":{"value":{"id":"Q17517379"}}}}],
                  "P4947":[{"mainsnak":{"datavalue":{"value":"012"}}}]}
    });
    let fields = wikidata::fields(&item, "Q7", "en").unwrap();
    assert!(fields.get("_movieLinks").is_none() && fields.get("_enwiki").is_none());
    item["id"] = json!("Q7");
    let document = json!({"entities":{"Q7":item}});
    assert!(query.consistent(&document) && query.same_work(&document));
    let fields = wikidata::fields(&item, "Q7", "en").unwrap();
    assert!(fields["_movieLinks"]["tmdb"].is_null());
    assert!(fields.get("_enwiki").is_none());
    item["claims"]["P4947"][0]["mainsnak"]["datavalue"]["value"] = json!(12);
    let fields = wikidata::fields(&item, "Q7", "en").unwrap();
    assert_eq!(fields["_movieLinks"], json!({"tmdb":null, "bangumi":null}));
    item["claims"]["P577"] = json!([{"mainsnak":{"datavalue":{"value":{"time":"+2020-10-02T00:00:00Z","precision":11}}}}]);
    for (description, brief) in [
        ("2020 film".into(), true),
        ("2020 film. A family reunites.".into(), false),
        ("2020 film ".repeat(12), false),
    ] {
        item["descriptions"]["en"]["value"] = json!(description);
        let fields = wikidata::fields(&item, "Q7", "en").unwrap();
        assert_eq!(fields["_brief"], brief);
        assert_eq!(fields.get("_enwiki").is_some(), brief);
    }
}
