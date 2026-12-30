use super::{identifies, lookup, portrait_url, valid_portrait, value_or};
use crate::{
    av::{Identifier, tests::fixture},
    providers::Failure,
};
use reqwest::Client;
use serde_json::{Value, json};

const DVD: &str = "/dvd_id=ABC-123/json";
const COMBINED: &str = "/combined=abc00123/json";
const FALLBACK: &str = "/combined=abc123/json";

#[test]
fn rejects_short_suffixes_and_preserves_values_with_substance() {
    let mut dvd = Identifier::parse("ABC-123").unwrap();
    for id in ["abc23", "xyz00123", "abc00234"] {
        assert!(!identifies(&dvd, &json!({"content_id":id})));
    }
    assert!(identifies(&dvd, &json!({"content_id":"ABC123"})));
    for invalid in ["ABC-", "ABC-1A2", "123456"] {
        dvd.formatted = invalid.into();
        assert!(!identifies(&dvd, &json!({"content_id":"unrelated"})));
    }
    for blank in [Value::Null, json!([]), json!("   ")] {
        assert_eq!(value_or(&blank, &json!("alternative")), "alternative");
    }
    for value in [json!("value"), json!(0), json!(["item"])] {
        assert_eq!(value_or(&value, &Value::Null), value);
    }
}

#[tokio::test]
async fn uses_only_verified_product_ids_and_fills_missing_details_from_the_dvd() {
    let client = Client::new();
    let code = Identifier::parse("ABC-123").unwrap();
    let dvd = json!({"content_id":"abc00123","dvd_id":"ABC-123","title":"Title","director":"Director","runtime_minutes":80,"maker":{"name":"Publisher"},"categories":[{"name_en":"Outdoor"}],"actresses":[{"name_romaji":"Name"}]});
    let details = json!({"content_id":"abc00123","dvd_id":"ABC-123","title_ja":"港の物語","comment_ja":"紹介文","actors":[{"name_ja":"名前"}],"actresses":[{"name_kanji":"別名"}]});
    let result = fixture(
        vec![
            (DVD, Ok(dvd.to_string())),
            (COMBINED, Ok(details.to_string())),
        ],
        lookup(&client, &code),
    )
    .await;
    assert_eq!(result.status, "ok");
    assert_eq!(result.fields["title_en"], "Title");
    assert_eq!(result.fields["actors"], json!(["名前"]));
    assert_eq!(result.fields["actresses"], json!(["別名"]));
    assert_eq!(result.fields["genres"], json!(["Outdoor"]));
    assert_eq!(result.fields["runtime_minutes"], 80);
    assert_eq!(result.fields["studio"], "Publisher");
    assert_eq!(result.fields["directors"], json!(["Director"]));
    let partial = fixture(
        vec![
            (DVD, Ok(dvd.to_string())),
            (COMBINED, Err(Failure::NotFound)),
        ],
        lookup(&client, &code),
    )
    .await;
    assert_eq!(partial.status, "partial");
    assert!(partial.url.ends_with(DVD));
    assert_eq!(partial.fields["title_en"], "Title");
    let mismatch = json!({"content_id":"abc00321","dvd_id":"ABC-321"});
    let result = fixture(
        vec![
            (DVD, Ok(mismatch.to_string())),
            (FALLBACK, Ok(details.to_string())),
        ],
        lookup(&client, &code),
    )
    .await;
    assert_eq!(result.status, "ok");
    assert!(result.url.ends_with(FALLBACK));
}

#[tokio::test]
async fn distinguishes_missing_malformed_and_transient_responses() {
    let client = Client::new();
    let code = Identifier::parse("ABC-123").unwrap();
    for (dvd, combined, status) in [
        ("null", "null", "not_found"),
        ("null", "{}", "unavailable"),
        ("null", "invalid json", "unavailable"),
        (
            r#"{"content_id":"bad/id","dvd_id":"ABC-123"}"#,
            "null",
            "unavailable",
        ),
        (
            r#"{"content_id":"","dvd_id":"ABC-123"}"#,
            "null",
            "unavailable",
        ),
        ("null", r#"{"content_id":"abc00124"}"#, "not_found"),
    ] {
        let result = fixture(
            vec![(DVD, Ok(dvd.into())), (FALLBACK, Ok(combined.into()))],
            lookup(&client, &code),
        )
        .await;
        assert_eq!(result.status, status);
        assert!(result.fields.is_empty());
    }
}

#[test]
fn portrait_requires_one_matching_actress_and_a_safe_image_file() {
    let details =
        json!({"actresses":[{"id":1,"image_url":"a.jpg"},{"id":2,"image_url":"b_2.jpg"}]});
    assert_eq!(
        portrait_url(&details, 2).as_deref(),
        Some("https://pics.dmm.co.jp/mono/actjpgs/b_2.jpg")
    );
    assert!(portrait_url(&details, 3).is_none());
    assert!(
        portrait_url(
            &json!({"actresses":[{"id":1,"image_url":"a.jpg"},{"id":1,"image_url":"b.jpg"}]}),
            1
        )
        .is_none()
    );
    for file in [
        "../cover.jpg",
        "https://other/file.jpg",
        "noimage.jpg",
        "a.jpg?x",
        ".jpg",
    ] {
        assert!(portrait_url(&json!({"actresses":[{"id":1,"image_url":file}]}), 1).is_none());
    }
}

#[test]
fn rejects_placeholders_oversized_names_and_invalid_portrait_dimensions() {
    for (id, file) in [
        (0, "a.jpg".into()),
        (1, format!("{}.jpg", "x".repeat(101))),
        (1, "a.png".into()),
    ] {
        assert!(portrait_url(&json!({"actresses":[{"id":id,"image_url":file}]}), id).is_none());
    }
    for (w, h) in [(63u32, 80u32), (80, 63), (90, 80), (80, 241)] {
        let mut bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        bytes.extend(w.to_be_bytes());
        bytes.extend(h.to_be_bytes());
        bytes.extend([0; 16]);
        assert!(!valid_portrait(&bytes));
    }
}
