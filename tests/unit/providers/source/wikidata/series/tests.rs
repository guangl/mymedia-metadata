use super::season::{numbered_link, season_page};
use super::{identifier, matches_title, start_year};
use crate::source::{Source, WIKIDATA};
use axum::{Json, Router, extract::Query, http::HeaderMap, routing::get};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Instant;
use tokio::net::TcpListener;

fn source(provider: &str, base: &str) -> Source {
    Source {
        name: provider.into(),
        lang: "zh-CN".into(),
        kind: "tv".into(),
        base: base.into(),
        key: String::new(),
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        batch: Some(("series-test".to_owned(), Instant::now())),
    }
}

fn claim(value: Value) -> Value {
    json!({"mainsnak":{"datavalue":{"value":value}}})
}

fn ordinal_claim(id: &str, n: &str) -> Value {
    let mut link = claim(json!({"id":id}));
    link["qualifiers"] = json!({"P1545":[{"datavalue":{"value":n}}]});
    link
}

#[test]
fn requires_reciprocal_season_links_with_a_single_explicit_ordinal() {
    let mut malformed = json!({"claims":{}});
    assert!(numbered_link(&malformed, "P527", 1).is_none());
    malformed["claims"]["P527"] = json!([ordinal_claim("Q23", "1")]);
    malformed["claims"]["P527"][0]["mainsnak"] = Value::Null;
    assert!(numbered_link(&malformed, "P527", 1).is_none());
    malformed["claims"]["P527"][0]["qualifiers"]["P1545"][0]["datavalue"]["value"] = json!(1);
    assert!(numbered_link(&malformed, "P527", 1).is_none());
    let episode = ordinal_claim("Q23", "1");
    let mut work = json!({"claims":{"P527":[ordinal_claim("Q24","2"),episode]}});
    assert_eq!(numbered_link(&work, "P527", 1), Some("Q23"));
    assert!(numbered_link(&work, "P527", 3).is_none());
    work["claims"]["P527"][0] = ordinal_claim("Q24", "1");
    assert!(numbered_link(&work, "P527", 1).is_none());
    work["claims"]["P527"][0]["rank"] = json!("deprecated");
    assert_eq!(numbered_link(&work, "P527", 1), Some("Q23"));
    work["claims"]["P527"][1]["qualifiers"]["P1545"] =
        json!([{"datavalue":{"value":"1"}},{"datavalue":{"value":"2"}}]);
    assert!(numbered_link(&work, "P527", 1).is_none());
    let mut linked = json!({
        "claims":{"P31":[claim(json!({"id":"Q3464665"}))],"P179":[ordinal_claim("Q123","1")]},
        "sitelinks":{"zhwiki":{"site":"zhwiki","title":"示例 (第一季)"}}
    });
    assert_eq!(
        season_page(&linked, "Q123", 1).as_deref(),
        Some("示例 (第一季)")
    );
    assert!(season_page(&linked, "Q123", 2).is_none());
    assert!(season_page(&linked, "Q55", 1).is_none());
    linked["sitelinks"]["zhwiki"]["title"] = Value::Null;
    assert!(season_page(&linked, "Q123", 1).is_none());
    linked["sitelinks"]["zhwiki"]["title"] = json!("https://host.invalid/");
    assert!(season_page(&linked, "Q123", 1).is_none());
}

fn item() -> Value {
    json!({
        "id":"Q1051956",
        "labels":{"zh":{"value":"爱情公寓"},"en":{"value":"iPartment"}},
        "aliases":{"zh-hant":[{"value":"愛情公寓別名"}]},
        "claims":{
            "P31":[claim(json!({"id":"Q5398426"}))],
            "P580":[claim(json!({"time":"+2009-08-05T00:00:00Z","precision":11}))],
            "P345":[claim(json!("tt1862521"))],
            "P8600":[claim(json!("38192"))]
        }
    })
}

#[test]
fn exact_chinese_aliases_require_a_series_and_unambiguous_identifiers() {
    let mut work = item();
    assert!(matches_title(&work, "爱情公寓别名"));
    assert!(!matches_title(&work, "爱情公寓2"));
    assert_eq!(start_year(&work), Some("2009"));
    work["claims"]["P580"][0]["mainsnak"]["datavalue"]["value"]["precision"] = json!(8);
    assert_eq!(start_year(&work), None);
    work["claims"]["P31"] = json!([claim(json!({"id":"Q11424"}))]);
    assert!(!matches_title(&work, "爱情公寓"));
    for (key, fake) in [("P345", "tt1000001"), ("P8600", "9999")] {
        let mut row = item();
        row["claims"][key]
            .as_array_mut()
            .unwrap()
            .push(claim(json!(fake)));
        assert_eq!(identifier(&row, key), None);
        row["claims"][key][1]["rank"] = json!("deprecated");
        assert!(identifier(&row, key).is_some());
        row["claims"][key] = json!([claim(json!("../wrong"))]);
        assert_eq!(identifier(&row, key), None);
    }
}

async fn fixture(
    items: Vec<Value>,
    imdb: &str,
) -> (
    Source,
    Source,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let show =
        json!({"id":38192,"name":"iPartment","premiered":"2009-08-05","externals":{"imdb":imdb}});
    fixture_with_show(items, show).await
}

async fn fixture_with_show(
    items: Vec<Value>,
    show: Value,
) -> (
    Source,
    Source,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let details: serde_json::Map<_, _> = items
        .into_iter()
        .map(|v| (v["id"].as_str().unwrap().to_owned(), v))
        .collect();
    let rows = details
        .keys()
        .map(|id| json!({"title":id}))
        .collect::<Vec<_>>();
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let wiki = move |headers: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
        assert!(!headers.contains_key("authorization"));
        if q["action"] == "query" {
            assert!(q["srsearch"].starts_with("\"爱情公寓\" haswbstatement:P31=Q5398426"));
            Json(json!({"query":{"search":rows}}))
        } else {
            assert_eq!(q["props"], "labels|aliases|claims");
            Json(json!({"entities":details}))
        }
    };
    let search = |Query(q): Query<HashMap<String, String>>| async move {
        match q["q"].as_str() {
            "爱情公寓" => Json(json!([])),
            "iPartment" => Json(json!([
                {"show":{"id":4,"externals":{"imdb":"tt9999999"}}},
                {"show":{"id":38192,"externals":{"imdb":"tt1862521"}}}
            ])),
            "Unknown" => Json(json!([{"show":{"id":4,"externals":{"imdb":"tt9999999"}}}])),
            "Ambiguous" => Json(json!([
                {"show":{"id":1,"externals":{"imdb":"tt1862521"}}},
                {"show":{"id":2,"externals":{"imdb":"tt1862521"}}}
            ])),
            "Malformed" => Json(json!({"results":[]})),
            _ => panic!("unexpected title search"),
        }
    };
    let work = move || async move {
        calls.fetch_add(1, Ordering::Relaxed);
        Json(show)
    };
    let episodes = || async {
        Json(json!([
            {"season":1,"number":1,"type":"regular","name":"婚礼大乱斗","airdate":"2009-08-05",
             "_links":{"show":{"href":"https://api.tvmaze.com/shows/38192"}}},
            {"season":1,"number":2,"type":"regular","name":"同号错剧","airdate":"2009-08-05",
             "_links":{"show":{"href":"https://api.tvmaze.com/shows/123"}}}
        ]))
    };
    let app = Router::new()
        .route("/w/api.php", get(wiki))
        .route("/search/shows", get(search))
        .route("/shows/38192", get(work))
        .route("/shows/38192/episodes", get(episodes));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (
        source("tvmaze", &base),
        source("wikidata", &base),
        count,
        server,
    )
}

#[tokio::test]
async fn chinese_lookup_confirms_both_external_ids_and_reuses_the_work_for_each_episode() {
    for has_maze in [true, false] {
        let mut record = item();
        if !has_maze {
            record["claims"]["P8600"] = json!([]);
        }
        let (tv, wiki, count, server) = fixture(vec![record], "tt1862521").await;
        assert!(
            tv.candidates("爱情公寓", "2009", false)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            tv.tvmaze_by_alias(&wiki, "爱情公寓", "2018")
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(count.load(Ordering::Relaxed), 0);
        for ep in ["1", "2"] {
            let result = tv
                .tvmaze_by_alias(&wiki, "爱情公寓", "2009")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(result.candidate.external_id, "38192");
            assert_eq!(result.candidate.original, "iPartment");
            let mut fields = tv.detail("38192", "1", ep, "").await.unwrap();
            let applied = result.apply(&mut fields, "zh-CN");
            if ep == "2" {
                assert!(applied.is_err());
                continue;
            }
            applied.unwrap();
            assert_eq!(fields["title"], "爱情公寓");
            assert_eq!(fields["episodeTitle"], "婚礼大乱斗");
            assert_eq!(fields["wikidata"], "Q1051956");
            assert_eq!(fields["imdb"], "tt1862521");
        }
        assert_eq!(count.load(Ordering::Relaxed), 1);
        server.abort();
    }
}

#[tokio::test]
async fn refuses_an_ambiguous_alias_or_disagreement_between_the_two_sources() {
    let mut second = item();
    second["id"] = json!("Q2");
    for (items, imdb, details) in [
        (vec![item(), second], "tt1862521", 0),
        (vec![item()], "tt9999999", 1),
    ] {
        let (tv, wiki, count, server) = fixture(items, imdb).await;
        assert!(
            tv.tvmaze_by_alias(&wiki, "愛情公寓", "")
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(count.load(Ordering::Relaxed), details);
        server.abort();
    }
}

#[tokio::test]
#[ignore = "reads public Wikidata and TVmaze metadata for iPartment (2009)"]
async fn live_ipartment_first_episode() {
    let tv = source("tvmaze", "https://api.tvmaze.com");
    let wiki = source("wikidata", WIKIDATA);
    let mut unresolved = Vec::new();
    let direct = tv
        .resolve("", "爱情公寓", "2009", false, &mut unresolved)
        .await
        .unwrap();
    assert!(unresolved.is_empty());
    assert!(direct.as_deref().is_none_or(|id| id == "38192"));
    let work = tv
        .tvmaze_by_alias(&wiki, "爱情公寓", "2009")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(work.candidate.external_id, "38192");
    let mut fields = tv
        .detail(&work.candidate.external_id, "1", "1", "")
        .await
        .unwrap();
    work.apply(&mut fields, "zh-CN").unwrap();
    assert_eq!(fields["imdb"], "tt1862521");
    assert_eq!(fields["title"], "爱情公寓");
    assert_eq!(fields["original"], "iPartment");
    assert_eq!(fields["episodeTitle"], "婚礼大乱斗");
}

#[tokio::test]
#[ignore = "reads public TVmaze, Wikidata and Chinese Wikipedia metadata for one season"]
async fn live_ipartment_episode_summaries() {
    let tv = source("tvmaze", "https://api.tvmaze.com");
    let wiki = source("wikidata", WIKIDATA);
    let mut article = source("wikipedia", "https://zh.wikipedia.org");
    article.lang = "zh".into();
    let work = tv
        .tvmaze_by_alias(&wiki, "爱情公寓", "2009")
        .await
        .unwrap()
        .unwrap();
    let id = work.candidate.external_id.clone();
    let mut work = Some(work);
    let mut seen = HashSet::new();
    for n in 1..=20 {
        let ep = n.to_string();
        let mut fields = tv.detail(&id, "1", &ep, "").await.unwrap();
        if let Some(first) = work.take() {
            first.apply(&mut fields, "zh-CN").unwrap();
        }
        article
            .supplement_chinese_episode(&wiki, &id, &mut fields, "1", &ep)
            .await
            .unwrap_or_else(|| panic!("S01E{n:02} failed"));
        let plot = fields["episodeSummary"].as_str().unwrap();
        assert!(plot.chars().count() > 30 && seen.insert(plot.to_owned()));
        let credit = &fields["_episodeSummarySource"];
        assert!(credit["url"].as_str().is_some_and(|url| {
            url.starts_with("https://zh.wikipedia.org/w/index.php?oldid=")
                && url.ends_with(&format!("#ep{ep}"))
        }));
    }
    assert_eq!(seen.len(), 20);
}

#[test]
fn dates_require_consistent_start_years_and_can_use_a_publication_date() {
    let mut work = item();
    let date = |year: u16| claim(json!({"time":format!("+{year}-05-01T00:00:00Z"),"precision":11}));
    work["claims"]["P580"] = json!([claim(json!({"time":"+200年-08-05","precision":11}))]);
    assert_eq!(start_year(&work), None);
    work["claims"]["P580"] = json!([date(1869)]);
    assert_eq!(start_year(&work), None);
    work["claims"]["P580"] = json!([date(2009), date(2009)]);
    assert_eq!(start_year(&work), Some("2009"));
    work["claims"]["P580"][1] = date(2010);
    assert_eq!(start_year(&work), None);
    work["claims"]["P580"] = json!([]);
    work["claims"]["P577"] = json!([date(2012), date(2011)]);
    assert_eq!(start_year(&work), Some("2011"));
    work["claims"]["P8600"] = json!([claim(json!(38192))]);
    assert_eq!(identifier(&work, "P8600"), None);
}

#[tokio::test]
async fn alias_lookup_requires_a_unique_verified_imdb_candidate_before_loading_details() {
    let mut cases = vec![vec![]];
    for (key, value) in [
        ("P580", json!([])),
        ("P8600", json!([claim(json!("038192"))])),
        ("P345", json!([claim(json!("tt123"))])),
    ] {
        let mut record = item();
        record["claims"][key] = value;
        cases.push(vec![record]);
    }
    for english in ["", "Unknown", "Ambiguous", &"x".repeat(513)] {
        let mut record = item();
        record["claims"]["P8600"] = json!([]);
        record["labels"]["en"]["value"] = json!(english);
        cases.push(vec![record]);
    }
    for records in cases {
        let (tv, wiki, count, server) = fixture(records, "tt1862521").await;
        assert!(
            tv.tvmaze_by_alias(&wiki, "爱情公寓", "")
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(count.load(Ordering::Relaxed), 0);
        server.abort();
    }
    let mut malformed = item();
    malformed["claims"]["P8600"] = json!([]);
    malformed["labels"]["en"]["value"] = json!("Malformed");
    let (tv, wiki, count, server) = fixture(vec![malformed], "tt1862521").await;
    assert!(tv.tvmaze_by_alias(&wiki, "爱情公寓", "").await.is_err());
    assert_eq!(count.load(Ordering::Relaxed), 0);
    server.abort();
}

#[tokio::test]
async fn established_series_requires_unique_ids_matching_dates_and_reciprocal_season_links() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut series = item();
    series["claims"]["P527"] = json!([
        claim(json!({"id":"Q10"})),
        ordinal_claim("Q20", "1"),
        ordinal_claim("Q21", "2"),
        ordinal_claim("Q22", "3")
    ]);
    let route = get(move |Query(q): Query<HashMap<String, String>>| async move {
        if q["action"] == "query" {
            assert_eq!(q["srlimit"], "2");
            let id = q["srsearch"].strip_prefix("haswbstatement:P8600=").unwrap();
            let hit = json!({"title":"Q1051956"});
            return Json(match id {
                "38192" => json!({"query":{"search":[hit],"searchinfo":{"totalhits":1}}}),
                "11" => json!({"query":{"search":[]}}),
                "12" => json!({"query":{"search":[hit,{"title":"Q42"}]}}),
                "13" => json!({"query":{"search":[hit],"searchinfo":{"totalhits":2}}}),
                "14" => json!({"query":{"search":[hit]},"continue":{"sroffset":1}}),
                "16" => json!({"query":{"search":null}}),
                "17" => json!({"query":{"search":[{}]}}),
                _ => json!({"query":{"search":[{"title":"../invalid"}]}}),
            });
        }
        assert_eq!(q["action"], "wbgetentities");
        let id = &q["ids"];
        if id == "Q1051956" {
            assert_eq!(q["props"], "labels|aliases|claims");
            return Json(json!({"entities":{"Q1051956":series}}));
        }
        assert_eq!(q["props"], "claims|sitelinks");
        assert_eq!(q["sitefilter"], "zhwiki");
        let (owner, n) = match id.as_str() {
            "Q20" => ("Q1051956", "1"),
            "Q21" => ("Q42", "2"),
            _ => return Json(json!({"entities":{}})),
        };
        let season = json!({
            "id":id,
            "claims":{"P31":[claim(json!({"id":"Q3464665"}))],"P179":[ordinal_claim(owner,n)]},
            "sitelinks":{"zhwiki":{"site":"zhwiki","title":" 爱情公寓 (第一季) "}}
        });
        Json(json!({"entities":{(id):season}}))
    });
    let routes = Router::new().route("/w/api.php", route);
    let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let wiki = source("wikidata", &base);
    let mut fields = json!({"imdb":"tt1862521","date":"2009-08-05"});
    assert_eq!(
        wiki.series_title("38192", &fields).await.as_deref(),
        Some("爱情公寓")
    );
    for id in ["11", "12", "13", "14", "15", "16", "17", "../5"] {
        assert!(wiki.series_title(id, &fields).await.is_none(), "{id}");
    }
    fields["wikidata"] = json!("Q1051956");
    assert_eq!(
        wiki.chinese_season("38192", &fields, 1).await,
        Some(("Q20".into(), "爱情公寓 (第一季)".into()))
    );
    for season in [0, 2, 3, 4] {
        assert!(
            wiki.chinese_season("38192", &fields, season)
                .await
                .is_none(),
            "{season}"
        );
    }
    assert!(wiki.series_title("99", &fields).await.is_none());
    for key in ["imdb", "date"] {
        let mut incomplete = fields.clone();
        incomplete[key] = Value::Null;
        assert!(wiki.series_title("38192", &incomplete).await.is_none());
    }
    for (field, value) in [
        ("imdb", "1862521"),
        ("imdb", "tt123"),
        ("imdb", "tt123abc4"),
        ("imdb", "tt9999999"),
        ("date", "2010-08-05"),
        ("date", "20"),
        ("wikidata", "Q0"),
    ] {
        let mut invalid = fields.clone();
        invalid[field] = json!(value);
        assert!(
            wiki.series_title("38192", &invalid).await.is_none(),
            "{field}={value}"
        );
    }
    task.abort();
}

#[tokio::test]
async fn non_chinese_libraries_keep_the_verified_original_title() {
    let (tv, wiki, _, server) = fixture(vec![item()], "tt1862521").await;
    let result = tv
        .tvmaze_by_alias(&wiki, "爱情公寓", "2009")
        .await
        .unwrap()
        .unwrap();
    let mut fields = json!({
        "title":"iPartment","imdb":"tt1862521","date":"2009-08-05","_tvmazeEpisode":true
    });
    result.apply(&mut fields, "en-US").unwrap();
    assert_eq!(fields["title"], "iPartment");
    assert!(fields.get("original").is_none());
    assert_eq!(fields["wikidata"], "Q1051956");
    server.abort();
}

#[tokio::test]
async fn failed_series_search_and_missing_entities_do_not_produce_a_title() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let routes = Router::new().route(
        "/w/api.php",
        get(|Query(q): Query<HashMap<String, String>>| async move {
            if q["action"] == "query" {
                "invalid JSON"
            } else {
                r#"{"entities":{"Q42":{"missing":""}}}"#
            }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let wiki = source("wikidata", &base);
    let mut fields = json!({"imdb":"tt1862521","date":"2009-08-05"});
    assert!(wiki.series_title("38192", &fields).await.is_none());
    fields["wikidata"] = json!("Q42");
    assert!(wiki.series_title("38192", &fields).await.is_none());
    task.abort();
}

#[test]
fn season_pages_require_the_right_type_unambiguous_parent_and_bounded_title() {
    let mut page = json!({
        "claims":{"P31":[claim(json!({"id":"Q3464665"}))],"P179":[ordinal_claim("Q123","1")]},
        "sitelinks":{"zhwiki":{"site":"zhwiki","title":"Series"}}
    });
    for title in ["  ", &"x".repeat(257)] {
        page["sitelinks"]["zhwiki"]["title"] = json!(title);
        assert!(season_page(&page, "Q123", 1).is_none());
    }
    page["sitelinks"]["zhwiki"] = json!({"site":"enwiki","title":"Series"});
    assert!(season_page(&page, "Q123", 1).is_none());
    page["sitelinks"]["zhwiki"]["site"] = json!("zhwiki");
    page["claims"]["P179"] = json!([ordinal_claim("Q123", "1"), ordinal_claim("Q456", "2")]);
    assert!(season_page(&page, "Q123", 1).is_none());
    page["claims"]["P179"] = json!([ordinal_claim("Q123", "1")]);
    page["claims"]["P31"] = json!([claim(json!({"id":"Q11424"}))]);
    assert!(season_page(&page, "Q123", 1).is_none());
}

#[tokio::test]
async fn series_match_never_overwrites_a_changed_work() {
    let (tv, wiki, _, server) = fixture(vec![item()], "tt1862521").await;
    let expected =
        json!({"title":"iPartment","date":"2009-08-05","imdb":"tt1862521","_tvmazeEpisode":true});
    for (key, value) in [
        ("title", "Other"),
        ("date", "2010-01-02"),
        ("imdb", "tt0000001"),
    ] {
        let result = tv
            .tvmaze_by_alias(&wiki, "爱情公寓", "2009")
            .await
            .unwrap()
            .unwrap();
        let mut fields = expected.clone();
        fields[key] = json!(value);
        let previous = fields.clone();
        assert!(result.apply(&mut fields, "zh-CN").is_err(), "{key}");
        assert_eq!(fields, previous);
    }
    server.abort();
}

#[tokio::test]
async fn rejects_wrong_providers_and_non_series_wikidata_items() {
    let mut film = item();
    film["claims"]["P31"] = json!([claim(json!({"id":"Q11424"}))]);
    let (mut tv, wiki, count, server) = fixture(vec![film], "tt1862521").await;
    let fields = json!({"wikidata":"Q1051956","imdb":"tt1862521","date":"2009-08-05"});
    assert!(tv.series_title("38192", &fields).await.is_none());
    assert!(wiki.series_title("38192", &fields).await.is_none());
    assert!(
        wiki.tvmaze_by_alias(&wiki, "爱情公寓", "2009")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        tv.localized_series("English", "2009")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        tv.tvmaze_by_alias(&wiki, "爱情公寓", "2009")
            .await
            .unwrap()
            .is_none()
    );
    tv.kind = "movie".into();
    assert!(
        tv.tvmaze_by_alias(&wiki, "爱情公寓", "2009")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(count.load(Ordering::Relaxed), 0);
    server.abort();
}

#[tokio::test]
async fn alias_matching_checks_show_identity_dates_and_english_names_without_imdb() {
    let work = json!({"id":38192,"name":"iPartment","premiered":"2009-08-05","externals":{"imdb":"tt1862521"}});
    let mut without_imdb = item();
    without_imdb["claims"]["P345"] = json!([]);
    let (tv, wiki, _, server) = fixture_with_show(vec![without_imdb], work.clone()).await;
    let verified = tv
        .tvmaze_by_alias(&wiki, "爱情公寓", "2009")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(verified.candidate.original, "iPartment");
    server.abort();
    for (key, value) in [
        ("id", ""),
        ("premiered", "2010-01-01"),
        ("name", " "),
        ("premiered", "2009-02-30"),
        ("name", "Other series"),
    ] {
        let mut record = item();
        let mut show = work.clone();
        if key == "id" {
            show.as_object_mut().unwrap().remove(key);
        } else {
            show[key] = json!(value);
        }
        if value == "Other series" {
            record["claims"]["P345"] = json!([]);
        }
        let (tv, wiki, count, server) = fixture_with_show(vec![record], show).await;
        assert!(
            tv.tvmaze_by_alias(&wiki, "爱情公寓", "2009")
                .await
                .unwrap()
                .is_none(),
            "{key}={value}"
        );
        assert_eq!(count.load(Ordering::Relaxed), 1);
        server.abort();
    }
}

#[tokio::test]
async fn title_lookup_rejects_malformed_claims_and_unlabelled_entities() {
    let fields = json!({"wikidata":"Q1051956","imdb":"tt1862521","date":"2009-08-05"});
    for (path, value) in [
        ("/claims/P8600", json!([claim(json!("038192"))])),
        ("/claims/P345", json!([claim(json!("tt1"))])),
        ("/claims/P580", json!([])),
        ("/labels", json!({})),
    ] {
        let mut record = item();
        *record.pointer_mut(path).unwrap() = value;
        let (_, wiki, _, server) = fixture(vec![record], "tt1862521").await;
        assert!(
            wiki.series_title("38192", &fields).await.is_none(),
            "{path}"
        );
        server.abort();
    }
}

#[tokio::test]
async fn alias_resolution_propagates_wikidata_and_tvmaze_failures() {
    let (mut tv, wiki, _, server) = fixture(vec![item()], "tt1862521").await;
    let mut unavailable = wiki.clone();
    unavailable.base.push_str("/missing");
    assert!(
        tv.tvmaze_by_alias(&unavailable, "爱情公寓", "")
            .await
            .is_err()
    );
    tv.base.push_str("/missing");
    assert!(tv.tvmaze_by_alias(&wiki, "爱情公寓", "").await.is_err());
    server.abort();
    for title in ["   ", "iPartment"] {
        let mut record = item();
        record["claims"]["P8600"] = json!([]);
        record["labels"]["en"]["value"] = json!(title);
        let (mut tv, wiki, _, server) = fixture(vec![record], "tt1862521").await;
        tv.base.push_str("/missing");
        assert!(tv.tvmaze_by_alias(&wiki, "爱情公寓", "").await.is_err());
        server.abort();
    }
}
