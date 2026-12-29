use super::Fixture;
use crate::{
    api::Endpoint,
    mymedia::metadata::v1::{LookupRequest, LookupResponse, ResolveRequest, ResolveResponse},
    refresh::{
        Host, Job, Links, Preparation, Sidecar, chapters::Fact, client::Client, preparation_key,
        prepare, translation,
    },
    resolution::Choice,
    tests::log_only_host,
};
use axum::{Router, body::Bytes, http::StatusCode, routing::post};
use buffa::Message;
use serde_json::{Value, json};
use tokio::net::TcpListener;

mod episodes;
mod refresh;

const DAY: &str = "2026-01-01";
pub(super) fn facts(count: usize) -> Vec<Fact> {
    let mut rows = vec![];
    for number in 1..=3 {
        let air = Some(format!("2026-01-0{number}"));
        rows.push(Fact::Guide {
            number,
            air: air.clone(),
        });
        for subject in 1..=count as u32 {
            if number == 1 {
                rows.push(Fact::Linked {
                    subject,
                    air: DAY.into(),
                });
                rows.push(Fact::Subject {
                    subject,
                    expected: Some(3),
                    sequels: vec![],
                });
            }
            rows.push(Fact::Broadcast {
                subject,
                position: number,
                id: subject * 10 + number as u32,
                number,
                air: air.clone(),
                mapped: false,
            });
        }
    }
    rows
}

fn data(p: &str, id: &str) -> Value {
    let mut fields = json!({"title":"Show","date":"2025-01-01","episodeAirDate":DAY,"poster":"https://image.tmdb.org/t/p/original/big.jpg","mediaType":"tv"});
    match id {
        "92" => fields["original"] = json!("Original"),
        "93" => fields["poster"] = Value::Null,
        "94" => fields["poster"] = json!("local-cover"),
        "95" => fields["poster"] = json!("https://image.tmdb.org/t/p/w500/small.jpg"),
        "96" => fields["poster"] = json!("https://image.tmdb.org/t/p/w500/missing.jpg"),
        "89" => fields["poster"] = json!("https://image.tmdb.org/t/p/original/medium.jpg"),
        _ => {}
    }
    if p == "tvmaze" {
        fields["_tvmazeEpisode"] = json!(true);
        fields["episodeTitle"] = json!("新的开始");
        if id == "3" {
            fields["episodeTitle"] = json!("English");
            fields["language"] = json!("Chinese");
        }
        if id == "2" {
            fields["language"] = json!("Chinese");
        }
    }
    if p == "wikidata" {
        fields["mediaType"] = json!("movie");
        fields["wikidata"] = json!(id);
        fields["_enwiki"] = json!("Film");
        fields["_movieLinks"] = json!({"tmdb":"42"});
        if id == "Q3" {
            fields["_linkedPlot"] = json!(true);
            fields["summary"] = json!("Linked plot");
        }
    }
    if p == "tmdb" && id == "42" {
        fields["mediaType"] = json!("movie");
        fields["_movieId"] = json!("42");
        fields["wikidata"] = json!("Q42");
    }
    fields
}

async fn lookup(body: Bytes) -> Result<Vec<u8>, StatusCode> {
    let q = LookupRequest::decode_from_slice(&body).unwrap();
    if q.id == "99" {
        return Err(StatusCode::BAD_REQUEST);
    }
    let fields = if q.evidence_json.is_some() {
        json!({"summary":"故事内容"})
    } else {
        data(&q.provider, &q.id)
    };
    Ok(LookupResponse {
        fields_json: fields.to_string(),
        ..Default::default()
    }
    .encode_to_vec())
}
async fn resolve(body: Bytes) -> Result<Vec<u8>, StatusCode> {
    let req = ResolveRequest::decode_from_slice(&body).unwrap();
    let p = req.provider.as_str();
    let action: Value = serde_json::from_str(&req.action_json).unwrap_or_default();
    let result = if req.candidates_json.is_some() {
        json!({"Search":"Found"})
    } else if let Some(c) = action.get("Collect") {
        match c["title"].as_str().unwrap() {
            "Found" | "Alias" => {
                let name = if c["title"] == "Alias" { "wikidata" } else { p };
                let id = if name == "wikidata" { "Q42" } else { "42" };
                json!({"Work":{"id":id,"provider":name,"fields":data(name,id)}})
            }
            "Error" => return Err(StatusCode::BAD_REQUEST),
            _ => json!({"Unresolved":[]}),
        }
    } else if let Some(link) = action.get("Linked") {
        match link["episode"].as_u64().unwrap() {
            98 => return Err(StatusCode::BAD_REQUEST),
            99 => return Err(StatusCode::NOT_FOUND),
            _ => json!({"airdate":DAY,"name":"Episode"}),
        }
    } else if let Some(f) = action.get("Find") {
        match f["tvdb"].as_u64().unwrap() {
            4 => return Err(StatusCode::NOT_FOUND),
            1 => json!({"tv_episode_results":[]}),
            2 => json!({}),
            _ => {
                json!({"tv_episode_results":[{"show_id":42,"season_number":1,"episode_number":1,"air_date":DAY}]})
            }
        }
    } else if action.get("Title").is_some() {
        if action["Title"]["maze"] == "93" {
            Value::Null
        } else {
            json!("剧名")
        }
    } else if action.get("Movie").is_some() {
        if action["Movie"]["title"] == "Denied" {
            return Err(StatusCode::NOT_FOUND);
        }
        json!(["Q42", data("wikidata", "Q42")])
    } else if action.get("Anime").is_some() {
        json!({"original":"Found","title":"Show","poster":"local-cover"})
    } else if action.get("Supplement").is_some() {
        if action["Supplement"]["id"] == "99" {
            return Err(StatusCode::BAD_REQUEST);
        }
        json!({"bangumiId":"1"})
    } else if action.get("Plot").is_some() && action["Plot"]["fields"]["wikidata"] == "Q2" {
        json!({"summary":"New plot"})
    } else {
        Value::Null
    };
    Ok(ResolveResponse {
        result_json: result.to_string(),
        ..Default::default()
    }
    .encode_to_vec())
}

async fn client() -> Client {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Endpoint::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        "test",
    )
    .unwrap();
    let routes = Router::new()
        .route("/mymedia.metadata.v1.MetadataService/Lookup", post(lookup))
        .route(
            "/mymedia.metadata.v1.MetadataService/Resolve",
            post(resolve),
        );
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    Client {
        endpoint: Some(endpoint),
        retries: 0,
        ..Default::default()
    }
}
async fn fixture() -> Fixture {
    Fixture {
        backend: Some(client().await),
        art: true,
        ..Default::default()
    }
}
fn anime() -> Job {
    let mut j = Job::new("anime", "Show", "zh-CN");
    j.season = "1".into();
    j.episode = "1".into();
    j.library_id = "lib".into();
    j.fields = json!({"_tmdbHint":"42"});
    j
}
fn link() -> Value {
    json!({"library_id":"lib","season":1,"episode":1,"tmdb":42,"tmdb_season":1,"tmdb_episode":1,"bangumi":1,"bangumi_episode":11,"air":DAY})
}
fn links(row: &Value) -> Links {
    Links::parse(json!([row]).to_string().as_bytes()).unwrap()
}

#[tokio::test]
async fn direct_client_validates_requests_and_has_no_catalogue_state() {
    let mut c = Client::default();
    let j = anime();
    assert!(!c.ai_enabled(""));
    c.resolve_missing = true;
    assert!(!c.ai_enabled(""));
    assert!(c.suggest(&j, false, vec![]).await.is_none());
    assert!(c.complete_fields(&j, json!({}), &[]).await.is_none());
    assert!(c.import_cover("poster").await.is_none());
    assert!(matches!(c.sidecar("").await, Sidecar::Missing));
    assert!(c.reverse(1, 1, 1).await.unwrap().is_empty());
    assert!(c.chapters(&j, 1, 1, 1).await.unwrap().is_empty());
    assert!(c.air_dates("en", 1, 1).await.unwrap().is_empty());
    assert!(c.prepared("", "", "", "").await.is_none());
    assert!(c.private_movie("", &j.fields, "").await.is_err());
    let mut c = client().await;
    for (kind, title, lang, p, id, fields) in [
        ("av", "Show", "en", "auto", "", json!({})),
        ("movie", "Show", "en", "av", "", json!({})),
        ("anime", "Show", "en", "auto", "", Value::Null),
        ("anime", "Show", "", "auto", "", json!({})),
        ("series", "", "en", "auto", "", json!({})),
        ("movie", "Show", "en", "auto", "3", json!({})),
        ("movie", "Show", "en", "tmdb", "x", json!({})),
    ] {
        let mut j = Job::new(kind, title, lang);
        j.provider = p.into();
        j.external_id = id.into();
        j.fields = fields;
        assert!(c.lookup(j).await.is_err());
    }
    assert!(
        c.lookup(Job::new("movie", "Unknown", "en"))
            .await
            .unwrap()
            .is_none()
    );
    let mut bound = Job::new("movie", "", "en");
    bound.provider = "tmdb".into();
    bound.external_id = "42".into();
    assert_eq!(c.lookup(bound).await.unwrap().unwrap().1, "42");
    c.resolve_missing = true;
    assert_eq!(
        c.lookup(Job::new("series", "Unknown", "zh-CN"))
            .await
            .unwrap()
            .unwrap()
            .2["summary"],
        "故事内容"
    );
}

#[tokio::test]
async fn completion_filters_locked_and_unusable_model_output() {
    let mut f = fixture().await;
    let mut j = Job::new("series", "Show", "zh-CN");
    f.choice = Some(Choice::Search("New".into()));
    let evidence = json!({"original":"raw","title":"title","episodeTitle":"Only episode"});
    j.public_translation = false;
    translation::complete(&f, &mut j, &evidence).await;
    j.public_translation = true;
    j.locked.push("title".into());
    translation::complete(&f, &mut j, &json!({"episodeTitle":"Only episode"})).await;
    translation::complete(&f, &mut j, &evidence).await;
    assert_eq!(j.fields, json!({}));
    f.completion = Some(json!({"summary":null}));
    translation::complete(&f, &mut j, &evidence).await;
    assert_eq!(j.fields, json!({}));
    j.episode = "1".into();
    f.completion = Some(
        json!({"title":"标题","summary":"简介","tags":"太长".repeat(100),"genres":"English","episodeTitle":"第1集"}),
    );
    translation::complete(&f, &mut j, &evidence).await;
    assert_eq!(j.fields["summary"], "简介");
    for key in ["tags", "genres", "episodeTitle", "title"] {
        assert!(j.fields[key].is_null());
    }
    j.fields = json!({"genres":"类型","tags":"标签","summary":"已有","episodeTitle":"分集"});
    translation::complete(&f, &mut j, &evidence).await;
    assert_eq!(j.fields["summary"], "已有");
    assert!(translation::reusable("zh-CN", "title", "中文标题"));
}

#[tokio::test]
async fn prepared_works_keep_provider_namespaces_and_localized_posters() {
    let f = fixture().await;
    for (kind, provider, id, auto, chinese) in [
        ("movie", "tmdb", "42", true, false),
        ("movie", "tmdb", "94", false, false),
        ("movie", "tmdb", "96", false, false),
        ("series", "tvmaze", "1", false, true),
        ("series", "tvmaze", "92", true, true),
        ("series", "tvmaze", "93", true, true),
        ("series", "tvmaze", "1", true, false),
        ("movie", "tvmaze", "1", true, true),
        ("movie", "wikidata", "Q42", true, true),
        ("av", "av", "ABC-123", true, true),
        ("anime", "bangumi", "1", true, false),
    ] {
        let w = Preparation {
            library: "lib",
            language: "zh-CN",
            provider,
            id,
            kind,
            automatic: auto,
            chinese,
        };
        let data = prepare(&f, w).await.unwrap();
        if id == "96" {
            assert!(data["poster"].as_str().unwrap().ends_with("missing.jpg"));
        }
        let key = preparation_key(w.library, w.language, &w.cache_provider(), id);
        assert!(key.ends_with(id));
        if kind == "series" && id == "1" && chinese {
            assert_eq!(data["title"], "剧名");
        }
        if kind == "movie" && provider == "tmdb" && auto {
            assert!(data["_preview"].is_string());
        }
        for local in [true, false] {
            assert_eq!(
                w.cacheable(
                    &json!({"title":"X","poster":"p","summary":"s","_movieResolved":true}),
                    local
                ),
                kind != "movie" || !auto || local
            );
            assert_eq!(w.cacheable(&json!({}), local), kind != "movie" || !auto);
        }
    }
    let c = client().await;
    let w = Preparation {
        library: "lib",
        language: "en",
        provider: "tmdb",
        id: "42",
        kind: "movie",
        automatic: true,
        chinese: false,
    };
    assert!(prepare(&c, w).await.is_some());
}

#[tokio::test]
async fn preparation_requires_a_title_and_an_available_source() {
    let mut f = fixture().await;
    let w = Preparation {
        library: "lib",
        language: "en",
        provider: "av",
        id: "ABC-123",
        kind: "av",
        automatic: true,
        chinese: false,
    };
    for outcome in [Some(true), Some(false), None] {
        f.private = outcome;
        f.private_fields = Some(json!({}));
        assert!(prepare(&f, w).await.is_none());
    }
    f.private_fields = Some(json!({"original":"Only original"}));
    assert!(prepare(&f, w).await.is_some());
    for (provider, id) in [("bad", "1"), ("tmdb", "99")] {
        assert!(
            prepare(
                &f,
                Preparation {
                    kind: "movie",
                    provider,
                    id,
                    ..w
                }
            )
            .await
            .is_none()
        );
    }
    let mut c = client().await;
    c.resolve_missing = true;
    let mut j = anime();
    j.locked.push("title".into());
    translation::complete(&c, &mut j, &json!({"original":"name","title":"locked"})).await;
    assert_eq!(j.fields["summary"], "故事内容");
}

#[tokio::test]
async fn partial_refresh_logs_failed_dependencies_without_private_paths() {
    let Some(log) = log_only_host() else { return };
    let mut f = fixture().await;
    let mut j = anime();
    j.path = "/private/title.mkv".into();
    j.kind = "series".into();
    j.provider = "tmdb".into();
    j.external_id = "42".into();
    j.automatic = false;
    j.fields["bangumiId"] = json!("99");
    f.fail_related = true;
    assert!(
        crate::refresh::collection::collect(&f, &j, &mut vec![])
            .await
            .unwrap()
            .is_some()
    );
    let mut row = link();
    row["bangumi_episode"] = json!(99);
    f.links = links(&row);
    assert!(
        crate::refresh::collection::collect(&f, &anime(), &mut vec![])
            .await
            .unwrap()
            .is_some()
    );
    f.fail_related = false;
    f.chapters = 3;
    let mut fields = json!({"episodeAirDate":DAY});
    crate::refresh::mapping::supplement(&f, &anime(), "42", &mut fields).await;
    let text = log.lock().unwrap().join(" ");
    for message in [
        "Bangumi 补充资料不可用",
        "关联作品刷新失败",
        "合集刷新失败",
        "无法更新分集表",
        "番剧篇章查询失败",
        "无法更新映射分集表",
        "Bangumi 分集暂不可用",
    ] {
        assert!(text.contains(message), "{message}: {text}");
    }
    assert!(!text.contains("private/title"));
}
