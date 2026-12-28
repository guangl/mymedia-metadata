// Adapted for MyMedia from guangl/collect-metadata 4552833 (Apache-2.0).
use super::{exact_matches, lookup, parse};
use crate::av::Identifier;
use crate::av::tests::fixture;
use crate::providers::Failure;
use reqwest::Client;
use reqwest::Url;
use serde_json::json;
#[test]
fn extracts_exact_editions_and_retains_artwork_and_credit_roles() {
    let detail = r#"
        <div class="video-detail"><span class="current-title">站点标题</span><span class="origin-title">原片名</span></div>
        <div class="movie-panel-info">
          <div class="panel-block first-block"><strong>番号:</strong><span class="value">ZZZ - 005</span></div>
          <div class="panel-block"><strong>評分:</strong><span class="value">4.25 分 (12 人)</span></div>
          <div class="panel-block"><strong>時長:</strong><span class="value">80 分鐘</span></div>
          <div class="panel-block"><strong>簡介:</strong><span class="value">这是一段中文简介。</span></div>
          <div class="panel-block"><strong>演員:</strong><span class="value">
            <a href="/actors/1" class="cast actor-female">演员甲</a>
            <a href="/actors/2" class="actor-male">演员乙</a>
            <a href="/actors/3">演员丙</a></span></div>
          <div class="panel-block"><strong>導演:</strong><span class="value"><a href="/directors/1">导演甲</a></span></div>
        </div>
        <div class="column-video-cover"><img class="video-cover" src="/cover.jpg"></div>
        <div class="preview-images"><a class="tile-item" href="/still.jpg" data-fancybox="yes"><img src="/thumb.jpg"></a>
            <a class="tile-item" data-fancybox="yes"><img></a>
            <a class="tile-item" data-fancybox="yes" href="http://unsafe.invalid/"><img></a>
            <a class="tile-item" data-fancybox="yes" href="/two.jpg"><img></a></div>
    "#;
    let url = Url::parse("https://javdb.com/v/example").unwrap();
    let id = Identifier::parse("ZZZ-005").unwrap();
    let work = parse(detail, &url, &id).ok().unwrap();
    assert_eq!(work.fields["title_original"], "原片名");
    let same = parse(&detail.replace("站点标题", "原片名"), &url, &id)
        .ok()
        .unwrap();
    assert!(same.data["chinese_metadata"]["title"].is_null());
    assert_eq!(work.data["chinese_metadata"]["title"], "站点标题");
    assert_eq!(
        work.data["chinese_metadata"]["description"],
        "这是一段中文简介。"
    );
    assert_eq!(work.fields["runtime_minutes"], 80);
    assert_eq!(
        work.fields["rating"],
        json!({"value":4.25,"count":12,"scale":5})
    );
    assert_eq!(work.fields["actresses"], json!(["演员甲"]));
    assert_eq!(work.fields["actors"], json!(["演员乙"]));
    assert_eq!(work.fields["other_cast"], json!(["演员丙"]));
    assert_eq!(work.fields["directors"], json!(["导演甲"]));
    assert_eq!(work.fields["cover_url"], "https://javdb.com/cover.jpg");
    assert_eq!(work.data["gallery"].as_array().unwrap().len(), 2);
    assert_eq!(
        work.data["gallery"][1]["full_url"],
        "https://javdb.com/two.jpg"
    );
    assert!(work.data["gallery"][1]["thumbnail_url"].is_null());
    assert_eq!(
        work.data["gallery"][0]["thumbnail_url"],
        "https://javdb.com/thumb.jpg"
    );
    assert!(matches!(
        parse(detail, &url, &Identifier::parse("ZZZ-006").unwrap()),
        Err(Failure::NotFound)
    ));
    assert!(matches!(
        parse("<title>服务暂不可用</title>", &url, &id),
        Err(Failure::Unavailable(_))
    ));
}

#[tokio::test]
async fn follows_only_exact_unique_same_site_editions_and_preserves_partial_results() {
    let url = Url::parse("https://javdb.com/search").unwrap();
    let code = Identifier::parse("ABC-123").unwrap();
    let client = Client::new();
    let search = "/search?q=ABC-123&f=all&locale=zh";
    let detail = r#"<div class="video-detail"><span class="current-title">English</span><span class="origin-title">Original</span></div><div class="movie-panel-info"><div class="panel-block first-block"><span class="value">ABC-123</span></div><div class="panel-block"><strong>简介：</strong><span class="value">港の物語</span></div><div class="panel-block"><strong>空：</strong></div></div>"#;
    assert!(matches!(
        exact_matches("/cdn-cgi/challenge-platform/", &url, &code),
        Err(Failure::Unavailable(_))
    ));
    let list = |size: usize| {
        let mut html = String::from(
            "<div class='movie-list'><a class='box' href='/v/no-id'></a><a class='box' href='/v/different'><div class='video-title'><strong>ABC-124</strong></div></a>",
        );
        for path in [
            "http://javdb.com/v/1",
            "https://other.test/v/1",
            "/not-a-movie",
            "/v/a",
            "/v/a",
            "/v/b",
            "/v/c",
            "/v/d",
            "/v/e",
        ]
        .into_iter()
        .take(size + 4)
        {
            html.push_str(&format!("<a class='box' href='{path}'><div class='video-title'><strong>ABC-123</strong></div></a>"));
        }
        html
    };
    for (count, errors, status) in [
        (1, 1, "not_found"),
        (1, 0, "ok"),
        (2, 1, "partial"),
        (5, 0, "partial"),
    ] {
        let mut replies = vec![(search, Ok(list(count)))];
        for (i, path) in [
            "/v/a?locale=zh",
            "/v/b?locale=zh",
            "/v/c?locale=zh",
            "/v/d?locale=zh",
        ]
        .into_iter()
        .take(count)
        .enumerate()
        {
            replies.push((
                path,
                if i < errors {
                    Err(Failure::NotFound)
                } else {
                    Ok(detail.to_string())
                },
            ));
        }
        let result = fixture(replies, lookup(&client, &code)).await;
        assert_eq!(result.status, status);
        if count > 1 {
            assert_eq!(
                result.data["matching_pages"].as_array().unwrap().len(),
                count
            );
            assert!(result.data["chinese_metadata"]["description"].is_null());
        }
    }
}
