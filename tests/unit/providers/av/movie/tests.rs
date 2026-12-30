use super::{chinese_text, enrich, localized, movie_by_number, private_movie, private_summary};
use crate::av::tests::{Shelf, fixture};
use crate::{api::Endpoint, av::poster};
use reqwest::Client;
use serde_json::{Value, json};
use std::path::Path;

#[test]
fn prefers_chinese_then_original_over_english_promotions() {
    let translations = json!({"sources":[
        {"data":{"chinese_metadata":{"description":"English"}}},
        {"data":{"chinese_metadata":{"description":" 中文简介 "}}}
    ]});
    assert_eq!(
        localized(&translations, "description", chinese_text),
        Some("中文简介")
    );
    let data = json!({"description":"Site promotion","description_original":"作品の紹介"});
    assert_eq!(
        private_summary("zh-CN", Some("简介"), &data, &json!({})).as_deref(),
        Some("简介")
    );
    assert_eq!(
        private_summary("zh-CN", None, &data, &json!({})).as_deref(),
        Some("作品の紹介")
    );
    assert_eq!(
        private_summary(
            "zh-CN",
            None,
            &json!({"description":"Site promotion"}),
            &json!({})
        ),
        None
    );
}

#[test]
fn preserves_the_original_title_and_avoids_counting_cast_aliases_twice() {
    let record = json!({"sources":[
        {"provider":"R18.dev","status":"ok","data":{"combined_json":{"actresses":[{"id":1,"name":"Amy"}]}},"fields":{"actresses":["Amy","Amy","B",""]}},
        {"fields":{"actresses":["甲","乙"]},"data":{"chinese_metadata":{"title":"本地标题"}}}
    ], "fields":{"title_original":"Original"}});
    let mut data = json!({});
    enrich(&record, &mut data, "zh-CN", &json!({}));
    assert_eq!(data["performerCount"], 2);
    assert_eq!(data["_actressSources"]["amy"], 1);
    assert_eq!(data["original"], "Original");
    assert_eq!(data["title"], "本地标题");
    enrich(&record, &mut data, "ja", &json!({}));
    assert_eq!(data["title"], "Original");
    let mut fallback = json!({});
    enrich(
        &json!({}),
        &mut fallback,
        "zh-CN",
        &json!({"original":"Existing"}),
    );
    assert_eq!(fallback, json!({"title":"Existing","original":"Existing"}));
}

#[tokio::test]
async fn looks_up_only_the_number_and_reports_a_missing_record_without_private_paths() {
    let client = Client::new();
    let mut shelf = Shelf {
        peer: None,
        current: (400, 600, true),
        patch: json!({}),
        fail: false,
    };
    let old = json!({});
    // A caller must never be able to substitute a path for a catalogue number.
    let invalid = movie_by_number(&client, &shelf, "../private/ABC-123".into(), &old, "zh").await;
    assert_eq!(invalid.unwrap_err(), "番号格式无效");
    assert!(
        private_movie(
            &client,
            &shelf,
            Path::new("private/unidentified.mp4"),
            &old,
            "zh"
        )
        .await
        .unwrap()
        .is_none()
    );
    let path = Path::new("/private/not-shared/ABC-123.mp4");
    let replies = || {
        vec![
            ("/dvd_id=ABC-123/json", Ok("null".into())),
            ("/combined=abc123/json", Ok("null".into())),
            ("/movies/abc-123/", Ok(String::new())),
            ("/search?q=ABC-123&f=all&locale=zh", Ok(String::new())),
        ]
    };
    let failed = fixture(replies(), private_movie(&client, &shelf, path, &old, "zh")).await;
    assert_eq!(failed.unwrap_err(), "番号来源暂无有效资料");
    for (locale, patch) in [
        ("en", json!({"actors":"Name"})),
        ("ja", json!({"summary":"ignored"})),
        ("en", json!({"summary":"Archive"})),
        ("en", json!({"title":"Title"})),
    ] {
        shelf.patch = patch;
        let previous = json!({"summary":"港に船が帰ってきました。"});
        let (kind, number, data) = fixture(
            replies(),
            private_movie(&client, &shelf, path, &previous, locale),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!((kind.as_str(), number.as_str()), ("av", "ABC-123"));
        if locale == "ja" {
            assert_eq!(data["summary"], previous["summary"]);
        }
    }
}

#[tokio::test]
async fn unavailable_peer_never_falls_back_to_direct_lookups() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = Shelf {
        patch: Value::Null,
        current: (0, 0, false),
        fail: true,
        peer: Some(
            Endpoint::new(
                &format!("http://{}", listener.local_addr().unwrap()),
                "fixture",
            )
            .unwrap(),
        ),
    };
    drop(listener);
    let client = Client::new();
    assert!(
        movie_by_number(&client, &peer, "ABC-123".into(), &Value::Null, "en")
            .await
            .is_err()
    );
    assert!(
        poster::choose(
            &client,
            &peer,
            "ABC-123",
            "file:///x".into(),
            "https://pics.dmm.co.jp/cover.jpg".into(),
            String::new()
        )
        .await
        .is_none()
    );
}
