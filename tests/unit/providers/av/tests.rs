use super::{
    collect,
    filename::{av_code, without_site},
    lookup_number,
    r18::identifies,
};
use crate::av::{Identifier, Library};
use crate::collect::Source;
use crate::providers::Failure;
use crate::{Catalog, transfer::Query};
use reqwest::{Client, Url};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::VecDeque};

type Reply = (&'static str, Result<String, Failure>);
tokio::task_local! {
    static REPLIES:RefCell<VecDeque<Reply>>;
}

pub(super) async fn request(_: &Client, url: &Url, accept: &str) -> Result<String, Failure> {
    assert!(accept.contains("text/html") || accept == "application/json");
    REPLIES.with(|q| {
        let mut q = q.borrow_mut();
        let index = q
            .iter()
            .position(|(suffix, _)| url.as_str().ends_with(suffix))
            .unwrap_or_else(|| panic!("unexpected provider request {url}"));
        q.remove(index).unwrap().1
    })
}

pub(super) async fn fixture<T>(replies: Vec<Reply>, future: impl Future<Output = T>) -> T {
    REPLIES
        .scope(RefCell::new(replies.into()), async {
            let result = future.await;
            assert!(REPLIES.with(|q| q.borrow().is_empty()));
            result
        })
        .await
}

#[test]
fn rejects_truncated_dvd_numbers_even_when_the_provider_returns_a_content_id() {
    let dvd = Identifier::parse("ABC-120").unwrap();
    assert!(!identifies(&dvd, &json!({"content_id":"abc00012"})));
    assert!(!identifies(
        &dvd,
        &json!({"content_id":"abc00120","dvd_id":"ABC-012"})
    ));
    assert!(identifies(&dvd, &json!({"content_id":"abc00120"})));
    assert!(identifies(&dvd, &json!({"content_id":"1abc00120"})));
    assert!(identifies(
        &dvd,
        &json!({"content_id":"other12","dvd_id":"ABC-120"})
    ));
    let product = Identifier::parse("other12").unwrap();
    assert!(identifies(
        &product,
        &json!({"content_id":"other12","dvd_id":"ABC-120"})
    ));
}

#[test]
fn distinguishes_watermarks_years_and_ambiguous_files() {
    assert_eq!(
        crate::av::filename::private_number("[example.org]@tst-001 1080p")
            .unwrap()
            .as_deref(),
        Some("TST-001")
    );
    assert!(crate::av::filename::private_number("TST-001 ALT-002").is_err());
    assert_eq!(
        crate::av::filename::private_number("HEVC-123 Movie-2021").unwrap(),
        None
    );
    assert_eq!(
        crate::av::filename::av_code("FC2-PPV-1234").as_deref(),
        Some("FC2-PPV-1234")
    );
    assert_eq!(
        crate::av::filename::av_code("TST001").as_deref(),
        Some("TST-001")
    );
    assert_eq!(
        crate::av::filename::av_code("Test-321").as_deref(),
        Some("TEST-321")
    );
    assert_eq!(crate::av::filename::av_code("TEST2020"), None);
}

#[test]
fn rejects_year_only_codes_and_incomplete_site_watermarks() {
    let name = "[example]@tst-001";
    assert_eq!(without_site(name), name);
    assert_eq!(without_site("[host.name!]@ABC-123"), "[host.name!]@ABC-123");
    assert!(av_code("TEST-2020").is_none());
}

#[tokio::test]
async fn maps_a_product_to_its_canonical_dvd_before_searching_other_sources() {
    let client = Client::new();
    for (code, primary, combined) in [
        ("other12", "/dvd_id=OTHER12/json", "/combined=other12/json"),
        ("ABC-123", "/dvd_id=ABC-123/json", "/combined=other12/json"),
    ] {
        let doc = json!({"content_id":"other12","dvd_id":"ABC-123"}).to_string();
        let replies = vec![
            (primary, Ok(doc.clone())),
            (combined, Ok(doc)),
            ("/movies/abc-123/", Ok(String::new())),
            (
                "/search?q=ABC-123&f=all&locale=zh",
                Ok("<p class='empty-message'></p>".into()),
            ),
        ];
        let sources = fixture(replies, collect(&client, &Identifier::parse(code).unwrap())).await;
        assert_eq!(
            sources.iter().map(|s| s.status).collect::<Vec<_>>(),
            ["ok", "unavailable", "not_found"]
        );
    }
}

pub(super) struct Shelf {
    pub(super) peer: Option<crate::api::Endpoint>,
    pub(super) current: (usize, usize, bool),
    pub(super) patch: Value,
    pub(super) fail: bool,
}

impl Library for Shelf {
    fn peer(&self) -> Option<&crate::api::Endpoint> {
        self.peer.as_ref()
    }
    fn patch(&self, record: &Value) -> Value {
        assert_eq!(record["query"], "ABC-123");
        self.patch.clone()
    }
    async fn cover_info(&self, _: &str) -> (usize, usize, bool) {
        self.current
    }
    async fn import_cover(&self, bytes: Vec<u8>) -> Option<String> {
        let width = imagesize::blob_size(&bytes).unwrap().width;
        (!self.fail).then(|| format!("stored:{width}"))
    }
}

#[tokio::test]
async fn private_harvest_returns_the_local_source_record() {
    let client = Client::new();
    let doc = json!({"content_id":"other12","dvd_id":"ABC-123"}).to_string();
    let replies = vec![
        ("/dvd_id=ABC-123/json", Ok(doc.clone())),
        ("/combined=other12/json", Ok(doc)),
        ("/movies/abc-123/", Ok(String::new())),
        (
            "/search?q=ABC-123&f=all&locale=zh",
            Ok("<p class='empty-message'></p>".into()),
        ),
    ];
    let catalog = Catalog::new("", "").unwrap();
    for query in [
        Query::Manual("ABC-123".into()),
        Query::Private("ABC-123".into()),
    ] {
        assert!(
            fixture(replies.clone(), catalog.transfer(query))
                .await
                .unwrap()
                .starts_with(&[31, 139])
        );
    }
    let result = fixture(replies, crate::harvest::private(&client, "ABC-123"))
        .await
        .unwrap();
    assert_eq!(result.record["query"], "ABC-123");
    assert_eq!(result.record["sources"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn never_reuses_prefetched_results_for_another_number() {
    let old = Identifier::parse("ABC-120").unwrap();
    let canonical = Identifier::parse("ABC-123").unwrap();
    let prior = Source::failure(
        "old",
        &Url::parse("https://example.invalid/abc-120").unwrap(),
        Failure::NotFound,
    );
    let replies = vec![
        ("/movies/abc-123/", Ok(String::new())),
        (
            "/search?q=ABC-123&f=all&locale=zh",
            Ok("<p class='empty-message'></p>".into()),
        ),
    ];
    let (first, second) = fixture(
        replies,
        lookup_number(
            &Client::new(),
            &canonical,
            Some((&old, (prior.clone(), prior))),
        ),
    )
    .await;
    assert_ne!(first.provider, "old");
    assert_ne!(second.provider, "old");
}
