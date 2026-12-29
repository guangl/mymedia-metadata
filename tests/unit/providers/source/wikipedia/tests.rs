use super::{chinese::season_summary, episode::match_page, movie::plot};
use crate::{
    api::Endpoint,
    mymedia::metadata::v1::{ResolveRequest, ResolveResponse},
    source::Source,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::Query,
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::IntoResponse,
    routing::{get, post},
};
use buffa::Message;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Instant;
use tokio::net::TcpListener;

const ARTICLE: &str = r#"
<table class="infobox ib-tv"><tr><th class="infobox-above summary">Pioneer One</th>
<td><span class="dtstart">2010-06-16</span></td></tr></table>
<div><h2 id="Episodes">Episodes</h2></div>
<table class="wikiepisodetable"><tr><th scope="col">No.</th><th scope="col">Title</th></tr>
<tr class="module-episode-list-row"><th scope="row" id="ep1">1</th>
<td class="summary">"Earthfall (Pilot)"</td><td><span class="dtstart">2010-06-16</span></td></tr>
<tr class="expand-child"><td class="description"><div class="shortSummaryText">A satellite &amp; a <i>test</i> flight.</div></td></tr></table>
<a href="https://www.imdb.com/title/tt1748166/">IMDb</a>"#;

fn fields() -> Value {
    json!({"title":"Pioneer One","date":"2010-06-16","imdb":"tt1748166",
        "episodeTitle":"Earthfall","episodeAirDate":"2010-06-16","summary":"Series synopsis."})
}

fn page(html: &str) -> Value {
    json!({"title":"Pioneer One","revid":12345,"text":html})
}

const PLOT: &str = "A young traveller crosses the mountain to find her missing companion.";

const ZH_ARTICLE: &str = r#"
<table class="wikiepisodetable"><tr><th scope="col">總集數</th>
<th scope="col">集數<br><small>（季）</small></th></tr>
<tr class="vevent module-episode-list-row"><th scope="row" id="ep1">1</th><td>1</td>
<td class="summary">圖書館來客</td><td><span class="dtstart">2009-08-05</span></td></tr>
<tr class="expand-child"><td class="description"><div class="shortSummaryText">圖書館閉館前來了一位老人，他帶來的舊照片揭開了鐘樓的秘密。</div></td></tr></table>"#;

fn zh_page(html: &str) -> Value {
    json!({"title":"示例 (第一季)","revid":7654,"text":html,"properties":{"wikibase_item":"Q2"}})
}

fn zh_fields() -> Value {
    json!({"_tvmazeEpisode":true,"date":"2009-08-05","imdb":"tt1234567",
        "episodeTitle":"图书馆来客","episodeAirDate":"2009-08-05","summary":"整部剧的简介"})
}

#[test]
fn chinese_season_rejects_mismatched_dates_titles_and_non_episode_descriptions() {
    let read =
        |doc: &Value, fields: &Value| season_summary(doc, "Q2", "示例 (第一季)", fields, 1, 1);
    let page = zh_page(ZH_ARTICLE);
    let (summary, credit) = read(&page, &zh_fields()).unwrap();
    assert_eq!(
        credit["url"],
        "https://zh.wikipedia.org/w/index.php?oldid=7654#ep1"
    );
    assert!(season_summary(&page, "Q3", "示例 (第一季)", &zh_fields(), 1, 1).is_none());
    assert!(season_summary(&page, "Q2", "示例 (第二季)", &zh_fields(), 1, 1).is_none());
    for key in ["redirect", "disambiguation"] {
        let mut duplicate = page.clone();
        if key == "redirect" {
            duplicate[key] = json!(true);
        } else {
            duplicate["properties"][key] = json!("");
        }
        assert!(read(&duplicate, &zh_fields()).is_none());
    }
    for key in ["revid", "text"] {
        let mut missing = page.clone();
        missing[key] = Value::Null;
        assert!(read(&missing, &zh_fields()).is_none());
    }
    let mut fields = zh_fields();
    fields["summary"] = json!(summary);
    assert!(read(&page, &fields).is_none());
    for html in [
        ZH_ARTICLE.replace("2009-08-05", "2009-08-06"),
        ZH_ARTICLE.replace("wikiepisodetable", "other"),
        ZH_ARTICLE.replace("id=\"ep1\">1", "id=\"ep1\">One"),
        ZH_ARTICLE.replace(&summary, PLOT),
        ZH_ARTICLE.replace("id=\"ep1\">1", "id=\"ep2\">2"),
        ZH_ARTICLE.replace("圖書館來客", "別的集名"),
        ZH_ARTICLE.replace("（季）", "（全劇）"),
        ZH_ARTICLE.replace("ep1", "ep2"),
        ZH_ARTICLE.replace("<td>1</td>", "<td>2</td>"),
        ZH_ARTICLE.replace("expand-child", "related"),
        ZH_ARTICLE.replace("shortSummaryText", "introduction"),
        ZH_ARTICLE.replace(
            "</table>",
            &format!("<tr><td class='shortSummaryText'>{summary}</td></tr></table>"),
        ),
        ZH_ARTICLE.repeat(2),
    ] {
        assert!(read(&zh_page(&html), &zh_fields()).is_none());
    }
}

fn linked_entity(id: &str) -> Value {
    let claim = |value: Value| json!({"mainsnak":{"datavalue":{"value":value}}});
    let mut link = claim(json!({"id":if id=="Q1" {"Q2"} else {"Q1"}}));
    link["qualifiers"] = json!({"P1545":[{"datavalue":{"value":"1"}}]});
    match id {
        "Q1" => json!({"id":"Q1","claims":{
            "P31":[claim(json!({"id":"Q5398426"}))],"P345":[claim(json!("tt1234567"))],
            "P580":[claim(json!({"time":"+2009-08-05T00:00:00Z","precision":11}))],
            "P8600":[claim(json!("543"))],"P527":[link]
        }}),
        "Q2" => json!({"id":"Q2","sitelinks":{"zhwiki":{"site":"zhwiki","title":"示例 (第一季)"}},
            "claims":{"P31":[claim(json!({"id":"Q3464665"}))],"P179":[link]}}),
        _ => panic!("unexpected Wikidata ID"),
    }
}

#[tokio::test]
async fn chinese_episode_uses_public_ids_only_and_shares_all_requests_for_the_season() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = |name: &str, lang: &str| Source {
        name: name.to_owned(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        lang: lang.to_owned(),
        kind: "tv".into(),
        key: String::new(),
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        batch: Some(("test-season".into(), Instant::now())),
    };
    let (wiki, article) = (source("wikidata", "zh-CN"), source("wikipedia", "zh"));
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let handler = move |headers: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
        assert!(!headers.contains_key("authorization"));
        calls.fetch_add(1, Ordering::Relaxed);
        match q["action"].as_str() {
            "query" => {
                assert_eq!(q["srsearch"], "haswbstatement:P8600=543");
                Json(json!({"query":{"search":[{"title":"Q1"}]}}))
            }
            "wbgetentities" => {
                let id = q["ids"].as_str();
                Json(json!({"entities":{(id): linked_entity(id)}}))
            }
            "parse" => {
                assert_eq!(q["prop"], "text|revid|properties");
                assert_eq!(q["page"], "示例 (第一季)");
                Json(json!({"parse":zh_page(ZH_ARTICLE)}))
            }
            _ => panic!("unexpected endpoint"),
        }
    };
    let app = Router::new().route("/w/api.php", get(handler));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut given = zh_fields();
    given["wikidata"] = json!("Q1");
    for mut fields in [given, zh_fields(), zh_fields()] {
        article
            .supplement_chinese_episode(&wiki, "543", &mut fields, "1", "1")
            .await
            .unwrap();
        assert!(
            fields["episodeSummary"]
                .as_str()
                .unwrap()
                .starts_with("图书馆闭馆前")
        );
        assert_eq!(fields["_episodeSummarySource"]["converted"], true);
        assert_eq!(fields["_episodeSummarySource"]["license"], "CC BY-SA 4.0");
    }
    for (key, value) in [
        ("episodeSummary", json!("人工简介")),
        ("imdb", json!("tt1111111")),
        ("date", json!("2008-08-05")),
        ("_tvmazeEpisode", json!(false)),
        ("episodeTitle", json!("另一集")),
        ("episodeTitle", json!("第1集")),
        ("episodeTitle", json!("Earthfall")),
        ("episodeAirDate", json!("2009-08-04")),
    ] {
        let mut changed = zh_fields();
        changed[key] = value;
        let previous = changed.clone();
        assert!(
            article
                .supplement_chinese_episode(&wiki, "543", &mut changed, "1", "1")
                .await
                .is_none()
        );
        assert_eq!(changed, previous);
    }
    assert_eq!(count.load(Ordering::Relaxed), 4);
    let mut unchanged = zh_fields();
    let mut taiwan = wiki.clone();
    taiwan.lang = "zh-TW".into();
    article
        .supplement_chinese_episode(&taiwan, "543", &mut unchanged, "1", "1")
        .await
        .unwrap();
    assert!(
        unchanged["_episodeSummarySource"]
            .get("converted")
            .is_none()
    );
    let mut missing = article.clone();
    missing.base.push_str("/missing");
    assert!(
        missing
            .supplement_chinese_episode(&wiki, "543", &mut zh_fields(), "1", "1")
            .await
            .is_none()
    );
    server.abort();
}

fn film_page() -> Value {
    json!({"query":{"pages":[{"ns":0,"lastrevid":135,"title":"Sintel",
        "pageprops":{"wikibase_item":"Q925587"},
        "extract":format!("Production notes.\n== Plot ==\n{PLOT}\nMore story.\n== Cast ==\nCredits.")}]}})
}

#[test]
fn accepts_only_the_selected_non_redirected_article_and_a_bounded_story_section() {
    let read = |v: &Value| plot(v, "Q925587", "Sintel");
    let (text, credit) = read(&film_page()).unwrap();
    assert_eq!(text, PLOT);
    assert_eq!(
        credit["url"],
        "https://en.wikipedia.org/w/index.php?oldid=135#Plot"
    );
    assert!(read(&json!({})).is_none());
    let mut empty = film_page();
    empty["query"]["pages"] = json!([]);
    assert!(read(&empty).is_none());
    let mut redirected = film_page();
    redirected["query"]["redirects"] = json!([]);
    assert!(read(&redirected).is_none());
    for (key, value) in [
        ("extract", Value::Null),
        ("extract", json!("== Plot ==\n  ")),
        ("extract", json!("== Plot ==\nToo short.")),
        ("extract", json!(format!("== Plot ==\n{PLOT} unfinished"))),
        ("extract", json!(format!("== Plot ==\n{PLOT} <tag>."))),
        ("pageprops", json!({"wikibase_item":"Q925588"})),
        (
            "pageprops",
            json!({"wikibase_item":"Q925587","disambiguation":""}),
        ),
        ("title", json!("Another film")),
        ("ns", json!(1)),
        ("redirect", json!(true)),
        ("lastrevid", json!(0)),
        ("extract", json!(format!("==Production==\n{PLOT}"))),
        (
            "extract",
            json!(format!("== Plot ==\n== Credits ==\n{PLOT}")),
        ),
        ("extract", json!(format!("== Plot ==\n{}", "A".repeat(800)))),
        (
            "extract",
            json!(format!("== Plot ==\n{PLOT} https://example.org.")),
        ),
    ] {
        let mut doc = film_page();
        doc["query"]["pages"][0][key] = value;
        assert!(read(&doc).is_none(), "{key}");
    }
    let mut long = film_page();
    long["query"]["pages"][0]["extract"] =
        json!(format!("== Premise ==\n{}", format!("{PLOT} ").repeat(20)));
    let (excerpt, _) = read(&long).unwrap();
    assert!(excerpt.len() <= 700 && excerpt.ends_with('.'));
}

#[tokio::test]
async fn supplements_a_wikidata_label_only_when_the_article_links_back() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = Source {
        name: "wikipedia".into(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        batch: None,
        lang: "en".into(),
        kind: "tv".into(),
        key: String::new(),
    };
    let app = Router::new().route(
        "/w/api.php",
        get(
            |headers: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q["titles"], "Sintel");
                assert_eq!(q["ppprop"], "wikibase_item|disambiguation");
                assert!(!headers.contains_key("authorization"));
                Json(film_page())
            },
        ),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut data = json!({"_enwiki":"Sintel","summary":"2010 short film","wikidata":"Q2"});
    assert!(source.supplement_movie_summary(&mut data).await.is_none());
    assert_eq!(data["summary"], "2010 short film");
    data["wikidata"] = json!("Q925587");
    source.supplement_movie_summary(&mut data).await.unwrap();
    assert_eq!(data["summary"], PLOT);
    assert_eq!(data["_summarySource"]["translated"], false);
    let mut missing = source.clone();
    missing.base.push_str("/missing");
    assert!(missing.supplement_movie_summary(&mut data).await.is_none());
    server.abort();
}

#[test]
fn rejects_conflicting_episode_or_series_and_malformed_descriptions() {
    let (info, table) = ARTICLE
        .split_once("<div><h2 id=\"Episodes\">Episodes</h2></div>")
        .unwrap();
    let (row, _) = ARTICLE.split_once("<tr class=\"expand-child\">").unwrap();
    let (_, link) = ARTICLE.split_once("</tr></table>\n<a href").unwrap();
    for invalid in [
        page(&format!("{table}{info}")),
        page(&format!("{row}</table><a href{link}")),
        page(&ARTICLE.replace("h2", "h5")),
        page(&ARTICLE.replace("Episodes", "Characters")),
        page(&ARTICLE.replace(
            "<td><span class=\"dtstart\">2010-06-16</span></td></tr>\n<tr class=",
            "<td></td></tr>\n<tr class=",
        )),
        json!({"revid":0,"text":ARTICLE}),
        json!({"revid":1,"text":" ".repeat(512*1024+1)}),
        page(&ARTICLE.replace("id=\"Episodes\"", "")),
        page(&ARTICLE.replace("id=\"ep1\"", "")),
        page(&ARTICLE.replace("scope=\"row\"", "")),
        page(&ARTICLE.replace("class=\"summary\"", "")),
        page(&ARTICLE.replace("class=\"expand-child\"", "")),
        page(&ARTICLE.replace("class=\"dtstart\"", "")),
    ] {
        assert!(match_page(&invalid, &fields(), 1, 1).is_none());
    }
    let doc = page(ARTICLE);
    for key in ["title", "imdb", "episodeTitle"] {
        let mut data = fields();
        data[key] = Value::Null;
        assert!(match_page(&doc, &data, 1, 1).is_none());
    }
    for (key, value) in [
        ("imdb", "tt1748167"),
        ("date", "2010-06-17"),
        ("title", "Pioneer"),
        ("episodeAirDate", "2010-06-17"),
        ("episodeTitle", "Other"),
        ("summary", "A satellite & a test flight."),
    ] {
        let mut data = fields();
        data[key] = json!(value);
        assert!(match_page(&doc, &data, 1, 1).is_none(), "{key}");
    }
    assert!(match_page(&doc, &fields(), 1, 2).is_none());
    assert!(match_page(&doc, &fields(), 2, 1).is_none());
    for bad in [
        "shortSummaryText",
        "expand-child",
        "ep1",
        "infobox-above",
        "www.imdb.com",
    ] {
        assert!(match_page(&page(&ARTICLE.replace(bad, "bad")), &fields(), 1, 1).is_none());
    }
}

#[test]
fn uses_explicit_season_number_and_never_confuses_overall_and_season_order() {
    let html = ARTICLE
        .replace("Episodes", "Season_2_(2011)")
        .replace("Earthfall (Pilot)", "Earthfall")
        .replace("Title</th>", "No. in<br>season</th>")
        .replace("id=\"ep1\">1</th>", "id=\"ep7\">7</th><td>1</td>");
    let doc = page(&html);
    assert!(match_page(&doc, &fields(), 2, 1).is_some());
    assert!(match_page(&doc, &fields(), 2, 7).is_none());
    assert!(match_page(&doc, &fields(), 1, 1).is_none());
    for invalid in [
        html.replace("Season_2_(2011)", "Season_2_and_3"),
        html.replace("No. in<br>season", "No. overall"),
        html.replace("id=\"ep7\">7</th>", "id=\"ep1\">1</th>"),
    ] {
        assert!(match_page(&page(&invalid), &fields(), 2, 1).is_none());
    }
}

#[tokio::test]
async fn reads_an_exact_episode_with_permalink_license_and_no_authorization() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = Source {
        name: "wikipedia".into(),
        base: format!("http://{}", listener.local_addr().unwrap()),
        responses: Default::default(),
        executor: None,
        refresh: None,
        endpoint: Ok(None),
        batch: None,
        lang: "en".into(),
        kind: "tv".into(),
        key: String::new(),
    };
    let app = Router::new().route(
        "/w/api.php",
        get(
            |headers: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q["page"], "Pioneer One");
                assert_eq!(q["prop"], "text|revid");
                assert!(!headers.contains_key("authorization"));
                assert!(
                    headers["user-agent"]
                        .to_str()
                        .unwrap()
                        .contains("github.com/guangl/my-media")
                );
                Json(json!({"parse":page(ARTICLE)}))
            },
        ),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut data = fields();
    source
        .supplement_episode_summary(&mut data, "1", "1")
        .await
        .unwrap();
    assert_eq!(data["episodeSummary"], "A satellite & a test flight.");
    assert_eq!(
        data["_episodeSummarySource"]["url"],
        "https://en.wikipedia.org/w/index.php?oldid=12345#ep1"
    );
    assert_eq!(data["_episodeSummarySource"]["license"], "CC BY-SA 4.0");
    assert!(
        source
            .supplement_episode_summary(&mut data, "1", "1")
            .await
            .is_none()
    );
    server.abort();
}

#[test]
fn validates_one_episode_per_heading_and_discards_incomplete_or_unsafe_descriptions() {
    let table = ARTICLE
        .split_once("<div><h2")
        .unwrap()
        .1
        .split_once("<a href")
        .unwrap()
        .0;
    let twice = ARTICLE
        .replace("<a href", &format!("<div><h2{table}<a href"))
        .replace("Episodes", "Series_1");
    assert!(match_page(&page(&twice), &fields(), 1, 1).is_none());
    let duplicate = ARTICLE.replace(
        "<tr class=\"expand-child\">",
        "<tr class='module-episode-list-row'><th>1</th></tr><tr class='expand-child'>",
    );
    assert!(match_page(&page(&duplicate), &fields(), 1, 1).is_none());
    let second = ARTICLE
        .replace("Earthfall (Pilot)", "Earthfall")
        .replace("id=\"ep1\">1", "id=\"ep2\">2");
    assert!(match_page(&page(&second), &fields(), 1, 2).is_some());
    for text in [
        "Short.",
        "A description containing &lt;markup&gt;.",
        "An external reference https://example.test/",
    ] {
        let page = page(&ARTICLE.replace("A satellite &amp; a <i>test</i> flight.", text));
        assert!(match_page(&page, &fields(), 1, 1).is_none());
    }
}

#[tokio::test]
async fn blocks_invalid_titles_dates_and_identities_before_supplementing() {
    let mut source = Source::wikipedia();
    source.base = "http://127.0.0.1:0".into();
    let mut unrelated = source.clone();
    unrelated.name = "tmdb".into();
    let movie = || json!({"_enwiki":"Sintel","wikidata":"Q1"});
    assert!(
        unrelated
            .supplement_movie_summary(&mut movie())
            .await
            .is_none()
    );
    assert!(
        unrelated
            .supplement_episode_summary(&mut fields(), "1", "1")
            .await
            .is_none()
    );
    for article in [&unrelated, &source] {
        assert!(
            article
                .supplement_chinese_episode(&source, "543", &mut zh_fields(), "1", "1")
                .await
                .is_none()
        );
    }
    let mut invalid = movie();
    invalid["wikidata"] = json!("1");
    assert!(
        source
            .supplement_movie_summary(&mut invalid)
            .await
            .is_none()
    );
    for title in ["", "a/b", "a\nb", &"a".repeat(256)] {
        let mut invalid = movie();
        invalid["_enwiki"] = json!(title);
        assert!(
            source
                .supplement_movie_summary(&mut invalid)
                .await
                .is_none()
        );
        let mut invalid = fields();
        invalid["title"] = json!(title);
        assert!(
            source
                .supplement_episode_summary(&mut invalid, "1", "1")
                .await
                .is_none()
        );
    }
    for (field, value) in [
        ("imdb", "tt123"),
        ("imdb", "tt123456x"),
        ("episodeTitle", ""),
        ("episodeAirDate", "2010-06-15"),
    ] {
        let mut invalid = fields();
        invalid[field] = json!(value);
        assert!(
            source
                .supplement_episode_summary(&mut invalid, "1", "1")
                .await
                .is_none()
        );
    }
}

#[tokio::test]
async fn disambiguates_missing_pages_but_stops_after_a_conflict_or_failure() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut source = Source::wikipedia();
    source.base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().route(
        "/w/api.php",
        get(|Query(args): Query<HashMap<String, String>>| async move {
            let name = &args["page"];
            let html = match name.as_str() {
                "Not found" | "Not found (TV series)" => {
                    return StatusCode::NOT_FOUND.into_response();
                }
                "Pioneer One" => "An unrelated page",
                "Pioneer One (TV series)" => ARTICLE,
                "Different" => return Json(json!({"parse":page(ARTICLE)})).into_response(),
                "Incomplete" => "<table class='ib-tv'></table>",
                "Missing text" => {
                    return Json(json!({"parse":{"title":name,"revid":42}})).into_response();
                }
                "Unavailable" => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                _ => panic!("unexpected title {name}"),
            };
            Json(json!({"parse":{"title":name,"text":html,"revid":123}})).into_response()
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut valid = fields();
    source
        .supplement_episode_summary(&mut valid, "1", "1")
        .await
        .unwrap();
    assert_eq!(valid["episodeSummary"], "A satellite & a test flight.");
    for title in [
        "Not found",
        "Unavailable",
        "Different",
        "Incomplete",
        "Missing text",
    ] {
        let mut data = fields();
        data["title"] = json!(title);
        let previous = data.clone();
        assert!(
            source
                .supplement_episode_summary(&mut data, "1", "1")
                .await
                .is_none()
        );
        assert_eq!(data, previous);
    }
    server.abort();
}

#[tokio::test]
async fn resolve_forwards_only_public_fields_and_applies_only_the_requested_patch() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let endpoint = Endpoint::new(&base, "wiki-test").unwrap();
    let mut source = Source::wikipedia();
    source.endpoint = Ok(Some(endpoint.clone()));
    let mut article = Source::chinese_wikipedia();
    article.endpoint = Ok(Some(endpoint));
    let app=Router::new().route("/mymedia.metadata.v1.MetadataService/Resolve",post(|headers:HeaderMap,body:Bytes|async move{
        assert_eq!(headers[CONTENT_TYPE],"application/proto");
        let req=ResolveRequest::decode_from_slice(&body).unwrap();
        assert_eq!(req.provider,"wikipedia");
        assert!(!req.action_json.contains("local-only"));
        let action:Value=serde_json::from_str(&req.action_json).unwrap();
        let patch=if let Some(plot)=action.get("Plot") {
            assert_eq!(plot["fields"],json!({"wikidata":"Q1","_enwiki":"Sintel"}));
            json!({"summary":PLOT,"_summarySource":{"license":"CC BY-SA"},"title":"untrusted"})
        }else{
            let key=if req.language=="zh" {"Chinese"}else{"Episode"};
            assert_eq!(action[key]["episode"],"1");
            assert_eq!(action[key]["season"],"1");
            if key=="Chinese" {assert_eq!(action[key]["maze"],"543");}
            json!({"episodeSummary":key,"_episodeSummarySource":{"license":"CC BY-SA"},"summary":"untrusted"})
        };
        ([(CONTENT_TYPE,"application/proto")],ResolveResponse{result_json:patch.to_string(),..Default::default()}.encode_to_vec())
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut movie = json!({"wikidata":"Q1","_enwiki":"Sintel","title":"local-only"});
    source.supplement_movie_summary(&mut movie).await.unwrap();
    assert_eq!(movie["summary"], PLOT);
    assert_eq!(movie["title"], "local-only");
    let mut data = fields();
    data["path"] = json!("local-only");
    source
        .supplement_episode_summary(&mut data, "1", "1")
        .await
        .unwrap();
    assert_eq!(data["episodeSummary"], "Episode");
    assert_eq!(data["summary"], "Series synopsis.");
    let mut data = zh_fields();
    data["path"] = json!("local-only");
    article
        .supplement_chinese_episode(&source, "543", &mut data, "1", "1")
        .await
        .unwrap();
    assert_eq!(data["episodeSummary"], "Chinese");
    assert_eq!(data["summary"], "整部剧的简介");
    server.abort();
}

#[tokio::test]
async fn missing_or_malformed_episode_keys_do_not_trigger_a_lookup() {
    let mut source = Source::wikipedia();
    source.base = "http://127.0.0.1:0".into();
    let mut chinese = Source::chinese_wikipedia();
    chinese.base.clone_from(&source.base);
    assert!(
        source
            .supplement_movie_summary(&mut json!({"_enwiki":"Sintel"}))
            .await
            .is_none()
    );
    for value in [Value::Null, json!("1748166")] {
        let mut data = fields();
        data["imdb"] = value;
        assert!(
            source
                .supplement_episode_summary(&mut data, "1", "1")
                .await
                .is_none()
        );
    }
    for (season, episode) in [("1", "0"), ("?", "1")] {
        assert!(
            source
                .supplement_episode_summary(&mut fields(), season, episode)
                .await
                .is_none()
        );
        assert!(
            chinese
                .supplement_chinese_episode(&source, "1", &mut zh_fields(), season, episode)
                .await
                .is_none()
        );
    }
    for key in ["date", "episodeAirDate"] {
        let mut data = fields();
        data[key] = Value::Null;
        assert!(
            source
                .supplement_episode_summary(&mut data, "1", "1")
                .await
                .is_none()
        );
        let mut data = zh_fields();
        data[key] = Value::Null;
        assert!(
            chinese
                .supplement_chinese_episode(&source, "1", &mut data, "1", "1")
                .await
                .is_none()
        );
    }
}

#[tokio::test]
async fn absent_or_failed_remote_summaries_preserve_existing_fields() {
    for result in ["null", "invalid-json"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let endpoint = Endpoint::new(&base, "wiki-test").unwrap();
        let mut source = Source::wikipedia();
        source.endpoint = Ok(Some(endpoint.clone()));
        let mut chinese = Source::chinese_wikipedia();
        chinese.endpoint = Ok(Some(endpoint));
        let app = Router::new().route(
            "/mymedia.metadata.v1.MetadataService/Resolve",
            post(move || async move {
                let response = ResolveResponse {
                    result_json: result.into(),
                    ..Default::default()
                };
                (
                    [(CONTENT_TYPE, "application/proto")],
                    response.encode_to_vec(),
                )
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut data = fields();
        data["wikidata"] = json!("Q1");
        data["_enwiki"] = json!("Pioneer One");
        let previous = data.clone();
        assert!(source.supplement_movie_summary(&mut data).await.is_none());
        assert!(
            source
                .supplement_episode_summary(&mut data, "1", "1")
                .await
                .is_none()
        );
        assert_eq!(data, previous);
        let mut data = zh_fields();
        assert!(
            chinese
                .supplement_chinese_episode(&source, "543", &mut data, "1", "1")
                .await
                .is_none()
        );
        assert_eq!(data, zh_fields());
        server.abort();
    }
}
